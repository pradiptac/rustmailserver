# 09. Provisioning workflow (Phase 5)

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
