# 10. Docker deployment

## Development

`scripts/dev-up.sh` creates secrets, builds missing images, bootstraps the mail node and starts everything. `scripts/dev-up.sh --nodes 2` adds a second mail server, also to an environment that has mail already. It is remembered in `.env` (`COMPOSE_PROFILES=node02`).

| Network | Members | Internet |
|---|---|---|
| `data` | PostgreSQL, API, workers, Mailpit | no |
| `cache` | Redis and the API, which alone uses it | no |
| `mail-data` | PostgreSQL, Stalwart | no |
| `mail-admin` | API, monitoring, provisioning and move workers, Stalwart; fixed addresses | no |
| `mail-edge` | Stalwart, Mailpit, DNS of the second server | yes; ports bind to `127.0.0.1` |
| `webmail` | Webmail, proxy, gateway | no |
| `mail-visitors` | Gateway, Stalwart; fixed addresses | no |
| `web` | Proxy | yes; port 8090 on `127.0.0.1` |
| `edge` | Portals, API, in production the proxy. The API believes them about the address of a visitor, so nobody else is here | only in development, for the ports on `127.0.0.1` |
| `to-proxy` | Only in production: proxy, monitoring worker, which looks at the certificates of the portals | no |
| `way-out` | API, provisioning, billing and monitoring workers, in production the notification worker | yes, no ports |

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

