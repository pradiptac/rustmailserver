# 04. Database schema

Database `resellermail_platform`. Phase 0 created the schemas and privileges, Phase 1 tenants, identity and audit, Phase 2 what is needed to manage them, Phase 3 mail nodes and their checks, Phase 4 domains; each phase adds its tables. Sections of later phases are the target design.

## Roles

| Role | May |
|---|---|
| `platform_owner` | Own objects and run migrations. Used only by the one-shot `migrate` process. |
| `platform_app` | Read and write data. No DDL. No `UPDATE` or `DELETE` on `audit` or on ledger tables, no `DELETE` on resellers, customers, mail nodes and domains, no `UPDATE` on checks of mail nodes. |
| `stalwart_node01` | Own `stalwart_mail_node01`. Cannot connect to the platform database. |

## Conventions

UUIDv7 primary keys; `timestamptz` in UTC; money as `bigint` minor units plus `currency char(3)`; `deleted_at` on recoverable resources, except resellers and customers, which are `closed` instead; states as `text` with `CHECK`; an index on every foreign key and ownership column.

## Hierarchy (Phases 1 and 2)

`migrations/0002_identity.sql`, `0005_tenant_management.sql` and `0006_tenant_write_policies.sql`. Two levels: platform → master reseller → reseller → customer.

| Table | Key points |
|---|---|
| `reseller.resellers` | `kind` is `master` or `reseller`. A foreign key on `(parent_id, parent_kind)` allows only a master as parent. Moving a reseller is refused. |
| `reseller.reseller_hierarchy` | Closure table, one row per (ancestor, descendant), self included. Maintained by a trigger; the application cannot write to it. |
| `customer.customers` | `reseller_id` is a master or reseller, or `NULL` for a direct customer of the platform. |

Both `resellers` and `customers` have:

