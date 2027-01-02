# ResellerMail

Reseller platform for hosted email: Rust control plane, Stalwart Community as mail engine. Design documents are in `docs/`; start with `docs/01-architecture.md` and `docs/12-development-plan.md`.

## Commands

```bash
scripts/dev-up.sh            # start everything (--build rebuilds our images)
scripts/test-integration.sh  # API against throwaway PostgreSQL and Redis
node scripts/test-portal.mjs # sign-in in a real browser (Playwright)
node scripts/portal-tests/behaviour.mjs # what people rely on without seeing it: focus, windows, keyboard
node scripts/portal-tests/order.mjs # ordering with the amount that appears at once
node scripts/portal-tests/accessibility.mjs # WCAG 2.2 AA of all screens, ONLY=customer,guest limits it
MOCK=yes node scripts/portal-tests/sign-in-rules.mjs # rules for signing in, own password once more, page of mailbox owners; needs pnpm build only
MOCK=yes node scripts/portal-tests/phones.mjs # phones: ActiveSync, "Set up a phone", also only a made-up API
node scripts/test-webmail.mjs # webmail, proxy and brands (Playwright)
node scripts/portal-tests/admin.mjs # each portal in a browser; also customer.mjs, reseller-portal.mjs, groups.mjs, imports.mjs, reports.mjs, users.mjs, one after another
python3 scripts/demo-data.py # demo resellers, customers and mailboxes for development
scripts/api-types.sh         # after every change of the API: contract, API.md and types of the portals
scripts/test-live.sh         # mail engine against the running Stalwart
scripts/test-imports.sh      # old mail from another server, worker killed at every step
python3 scripts/test-mailboxes.py # mailbox lifecycle through the API, worker killed
python3 scripts/test-users.py     # hand-over and new addresses on a real mail server of its own, worker killed
python3 scripts/test-sign-in.py   # two-step sign-in that a company asks for, and its networks, on a real mail server of its own, worker and API killed
python3 scripts/test-phones.py    # mail, calendar and contacts on phones, ActiveSync and what it must not open, on a mail server of its own
python3 scripts/test-billing.py   # unpaid, blocked and paid again, with real mail
python3 scripts/test-selling.py   # another portal that sells: the steps of docs/19 with real mail, lost answers, API and worker killed
scripts/dev-up.sh --nodes 2  # with a second mail server and a DNS server
python3 scripts/test-nodes.py # two mail servers: mail between them, passing on, bans
python3 scripts/test-delivery.py # difficult foreign servers, forged senders, own servers of the test
scripts/own-dns.sh           # DNS records of the platform's own domain
scripts/doctor.sh            # is this server ready; --outside HOST from another machine
scripts/test-doctor.sh       # each check of it, right and broken
scripts/test-move-engine.sh  # copying of a domain, on two throwaway mail servers
scripts/test-moves.sh        # whole moves on two throwaway mail servers, worker killed
python3 scripts/test-keys.py # replaces every key and password, on a small platform of its own
scripts/test-environment.sh  # isolation, readiness, key scope, logs
scripts/check-containers.py  # rights and limits of every container
scripts/dev-up.sh --monitoring --backup # with alarms, charts and backups
scripts/test-alerts.sh       # every alarm rule, without starting anything
python3 scripts/test-monitoring.py # breaks the running system, waits for the alarms
python3 scripts/test-mail-log.py # where is my email, with a foreign server and the webmail, on containers of its own
scripts/test-mail-log-load.sh # 30 days of 10,000 mailboxes in the mail log, compared with docs/18
python3 scripts/test-abuse.py # a stolen mailbox is blocked, a busy one is not
scripts/test-recovery.sh     # destroys and brings back databases, in a system of its own
scripts/test-failover.sh     # every part killed, stopped and hanging while people work; two hours, parts run alone
scripts/test-load.sh         # 100,000 mailboxes on a platform of its own, compared with docs/18
scripts/test-full-disk.sh    # deploy.sh and add-node.sh when the disk is full
scripts/test-settings.sh     # what the administrator's programs say, and that a refusal changes nothing
scripts/test-gone-list.sh    # the list of customers who must not come back with a restore
scripts/test-log-files.sh    # damaged and missing files of the database log in a restore
scripts/accept-database.sh   # around an upgrade of PostgreSQL itself (docs/15)
scripts/test-split.sh        # upgrade from 0.8: moving the mail databases, killed and started again
scripts/test-restore-mailbox.sh # brings lost mail back into one mailbox
scripts/test-way-back.sh     # what version 0.11 does to lists and second domains, and the repair
scripts/test-deploy.sh       # a whole production system with simulated internet: install, upgrade, way back, renewal, restore
scripts/check-migrations.py  # migrations since the last release only add
scripts/deploy.sh status     # production: also install, upgrade VERSION, rollback, apply (docs/10)
scripts/firewall.sh show     # production: the rules, also for ports of Docker
scripts/release.sh           # images and archive of a release; GitHub runs it for a tag
cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
cargo deny --locked check # licences, holes and origin of crates; node scripts/licences.mjs for npm
cd frontend && pnpm lint && pnpm typecheck && pnpm build
```

