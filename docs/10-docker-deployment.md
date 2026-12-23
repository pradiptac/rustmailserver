# 10. Docker deployment

## Development

`scripts/dev-up.sh` creates secrets, builds missing images, bootstraps the mail node and starts everything.

| Network | Members | Internet |
|---|---|---|
| `data` | PostgreSQL, Redis, API, workers, Mailpit | no |
| `mail-data` | PostgreSQL, Stalwart | no |
| `mail-admin` | API, monitoring and provisioning workers, Stalwart | no |
| `edge` | API, provisioning and billing workers, portal, Stalwart, Mailpit | yes; ports bind to `127.0.0.1` |

`dev-up.sh` adds missing secrets to an existing `.env` and never changes one that is there, except for the keys of the mail server: if one is missing, all three are issued again and the old ones stop working. After pulling a new version, run it with `--build`.

[Mailpit](https://mailpit.axllent.org) catches every email of the platform in development, and all mail that the mail node sends to outside addresses, so none reaches a real person. In production the mail node delivers directly.

The provisioning worker asks `cloudflare-dns.com` and `dns.google` over HTTPS, the API `api.cloudflare.com`, the billing worker `api.razorpay.com`. Without a way out, domains stay `pending` with `provider_failure`. `RM__DNS__RESOLVERS` names two other resolvers with the same JSON format, `RM__DNS__RESERVED_NAMES` further names that no customer may add.

**Razorpay** is optional: `RAZORPAY_KEY_ID`, `RAZORPAY_KEY_SECRET` (billing worker only) and `RAZORPAY_WEBHOOK_SECRET` (API only) in `.env`, see [13](13-billing.md#setting-it-up). Razorpay cannot reach a development machine; the worker then finds payments by asking, within minutes.

The management API uses plain HTTP inside the development network. `RM__ENVIRONMENT` has no default, so it cannot be forgotten. Configuration refuses plain HTTP when it is `production`, as well as a portal address without HTTPS and SMTP without TLS.

Bootstrap: PostgreSQL and Stalwart start with a random recovery administrator → the script selects the PostgreSQL store → restart → outside mail is routed to Mailpit → it sets the sending limits → it creates the restricted keys → the container is recreated without the recovery administrator.

## Addresses of the portals

The API, the notification worker and the billing worker need all six and do not start without them:

| Setting | Development | Production |
|---|---|---|
| `RM__PORTALS__ADMIN_URL` | `http://localhost:3000` | `https://admin.example.com` |
| `RM__PORTALS__RESELLER_URL` | `http://localhost:3001` | `https://reseller.example.com` |
| `RM__PORTALS__CUSTOMER_URL` | `http://localhost:3002` | `https://my.example.com` |
| `RM__PORTALS__BRAND_URL` | `http://{brand}.localhost:3002` | `https://{brand}.example.com` |
| `RM__PORTALS__WEBMAIL_URL` | `http://webmail.localhost:8090` | `https://webmail.example.com` |
| `RM__PORTALS__BRAND_WEBMAIL_URL` | `http://{brand}-mail.localhost:8090` | `https://{brand}-mail.example.com` |

`{brand}` is written like this and replaced by the platform. **Upgrade from 0.7:** these replace `RM__AUTH__PORTAL_URL` and `RM__EMAILS__PORTAL_URL`. Remove both; while one is set, the programs stop with a message that says so.

Names below the domain of the brands that are in use, such as those in `RM__DNS__RESERVED_NAMES` and the mail node, cannot become a brand. Put every other name you use there into `RM__DNS__RESERVED_NAMES` before resellers can choose addresses.

## Production (Phase 10)

Separate Compose projects as in blueprint section 21: `control-plane`, `database`, one per mail node, `monitoring`, `backup`.

- Images are pinned by digest and built in CI. Stalwart is built with upstream's link settings (`STALWART_LTO=true STALWART_CODEGEN_UNITS=1`).
- Traefik sends `/api/v1` straight to the API and must overwrite `X-Forwarded-For`. The portal drops that header unless `BEHIND_PROXY=true`, which is only safe if the portal cannot be reached directly. Without it, everyone who comes through the portal shares the limits of one address. `RM__HTTP__TRUSTED_PROXIES` names Traefik's network only.
- **Brands:** a wildcard DNS record and a wildcard certificate for the domain of the brands cover portals and webmail. Traefik routes `admin`, `reseller`, `my` and `webmail` by name first, then `<name>-mail`, and any other single label to the customer portal. No host below this domain may serve content of others or set cookies with `Domain`.
- **What the customer portal does:** it asks `GET /api/v1/brand?host=` with the host Traefik received, never one from the client's `X-Forwarded-Host`; caches by that host; redirects to `portal_url` if it differs; and passes `Origin` on unchanged. For logos it passes on `Content-Type`, `X-Content-Type-Options`, `Content-Disposition`, `Content-Security-Policy` and `Cache-Control`.
- Traefik serves HTTP only. Ports 25, 465, 993, 995 and 4190 go straight to the mail node, so that Stalwart sees the real client address. Its spam and blocking logic depends on that.
- Node management listens on a private network or VPN, with TLS from a private CA (`RM__MAIL__CA_CERTIFICATE_PATH`).
- Outgoing connections are limited to the hosts named above, and to the mail nodes.
- Secrets come from a secret manager, not an `.env` file.
- PostgreSQL: WAL archiving, point-in-time recovery, streaming replica. Mail nodes get their own instance once mail load competes with the platform. Until then a PostgreSQL outage also stops mail (tested).
- Every service has resource limits, which are measured before they are set.

## Backup

| Data | Method | Target (to be confirmed) |
|---|---|---|
| Platform database | Base backup and WAL | RPO 5 min, RTO 1 h |
| Stalwart databases: mail, DKIM keys, settings | Base backup and WAL per node | RPO 15 min, RTO 4 h |
| `/etc/stalwart/config.json` | Configuration management | with each change |
| Secrets | Secret manager's own backup | |

With the PostgreSQL store and default settings, mail blobs are in the database too, so one backup covers a node consistently. Moving blobs to S3 makes backups smaller but means two things to keep in step.