**Automatic replies.** The provisioning worker sets them with a key of its own for each mail server, `RM__ABSENCE_NODES__<NAME>__API_KEY`. There is nothing to set up: `dev-up.sh` and `deploy.sh`, also as part of an upgrade, put them into `.env.absence`. **Never switch Exchange on by hand in the settings of a mail server:** with it, this key would open every mailbox. For phones there is `ACTIVE_SYNC`, see [Phones with ActiveSync](#phones-with-activesync). `scripts/doctor.sh` and the alarm `ExchangeIsOn` look after it.

**Import worker.** It brings old mail along from other providers and always runs. It is the only process that connects to servers that customers name, so it is alone in the network `import-out`. There is nothing to set up: `dev-up.sh` and `deploy.sh`, also as part of an upgrade, make `IMPORTS_ENCRYPTION_KEYS` and the keys in `.env.import`.

| Setting in `.env` | Meaning |
|---|---|
| `IMPORTS_ENCRYPTION_KEYS` | Seals the passwords of old mailboxes. Only the API and the import worker have it |
| `MICROSOFT_CLIENT_ID`, `MICROSOFT_CLIENT_SECRET` | Optional: the app of the platform at Microsoft, for mailboxes at Microsoft 365. See [below](#the-app-at-microsoft). The API has the number only. **The secret ends**, after two years at most: put the day into your calendar. If it has ended, the alarm `ImportStandsStill` says so |
| `DEV_IMPORT_NETWORKS` | Development only: networks that are not public and may be contacted. Production refuses to start with it |

**To stop all imports,** for example because a provider has blocked our address: admin portal, Mail → Bring old mail → "Stop all imports". It asks for a reason. Running imports wait, and "Let imports go on" lets them continue where they were. `docker compose stop import-worker` loses nothing either, but it is the wrong way: after two minutes it raises the alarm `ProcessDown`, and the portals do not say why nothing is copied.

#### The app at Microsoft

Microsoft 365 accepts no passwords for IMAP any more. Each customer who comes from there allows one app of yours to read mailboxes. You register it once, at no cost:

1. In the [Microsoft Entra admin centre](https://entra.microsoft.com) open **App registrations** and choose **New registration**. Accounts: **in any organizational directory**. Redirect URI: type **Web**, address `https://<CUSTOMER_HOST>/api/v1/microsoft/consented`, with what `CUSTOMER_HOST` is in `.env`, such as `my.example.com`. Never the address of a brand. In development it is what `RM__PORTALS__CUSTOMER_URL` says.
2. **API permissions**, **Add a permission**, **APIs my organization uses**, **Office 365 Exchange Online**, **Application permissions**: `IMAP.AccessAsApp`. Remove all others.
3. **Certificates & secrets**: a new client secret. Copy its **value**, which is shown once, into `MICROSOFT_CLIENT_SECRET`, and the **Application (client) ID** from the overview into `MICROSOFT_CLIENT_ID`. Then `scripts/deploy.sh apply`.
4. **See that it works.** Admin portal, Mail → Bring old mail → "New import": Microsoft 365 can be chosen now. Before, it is grey. That only shows that the number is there. Whether address and secret are right shows a first import: choose a domain of your own, press "Connect Microsoft 365", accept at Microsoft, and the page says "Microsoft 365 is connected". Then check one mailbox. If the address is wrong, Microsoft itself says so before it asks anything; if the secret is wrong, the mailbox says "The connection of the platform to Microsoft does not work".

**A new secret,** once a year or when the old one has ended: make it at Microsoft, put its value into `MICROSOFT_CLIENT_SECRET`, `scripts/deploy.sh apply`, and delete the old one at Microsoft. Imports that waited go on by themselves.

A customer then does two things, and the portal shows both: an administrator of the company accepts the app, and runs a few lines of PowerShell that open the chosen mailboxes to it. Without the second step Microsoft gives us nothing. An import reads only addresses in domains that the customer has proven here, so nobody reaches the mail of another company by naming its number.

Personal mailboxes at outlook.com and hotmail.com cannot be reached in this way.

If `10.213.1.0` to `10.213.8.0` are in use on your machine, set `DOCKER_SUBNET` in `.env` before the first start.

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

The provisioning worker asks `cloudflare-dns.com` and `dns.google` over HTTPS, the API `api.cloudflare.com`, the billing worker `api.razorpay.com`. The import worker connects to old mail servers on the ports 143, 993, 110 and 995, and to `login.microsoftonline.com`. Without a way out, domains stay `pending` with `provider_failure`. `RM__DNS__RESOLVERS` names two other resolvers with the same JSON format, `RM__DNS__RESERVED_NAMES` further names that no customer may add.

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

A process that gets a secret of another one does not start, and says which. So a mistake in a Compose file is noticed at once. Redis is for the API alone; the workers do not need it. The API works without it too, see [06](06-authentication.md): its state is shown, but nothing waits for it to start.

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

The databases and the mail server get 4 GB of memory each, `docker compose config` shows the others. Together they may be more than the machine has. **A program that reaches its limit is ended and starts again,** so watch the memory in the charts and raise a limit in time.

### Settings for the size of the machine

Without these lines in `.env`, everything is set for 4 cores and 16 GB. How much a machine carries is in [18](18-load.md).

| In `.env` | 16 GB | 32 GB | What it is |
|---|---|---|---|
| `LIMIT_POSTGRES_MEMORY` | `4g` | `8g` | Most memory of each database server. There is one for the platform and one for each mail server |
| `POSTGRES_BUFFERS` | `1GB` | `2GB` | What PostgreSQL keeps in memory itself: a quarter of the limit |
| `POSTGRES_CACHE` | `3GB` | `6GB` | What it may expect to find in memory: three quarters of the limit. It takes nothing, it only helps to choose the fastest way |
| `LIMIT_STALWART_MEMORY` | `4g` | `8g` | Most memory of the mail server |

- **Change the first three together.** With a limit below 2 GB and the usual buffers, PostgreSQL is ended when many work at the same time.
- `scripts/deploy.sh apply` puts them into effect. The databases start again, which takes some seconds.
- The other settings are in `infrastructure/compose/base.yml` with their reasons: 16 MB for each step that sorts, solid state disks, cleaning up large tables earlier, 150 connections. The platform uses 94 at most: 10 for the API, 12 for each of seven workers.
- **Slow queries** are in the log of the program that asked, from one second on: `slow statement`, with the text of the query and without the values in it. PostgreSQL's own log says which rule a refused row broke, but not the values of the row.

### Stopping

Docker asks a process to end, and kills it when its time (`stop_grace_period`) is over.

| Service | Time | What it does with it |
|---|---|---|
| API, workers | 30 s | Open requests get 20 s, then they are cut off and undone. A job is dropped where it is, and the next start does it again |
| PostgreSQL | 60 s | Hands over the last piece of its log |
| Traefik | 20 s | Open requests get 10 s |
| Others | 10 s | The webmail is ended after it while people use it. It holds no work of its own |

`scripts/test-failover.sh shutdown` measures every one of them, with people who stay connected.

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

### Another portal that sells

For an operator whose customers order and pay in another portal. This platform then only hosts mail; the other portal says with an [API key](05-api-specification.md#plans-from-another-portal) who has which plan.

| Setting in `.env` | Meaning |
|---|---|
| `BILLING_ELSEWHERE` | `on` or `off`, `off` if absent |
| `SELLING_PORTAL_URL` | Optional: where customers buy, such as `https://shop.example.com`. Our portals show it as a link, but never to customers of a reseller |

`scripts/deploy.sh apply` puts it into effect. With `on`:

- Orders, prices, payment requests, top-ups and changes of wallets are refused for everybody with `BILLING_ELSEWHERE`. Old invoices, statements and payments stay readable. What is left in a wallet can still be paid back.
- The billing worker renews, warns and blocks nobody. It goes on with what was sold before: payments that arrive late, refunds, invoices, and the comparison of the books.
- **The switch itself blocks nobody.** Subscriptions of before go on without an end, until the other portal gives the customer a plan. That ends the subscription without a block.
- API keys with the permission `plans:assign` can give plans. They need the addresses of the servers that use them. Such a key can also close customers and resellers.

Turning it on is meant to be for good. If you turn it `off` again, plans that were given still hold, but nobody can change or end them, and those customers cannot order here. `scripts/doctor.sh selling` warns about it. Subscriptions whose period ended in the meantime are then due at once: who does not pay is warned that day and blocked from the next day on, see [13](13-billing.md#when-another-portal-sells).

### How long the mail log is kept

| Setting in `.env` | Meaning |
|---|---|
| `MAIL_LOG_DAYS` | 7 to 180 days, 30 if absent. For "Find an email" and the sign-ins in the portals |

`scripts/deploy.sh apply` puts it into effect. A shorter time deletes the rest within an hour, a longer one begins with what is there. It needs disk space, see [18](18-load.md#mail-log). How long you may or must keep it is a question for your lawyer, see [11](11-security-assessment.md#the-mail-log).

### Updating the list of countries

The image `platform` contains a list that says in which country a network address is: [DB-IP Country Lite](https://db-ip.com), CC BY 4.0, by way of [sapics/ip-location-db](https://github.com/sapics/ip-location-db). Whoever builds the image needs `raw.githubusercontent.com`. While it runs, nobody outside is asked.

1. Take the newest commit of that repository in which `dbip-country/dbip-country-ipv4.csv` and `-ipv6.csv` changed, and download both.
2. Write the commit, the date and `sha256sum` of both into the `ARG`s `COUNTRIES_*` in `infrastructure/docker/rust.Dockerfile`. Another file ends the build.
3. Look at the difference in size: a list that is half as long is damaged. Then build, and read "countries of addresses" in the log of the API.

Once with every release is enough. An old list is only wrong for networks that were sold since. The other repository may one day delete its old commits, and then an old release cannot be built again: keep the image of each release, which has the list inside.

**Without the list** (`scripts/doctor.sh` says so) nobody is warned about new countries, and no country is shown. Everything else goes on. `RM__COUNTRIES__DIRECTORY` names another folder with `ipv4.csv`, `ipv6.csv` and `about`, for the API, the monitoring worker and nobody else.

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
  T -->|/jmap, /dav, /.well-known| G[Gateway]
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
- **Our add-on** shows a notice about [false names](08-stalwart-integration.md#webmail). `infrastructure/webmail/addons` is mounted read-only, `policy.json` of the usage worker switches it on for everybody, and `WEBMAIL_ADDON_KEY` signs it. Traefik opens only its three addresses. Without the key there is no notice and the webmail works. Its source is on the page "Licences" of the portals; after a change run `node scripts/licences.mjs --write`.
- **One address for the customers of all mail servers.** The gateway (HAProxy, `infrastructure/webmail/gateway`) reads the address of the person from the password sign-in, the token or the sign-in form, and picks the server by the domain. The second step of a two-step sign-in names nobody; there the gateway remembers the challenge (PKCE) of the first step for 15 minutes. If the server of a person is down, the person gets an error and never another server.
- **The lists of domains, of names and of phones** (each further address of a mailbox with its first one, and who may use ActiveSync) come from the usage worker as files, every 3 seconds if they changed. A small Lua script in HAProxy looks for new files every 2 seconds. So nobody needs access to HAProxy's control socket, it never restarts, and no upload or event stream breaks. A domain that moved is served by its new server within about 5 seconds.
- **An unknown domain** goes to the first server and gets the same answer as a wrong password.
- **The gateway refuses our own API keys,** whatever address the visitor claims, and logs only method, first part of the path, status, server and time.
- **Two-step sign-in** needs an OAuth client at the mail server. Every server has the same one, `resellermail-webmail`. Its only redirect address is a fixed one of Bulwark that no browser ever opens, so new addresses of brands change nothing and no process needs the right to change clients. Bulwark asks to register a client; the gateway answers with this one. Bulwark shows the address of the gateway in `/api/config`; it is a name inside our network that nobody reaches from outside.
- **Passwords, two-step sign-in and app passwords** are not in the webmail (`STALWART_FEATURES=false`), because the people have no right to change them at the mail server. Below the sign-in, also while it asks for a code, "Help" leads there too (`helpUrl`): people without an app or their phone need it. Bulwark has no setting for a text of ours in that step or for other words on this link. The link "Security of my mailbox" in the settings leads to `/mailbox-security`, and Traefik sends that on to the portal of the same brand. With that page masked addresses, API keys and the link for the mobile app are gone too.
- **Of the mail server only JMAP, calendars and contacts are reachable,** not its administration, sign-in pages or `/api`.
- **Calendar and contacts** (CalDAV and CardDAV) use every host name of the webmail, below `/dav`; `/.well-known/caldav` and `/.well-known/carddav` lead there. Everybody finds the own ones and what others share. The mail server answers differently for an address that exists and one that does not, so the gateway steps in (`dav` in `domains.lua`): `/dav/pal/<address>` works only for the own address, and a calendar of somebody else that is not shared is always 404. Asking for the free times of others and changing who may read a calendar are refused here; the webmail does the second. Each mailbox has the switch `allowed.dav`.
- **Traefik overwrites `X-Forwarded-For`,** sets the usual security headers, and HSTS with HTTPS. The portals set their own headers, see [14-portals.md](14-portals.md). Bulwark brings its own content security policy.
- **Bulwark** runs read-only, without root and capabilities, without its administration, telemetry and update check. `WEBMAIL_SESSION_SECRET` encrypts "stay signed in"; a new one signs those people out.
- **A brand without a logo** shows only its name at the sign-in, and an envelope in its colour in the tab of the browser. The usage worker writes both small pictures, or Bulwark would show its own. The blue of Bulwark's notes is not ours either: a brand sets only `primary`, `accent` and the text on them.
- **AGPL:** everybody who uses it must be able to get its source. "About" in the webmail links to the exact version (`SOURCE_CODE_URL`). If we ever change the code, the link must lead to our version. **Needs legal review before launch.**

| Setting of the usage worker | Development |
|---|---|
| `RM__WEBMAIL__SERVER_URL` | Bulwark as Traefik reaches it: `http://webmail:3000` |
| `RM__WEBMAIL__MAIL_URL` | The gateway as both reach it: `http://webmail-gateway:8080` |
| `RM__WEBMAIL__CONFIG_DIR` | Volume for Bulwark |
| `RM__WEBMAIL__PROXY_DIR` | Volume for Traefik |
| `RM__WEBMAIL__DOMAINS_DIR` | Volume for the gateway |

It also needs the addresses of the portals above.

### Phones with ActiveSync

Off by default. The protocol belongs to Microsoft: **ask a lawyer before you switch it on.** Mail, calendar and contacts work on phones without it, and the page of the owner makes a profile for iPhones.

1. Write `ACTIVE_SYNC=on` into `.env`, then `scripts/deploy.sh apply`. It [gives the mail server its settings again](#settings-of-the-mail-server-in-env). A second mail server needs `scripts/add-node.sh` once more, as after an upgrade. In development: `scripts/dev-up.sh`.
2. `scripts/doctor.sh` has to say that the addresses of Exchange are closed.
3. Each company switches it on for itself, under the rules for signing in. Each mailbox has a switch of its own, which is on.

Phones use the server `phones.<BRAND_ZONE>`, which the certificate and the DNS entry of the brands cover. Traefik passes on only `/Microsoft-Server-ActiveSync` there, to port 8082 of the gateway. The gateway lets in whom the list `phones` names, which comes from the usage worker like the other lists. Everybody else gets the answer to a wrong password, or 403 if the password was right.

`ACTIVE_SYNC=off` and `apply` closes it again: the gateway within seconds, the mail server with its new settings. The switches of the companies stay as they are.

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
4. **Describe all servers** in `.mail-nodes`, one line each (see the top of the script), and run it with `STALWART_RECOVERY_PASSWORD`, `MAIL_TRUSTED`, `MAIL_MOVE_FROM`, `MAIL_GATEWAY` and `MAIL_CERTIFICATES`.
5. **Start all mail servers without** `STALWART_RECOVERY_ADMIN`. The new keys are in `.env`: `STALWART_<NAME>_API_KEY` for the provisioning worker, `..._QUEUE_KEY` for the API, `..._MONITOR_KEY` for the monitoring worker, each as `RM__MAIL_NODES__<NAME>__API_KEY`, next to `BASE_URL` and `HOSTNAME`.
6. **Gateway of the webmail:** add the server to `haproxy.cfg` (two places, marked there) and to its environment. The gateway reaches it at port **8081**, on the private network only, and the server must know from which address: `MAIL_GATEWAY` for `add-node.sh`. The port opens after a restart of the mail server.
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
./doctor.sh --outside mail1.example.com post.example.com  # on any other machine
```

- **From outside** it needs two names: that of the mail server and the own mail domain of the platform (`STALWART_HOSTNAME` and `STALWART_PLATFORM_DOMAIN`). On the server it prints the whole command.
- **Run it from both sides.** Only another machine sees which ports are really open, and whether mail gets in. Copy the one file there; it needs `openssl`, and `python3` or `dig`.
- **On the server:** names, DNS of the own domain, mail servers, certificates, blocklists, disk, memory, clock, rights of secret files, containers, the list of countries, backups with their test restore, alarms and firewall.
- **Blocklists** do not answer big public resolvers such as `8.8.8.8`. In production it asks the resolver of the platform by itself, so there is nothing to set. In development, or from outside, `DOCTOR_DNS=<address>` names a resolver that you run yourself; without one, the blocklists are not checked.
- **From outside, records are compared only roughly:** the script does not know the signing keys there.
- `scripts/test-doctor.sh` tests each check, once right and once broken, without starting the system.

## Production

Everything runs on one server, in one folder: `/opt/resellermail`. `scripts/deploy.sh` does the work. The backups must be somewhere else, and a watchdog outside must call when the server is silent.

`scripts/test-deploy.sh` does all of this on a simulated server: install, mail in and out, port scan, upgrade, way back, renewal, restore. What a simulation cannot show is [below](#what-only-the-real-server-can-show).

### The server

| | At least | Better |
|---|---|---|
| Processor | 4 cores, x86_64 | 8 cores |
| Memory | 16 GB | 32 GB |
| Disk | 100 GB, plus all mailboxes twice | NVMe |
| System | Debian 13 or Ubuntu 24.04, nothing else on it | |
| Addresses | IPv4 with **port 25 open in both directions** and reverse DNS that you can set | IPv6 too |

Room for the mailboxes twice, because a restore needs a second copy and up to 4.3 GB for the log. With no customers, all programs together take about 1.5 GB of memory (measured). PostgreSQL and the mail server take more with every mailbox that is in use. Watch the charts for the first weeks.

Many companies block port 25 for new customers. Ask before you rent.

### What you need before

- **Domains** at Cloudflare. One for the portals and brands. If you want [permanent names](#zone-for-the-permanent-names), another one that serves nothing else.
- **Tokens** of Cloudflare with `Zone: Read` and `DNS: Edit`, each for its own domains only. The proxy, the mail server and the platform get one each. A stolen token then opens one of them.
- **A provider for the emails of the platform,** such as links for a new password. They must arrive when our mail server does not work.
- **Backup storage** at another company, see [15](15-monitoring-and-recovery.md).
- **A token for the registry** that can only read packages (`read:packages`).
- Docker Engine 28 or newer with Compose 2.30 or newer, from Docker's own packages, and `apt-get install curl openssl python3 nftables`. `git` is not needed.
- **`live-restore` for Docker.** Without it, a crash of Docker leaves every container off until a person starts them. Put this into `/etc/docker/daemon.json`, then `systemctl reload docker`:

  ```json
  { "live-restore": true }
  ```

  Then the containers also go on while Docker itself is updated. After an update of Docker to another major version, start the server again at a quiet hour.

### Install

Get `resellermail-VERSION.tar.gz` and `SHA256SUMS` from the release on GitHub. Then as root:

```bash
sha256sum --check SHA256SUMS
install -d -m 700 /opt/resellermail
tar -xzf resellermail-0.14.0.tar.gz -C /opt/resellermail --strip-components=1
cd /opt/resellermail
scripts/deploy.sh install
```

It looks at the machine and says what is missing; it installs no packages. Then it asks. Have these answers ready; for some it offers one in brackets:

| Question | Example, or what it means | In `.env` |
|---|---|---|
| Domain of the portals and brands | `example.com` | `BRAND_ZONE` |
| Names of the admin, reseller and customer portal and of the webmail | `admin.`, `reseller.`, `my.` and `webmail.example.com` | `ADMIN_HOST`, `RESELLER_HOST`, `CUSTOMER_HOST`, `WEBMAIL_HOST` |
| Name of the mail server | `mail1.example.com`. The reverse DNS name must be the same | `STALWART_HOSTNAME` |
| Own mail domain of the platform | `post.example.com`. Nothing else may use it | `STALWART_PLATFORM_DOMAIN` |
| Address for reports of other mail servers | `reports@post.example.com`. A program reads them | `MAIL_REPORTS_TO` |
| Address of a person | Gets `postmaster@` and `abuse@`. Must be with another mail provider | `MAIL_POSTMASTER_TO` |
| Public addresses | It finds them itself | `PUBLIC_IPV4`, `PUBLIC_IPV6` |
| Domain of the [permanent names](#zone-for-the-permanent-names) | `mailnames.example`, or nothing | `MAIL_NAMES_ZONE` |
| Email address for Let's Encrypt | Yours | `ACME_EMAIL` |
| Tokens of Cloudflare | For the domain of the portals; for that of the mail server and of the permanent names; for the permanent names again | `WEB_DNS_TOKEN`, `MAIL_DNS_TOKEN`, `MAIL_NAMES_CLOUDFLARE_TOKEN` |
| Email provider for the emails of the platform | Server, port (465, 587 or 2525), user name, password, sender. The alarms use it too | `SMTP_...`, copied to `ALERT_EMAIL_...` |
| Who gets alarms | An address that is not on this server | `ALERT_EMAIL_TO` |
| Address of a watchdog service | `https://...`, or nothing | `ALERT_WATCHDOG_URL` |
| Backup storage | Address without `https://`, region, bucket, ID and secret of the key | `BACKUP_S3_...` |
| Registry | User name and the token that reads packages | Kept by Docker |
| At the end | Email address of the first administrator | |

What you type for a token is not shown, and no token is ever an argument of a program.

**It does not ask for** Telegram, Razorpay, Microsoft and the size of the backup storage. After the installation put them into `.env` yourself, then `scripts/deploy.sh apply`:

| Setting | Meaning |
|---|---|
| `ALERT_TELEGRAM_TOKEN`, `ALERT_TELEGRAM_CHAT` | Token of the bot, and the number of the group, such as `-1001234567890` |
| `RAZORPAY_KEY_ID`, `RAZORPAY_KEY_SECRET`, `RAZORPAY_WEBHOOK_SECRET` | See [13](13-billing.md#setting-it-up) |
| `MICROSOFT_CLIENT_ID`, `MICROSOFT_CLIENT_SECRET` | Only to bring mail from Microsoft 365, see [above](#the-app-at-microsoft) |
| `BACKUP_STORAGE_GB` | How much you bought. Without it no alarm comes before the storage is full |

After the questions:

1. It checks both tokens of Cloudflare, and gets the images.
2. **It shows the key for the backup of the settings, once.** Put it on paper into a safe. It asks for the last six characters.
3. It shows the rules of the firewall and puts them in place. Open a second connection with SSH before you say `yes`. Without an answer the rules are gone after a minute.
4. It starts the databases, sets up the mail server, waits for the certificates and starts everything.
5. It shows a link for the first administrator, and the DNS records to set. The first sign-in asks for a code that comes by email. If no email arrives yet, `docker compose exec api resellermail-api mfa-setup-code EMAIL` shows one.

Then set the DNS records. The first backups run at once, and after each the first test restore. Wait until both are there:

```bash
docker compose logs backup-platform backup-node01 | grep test_restore   # "platform test_restore: ok, 12 s", and node01
```

If one failed, find out why and start it again: `docker compose exec backup-platform backup.sh test_restore`. Only then look from both sides whether the server is [ready](#is-the-server-ready), because the doctor wants to see both tests:

```bash
scripts/doctor.sh                                            # on the server
./doctor.sh --outside mail1.example.com post.example.com     # on another machine
```

If it stops or is cut off, start the same command again. What is done stays done. Answers are in `.env`; to change one, change it there, or remove the line and it asks again.

**A server that cannot reach the registry:** on another machine, `scripts/release.sh save VERSION FOLDER` writes `images-VERSION.tar.gz`. Bring it with the archive and `SHA256SUMS` in one folder, and add `--from FOLDER` to `install` or `upgrade`.

#### Settings of the mail server in `.env`

The mail server keeps these itself. After a change, `scripts/deploy.sh apply` gives it all its settings again, with new keys and a restart of less than a minute: `MAIL_FORWARDED_PER_HOUR` (most messages an hour that are passed on to one outside domain, 1,000 if it is not set), `MAIL_REPORTS_TO`, `MAIL_POSTMASTER_TO` and `ACTIVE_SYNC`. A second mail server needs `scripts/add-node.sh` once more.

### Every day

| Command | What it does |
|---|---|
| `scripts/deploy.sh status` | Version, services, certificates, backups, firewall, disk. Names every part that does not work, with the reason. Ends with an error if something is wrong, also when the disk is more than 80% full, or a backup is older than 26 hours |
| `scripts/deploy.sh apply` | After a change in `.env`. It first checks the settings, and changes nothing if one cannot work. Only programs that use what has changed start again. Then it copies the settings to the backup storage |
| `scripts/deploy.sh records` | The DNS records once more |
| `scripts/deploy.sh mail` | Gives the mail server all its settings and new keys again. It is away for a minute |
| `scripts/deploy.sh certificate` | The mail server tries again to get a certificate |
| `docker compose logs -f api` | What a program says. 500 MB are kept for each |

`docker compose` works in this folder without further options. What `status` says when all is well:

```
Version      0.10.1, before it 0.10.0
Services     all work
Portals      https://admin.example.com  notAfter=... issuer=...
Mail server  mail1.example.com  notAfter=... issuer=...
Backup       platform: 3 hours ago
Backup       node01: 3 hours ago
Firewall     The firewall is in place. Open: 22, 25, 80, 443, 465, 587, 993, 995, 4190
Disk         310G free
```

**Never use `docker compose down -v`:** it deletes all mail.

### Upgrade

Read `CHANGELOG.md` first. Then:

```bash
scripts/deploy.sh upgrade 0.10.1
```

1. **Before anything changes:** all services work, there is room on the disk, the last backups are at most 26 hours old, no restore is open. It gets the release and all images and checks them. It makes a full backup of the platform and of the settings.
2. The migrations run while the old version still works. They only add.
3. The parts start again one after the other. Portals and webmail are away for some seconds, mail programs only if the mail server itself changes or needs new settings. Then it is away for about a minute.
4. It looks at everything from outside. **If something does not work, it goes back by itself** and says so.

The last line is one of these:

```
Version 0.10.1 works. If you find a mistake: scripts/deploy.sh rollback
Version 0.10.0 works again. The database has what version 0.10.1 added; 0.10.0 does not mind.
```

After the second one, `releases/failed.log` has the last 500 lines of every program of the new version:

1. On the screen, the line above `Version 0.10.1 does not work` names the part, such as `api`.
2. Look for the first errors of that part: `grep '^api' releases/failed.log | grep -iE 'error|fatal|panic' | head`
3. `password authentication failed`: [`.env` and the database differ](#if-it-says-password-authentication-failed). The name of a setting: it is missing or wrong in `.env`. Correct it, `scripts/deploy.sh apply`, and upgrade again.
4. Anything else is a fault of the release. The version before works, so there is no hurry: send the file to the developer. It can have email addresses in it.

If it was cut off, start the same command again. Only one can run at a time.

**If the disk is full,** it stops and names the file that it could not write. Everything stays as it was. Make room, and start the same command again. `scripts/test-full-disk.sh` proves that no half file and no setting without its secrets stays behind.

### The way back

```bash
scripts/deploy.sh rollback
```

This starts the images and files of the version before. The databases stay, so nothing is deleted that people have done since. But a version can only work with what it knows, see the way back to 0.11 below. This is possible because migrations only add; a check on GitHub (`scripts/check-migrations.py`) refuses others. Where a person has made sure that the version before goes on, the migration says why in a comment, and the check shows it.

- **One step only.** For an older version you need a [restore](15-monitoring-and-recovery.md).
- **The mail server and PostgreSQL keep their new version:** they may have changed their own files, and the old one could not read them.
- **Not to 0.9.** It has no production form. It also cannot read emails that wait under a key of their own (`EMAILS_ENCRYPTION_KEYS`), so they would never be sent.
- It refuses while a restore is not finished.
- **Settings of the mail server after a way back to 0.14 or older:** `scripts/deploy.sh mail`, `apply` after some changes, and `add-node.sh` of these versions stop with `primaryKeyViolation` when a mail server has more than 500 entries in its lists (closed and moved domains, mailing lists), 500 mailing lists and forwarding addresses, or 500 banned addresses. They read only the first 500. Mail goes on, and every rule stays as it is: only the new settings do not arrive. Going back itself does not touch these settings. Version 0.15 reads all of them: go up again.
- **To 0.14, it refuses while companies have [rules for their mail](08-stalwart-integration.md#rules-of-a-company).** With `--anyway` the mail server goes on with the rules it has, and nobody can see or change them. After `scripts/deploy.sh mail` of 0.14 they no longer count; only filters of mailboxes for the inside stay closed to outside addresses. The check of the sender holds in both cases.
- **With 0.14, no move of a domain begins** until `scripts/deploy.sh mail` ran there: it says `conflict`, because it expects another order of the routes. Nothing is lost, the move tries again.
- **To 0.13, it refuses while companies have rules for signing in,** while mailboxes are locked, and for some minutes after the last rule was taken away: until the mail servers have every change. 0.13 knows nothing of networks and locks, so they would stay there. Wait and begin again.
- **To a version before plans from another portal, it refuses while there are such plans or totals.** The limits stay, because the database holds them. But that version neither shows nor changes them, sells here again, and its billing worker renews and blocks by the subscriptions of ours that are still open. `--anyway` goes back nevertheless; stop the other portal first, its calls get errors.
- **To 0.11, it refuses while there are second domains, lists, shared mailboxes or running imports.** It says how many, and what would happen to them. `scripts/deploy.sh rollback --anyway` goes back nevertheless. Better repair what is wrong, or wait for the next version. `scripts/test-way-back.sh` tried it with the real programs of 0.11.0:

  | | With 0.11.0 |
  |---|---|
  | Second domains | It writes the names of each mailbox anew within a day, without those in second domains. From then on, **mail to them goes back to its sender**. The mailbox for unknown names gets none of it |
  | Lists | They stay as they are, and members who come or go change nothing. **A list that also has addresses elsewhere reaches only those within a day**: its members get nothing, and nobody is told. After `scripts/deploy.sh mail`, the rules of 0.11.0 are at the mail server, and no list works: mail to it goes back, or to the mailbox for unknown names |
  | Shared mailboxes | They get mail, and their people can open them. Nobody can add or take out people. They count as mailboxes of persons in the plan (read in the source, not tried) |
  | Imports | They stand still, because 0.11.0 has no program for them (read, not tried) |
  | Mail log | It has a gap (read, not tried) |

  **Going up again repairs it:** the upgrade writes all names and members anew within minutes. Mail that went back or did not reach somebody meanwhile does not come again. If an upgrade from 0.11 fails later and goes back by itself, it says the same.
- **To 0.12, it refuses while there are automatic replies.** Version 0.12 does not know them: those that are on answer until their last day, those that wait do not begin, and filters that rest do not come back. End them first, or go back with `--anyway`. Going up again repairs it: the replies end or begin then.
- **To 0.11, it refuses while a domain is on its way to another mail server,** also with `--anyway`. The version before 0.12 does not know that second domains, shared mailboxes and lists move along: it would work on each domain by itself, and deleting the copy of one could delete mailboxes of the other. Cancel the moves under Moves, or wait until they are done. A domain that has opened on its new server is no obstacle, nor is a planned move of a domain without any of these.

### Ports and firewall

| Open to all | For |
|---|---|
| 80, 443 | Proxy. 80 only leads to 443 |
| 25 | Mail from other servers |
| 465, 587 | Mail programs that send |
| 993, 995, 4190 | Mail programs that read, and filters |
| The port of SSH | You |

Everything else listens on `127.0.0.1` or not at all. To look at the charts from your computer: `ssh -L 3003:127.0.0.1:3003 SERVER`, then `http://127.0.0.1:3003`.

**The usual firewalls do not hold for Docker.** Its ports are forwarded, and never pass the rules of `ufw`. `scripts/firewall.sh` writes rules for both ways, for IPv4 and IPv6, in a table of its own that does not touch those of Docker.

- `scripts/firewall.sh show` prints them, `apply` puts them in place, `status` says whether they are.
- Leave `ufw` and the service `nftables` switched off. The service removes the rules of Docker when it starts.
- Further ports: `FIREWALL_MORE=2222,51820/udp` in `.env`, then `apply`.
- If your provider has a firewall as well, open the same ports there.

### Certificates

| Who | Names | How it gets them |
|---|---|---|
| Proxy (Traefik) | `example.com`, `*.example.com`, and portals in another domain | DNS challenge with `WEB_DNS_TOKEN` |
| Mail server (Stalwart) | Its own name and `*.<zone>` of the permanent names | DNS challenge with `MAIL_DNS_TOKEN` |

Both renew them by themselves when a third of the time is left, without starting again.

| Alarm | Means | Do |
|---|---|---|
| `CertificateEnds`, mail server | It ends in 14 days: the renewal did not work | Find out why (`docker compose logs stalwart`), then `scripts/deploy.sh certificate`: after a refusal it does not try again by itself. This takes the mail server away for some seconds |
| `CertificateEnds`, portals | The same for the proxy | `docker compose logs proxy`. Mostly `WEB_DNS_TOKEN` in `.env` is wrong. Correct it, then `scripts/deploy.sh apply` |
| `PortalCertificate` | Browsers refuse the portals and the webmail, because the proxy shows a certificate of its own or one for other names. Mail works | [See below](#the-proxy-lost-its-certificate) |
| `PortalsUnreachable` | The proxy does not answer | `docker compose logs proxy`, then `docker compose restart proxy` |

The monitoring worker looks every minute at what the proxy shows for the three portals, the webmail and one brand. It checks the names and the end, not the authority. So with the certificates of a [test authority](#a-first-try) no alarm comes, although no browser believes them.

#### The proxy lost its certificate

The proxy keeps its certificates in the file `acme.json` in the volume `acme`. If it cannot use this file, it makes a certificate of its own, "TRAEFIK DEFAULT CERT". It works on, `docker compose ps` calls it healthy, and it **does not repair this by itself**.

1. Look for the reason:

   ```bash
   docker compose logs proxy | grep -aiE 'acme|certificate' | tail
   ```

   | Message | Means |
   |---|---|
   | `The ACME resolve is skipped from the resolvers list` | The file is cut off, or its rights are wrong. Go on with step 2 |
   | `Unable to parse certificate`, `Failed to load TLS key pair from ACME certificate` | The certificate in it is damaged. Go on with step 2 |
   | Something else, such as an error of Cloudflare | The authority or the DNS refused. The file is good, so **leave it**. Correct the cause, mostly `WEB_DNS_TOKEN`, and run `scripts/deploy.sh apply` |
2. Put the file away. The second command also corrects the rights of the volume:

   ```bash
   docker compose stop proxy
   docker compose run --rm --no-deps --user 0:0 --cap-add CHOWN --cap-add DAC_OVERRIDE --cap-add FOWNER \
     --entrypoint sh proxy -c 'mv /acme/acme.json /acme/acme.json.old; chown 65532:65532 /acme && chmod 700 /acme'
   docker compose up -d --no-deps proxy
   ```

   It opens a new account and orders a new certificate. In the simulation that took a minute; with real DNS wait for five. The alarm ends a minute later.
3. **Do this once, not again and again.** Let's Encrypt gives only five certificates for the same names within seven days, and then you wait for more than a day for the next one. If it did not work, read the log again first.

`acme.json.old` holds the old private key. Delete it when all is well: `docker compose exec proxy rm /acme/acme.json.old`.

#### A first try

`ACME_DIRECTORY` names another authority. For a first try use `https://acme-staging-v02.api.letsencrypt.org/directory`; its certificates are not valid for anybody, but it does not count against the limits of Let's Encrypt. `install` then stops at the certificate of the portals.

### Secrets on the server

**`.env` is the only place where secrets are changed.** Only root can read it, and the folder. Containers never see it: `scripts/render-secrets.py` writes each secret into a file of its own in `.secrets`, and each container gets only its own files. So nothing shows in `docker inspect`, `docker compose config` or `ps`.

Why not files only: `restore.sh`, `after-restore.sh`, `add-node.sh` and the backup of the settings all read and write `.env`, and a new server starts from that one file. Two sources would sooner or later differ, on the day when a restore is needed.

- After a change by hand: `scripts/deploy.sh apply`. How to change each secret: [Replacing secrets](#replacing-secrets).
- One exception, for a minute: while the mail server is set up, it has a random administrator in the variable `STALWART_RECOVERY_ADMIN`. Afterwards the container is made anew without it.
- Whoever is root, or may use Docker, can read everything. Put nobody else into the group `docker`.

### How it is connected

- **Proxy:** `admin`, `reseller`, `my` and `webmail` by name, then `<brand>-mail`, then every other name below the domain for the customer portal. `/api/v1` goes straight to the API. It overwrites `X-Forwarded-For`, and the API believes only its network.
- **No host below the domain of the brands may serve content of others** or set cookies with `Domain`. Put further names that you use there into `RESERVED_NAMES`, or a reseller can take them for a brand.
- **No load balancer before it.** All visitors would have one address, and a ban would hit everybody.
- **Mail server:** its ports are published without the proxy, because its protection needs the real address of each visitor. Our programs reach its management over HTTPS with its public name, but inside of Docker. Its ports 443 and 8080 are never published.
- **Its own resolver (Unbound):** blocklists do not answer the big public ones. The monitoring worker asks it for the blocklists too (`RM__ABUSE__BLOCKLIST_RESOLVER`).
- **Customer portal:** it asks for the brand with the host that Traefik received, never with one from the visitor, and redirects to the right address.

### Making a release

1. Raise the version in `Cargo.toml` and `frontend/package.json`, describe it in `CHANGELOG.md`, and merge.
2. `git tag v0.10.0 && git push origin v0.10.0`

`.github/workflows/release.yml` runs all tests, builds the images, pushes them to `ghcr.io/<owner>/resellermail-...` and makes the release with the archive. `images.lock` in it names every image by its digest, also those of others, which are copied: the server needs one registry and one token. The job fails if the images can be had without a sign-in. Packages are private at first; leave them so.

The mail server is built with lighter link settings than upstream uses, as in all our tests.

### What only the real server can show

The simulation has its own authority, DNS, Cloudflare and registry, and no IPv6 where the kernel has none. So look at these on the first day:

- certificates of Let's Encrypt with the real tokens
- port 25 in both directions, and the reverse DNS name
- `scripts/firewall.sh status` after a restart of the server, and a port scan from outside, also over IPv6: `nmap -Pn -p- SERVER` and `nmap -6 -Pn -p- SERVER`
- an alarm that arrives, and the watchdog: stop the Alertmanager and wait for the call

### Later: the mail server on a machine of its own

Not built, but nothing stands in the way. What would have to change:

1. **A private network** between both machines, such as WireGuard. The management of the mail server and the events to the monitoring worker (`MAIL_EVENTS_URL`) go over it. Fixed networks of Docker in `MAIL_TRUSTED` and `MAIL_MOVE_FROM` become its addresses.
2. **A Compose file for that machine** with `stalwart`, `mail-postgres`, `resolver`, `backup-node01` and the exporters. In `prod.yml` they are taken out, and `STALWART_URL`, the gateway of the webmail and Prometheus get the new address.
3. **`deploy.sh`** has to do its work on both, the mail server first.
4. **The move:** a last backup, `scripts/restore.sh node01` on the new machine, then new addresses in DNS and reverse DNS. Mail waits at the senders meanwhile. The reputation of the old address does not come along, so begin slowly.

Another way needs no break: add the new machine as a second mail server ([above](#a-further-mail-server)) and move the domains one by one.

## Replacing secrets

For a production server. All names are those in `.env`. In [development](#replacing-secrets-in-development) one command is different.

### The same steps for every secret

As root in `/opt/resellermail`, one secret after the other:

1. **Keep the old settings** until all works: `cp -p .env .env.before`
2. **Make the new one:** `openssl rand -hex 24`. Take only letters and digits, at least 16: other characters break the addresses that contain the password. `deploy.sh` refuses them before it changes anything. A secret of another company you get there.
3. **Put it into `.env`** with an editor (`nano .env`). Never write a secret into a command, or it stays in the history of the shell.
4. **Do what the tables below say.** Mostly it is `scripts/deploy.sh apply`: it writes the files of the secrets again, and starts only the programs that use them.
5. **Look:** `scripts/deploy.sh status`, and the column "It worked if".
6. **Switch the old one off** at the other company, and delete the old settings: `rm .env.before`

A new copy of the settings goes to the backup storage at once. If it says that this failed, run `scripts/backup-secrets.sh now`: without it, a restore brings back the old secrets.

"Tried" says how we know it. **Yes:** `scripts/test-keys.py` replaces it on a small platform of its own, with somebody signed in, an email that waits, and owners who are just setting up two-step sign-in for their mailboxes. There the programs get the new settings without `deploy.sh`. **No:** known from the code or from the maker only.

### Only `.env`

| Secret | Who holds it | Command | It worked if | Users notice | Tried |
|---|---|---|---|---|---|
| `REDIS_PASSWORD` | Redis, API | `apply` | `status` says "all work" | Portals show an error for some seconds | Only another way: with `redis-cli` while Redis ran |
| `WEBMAIL_SESSION_SECRET` | Webmail | `apply` | You can sign in to the webmail | Who chose "stay signed in" signs in again | No |
| `WEBMAIL_ADDON_KEY` | Webmail. Make the new one with `openssl genpkey -algorithm ed25519 -outform DER \| openssl base64 -A` | `apply` | An email with a false name shows the notice | Nothing: after the next page load the browser takes the new one | Yes, by `scripts/test-rules.py webmail` |
| `ALERTS_SECRET` | Alertmanager, monitoring worker | `apply` | The next alarm is in the admin portal too | Nothing | No |
| `SMTP_PASSWORD`, **and the same into `ALERT_EMAIL_PASSWORD`** if the alarms use this account. The installation puts it into both | Notification worker, Alertmanager | `apply` | An email arrives after "Forgot your password?" on the sign-in page | Emails of the platform come later. None is lost within a day | No |
| `ALERT_TELEGRAM_TOKEN`, `ALERT_WATCHDOG_URL` | Alertmanager | `apply` | [A test alarm](15-monitoring-and-recovery.md#checking) arrives | Nothing | No |
| `RAZORPAY_KEY_ID`, `RAZORPAY_KEY_SECRET` | Billing worker | `apply` | The next payment is entered, and no alarm `PaymentKeyRefused` comes | Nothing | No |
| `MICROSOFT_CLIENT_SECRET` | Import worker | Make a second one at Microsoft, `apply`, then delete the first one there | An import from Microsoft 365 shows no problem | Nothing | No |
| `RAZORPAY_WEBHOOK_SECRET` | API | The old one becomes `RAZORPAY_PREVIOUS_WEBHOOK_SECRET`. `apply`. Then change it at Razorpay. After a day empty the previous one, and `apply` again | The dashboard of Razorpay shows that notifications are accepted | Nothing | In the integration tests |
| `WEB_DNS_TOKEN` | Proxy | `scripts/deploy.sh install`. It asks Cloudflare whether the tokens are right | It ends without an error | Portals and webmail are away for some seconds | No |
| `MAIL_DNS_TOKEN` | Mail server | The same. If a certificate could not be renewed: `scripts/deploy.sh certificate` | It ends without an error | Mail programs connect again | No |
| `MAIL_NAMES_CLOUDFLARE_TOKEN` | Provisioning worker | `apply` | Nothing about Cloudflare in `docker compose logs --since 10m provisioning-worker` | Nothing | No |
| `BACKUP_S3_KEY_ID`, `BACKUP_S3_KEY_SECRET` | The backup containers | `apply`. **Give the new key to the two people who keep the [offline key](15-monitoring-and-recovery.md#the-key-that-must-not-be-on-the-machine)** | `docker compose exec backup-platform backup.sh log_check` and `scripts/backup-secrets.sh now` end without an error | Nothing | No |
| `METRICS_DB_PASSWORD`, `MAIL_METRICS_DB_PASSWORD` | The programs that read figures of the databases | `apply`. It also gives them to the databases | No alarm about a database within ten minutes | Nothing | No |
| `BACKUP_REPORT_PASSWORD_...` | One backup container each | `apply`, the same | `docker compose exec backup-platform backup.sh report` ends without an error. The same with `backup-node01` | Nothing | No |

`scripts/deploy.sh install` on a system that runs does no harm: it does only what is missing or has changed.

### Passwords of the databases

The database has to learn the password too. `\password` asks for it twice and shows nothing.

| Secret | PART | ROLE | DATABASE | Users notice | Tried |
|---|---|---|---|---|---|
| `PLATFORM_APP_PASSWORD` | `postgres` | `platform_app` | `resellermail_platform` | Portals are away for some seconds | Yes |
| `PLATFORM_OWNER_PASSWORD` | `postgres` | `platform_owner` | `resellermail_platform` | The same | Yes |
| `POSTGRES_PASSWORD` | `postgres` | `postgres` | `postgres` | The same | No |
| `MAIL_POSTGRES_PASSWORD` | `mail-postgres` | `postgres` | `postgres` | Mail programs connect again | No |

1. Put the new one into `.env`, but do not start anything yet.
2. Tell the database:

   ```bash
   docker compose exec PART psql -U postgres
   \password ROLE
   \q
   ```
3. **At once** `scripts/deploy.sh apply`. Until then, programs cannot open new connections.
4. It worked if this asks for the password, takes the new one and shows `1`:

   ```bash
   docker compose exec PART psql -h PART -U ROLE -d DATABASE -tc 'SELECT 1'
   ```

#### If it says `password authentication failed`

`.env` and the database have different passwords. Nothing is lost. Choose one way, then `scripts/deploy.sh apply`:

- **Forward:** `\password ROLE` once more, with what is in `.env` now. This works always, because inside of the container `psql -U postgres` asks for no password.
- **Back:** `cp -p .env.before .env`. If the database already has the new one, also `\password ROLE` with the old one.

`docker compose logs --tail 50 postgres` names the role that was refused, in `mail-postgres` that of the mail server.

### Others

| Secret | Who holds it | How to replace it | Users notice | Tried |
|---|---|---|---|---|
| `AUTH_SIGNING_KEY` | API | [Below](#the-key-that-signs-sessions) | Nothing | Yes |
| `AUTH_ENCRYPTION_KEYS`, `EMAILS_ENCRYPTION_KEYS` | API; the second also the notification, billing, monitoring, move and import worker | [Below](#encryption-keys) | Nothing | Yes |
| `MAILBOXES_ENCRYPTION_KEYS` | API, provisioning worker | Put the new key in front (`m202712:<new>,m202612:<old>`), run `scripts/deploy.sh apply`, wait 15 minutes, remove the old one. **After a leak** nothing else: what it seals lives for minutes | Nothing. Without it, or if the two differ, owners of mailboxes cannot set up two-step sign-in, nobody is locked by such a rule, and the alarm `MailboxKeyUnusable` comes | Yes |
| `IMPORTS_ENCRYPTION_KEYS` | API, import worker | [Below](#encryption-keys). **After a leak** ask the customers to change the passwords of their old mailboxes | Nothing | In the integration tests |
| `STALWART_API_KEY`, `STALWART_QUEUE_KEY`, `STALWART_MONITOR_KEY`, `STALWART_REPORTS_KEY`, and the keys in `.env.move`, `.env.import` and `.env.absence` | One process each | `scripts/deploy.sh mail`. It makes new ones for all and puts them into `.env`; the old ones stop at once | Mail server and portals are away for about a minute. Work that waits goes on | Not in Phase 10 |
| `STALWART_EVENT_SECRET`, `STALWART_METRICS_PASSWORD` | Mail server and monitoring worker; mail server and Prometheus | Remove the line from `.env`, then `scripts/deploy.sh mail` | The same | No |
| `STALWART_DB_PASSWORD` | Mail server and its database | Put the new one into `.env`, then `scripts/deploy.sh mail`. It also gives it to the database | The same | No |
| `GRAFANA_PASSWORD` | Grafana. It keeps the first one, so `.env` alone changes nothing | `docker compose exec grafana grafana cli admin reset-admin-password --password-from-stdin`. It shows what you type. Put the same into `.env` | Nothing | The command alone, on an empty Grafana |
| Token for the registry | Docker on the server | `docker login ghcr.io` with a new token that can only read packages | Nothing | No |
| `BACKUP_CIPHER_...` | One backup container each | **Never.** Older backups open only with the old one. After a leak: a new folder in the storage (`BACKUP_S3_PATH`) with a new passphrase, and a whole backup at once. Delete the old folder when the new one is old enough | Nothing. Meanwhile no restore to an earlier moment without the old passphrase | No |
| Private half of `BACKUP_AGE_RECIPIENT` | Two people, on no server | [15](15-monitoring-and-recovery.md#a-new-offline-key) | Nothing | No |

`backup-files` reads the whole folder with `.env` to back it up, encrypted for the last key in the table. It has no way to the database or to users. `backup-files-reports` has one, with a role that can call two functions: one to say what `backup-files` did, and one that gives it the IDs of closed and erased customers. It keeps them in the volume `backup-gone`, which `backup-files` can only read.

### Encryption keys

For `AUTH_ENCRYPTION_KEYS`, `EMAILS_ENCRYPTION_KEYS` and `IMPORTS_ENCRYPTION_KEYS`, one after the other. Each key has the form `ID:KEY`:

1. Make a key: `openssl rand -base64 32`. This one may have other characters than letters and digits. Give it an ID that was never used **in any of the three settings**, such as `k202712` for the first, `e202712` for the second and `i202712` for the third. `deploy.sh` refuses the same ID twice.
2. Put it **in front**, with a comma: `EMAILS_ENCRYPTION_KEYS=e202712:<new>,e202612:<old>`. Run `scripts/deploy.sh apply`.
3. `docker compose exec api resellermail-api renew-encryption`. The last line must say that nothing uses an older key. The number before it can be 0: then nothing was there that still had the old key. If it ends with an error, **remove no key:** one is missing.
4. Remove the old key from the setting, and run `scripts/deploy.sh apply` again.
5. Keep an old key of **two-step sign-in** for 35 days with the key of the backup, on no server. If the platform goes back to a moment before the change, put it behind the new one again; the API does the rest. `scripts/after-restore.sh` checks this first, changes nothing if the key is missing, and says its name. Without the key, everybody has to set up two-step sign-in again. An old key of **emails** is not needed: emails that waited at that moment are not sent after a restore anyway. Only the secret for messages to a [selling portal](19-selling-portal.md) needs it. Without it, press "New secret" there, and enter the new one in that portal.

An email that a process cannot read, because it does not have the key yet, waits and loses no attempt. If several APIs run side by side, put the new key of two-step sign-in **behind** the old one first, start all of them, and begin with step 2 then. Otherwise some sign-ins fail while the first one has the new key and the second one does not.

**After a leak** this ends what the key opens in the database from now on. Whoever has the old key **and** an old copy of the database still has the secrets of two-step sign-in. Then these people have to set it up again as well.

### The key that signs sessions

1. The public half of the present key: `sed -n 's/^AUTH_SIGNING_KEY=//p' .env | openssl base64 -d -A | openssl pkey -inform DER -pubout -outform DER | tail -c 32 | openssl base64 -A`. Put it into `AUTH_PREVIOUS_PUBLIC_KEYS`.
2. The new key: `openssl genpkey -algorithm ed25519 -outform DER | openssl base64 -A`. Put it into `AUTH_SIGNING_KEY` and run `scripts/deploy.sh apply`.
3. After ten minutes, empty `AUTH_PREVIOUS_PUBLIC_KEYS` and run it again. It worked if you are still signed in.

**After a leak leave out step 1.** All access tokens end at once, also those that somebody made with the key. The portals get new ones by themselves, so nobody has to sign in again.

### Replacing secrets in development

The same, but `scripts/dev-up.sh` in place of `scripts/deploy.sh apply`, `install` and `mail`. For new keys of the mail server remove the line `STALWART_SETUP` first. A second mail server has settings of its own: `MAIL_POSTGRES2_PASSWORD`, `STALWART_NODE02_DB_PASSWORD` and `STALWART_NODE02_..._KEY`.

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

- **In production** the installation switches both on. In development `scripts/dev-up.sh --monitoring` and `--backup` do, and `.env` remembers it.
- **Monitoring** belongs on another machine than what it watches. It must reach the metrics ports of all processes, and nobody else may.
- **`MAIL_EVENTS_URL`** is where the mail servers send their events: the monitoring worker, on the private network. Without it nobody notices a stolen mailbox.
- **`MONITOR_HOSTS`** names machines whose processor, memory and disk are watched (`mail1=10.0.0.5:9100`).
- **The backup containers** are the only ones with the credentials of the storage. The storage must be with another company or at another place, with versioning on. Its key must not be able to delete versions or change the rules of the storage (`infrastructure/backup/storage-policy.json`).