| Column | Key points |
|---|---|
| `status` | `active`, `suspended` or `closed`. Rules in [07](07-authorization.md#status-of-a-tenant). |
| `suspension_reason` | `billing`, `abuse` or `admin`; only while suspended |
| `status_rank` | Authority of whoever suspended or closed the tenant; empty while active |
| `contact_email`, `contact_phone` | Optional |
| `updated_at` | Last change |

### Locks

A change locks the tenant itself first (`FOR UPDATE`), then the reseller above it (`FOR SHARE`). A new tenant has no row yet, so only the reseller is locked.

- **One order everywhere,** so that two changes cannot block each other.
- **Closing a reseller** takes `FOR UPDATE` on its row before it looks for open customers and resellers. Creating, moving or restoring something below it needs the shared lock on the same row, so one waits for the other and then sees the result.
- **Shared,** so that several customers can be created under one reseller at the same time.

## Identity (Phase 1)

| Table | Key points |
|---|---|
| `users` | One home tenant (`tenant_kind`, `reseller_id`, `customer_id`); email unique across the platform, lower case; status `invited`, `active` or `blocked`; `blocked_rank` is the authority of whoever blocked them. Only a user without a password, who never accepted the invitation, can be deleted; a policy enforces it. |
| `roles`, `role_tenants`, `permissions`, `role_permissions` | Seeded by migration, read-only for the application. A test compares them with the Rust enums. |
| `grantable_permissions` | Which permission may be added to which role in which kind of tenant. Seeded by migration, read-only for the application. |
| `user_roles` | One role per user. Foreign keys refuse a role that does not fit the tenant. |
| `user_permissions` | Permissions of one person on top of the role, with who granted them. Foreign keys refuse anything not grantable, and a new role while any are left. |
| `user_sessions` | Stage (`mfa_pending`, `mfa_setup`, `active`), address, device, `revoked_at` and reason |
| `refresh_tokens` | SHA-256 of the token, `used_at` |
| `mfa_settings`, `mfa_recovery_codes` | TOTP secret encrypted with an application key, last used time step; hashed codes |
| `user_tokens` | Invitations and password resets: hashed, single use, expiring |
| `attempt_delays` | Growing delay per hashed address or user |
| `login_history` | Insert and read only. When an invitation is cancelled, its entries stay without the user. |
| `outgoing_emails` | Encrypted queue; the content is erased once handled |

`api_keys` follows with Phase 5 (**proposal**).

## Domains (Phase 4)

`migrations/0008_domains.sql`, `0009_domain_work.sql`

| Table | Key points |
|---|---|
| `mail.domains` | `id` is also the owner marker on the mail server. `status` is `pending`, `verified`, `active`, `deleting` or `deleted`; a suspension is stored beside it, and the generated column `state` shows both together. `next_run_at`, `leased_until`, `failures` and `last_error` are the worker's: no separate job table is needed. `engine_enabled` is empty while a call to the mail server is not confirmed; the generated `server_work` puts changes there first. Rows are never deleted. |
| `mail.domain_dns_records` | One row per record to publish: value, `state`, what was found, last check, since when lookups fail. Before the proof its only row is the `ownership` record, which holds the token. |

- **Unique names:** one *proven* domain per name (`verified`, `active` or `deleting`) on the platform, and one claim per name and customer. Claims of different customers may overlap.
- **Records belong to the customer of their domain,** enforced by a foreign key on `(domain_id, customer_id)`.
- **Lock:** adding a domain locks the customer, so that parallel requests cannot pass the limit of 50 open claims.

## Mail (Phase 5)

```sql
CREATE TABLE mail.mailboxes (
    id uuid PRIMARY KEY,
    customer_id uuid NOT NULL,
    domain_id uuid NOT NULL,
    local_part text NOT NULL CHECK (local_part = lower(local_part)),
    status text NOT NULL CHECK (status IN ('pending', 'provisioning', 'active', 'suspended',
        'restoration_pending', 'deletion_pending', 'deleted')),
    suspension_level text CHECK (suspension_level IN ('access_blocked', 'fully_blocked')),
    suspension_reason text CHECK (suspension_reason IN ('billing', 'abuse', 'admin')),
    quota_bytes bigint NOT NULL CHECK (quota_bytes > 0),
    engine_account_id text,
    purge_after timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    -- The mailbox and its domain must belong to the same customer.
    FOREIGN KEY (domain_id, customer_id) REFERENCES mail.domains (id, customer_id),
    CHECK ((status = 'suspended') <= (suspension_level IS NOT NULL AND suspension_reason IS NOT NULL))
);
CREATE UNIQUE INDEX ON mail.mailboxes (domain_id, local_part) WHERE status <> 'deleted';
CREATE INDEX ON mail.mailboxes (customer_id);
```

An address in use as a mailbox, alias, forwarder or group must be unique across all four. Phase 5 adds `mail.addresses` with one unique index that each of them references.

Other tables: `mail_aliases`, `mail_forwarders`, `mail_groups`, `mailbox_settings`, `mail_node_assignments`, `mailbox_usage_snapshots` (partitioned by month).

## Billing (Phase 6)

```sql
CREATE TABLE reseller.reseller_wallets (
    reseller_id uuid PRIMARY KEY REFERENCES reseller.resellers,
    currency char(3) NOT NULL DEFAULT 'INR',
    balance_minor bigint NOT NULL DEFAULT 0,
    credit_limit_minor bigint NOT NULL DEFAULT 0 CHECK (credit_limit_minor >= 0),
    CHECK (balance_minor >= -credit_limit_minor)
);

CREATE TABLE reseller.wallet_ledger (
    id uuid PRIMARY KEY,
    sequence bigint GENERATED ALWAYS AS IDENTITY,
    reseller_id uuid NOT NULL REFERENCES reseller.reseller_wallets,
    type text NOT NULL,
    credit_minor bigint NOT NULL DEFAULT 0 CHECK (credit_minor >= 0),
    debit_minor bigint NOT NULL DEFAULT 0 CHECK (debit_minor >= 0),
    balance_before_minor bigint NOT NULL,
    balance_after_minor bigint NOT NULL,
    reference text NOT NULL,
    description text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (reseller_id, type, reference),    -- a repeated charge is refused
    CHECK ((credit_minor = 0) <> (debit_minor = 0)),
    CHECK (balance_after_minor = balance_before_minor + credit_minor - debit_minor)
);
```

A charge locks the wallet row (`SELECT ... FOR UPDATE`), inserts the ledger row and updates the balance in one transaction. `platform_app` may only insert and select on the ledger; corrections are new entries.

`payment_webhooks` has `UNIQUE (provider, provider_event_id)`. The event is stored before it is processed, so a repeated notification has no effect. Other tables: `plans`, `plan_features`, `subscriptions`, `subscription_items`, `invoices`, `invoice_items`, `payments`, `credit_notes`, `tax_configurations`. Invoice numbers come from a locked per-year counter, because GST numbering must be consecutive and PostgreSQL sequences leave gaps.

## Infrastructure, monitoring, audit

- `infrastructure.mail_nodes` (Phase 3, `0007_mail_nodes.sql`): unique name, host name for people, status (only `active` so far). No address and no key; those stay in the settings. The monitoring worker registers the node. Phase 8 adds the other fields of blueprint section 11; `mail_node_credentials` then stores a *reference* to a secret, never the secret.
- `infrastructure.provisioning_jobs`: see [09](09-provisioning-workflow.md).
- `monitoring.mail_node_checks` (Phase 3): one row per check, every 30 seconds: reachable, response time, queue length, or the kind of failure, never a message of the server. Kept for 30 days. The state of a node is not stored; it follows from the latest checks.
- Other tables in `monitoring`: append-only metrics and events, partitioned by month.
- `audit.audit_logs` (Phase 1): category, actor, action, resource, tenant of the resource, IP address, request ID, detail. Insert and read only.

## Row-level security

A second line of defence behind the checks in [07](07-authorization.md). Every transaction of the application sets `app.scope`, and policies compare ownership columns with it:

| `app.scope` | Sees |
|---|---|
| `system` | Everything. For sign-in, links, workers and server commands. |
| `platform` | Everything except attempt counters |
| `reseller:<id>` | The reseller, those below it, their customers, and all their users and domains |
| `customer:<id>` | The customer, its users and its domains |
| missing or unknown | Nothing |

Only the scopes `platform` and `system` see mail nodes and their checks. These two tables also force the policy on their owner, so `platform_owner` sees no rows without a scope.

Writing is stricter: outside the platform, a reseller or customer can only be written below a visible reseller, so nobody can create or move one elsewhere, or change their own owner. A user with a password cannot be deleted.

Policies find the visible tenants once per statement and compare IDs. Never call a function with a column of the row in a policy: that cost 0.1 ms per row and made one search take minutes on 600,000 entries.

The setting ends with the transaction; a session-wide one would leak to the next user of the pooled connection. The pool is private to `rbac::Db`, so a query without a scope cannot be written elsewhere. A test fails if a new table with tenant data has no policy.
