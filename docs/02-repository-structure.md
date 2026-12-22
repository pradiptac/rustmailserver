# 02. Repository structure

```text
apps/
  api/                     HTTP API; `migrate` subcommand applies migrations
  provisioning-worker/     mailbox and domain jobs
  billing-worker/          renewals, invoices, suspension schedule
  monitoring-worker/       node health and abuse signals
  usage-worker/            mailbox usage snapshots
  notification-worker/     outgoing notifications
crates/                    see 03-rust-workspace.md
frontend/                  pnpm workspace; admin-portal now, others in Phase 7
infrastructure/
  compose/dev.yml          development environment
  docker/                  images for the Rust binaries and the portals
  postgres/init.sh         databases and roles
  stalwart/Dockerfile      AGPL-only Stalwart build
migrations/                SQLx migrations of the platform database
scripts/                   dev-up, image builds, environment and live tests
docs/                      design documents
```

Added when their phase starts: `infrastructure/{traefik,monitoring,backup}`, `frontend/{reseller,customer}-portal`.

**Repository B (Stalwart fork).** Not created yet, because we apply no patches: the Dockerfile fetches the upstream tag and refuses to build if the commit differs from the pinned one. Create the fork when the first patch is needed, or before launch so that source can be offered from our own copy (AGPL section 13).
