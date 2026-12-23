# 02. Repository structure

```text
apps/
  api/                     HTTP API; commands `migrate`, `create-admin`, `reset-admin-mfa`
  provisioning-worker/     domains, mailboxes and forwarding addresses, with their usage
  billing-worker/          renewals, billing block, invoices, payment links, refunds
  monitoring-worker/       node health and abuse signals
  usage-worker/            hosts and brands of the webmail; usage per customer and reseller (Phase 9)
  notification-worker/     account emails and password reset requests
crates/                    see 03-rust-workspace.md
frontend/                  pnpm workspace; admin-portal now, others in Phase 7
infrastructure/
  compose/dev.yml          development environment
  docker/                  images for the Rust binaries and the portals
  postgres/init.sh         databases and roles
  stalwart/Dockerfile      AGPL-only Stalwart build
  webmail/Dockerfile       Bulwark from its official release
migrations/                SQLx migrations of the platform database
.sqlx/                     checked query metadata, so that builds need no database
scripts/                   dev-up, image builds, tests that need services
docs/                      design documents
```

Added when their phase starts: `infrastructure/{monitoring,backup}`, `frontend/{reseller,customer}-portal`.

**Repository B (Stalwart fork).** Not created yet, because we apply no patches: the Dockerfile fetches the upstream tag and refuses to build if the commit differs from the pinned one. Create the fork when the first patch is needed, or before launch so that source can be offered from our own copy (AGPL section 13).
