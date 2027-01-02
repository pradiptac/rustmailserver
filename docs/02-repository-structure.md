# 02. Repository structure

```text
API.md                     every operation of the API, made from the contract by scripts/api-types.sh
FEATURES.md                everything the product can do, by hand
apps/
  api/                     HTTP API; commands `migrate`, `create-admin`, `reset-admin-mfa`, `mfa-setup-code`, `export-customer`, `renew-encryption`, `check-encryption`, `openapi`
  provisioning-worker/     domains, mailboxes and forwarding addresses, with their usage
  billing-worker/          renewals, billing block, invoices, payment links, refunds
  monitoring-worker/       health of the mail servers, events, abuse, mail log, what the alarms look for
  usage-worker/            hosts, brands and mail servers of the webmail; usage history of each day; deletes old records
  move-worker/             moves domains between mail servers, brings lost mail back; runs only while it is needed
  import-worker/           brings old mail from other providers; the only one that may reach strangers
  notification-worker/     account emails and password reset requests
crates/                    see 03-rust-workspace.md
frontend/                  pnpm workspace: three portals and packages/portal, which they share
infrastructure/
  backup/                  PostgreSQL with pgBackRest, copies of the settings, rules of the storage
  compose/base.yml         what every environment has
  compose/dev.yml          development: published ports, simulated outside
  dns/                     DNS between two mail servers in development
  docker/                  images for the Rust binaries and the portals
  mailbox-copy/            the second mail server from which lost mail comes back
  monitoring/              alarm rules and their tests, Prometheus, Alertmanager, dashboards
  postgres/init.sh         database and roles of the platform
  postgres/mail-node.sql   database and role of a mail server, in a PostgreSQL of its own
  stalwart/Dockerfile      AGPL-only Stalwart build
  webmail/Dockerfile       Bulwark from its official release
  webmail/addons/          Our notice about false names in the webmail
  webmail/gateway/         HAProxy: from the webmail to the right mail server
migrations/                SQLx migrations of the platform database
.sqlx/                     checked query metadata, so that builds need no database
scripts/                   dev-up, image builds, tests that need services
docs/                      design documents
```

**Repository B (Stalwart fork).** Not created yet, because we apply no patches: the Dockerfile fetches the upstream tag and refuses to build if the commit differs from the pinned one. Create the fork when the first patch is needed, or before launch so that source can be offered from our own copy (AGPL section 13).