## Architecture rules

1. Stable Rust, Axum, Tokio, SQLx. PostgreSQL is the only database; no MongoDB.
2. Redis is for cache, coordination and rate limits. It is never the only record of a job or payment.
3. Modular monolith plus workers. No further services. Create a crate when its phase needs it.
4. Stalwart stays behind the `MailEngine` trait. Never touch its tables and never reimplement SMTP, IMAP or JMAP. One exception, approved on 26 December 2026: the small reader that fetches old mail from other providers by IMAP and POP3, because the library for it hides refusals.
5. Verify every Stalwart call against the pinned source and a running server. Never invent method names. Community has no tenant administrators.
6. Portals use Next.js, Tailwind CSS and the look of **shadcn/ui, ReUI and React Bits**, on Base UI. Its parts are copied into `frontend/packages/portal/src/ui`; use them and the shared `components` first. Only theme colours, because reseller branding changes them (`pnpm test` refuses others). Copy further parts by hand from the originals, with their licence; no shadcn CLI, no paid parts, no chart or toast library. Rules for screens: `docs/14-portals.md`.
7. Left menu of every portal: icons on every entry, sections as an accordion with one open at a time.
8. Footer at the bottom of the page body, not in the menu: "© year name · version" and "Developed by Altis Infonet Private Limited", linked to https://www.altisinfonet.com. In a branded portal the name is that of the brand.
9. One version number in `Cargo.toml` and `frontend/package.json`. Raise it with every release and describe the change in `CHANGELOG.md`. The middle number is the phase.
10. **`API.md` and `FEATURES.md` are always current.** `API.md` is made from the contract by `scripts/api-types.sh`, so every route needs a summary. Change `FEATURES.md` by hand together with every new, changed or removed feature. `scripts/api-md.py --check` refuses an old `API.md` and a `FEATURES.md` of another version; CI runs it.

## Code rules

1. Typed errors in libraries, `anyhow` in binaries only. No `unwrap`, `expect` or `panic` outside tests.
2. Validate external input. Structured logging with `tracing`.
3. Every schema change is a migration. Never edit a migration that has been released. After changing SQL, refresh `.sqlx` (see `docs/03-rust-workspace.md`).
4. Money is integer minor units, changed in transactions. Ledgers are append-only.
5. Provisioning is idempotent and safe to retry.
6. Write unit and integration tests. Dependencies are locked; justify new ones.

## Security rules

1. Never trust a tenant ID from the client. Check ownership in the backend on every endpoint.
2. Never expose or log mail-server or database credentials, or mailbox passwords. Use `SecretString`.
3. Never store plaintext passwords.
4. Enforce rate limits, subscription limits and abuse controls. No bypass for resellers.
5. Audit sensitive actions in the same transaction.
6. Every new route goes into `apps/api/tests/integration/matrix.rs`, every new tenant table gets a row-level security policy, and queries filter by scope as well.
7. An expired subscription never deletes mail.

## Working on a phase

Before: read the code and documents, list affected modules, security risks and database changes, present a plan, and wait for approval. Implement only the approved phase.

After: run all checks, review the code, and report changed files, test results and open issues. Generated code is not a finished feature. Never skip or weaken a failing test. Update `docs/` with the change.

## Plugins

The rules in this file win over plugin skills. In particular, use our own parts in `packages/portal/src/ui` instead of the Radix parts, chart library and command line tool that `ui-ux-pro-max` recommends, and keep design documents in `docs/`.
