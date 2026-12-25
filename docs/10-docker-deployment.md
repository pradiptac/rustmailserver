# 10. Docker deployment

## Development

`scripts/dev-up.sh` creates secrets, builds missing images, bootstraps the mail node and starts everything. `scripts/dev-up.sh --nodes 2` adds a second mail server, also to an environment that has mail already. It is remembered in `.env` (`COMPOSE_PROFILES=node02`).

| Network | Members | Internet |
|---|---|---|
| `data` | PostgreSQL, Redis, API, workers, Mailpit | no |
| `mail-data` | PostgreSQL, Stalwart | no |
| `mail-admin` | API, monitoring, provisioning and move workers, Stalwart; fixed addresses | no |
| `mail-edge` | Stalwart, Mailpit, DNS of the second server | yes; ports bind to `127.0.0.1` |
| `webmail` | Webmail, proxy, gateway | no |
| `mail-web` | Gateway, Stalwart | no |
| `web` | Proxy | yes; port 8090 on `127.0.0.1` |
| `edge` | API, provisioning and billing workers, portal, Mailpit | yes; ports bind to `127.0.0.1` |

`dev-up.sh` adds missing secrets to an existing `.env` and never changes one that is there, except for the keys of the mail server: if one is missing, all are issued again and the old ones stop working. After pulling a new version, run it with `--build`. When the setup of the mail server changed, it stops everything, applies the new setup and starts again; mail stays.

**Move worker.** Its keys can open every mailbox, so it is not started with the others, and no other process gets its settings. Start it before the first copy of a planned move and again before `close_at`:

```bash
docker compose --profile moves up move-worker
```

It ends by itself when no move needs it within the next ten minutes. With `--wait` it keeps running, for example while a server is emptied. A move shows `waits_for_worker` if it is needed and does not run. If it dies while a domain is closed, start it again at once. The billing worker opens the domain after an hour, but not once the domain was redirected: then "nobody can sign in to this domain until the move worker is started" is in its log. Start it once after its settings changed: the API plans moves only between servers that it has reported.

| Setting | Meaning |
|---|---|
| `RM__MOVE_NODES__<NAME>__BASE_URL` | As in `RM__MAIL_NODES__...`; at least two servers |
| `RM__MOVE_NODES__<NAME>__API_KEY` | Key that may read and write all mailboxes |
| `RM__MOVE_NODES__<NAME>__PROVISIONING_KEY` | The normal key of the provisioning worker |
| `RM__MOVE_NODES__<NAME>__CA_CERTIFICATE_PATH` | Optional, for a private CA |

In development the first four are in `.env.move`. It also needs `RM__EMAILS__ENCRYPTION_KEYS` and the addresses of the portals, for its emails.

If `10.213.1.0` to `10.213.3.0` are in use on your machine, set `DOCKER_SUBNET` in `.env` before the first start.

**A second environment on the same machine:** a checkout of its own, whose `.env` sets `COMPOSE_PROJECT_NAME`, `DOCKER_SUBNET` and every `DEV_*_PORT` of `dev.yml`, and `IMAGE_TAG` if it needs other images.

### Two mail servers in development

They find each other as in the internet, through MX records. A small DNS server (CoreDNS) holds the records that the platform asks its customers for, read from the database every two seconds. All other mail still ends in Mailpit: the DNS server knows no other domain, and the route for everything unknown leads there.

| | First | Second |
|---|---|---|
| Name in settings and database | `node01` | `node02` |
| Public name in DNS | `mail.platform.test` | `node02.platform.test` |
| SMTP, SMTP with STARTTLS and IMAP on `127.0.0.1` | 10465, 10587, 10993 | 10466, 10588, 10994 |

- `python3 scripts/test-nodes.py` lets both write to each other, passes on the mail of a moved domain, and shows that they do not ban each other.
- The zone for permanent names is `mailzone.test`, in `MAIL_NAMES_ZONE`.
- Both have a certificate for their name and for `*.mailzone.test`, from an authority in `.certificates`. In development the servers accept any certificate from each other.
- A process without a second server gets empty settings for it, which count as absent.

