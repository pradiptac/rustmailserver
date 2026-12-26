# 03. Rust workspace

A crate is created when its phase starts, so that the tree never contains empty promises.

| Crate | Phase | Responsibility |
|---|---|---|
| `core` | 0 | Typed IDs. No I/O. |
| `config` | 0 | `RM__SECTION__KEY` environment variables, or files, into typed settings; rules for production |
| `database` | 0 | Pool, migrations |
| `api-common` | 0 | Response and error envelopes, request IDs, health endpoints |
| `runtime` | 0 | Logging, health checks, shutdown, worker entry point |
| `mail-engine` | 0/3 | `MailEngine` trait and Stalwart implementation |
| `crypto` | 1 | Encryption at rest, single-use tokens, hashing |
| `rbac` | 1 | Roles, permissions, `Identity`, `Scope`, transactions with a scope |
| `audit` | 1 | Append-only trail, search |
| `notifications` | 1 | Email queue in PostgreSQL, SMTP delivery. Alarms do not use it |
| `auth` | 1 | Sign-in, sessions, second factor, links from emails |
| `users` | 1 | User management, permissions of single staff members, server commands for administrators |
| `tenants` | 2 | Resellers and customers: list, create, edit, suspend, restore, close, move; support access and usage history (Phase 9). One crate, because both share status, scope and locking rules |
| `nodes` | 3, 8 | Mail nodes: registration, checks, state, limits, choosing one for a domain, mail queue with audit entries |
| `dns` | 4 | Looks records up at two resolvers, compares them by meaning, sets them at Cloudflare. Knows no tenants |
| `domains` | 4 | Claim, proof, suspension, deletion for users; the steps of the provisioning worker |
| `mailboxes` | 5 | Mailboxes, aliases, forwarding addresses and CSV import for users; the steps of the provisioning worker, comparison included. One crate, because all share the addresses and the locks |
| `billing` | 6 | Plans, prices, subscriptions, wallets, tax documents; the steps of the billing worker for renewals. One crate, because one transaction touches all of them |
| `documents-pdf` | 7 | Sets a tax document as PDF. A crate of its own, so that only the billing worker compiles and contains Typst and the fonts |
| `payments` | 6 | `PaymentProvider` trait and Razorpay: links, notifications, refunds, disputes |
| `brands` | 7 | Names, addresses, colours and logos of the portals, support contacts |
| `mail-moves` | 8 | Moves of domains between mail servers: planning for the platform, the steps of the move worker, emails to customers |
| `metrics` | 9 | The figures of a process, and the port that offers them |
| `monitoring` | 9 | History of the alarms, figures from Prometheus for the admin portal, findings |
| `abuse` | 9 | Counts the events of the mail servers, blocks sending, cases, complaints, DMARC reports, blocklists |
| `mail-log` | 12 | "Where is my email?": reads the reports of the mail servers, keeps what became of each message and who signed in, answers searches |
| `recovery` | 9 | State of the backups; compares and repairs after a restore; brings lost mail back. Used by commands and by the API for reading |

## Dependency direction

`apps` → domain crates → `database`, `mail-engine`, `core`. Domain crates do not depend on `axum`, and `mail-engine` depends on no other workspace crate. `users` uses `tenants` to find the tenant named in a request, never the other way round. `mailboxes` uses `domains` for the form of names and `auth` for the password rules and hashes. `dns` depends only on `crypto`. `billing` uses `tenants`; `tenants` reports closing and moving to it through the trait `tenants::Billing`. `payments` uses `billing`, never the other way round. `brands` uses `tenants` and `auth`. Which brand an email shows is found by `notifications::Envelope` through a database function, because `auth` and `billing` cannot depend on `brands`. `mailboxes` and `domains` read the limits of a plan through the database function `billing.limits`. `recovery` uses `mailboxes` and `abuse`; only programs use it. It writes to the tables of domains, moves and billing itself, because it repairs what those crates cannot produce. `mail-moves` writes to the tables of domains and mailboxes itself, because opening on the new server is one transaction; `tenants` answers whether a domain is closed. The loops of `monitoring-worker`, `provisioning-worker`, `billing-worker` and `move-worker` are libraries, so that the integration tests can use them.

## Rules

- `unsafe` is forbidden; `unwrap`, `expect`, `panic` and `print` are compile errors outside tests.
- Libraries return typed errors (`thiserror`). `anyhow` is for binaries only.
- A new dependency needs a reason. `csv` (Phase 5): spreadsheets write quoted cells with commas and line breaks inside, which splitting at commas gets wrong.
- `proptest` (Phase 10, MIT or Apache-2.0, tests only): makes up input for everything that reads what strangers write: domain names, imports, DNS answers, reports, events of the mail servers, payment notifications and `X-Forwarded-For`. It says how to repeat a failure and saves it in `proptest-regressions/`: commit that file with the repair.
- `typst`, `typst-layout`, `typst-pdf` (Phase 7, Apache-2.0): tables over several pages and the letters of Indian scripts, which simple PDF libraries do not join. Pinned exactly, because the same document must become the same bytes. The template can reach no file, package or address, and gets customer text only as data. It brings about 200 crates, all with permissive licences, and 40 MB to the billing worker. `.cargo/audit.toml` and `deny.toml` ignore two advisories in its XML reader, which we never use. `pdf-extract` reads the text back, in tests only.
- `axe-core` (Phase 7, MPL-2.0, `frontend/package.json`): the rules of WCAG for the browser test of the portals. For development only; no portal contains it.
- The fonts in `crates/documents-pdf/fonts` are Noto Sans (OFL) with fewer characters; `src/fonts.rs` says how they were made.
- Secrets are `SecretString`, which prints as `[REDACTED]`.
- SQL uses `sqlx::query!` with committed metadata in `.sqlx`. After changing a query: `eval "$(scripts/test-db.sh)"; cargo sqlx migrate run; cargo sqlx prepare --workspace` (needs `sqlx-cli` 0.9). CI checks that it is current.
