# 03. Rust workspace

A crate is created when its phase starts, so that the tree never contains empty promises.

| Crate | Phase | Responsibility |
|---|---|---|
| `core` | 0 | Typed IDs. No I/O. |
| `config` | 0 | `RM__SECTION__KEY` environment variables into typed settings |
| `database` | 0 | Pool, migrations |
| `api-common` | 0 | Response and error envelopes, request IDs, health endpoints |
| `runtime` | 0 | Logging, health checks, shutdown, worker entry point |
| `mail-engine` | 0/3 | `MailEngine` trait and Stalwart implementation |
| `auth`, `rbac`, `users`, `audit` | 1 | Identity, sessions, authorization, audit trail |
| `resellers`, `customers`, `tenants` | 2 | Hierarchy and ownership |
| `domains`, `dns` | 4 | Ownership checks, records, Cloudflare |
| `mailboxes`, `aliases`, `provisioning` | 5 | Lifecycle, jobs, reconciliation |
| `plans`, `subscriptions`, `billing`, `payments`, `wallet` | 6 | Money |
| `mail-nodes` | 8 | Registry, placement, migration |
| `usage`, `monitoring`, `abuse`, `notifications` | 9 | Operations |

## Dependency direction

`apps` → domain crates → `database`, `mail-engine`, `core`. Domain crates do not depend on `axum`, and `mail-engine` depends on no other workspace crate.

## Rules

- `unsafe` is forbidden; `unwrap`, `expect`, `panic` and `print` are compile errors outside tests.
- Libraries return typed errors (`thiserror`). `anyhow` is for binaries only.
- Secrets are `SecretString`, which prints as `[REDACTED]`.
- SQL uses `sqlx::query!` with committed offline metadata from the first real table on. Phase 0 has only `SELECT 1`, so there is no metadata yet.
