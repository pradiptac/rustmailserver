# 09. Provisioning workflow

## Domains (Phase 4)

```mermaid
stateDiagram-v2
  [*] --> pending: added
  pending --> verified: both resolvers see the proof
  pending --> deleted: deleted, or 30 days passed
  verified --> active: on the mail server, both DKIM keys known
  active --> deleting: deleted
  verified --> deleting: deleted
  deleting --> deleted: removed from the mail server
```

The API only writes what is wanted. `provisioning-worker` claims a due domain (`FOR UPDATE SKIP LOCKED` with a lease of two minutes) and does one step.

- **Every step can be repeated.** A worker that dies is replaced when its lease ends. The mail server recognises our domain by its marker; deletion removes only a domain that carries it.
- **A request during the work is not lost:** the worker postpones the next step only if nobody asked for one meanwhile.
- **Failures** are repeated after 10 seconds, then ever later, at most hourly. The platform sees the kind of failure in `last_error`.
- **Order:** changes on the mail server, such as suspensions, go before lookups. Two of the four parallel slots never take claims without proof, because anyone can add those and make their lookups slow.
- **Checks:** every minute in the first hour, every 10 minutes on the first day, then hourly, after a month daily. Daily once all records are right. After a failed lookup between 5 minutes and an hour, depending on the age.
- **Two resolvers** (Cloudflare and Google) must agree on a proof. They see the names of checked domains. If one fails, nothing is concluded and the last result stays. After 24 hours of failures `dns_ok` turns false.
- **A proven claim to a name in use** does not expire while the proof is there.
- **A suspended domain** is switched off on the mail server, also while its deletion waits. Before each call the state there is stored as unknown, so a lost answer leads to another call. See [08](08-stalwart-integration.md#behaviour-that-shapes-the-design).

## Mailboxes (Phase 5)

The engine calls exist and are tested. Jobs, workers and reconciliation are the design below.

```mermaid
sequenceDiagram
  participant C as Customer
  participant A as API
  participant P as PostgreSQL
  participant W as Worker
  participant S as Stalwart
  C->>A: POST /mailboxes (Idempotency-Key)
  A->>A: session, scope, subscription, plan limit
  A->>P: one transaction: mailbox pending + job
  A-->>C: 202 job_id
  W->>P: claim job (FOR UPDATE SKIP LOCKED)
  W->>S: create_account (idempotent)
  W->>S: get_account: confirm
  W->>P: active, engine_account_id, audit event
```

## Jobs

PostgreSQL is the queue of record. Redis only wakes workers early; without it they poll every few seconds.

`infrastructure.provisioning_jobs`: `id`, `kind`, `resource_id`, `idempotency_key` (unique), `status` (`queued`, `running`, `succeeded`, `failed`, `dead`), `attempts`, `run_after`, `lease_until`, `last_error`, `secret_ciphertext`, `created_at`, `completed_at`.

- A worker that dies loses its lease and another one continues. That is safe because every `MailEngine` method can be repeated.
- `MailError::is_retryable()` decides. Retry with exponential backoff and jitter, up to 8 attempts, then `dead` with an alert. Other errors fail at once.
- Jobs for one mailbox run in order; jobs for one node are limited in number.
- The plan limit is checked in the same transaction that inserts the mailbox, with the subscription row locked. Otherwise two parallel requests could both take the last mailbox.

## Suspension

| Reason | Stage 1 | Stage 2 |
|---|---|---|
| Unpaid | `AccessBlocked`: no sign-in, no sending, mail is still stored | `FullyBlocked` after `billing.full_block_after_days` |
| Abuse | `FullyBlocked` at once | none |

The grace period is a setting; **its default is a business decision still open**. The customer is notified before each stage. Payment lifts billing suspensions only, never an abuse suspension.

## Deletion

`deletion_pending` first means `FullyBlocked` plus `purge_after`. Only when that time has passed does a job call `delete_account`. An expired subscription never leads to deletion by itself.

## Reconciliation

A periodic job compares both sides for each node:

| Finding | Action |
|---|---|
| Active here, missing on the server | Alert. Do not recreate automatically: an empty mailbox would hide data loss. |
| On the server with our marker, unknown here | Alert |
| Different quota or suspension | Apply the platform's value again |
| Domain without our marker | Report only |
