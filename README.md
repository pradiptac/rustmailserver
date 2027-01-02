# ResellerMail

Commercial reseller platform for hosted email. A Rust control plane manages resellers, customers, domains and mailboxes; [Stalwart](https://stalw.art) Community handles the mail.

**Status: Phases 0 to 12 are built. Not in production yet.** Still open: a real domain and its DNS at Cloudflare, mail from and to the internet, online payment with a real Razorpay test account, and backups, email and Telegram with real services.

- **Portals** for the platform, resellers and customers. A reseller can show customers its own name, logo, colour and address.
- **Mail:** domains with proof of ownership and DNS checks, mailboxes, aliases, forwarding, many mailboxes at once from a CSV file, lists, shared mailboxes, second domains with the same addresses, [Bulwark](https://github.com/bulwarkmail/webmail) as webmail.
- **Moving in:** old mail comes along from Google, Microsoft 365, Zoho, GoDaddy and others, or from any server with IMAP or POP3.
- **"Where is my email?":** what became of a message, sign-ins, mailboxes that are nearly full or unused, and lists as CSV files.
- **Sales:** plans, prices per seller, subscriptions, prepaid wallets, GST invoices as PDF, online payment through Razorpay.
- **Several mail servers:** new domains go to one with room; a domain moves to another with all its mail, the same passwords and unchanged DNS of the customer.
- **Operation:** state of the mail servers, queue of waiting mail, audit trail, API keys.

## Start

Needs Docker with Compose, OpenSSL and Python 3.

```bash
scripts/dev-up.sh
```

The first run compiles Stalwart from source, which takes a while. Later runs reuse the image. The script prints the addresses of the portals, webmail and API when everything is healthy, and can be repeated safely. After pulling a new version, use `scripts/dev-up.sh --build`.

With a second mail server, also added later to an environment that has mail already:

```bash
scripts/dev-up.sh --nodes 2
```

Create the first administrator. The command prints a link to set the password:

```bash
docker compose exec api resellermail-api create-admin you@example.com
```

Or fill an empty system with demo resellers, customers and mailboxes. The accounts go into `.demo-accounts.json`:

```bash
python3 scripts/demo-data.py
```

Emails of the platform go to a local mailbox at <http://127.0.0.1:8025>, never to real people.

Create a domain and a mailbox directly on the mail server, without the platform (needs Rust):

```bash
export RM__MAIL_NODES__NODE01__BASE_URL=http://127.0.0.1:18080
export RM__MAIL_NODES__NODE01__API_KEY=$(sed -n 's/^STALWART_API_KEY=//p' .env)
MAILBOX_PASSWORD='choose-a-long-one' cargo run -p resellermail-mail-engine --example provision -- example.test alice
```

Stop, keeping data:

```bash
docker compose down
```

`.env` holds the generated secrets and belongs to the data volumes: delete both or neither.

## Tests

```bash
cargo test --workspace         # no services needed
scripts/test-integration.sh    # API with throwaway PostgreSQL and Redis
node scripts/test-portal.mjs   # sign-in in a real browser; needs Playwright
node scripts/test-webmail.mjs  # webmail and brands in a real browser
# Every menu entry and the main actions, with the demo accounts, one after another:
node scripts/portal-tests/admin.mjs
node scripts/portal-tests/reseller-portal.mjs
node scripts/portal-tests/customer.mjs
node scripts/portal-tests/behaviour.mjs
node scripts/portal-tests/order.mjs
node scripts/portal-tests/accessibility.mjs
scripts/test-live.sh           # against the running mail server
python3 scripts/test-mailboxes.py  # mailboxes through the API, with real mail; kills the worker
python3 scripts/test-billing.py    # unpaid, blocked and paid again, with real mail; kills the worker
scripts/test-environment.sh    # restarts services briefly
python3 scripts/test-sign-in.py  # two-step sign-in and networks of a company, on a platform of its own; kills worker and API
python3 scripts/test-keys.py   # replaces keys and passwords, on a platform of its own
python3 scripts/test-upgrade.py before|after  # that an upgrade keeps people, mail and books
scripts/test-moves.sh          # moves between two throwaway mail servers; kills the move worker
python3 scripts/test-nodes.py  # two mail servers write to each other; after scripts/dev-up.sh --nodes 2
```

## Documentation

[Features](FEATURES.md) ·
[All routes](API.md) ·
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
[Billing](docs/13-billing.md) ·
[Portals](docs/14-portals.md) ·
[Monitoring and recovery](docs/15-monitoring-and-recovery.md) ·
[Production runbook](docs/16-production-runbook.md) ·
[Gap audit](docs/17-gap-audit-zoho-mail.md) ·
[Load](docs/18-load.md) ·
[A portal that sells](docs/19-selling-portal.md) ·
[Open questions](docs/assumptions.md)

## Claude Code plugins

`.claude/settings.json` enables these for everyone who opens the repository in Claude Code. They follow the latest version of their repositories.

| Plugin | Use |
|---|---|
| [`egm`](https://github.com/google/elephant-goldfish-model) | Draft design documents and review them with fresh agents |
| [`superpowers`](https://github.com/obra/superpowers) | Planning, test-driven development, debugging, code review |
| [`ui-ux-pro-max`](https://github.com/nextlevelbuilder/ui-ux-pro-max-skill) | Portal design guidance |

## Licences

The platform is proprietary. Stalwart is AGPL-3.0, runs as a separate unmodified program, and is built here without its Enterprise code.
