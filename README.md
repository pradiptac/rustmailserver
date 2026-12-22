# ResellerMail

Commercial reseller platform for hosted email. A Rust control plane manages resellers, customers, domains and mailboxes; [Stalwart](https://stalw.art) Community handles the mail.

**Status: Phase 0.** The foundation runs, and the mail engine can provision real domains and mailboxes. There is no sign-in, customer management or billing yet. Not ready for production.

## Start

Needs Docker with Compose, OpenSSL and Python 3.

```bash
scripts/dev-up.sh
```

The first run compiles Stalwart from source, which takes a while. Later runs reuse the image. The script prints the addresses of the admin portal and API when everything is healthy, and can be repeated safely.

Create a domain and a mailbox (needs Rust):

```bash
export RM__MAIL__BASE_URL=http://127.0.0.1:18080
export RM__MAIL__API_KEY=$(sed -n 's/^STALWART_API_KEY=//p' .env)
MAILBOX_PASSWORD='choose-a-long-one' cargo run -p resellermail-mail-engine --example provision -- example.test alice
```

Stop, keeping data:

```bash
docker compose --env-file .env -f infrastructure/compose/dev.yml down
```

`.env` holds the generated secrets and belongs to the data volumes: delete both or neither.

## Tests

```bash
cargo test --workspace         # no services needed
scripts/test-live.sh           # against the running mail server
scripts/test-environment.sh    # restarts services briefly
```

## Documentation

[Architecture](docs/01-architecture.md) ·
[Repository](docs/02-repository-structure.md) ·
[Workspace](docs/03-rust-workspace.md) ·
[Database](docs/04-database-schema.md) ·
[API](docs/05-api-specification.md) ·
[Authentication](docs/06-authentication.md) ·
[Authorization](docs/07-authorization.md) ·
[Stalwart](docs/08-stalwart-integration.md) ·
[Provisioning](docs/09-provisioning-workflow.md) ·
[Deployment](docs/10-docker-deployment.md) ·
[Security](docs/11-security-assessment.md) ·
[Plan](docs/12-development-plan.md) ·
[Open questions](docs/assumptions.md)

## Licences

The platform is proprietary. Stalwart is AGPL-3.0, runs as a separate unmodified program, and is built here without its Enterprise code.
