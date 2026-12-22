# 04. Database schema

Database `resellermail_platform`. Phase 0 creates the schemas and privileges (`migrations/0001_schemas.sql`); each phase adds its tables. This is the target design, not the current state.

## Roles

| Role | May |
|---|---|
| `platform_owner` | Own objects and run migrations. Used only by the one-shot `migrate` process. |
| `platform_app` | Read and write data. No DDL. No `UPDATE` or `DELETE` on `audit` or on ledger tables. |
| `stalwart_node01` | Own `stalwart_mail_node01`. Cannot connect to the platform database. |

## Conventions

UUIDv7 primary keys; `timestamptz` in UTC; money as `bigint` minor units plus `currency char(3)`; `deleted_at` on recoverable resources; states as `text` with `CHECK`; an index on every foreign key and ownership column.

## Hierarchy (Phase 2)

A single `reseller.resellers` table with a parent covers master resellers, resellers and direct customers of either.

```sql
CREATE TABLE reseller.resellers (
    id uuid PRIMARY KEY,
    parent_id uuid REFERENCES reseller.resellers,
    kind text NOT NULL CHECK (kind IN ('master', 'reseller')),
    name text NOT NULL,
    status text NOT NULL CHECK (status IN ('active', 'suspended', 'closed')),
    created_at timestamptz NOT NULL DEFAULT now(),
    deleted_at timestamptz,
    CHECK (kind = 'reseller' OR parent_id IS NULL)
);

-- Closure table: one row per (ancestor, descendant), self included.
-- "May X see Y" becomes one indexed lookup.
CREATE TABLE reseller.reseller_hierarchy (
    ancestor_id uuid NOT NULL REFERENCES reseller.resellers,
    descendant_id uuid NOT NULL REFERENCES reseller.resellers,
    depth smallint NOT NULL CHECK (depth >= 0),
    PRIMARY KEY (ancestor_id, descendant_id)
);
CREATE INDEX ON reseller.reseller_hierarchy (descendant_id);

CREATE TABLE customer.customers (
    id uuid PRIMARY KEY,
    reseller_id uuid REFERENCES reseller.resellers,  -- NULL: direct customer of the platform
    name text NOT NULL,
    status text NOT NULL CHECK (status IN ('active', 'suspended', 'closed')),
    created_at timestamptz NOT NULL DEFAULT now(),
    deleted_at timestamptz
);
CREATE INDEX ON customer.customers (reseller_id);
```

## Identity (Phase 1)

| Table | Key points |
|---|---|
| `users` | `email` unique on `lower(email)`; `password_hash` (Argon2id); lockout counter and time |
| `roles`, `permissions`, `role_permissions` | Seeded by migration |
| `user_roles` | `(user_id, role_id, scope_type, scope_id)`; scope is `platform`, `reseller` or `customer` |
| `user_sessions` | Device, IP address, `revoked_at` |
| `refresh_tokens` | SHA-256 of the token, `session_id`, `used_at`, `replaced_by` |
| `mfa_settings` | TOTP secret encrypted with an application key; hashed recovery codes |
| `password_reset_tokens`, `email_verification_tokens` | Hashed, single use, expiring |
| `login_history`, `api_keys` | API keys: prefix plus hash, scopes, allowed networks |

## Mail (Phases 4 and 5)

```sql
CREATE TABLE mail.domains (
    id uuid PRIMARY KEY,                      -- also the owner marker on the mail server
    customer_id uuid NOT NULL REFERENCES customer.customers,
    name text NOT NULL CHECK (name = lower(name)),
    status text NOT NULL,
    mail_node_id uuid REFERENCES infrastructure.mail_nodes,
    engine_domain_id text,                    -- Stalwart ID, NULL until provisioned
    created_at timestamptz NOT NULL DEFAULT now(),
    deleted_at timestamptz,
    UNIQUE (id, customer_id)
);
CREATE UNIQUE INDEX ON mail.domains (name) WHERE deleted_at IS NULL;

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

Other tables: `domain_verifications`, `domain_dns_records`, `mail_aliases`, `mail_forwarders`, `mail_groups`, `mailbox_settings`, `mail_node_assignments`, `mailbox_usage_snapshots` (partitioned by month).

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

- `infrastructure.mail_nodes` with the fields of blueprint section 11. `mail_node_credentials` stores a *reference* to a secret, never the secret.
- `infrastructure.provisioning_jobs`: see [09](09-provisioning-workflow.md).
- `monitoring.*`: append-only metrics and events, partitioned by month.
- `audit.audit_logs`: actor, action, resource, tenant, IP address, request ID, redacted change. Insert only.

## Row-level security

A second line of defence behind the checks in [07](07-authorization.md). Each request transaction runs `SET LOCAL app.scope = ...` and policies compare ownership columns with it. `SET LOCAL` matters: a plain `SET` would leak to the next user of the pooled connection. Policies are written to deny when the setting is missing.