### Networks of the mail server

The HTTP port of Stalwart believes the `X-Forwarded-For` header, so whoever reaches it can claim any address and get it banned.

- **Development:** port 8080 is published on `127.0.0.1` for our scripts. Anybody on the machine could therefore ban an address on the development mail server. This is accepted there and only there.
- **Production:** do not publish it at all, **and not Stalwart's port 443 either.** Only the gateway of the webmail and our processes may reach it. Our processes need fixed addresses, or a network only they are in, which goes on the allowed list with `stalwart_bootstrap.py bans <network>`. The gateway must not be on it: visitors come through it. **The keys of the move worker depend on this as well.** They open every mailbox and work only from that network, but whoever reaches the port directly could claim an address in it.

`scripts/test-environment.sh` checks which of our processes reach the port.

[Mailpit](https://mailpit.axllent.org) catches every email of the platform in development, and all mail that the mail node sends to outside addresses, so none reaches a real person. In production the mail node delivers directly.

The provisioning worker asks `cloudflare-dns.com` and `dns.google` over HTTPS, the API `api.cloudflare.com`, the billing worker `api.razorpay.com`. Without a way out, domains stay `pending` with `provider_failure`. `RM__DNS__RESOLVERS` names two other resolvers with the same JSON format, `RM__DNS__RESERVED_NAMES` further names that no customer may add.

**Permanent names** are optional: `MAIL_NAMES_ZONE` and `MAIL_NAMES_CLOUDFLARE_TOKEN` in `.env`, see [below](#zone-for-the-permanent-names).

**Razorpay** is optional: `RAZORPAY_KEY_ID`, `RAZORPAY_KEY_SECRET` (billing worker only) and `RAZORPAY_WEBHOOK_SECRET` (API only) in `.env`, see [13](13-billing.md#setting-it-up). Razorpay cannot reach a development machine; the worker then finds payments by asking, within minutes.

The management API uses plain HTTP inside the development network. `RM__ENVIRONMENT` has no default, so it cannot be forgotten. What it changes: [below](#rules-of-production).

Bootstrap: PostgreSQL and Stalwart start with a random recovery administrator → the script selects the PostgreSQL store → restart → outside mail is routed to Mailpit → it sets the sending limits → it creates the restricted keys → the container is recreated without the recovery administrator.

## Settings and secrets

### Secrets as files

Every setting can come from a file: `RM__DATABASE__URL__FILE=/run/secrets/database_url` in place of `RM__DATABASE__URL`. It works for the mail servers as well: `RM__MAIL_NODES__NODE01__API_KEY__FILE`. A variable can be seen with `docker inspect`, a file cannot.

- One line break at the end of the file does not count.
- A process does not start if the file is missing, empty, unreadable or longer than 64 KB, or if the setting is there twice. The message names the setting, never its content.
- An empty variable counts as absent, with `__FILE` as well as without.

### Each process has only its own secrets

A process that gets a secret of another one does not start, and says which. So a mistake in a Compose file is noticed at once. Redis is for the API alone; the workers do not need it.

### Rights and limits of the containers

Every container starts with nothing: no rights of root (`cap_drop: [ALL]`), no way to get some (`no-new-privileges`), a file system that it cannot write to, and limits for memory, processors and processes. `scripts/check-containers.py` checks every service in the Compose files and every container that runs. What is left:

| Service | What it has | Why |
|---|---|---|
| Stalwart, CoreDNS | `NET_BIND_SERVICE` | Their files carry this right and do not start without it |
| `backup-files` | `DAC_READ_SEARCH` | Reads settings that only their owner can read |
| `restore-*` | `CHOWN`, `DAC_OVERRIDE`, `FOWNER`, `SETUID`, `SETGID` | Writes the folder of a database. Runs only during a restore |
| `backup-*`, `restore-*` | Can write to their own file system | Compose puts the secrets there, which it cannot do otherwise. Not needed where the secrets are files |
| Databases, mail server | A bigger share instead of a limit of processors | They may use what nobody else needs |

PostgreSQL and Redis need no right at all: they start as their own user. Volumes from before 0.10 work without a change.

The databases and the mail server get 4 GB of memory each, `docker compose config` shows the others. With many mailboxes, set `LIMIT_POSTGRES_MEMORY`, which counts for each database, and `LIMIT_STALWART_MEMORY` in `.env`, for example `8g`. Together they may be more than the machine has. **A program that reaches its limit is ended and starts again,** so watch the memory in the charts and raise a limit in time.

### Rules of production

With `RM__ENVIRONMENT=production`, a process refuses to start with:

- names that end in `.test`, `.localhost`, `.example` or `.invalid`, for portals, mail servers and the zone of the permanent names
- an address of a portal or a mail server without HTTPS, SMTP without TLS, a test key of Razorpay
- a password of PostgreSQL or Redis, or a key of a mail server, with fewer than 16 characters
- a connection to PostgreSQL or Redis that leaves the machine without a checked certificate

**PostgreSQL and Redis on the same machine are reached without encryption.** The platform runs on one server, and they are in a private network of Docker that nobody else is in. A host name without a dot, such as `postgres`, or a private address counts as near. **So never put a private address of another machine there:** the program cannot see the difference, and passwords and data would cross the cable in plain text. Everything else needs:

| | Address | Which authority counts |
|---|---|---|
| PostgreSQL | `postgres://...?sslmode=verify-full` | Public ones, or the file in `&sslrootcert=/ca.crt` |
| Redis | `rediss://...` | Those of the system, or the file in `SSL_CERT_FILE` |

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

## Zone for the permanent names

A domain that serves nothing else, such as `mailzone.example`, for what is described in [09](09-provisioning-workflow.md#permanent-names-phase-8).

| Setting | Process | Notes |
|---|---|---|
| `RM__MAIL_NAMES__ZONE` | API and provisioning worker | Lower case. Absent: customers publish the name of their server |
| `RM__MAIL_NAMES__CLOUDFLARE_TOKEN` | Provisioning worker only | `Zone: Read` and `DNS: Edit` for this zone only. The API does not start with it. Absent: a person makes the entries |

- **Before you set it,** enter the public addresses of all mail servers. `GET /mail-names` names those without.
- **One platform per zone.** Two would overwrite each other's list for SPF.
- **Check how many records your plan at Cloudflare allows.** Each domain needs one or two.
- **Certificate:** mail programs connect to `<code>.<zone>`, so **every** mail server needs a certificate for `*.<zone>` before customers use the names. `scripts/add-node.sh --check` asks all servers as a mail program would, and says which names are not covered. See [below](#a-further-mail-server).
- **By hand with one server,** a wildcard `*.<zone>` with its addresses covers all domains.
- **Changing or removing the zone** asks all customers to change their records again. Entries of the former zone stay at Cloudflare; remove them when nobody uses them any more.

## Webmail

`scripts/build-images.sh webmail` builds Bulwark from the archive of its official release, pinned by SHA-256. We do not use the official image, because our build environment cannot reach the host that serves its layers. The archive holds the same build. `LICENSE` and `NOTICE` are in the image.

```mermaid
flowchart LR
  B[Browser] --> T[Traefik]
  T -->|/jmap, /.well-known/jmap| G[Gateway]
  T -->|everything else| W[Bulwark]
  W --> G
  G -->|by domain| S1[Stalwart node01]
  G --> S2[Stalwart node02]
  P[(PostgreSQL)] --> U[usage-worker]
  U -->|hosts, brands, logos| W
  U -->|hosts, rules| T
  U -->|domains| G
```

- **The usage worker writes both configurations** every 20 seconds if a brand changed, into two volumes that the webmail and Traefik mount read-only. A new, changed or switched-off brand shows within a minute.
- **Traefik does not get the Docker socket,** which would be the keys to the machine. It reads the rules from a file.
- **Only known hosts answer.** Bulwark shows the list of all brands to a host it does not know. New hosts therefore get to Bulwark first and to Traefik last, and those that end the other way round.
- **Former addresses of a brand** redirect to the current one.
- **One address for the customers of all mail servers.** The gateway (HAProxy, `infrastructure/webmail/gateway`) reads the address of the person from the password sign-in, the token or the sign-in form, and picks the server by the domain. The second step of a two-step sign-in names nobody; there the gateway remembers the challenge (PKCE) of the first step for 15 minutes. If the server of a person is down, the person gets an error and never another server.
- **The list of domains** comes from the usage worker as a file, every 3 seconds if it changed. A small Lua script in HAProxy looks for a new file every 2 seconds. So nobody needs access to HAProxy's control socket, it never restarts, and no upload or event stream breaks. A domain that moved is served by its new server within about 5 seconds.
- **An unknown domain** goes to the first server and gets the same answer as a wrong password.
- **The gateway refuses our own API keys,** whatever address the visitor claims, and logs only method, first part of the path, status, server and time.
- **Two-step sign-in** needs an OAuth client at the mail server. Every server has the same one, `resellermail-webmail`. Its only redirect address is a fixed one of Bulwark that no browser ever opens, so new addresses of brands change nothing and no process needs the right to change clients. Bulwark asks to register a client; the gateway answers with this one. Bulwark shows the address of the gateway in `/api/config`; it is a name inside our network that nobody reaches from outside.
- **Of the mail server only JMAP is reachable,** not its administration, sign-in pages or `/api`.
- **Traefik overwrites `X-Forwarded-For`,** sets the usual security headers, and HSTS with HTTPS. The portals set their own headers, see [14-portals.md](14-portals.md). Bulwark brings its own content security policy.
- **Bulwark** runs read-only, without root and capabilities, without its administration, telemetry and update check. `WEBMAIL_SESSION_SECRET` encrypts "stay signed in"; a new one signs those people out.
- **AGPL:** everybody who uses it must be able to get its source. "About" in the webmail links to the exact version (`SOURCE_CODE_URL`). If we ever change the code, the link must lead to our version. **Needs legal review before launch.**

| Setting of the usage worker | Development |
|---|---|
| `RM__WEBMAIL__SERVER_URL` | Bulwark as Traefik reaches it: `http://webmail:3000` |
| `RM__WEBMAIL__MAIL_URL` | The gateway as both reach it: `http://webmail-gateway:8080` |
| `RM__WEBMAIL__CONFIG_DIR` | Volume for Bulwark |
| `RM__WEBMAIL__PROXY_DIR` | Volume for Traefik |
| `RM__WEBMAIL__DOMAINS_DIR` | Volume for the gateway |

It also needs the addresses of the portals above.

### Updating the webmail

Bulwark handles mail from strangers in the browser, so install security releases **within days**. Its own update check is off: watch the releases of `bulwarkmail/webmail` on GitHub.

1. Read the notes of all releases since ours, for new settings and new paths that the browser needs.
2. In `infrastructure/webmail/Dockerfile` change version, `BULWARK_SHA256` (from `SHA256SUMS` of the release), the sums of `LICENSE` and `NOTICE` if they changed, and the Node image if theirs did. Change the version in `scripts/build-images.sh`, and tag and `SOURCE_CODE_URL` in the Compose file.
3. `scripts/build-images.sh webmail`, `scripts/dev-up.sh`, `node scripts/test-webmail.mjs`, and look at a brand.
4. Staging, then production. The old image stays for the way back. Settings of users are in the volume `webmail-data`; back it up first.

## A further mail server

`scripts/add-node.sh <name>` sets it up and tells the servers that exist about it. It can be repeated at any time and changes no mail. `dev-up.sh` uses the same script.

1. **Name:** letters and digits, such as `node02`. It never changes: it is part of the settings, the name in the platform, and the name of the route on the other servers.
2. **Start** the server with a PostgreSQL server of its own, and the database `stalwart_mail_<name>` in it. The script creates database and role with `MAIL_PSQL`, or says which SQL to run. Set `STALWART_RECOVERY_ADMIN=recovery:<password>` on **all** mail servers meanwhile, and publish no HTTP port.
3. **Certificate:** the own name of the server and `*.<zone>`, where the zone is `RM__MAIL_NAMES__ZONE`. The script refuses a certificate that does not cover both, and at the end shows what the servers really present. Get it with the DNS challenge, with a private key of its own on each server, so that a stolen key can be replaced on one server only. Put `<name>.crt` and `<name>.key` into the folder `MAIL_CERTIFICATES`; the script installs them. Run it again after each renewal.
4. **Describe all servers** in `.mail-nodes`, one line each (see the top of the script), and run it with `STALWART_RECOVERY_PASSWORD`, `MAIL_TRUSTED`, `MAIL_MOVE_FROM` and `MAIL_CERTIFICATES`.
5. **Start all mail servers without** `STALWART_RECOVERY_ADMIN`. The new keys are in `.env`: `STALWART_<NAME>_API_KEY` for the provisioning worker, `..._QUEUE_KEY` for the API, `..._MONITOR_KEY` for the monitoring worker, each as `RM__MAIL_NODES__<NAME>__API_KEY`, next to `BASE_URL` and `HOSTNAME`.
6. **Gateway of the webmail:** add the server to `haproxy.cfg` (two places, marked there) and to its environment.
7. Port 25 has to be open between all mail servers. Enter the address of the new one in the platform, which lists it for SPF. The reverse DNS name of the address must be the own name of the server.

**`.env.move`** holds two keys for each server that open every mailbox, for the move worker only: `RM__MOVE_NODES__<NAME>__BASE_URL`, `..._API_KEY` and `..._PROVISIONING_KEY`. They work from the networks in `MAIL_MOVE_FROM` only. Give the file to no other process and start the move worker only for a move.

`MAIL_POSTMASTER_TO` in `.env` is the person who reads `postmaster@` and `abuse@` of the [own domain](08-stalwart-integration.md#our-own-domain), at an address elsewhere.

What the script changes on the servers that exist: [08](08-stalwart-integration.md#several-mail-servers).

## Is the server ready

`scripts/doctor.sh` looks at everything that a new or changed server can have wrong, and changes nothing. Each line is `ok`, `WRONG` with the repair, or `LOOK` where a person has to look. The exit code is 1 if something is `WRONG`.

```bash
scripts/own-dns.sh                 # DNS records of our own domain and servers
sudo scripts/doctor.sh             # on the server
sudo scripts/doctor.sh mail alarms # only some groups
./doctor.sh --outside mail.example.com example.com  # on any other machine
```

- **Run it from both sides.** Only another machine sees which ports are really open, and whether mail gets in. Copy the one file there; it needs `openssl`, and `python3` or `dig`.
- **On the server:** names, DNS of the own domain, mail servers, certificates, blocklists, disk, memory, clock, rights of secret files, containers, backups with their test restore, alarms and firewall.
- **Blocklists** do not answer big public resolvers. `DOCTOR_DNS=<address>` names your own.
- **From outside, records are compared only roughly:** the script does not know the signing keys there.
- `scripts/test-doctor.sh` tests each check, once right and once broken, without starting the system.

## Production (Phase 10)

Separate Compose projects as in blueprint section 21: `control-plane`, `database`, one per mail node, `monitoring`, `backup`.

- Images are pinned by digest and built in CI. Stalwart is built with upstream's link settings (`STALWART_LTO=true STALWART_CODEGEN_UNITS=1`).
- Traefik sends `/api/v1` straight to the API and must overwrite `X-Forwarded-For`. The portal drops that header unless `BEHIND_PROXY=true`, which is only safe if the portal cannot be reached directly. Without it, everyone who comes through the portal shares the limits of one address. `RM__HTTP__TRUSTED_PROXIES` names Traefik's network only.
- **Brands:** a wildcard DNS record and a wildcard certificate for the domain of the brands cover portals and webmail. Traefik routes `admin`, `reseller`, `my` and `webmail` by name first, then `<name>-mail`, and any other single label to the customer portal. No host below this domain may serve content of others or set cookies with `Domain`.
- **What the customer portal does:** it asks `GET /api/v1/brand?host=` with the host Traefik received, never one from the client's `X-Forwarded-Host`; caches by that host; redirects to `portal_url` if it differs; and passes `Origin` on unchanged. For logos it passes on `Content-Type`, `X-Content-Type-Options`, `Content-Disposition`, `Content-Security-Policy` and `Cache-Control`.
- **Rules of Traefik:** `admin`, `reseller`, `my` and the brands go in a file that is part of the deployment; the webmail's file comes from the usage worker, in the same directory. The names `<name>-mail` are listed one by one there, and Traefik prefers the longer rule: give the wildcard rule for brands a low `priority`. Hosts without a rule get `404`.
- **Certificates:** `*.example.com` covers `acme.example.com` and `acme-mail.example.com`, because `-mail` is no further level. It needs the DNS challenge, so Traefik holds a DNS token for this zone only. Give it as the default certificate of the entry point; the worker's rules only switch TLS on, on the entry point `websecure`.
- **Traefik as the only way in:** if a load balancer stands before it, Traefik sees that one's address, and bans would hit everybody. Then pass connections on with the PROXY protocol and trust it only from there.
- Traefik serves HTTP only. Ports 25, 465, 587, 993, 995 and 4190 go straight to the mail node, so that Stalwart sees the real client address. Its spam and blocking logic depends on that.
- Each mail server has a name of letters and digits, which is part of its settings: `RM__MAIL_NODES__NODE01__BASE_URL`, `..._API_KEY`. The name never changes.
- `RM__MAIL_NODES__NODE01__HOSTNAME` is the public name of the mail server, for the API as well: without permanent names, customers copy it into their mail programs. It must be the name in the server's certificate.
- Node management listens on a private network or VPN, with TLS from a private CA (`RM__MAIL_NODES__NODE01__CA_CERTIFICATE_PATH`).
- Outgoing connections are limited to the hosts named above, and to the mail nodes.
- Secrets are files, one set for each process, see [above](#secrets-as-files).
- PostgreSQL: one server for the platform and one for each mail server, each with a backup of its own. If that of the platform fails, mail goes on. See [Upgrade from 0.8](#upgrade-from-08).
- **Metrics:** every process of ours offers them on `RM__HTTP__METRICS_BIND`, a port of its own without a sign-in. Only the monitoring may reach it. Absent: no metrics.
- Every service has resource limits, which are measured before they are set.

## Replacing secrets

**Tried** means that `scripts/test-keys.py` does exactly this on a platform of its own, with somebody signed in and an email that waits. What is **not tried** is known from the code or from the maker only. Names are those in `.env` of the development environment. After a change there, `scripts/dev-up.sh` starts the processes that it concerns again; for some seconds the portals show an error.

| Secret | Who holds it | How to replace it | What users notice | Tried |
|---|---|---|---|---|
| `AUTH_SIGNING_KEY` | API | [Below](#the-key-that-signs-sessions) | Nothing | Yes |
| `AUTH_ENCRYPTION_KEYS` | API | [Below](#encryption-keys) | Nothing | Yes |
| `EMAILS_ENCRYPTION_KEYS` | API; notification, billing, monitoring and move worker | [Below](#encryption-keys) | Nothing | Yes |
| `PLATFORM_APP_PASSWORD` | API and all workers | `ALTER ROLE platform_app PASSWORD '...'` as `postgres`, then the new one into the settings and start them again. Connections that are open stay | Nothing | Yes |
| `PLATFORM_OWNER_PASSWORD` | The one-time process `migrate` | The same with `platform_owner` | Nothing | Yes |
| `REDIS_PASSWORD` | API, Redis | `redis-cli CONFIG SET requirepass ...`, then the new one into the settings and start both again | Nothing. If Redis starts without its data: limits begin anew | Yes, without starting Redis again |
| `POSTGRES_PASSWORD`, `MAIL_POSTGRES_PASSWORD`, `..2_PASSWORD` | Only the PostgreSQL itself, for administrators | `ALTER ROLE postgres PASSWORD '...'` | Nothing | No |
| `STALWART_DB_PASSWORD`, `STALWART_NODE02_DB_PASSWORD` | One mail server | `ALTER ROLE stalwart_node01 PASSWORD '...'` in its PostgreSQL, then start the mail server with the new one | Mail programs connect again | No |
| `STALWART_..._API_KEY`, `_QUEUE_KEY`, `_MONITOR_KEY`, `_REPORTS_KEY` and the keys in `.env.move` | One process each: provisioning worker, API, monitoring worker (two), move worker | All together: `scripts/add-node.sh <name>` issues new ones, the old ones stop at once. In development, remove the line `STALWART_SETUP` and run `scripts/dev-up.sh` | Portals and mail servers are away for a minute or two. Work that waits goes on | Not in Phase 10 |
| `STALWART_EVENT_SECRET`, `STALWART_METRICS_PASSWORD` | Mail server and monitoring worker; mail server and Prometheus | Remove the line, then as above | As above | No |
| `RAZORPAY_KEY_ID`, `_SECRET` | Billing worker | New key in the dashboard of Razorpay, into the settings, then switch the old one off there | Nothing | No |
| `RAZORPAY_WEBHOOK_SECRET` | API | The old one becomes `RAZORPAY_PREVIOUS_WEBHOOK_SECRET`. Change it at Razorpay, remove the old one after a day | Nothing | In the integration tests |
| `MAIL_NAMES_CLOUDFLARE_TOKEN` | Provisioning worker | New token at Cloudflare for this zone only, into the settings, then delete the old one there | Nothing | No |
| `RM__SMTP__PASSWORD` | Notification worker | New one at the provider, into the settings. Emails wait meanwhile | Emails of the platform come later | No |
| `WEBMAIL_SESSION_SECRET` | Webmail | Another random one | Everybody with "stay signed in" signs in again | No |
| `ALERTS_SECRET`; `METRICS_DB_PASSWORD` and those of the mail servers; `GRAFANA_PASSWORD` | Alertmanager and monitoring worker; the exporters; Grafana | A new one into `.env`, then `scripts/dev-up.sh`. Grafana keeps its first one: change it there | Nothing | No |
| `BACKUP_REPORT_PASSWORD_...` | One backup container each | A new one into `.env`, then `scripts/backup-reporters.sh` and `scripts/dev-up.sh` | Nothing | No |
| `BACKUP_S3_KEY_SECRET` | The backup containers | New key at the storage, into the settings, then delete the old one there | Nothing | No |
| `BACKUP_CIPHER_...` | One backup container each | **Never.** Older backups open only with the old one. After a leak: a new path in the storage (`BACKUP_S3_PATH`) with a new passphrase, and a whole backup at once. Delete the old path when the new one is old enough | Nothing. Meanwhile no restore to an earlier moment without the old passphrase | No |
| Private half of `BACKUP_AGE_RECIPIENT` | Two people, on no server | `age-keygen` on another computer, the new public half into the settings. Keep the old one for 16 days | Nothing | No |

`backup-files` reads the whole folder with `.env` to back it up, encrypted for the last key in the table. It has no way to the database or to users.

### Encryption keys

For `AUTH_ENCRYPTION_KEYS` and `EMAILS_ENCRYPTION_KEYS`, one after the other:

1. Make a key: `openssl rand -base64 32`. Give it a name that was never used, such as `emails2`.
2. Put it **in front**: `EMAILS_ENCRYPTION_KEYS=emails2:<new>,emails1:<old>`. Run `scripts/dev-up.sh`.
3. `docker compose exec api resellermail-api renew-encryption`. If it says that nothing uses an older key, go on. If it ends with an error, **remove no key:** one is missing.
4. Remove the old key from the setting, and run `scripts/dev-up.sh` again.
5. Keep an old key of **two-step sign-in** for 35 days with the key of the backup, on no server. If the platform goes back to a moment before the change, put it behind the new one again; the API does the rest. Without it, everybody has to set up two-step sign-in again.

An email that a process cannot read, because it does not have the key yet, waits and loses no attempt. If several APIs run side by side, put the new key of two-step sign-in **behind** the old one first, start all of them, and begin with step 2 then. Otherwise some sign-ins fail while the first one has the new key and the second one does not.

**After a leak** this ends what the key opens in the database from now on. Whoever has the old key **and** an old copy of the database still has the secrets of two-step sign-in. Then these people have to set it up again as well.

### The key that signs sessions

1. The public half of the present key: `sed -n 's/^AUTH_SIGNING_KEY=//p' .env | openssl base64 -d -A | openssl pkey -inform DER -pubout -outform DER | tail -c 32 | openssl base64 -A`. Put it into `AUTH_PREVIOUS_PUBLIC_KEYS`.
2. The new key: `openssl genpkey -algorithm ed25519 -outform DER | openssl base64 -A`. Put it into `AUTH_SIGNING_KEY` and run `scripts/dev-up.sh`.
3. After ten minutes, empty `AUTH_PREVIOUS_PUBLIC_KEYS`.

**After a leak leave out step 1.** All access tokens end at once, also those that somebody made with the key. The portals get new ones by themselves, so nobody has to sign in again.

## Upgrade from 0.8

Until 0.8 the databases of the mail servers were in the PostgreSQL of the platform. Now each mail server has one of its own.

**In development:** take the new version, then run `scripts/dev-up.sh --build`, if you like together with `--monitoring --backup`. What you wrote into `.env` stays. If it is cut off, run the same command again: it goes on, or begins again with the database that was not finished. Nobody can use the mail servers meanwhile, but no mail is lost.

**In production,** for one mail server after the other:

1. Start its new PostgreSQL. `infrastructure/postgres/mail-node.sql` makes role and database.
2. Stop the mail server. From here on nobody can read mail, and other servers try again later.
3. Copy the database with `pg_dump -Fc` and `pg_restore --exit-on-error`, and compare the number of rows, as `scripts/split-mail-databases.sh` does. Leave room for a second copy.
4. Rename the old one, so that nobody writes to it by mistake. Start the mail server with the new one. Mail programs notice nothing.

**Then remove the old copy.** It stays as `stalwart_mail_<name>_before_0_9` in the PostgreSQL of the platform, with everybody's mail. The backup of the platform contains it, and is kept for 35 days. With it, the [promise](15-monitoring-and-recovery.md#backup) about deleted mail does not hold. When all people have found their mail:

```bash
docker compose exec postgres \
  psql -U postgres -c 'DROP DATABASE stalwart_mail_node01_before_0_9'
```

In production, do this before you switch on the backup of the platform.

## Monitoring and backup

What they do, and how to bring something back, is in [15](15-monitoring-and-recovery.md).

- `scripts/dev-up.sh --monitoring` and `--backup` switch them on in development. Both are remembered in `.env`.
- **Monitoring** belongs on another machine than what it watches. It must reach the metrics ports of all processes, and nobody else may.
- **`MAIL_EVENTS_URL`** is where the mail servers send their events: the monitoring worker, on the private network. Without it nobody notices a stolen mailbox.
- **`MONITOR_HOSTS`** names machines whose processor, memory and disk are watched (`mail1=10.0.0.5:9100`).
- **The backup containers** are the only ones with the credentials of the storage. The storage must be with another company or at another place, with versioning on. Its key must not be able to delete versions or change the rules of the storage (`infrastructure/backup/storage-policy.json`).
