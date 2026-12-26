# 01. Architecture

ResellerMail is a control plane for hosted email. It decides *who may have which mailbox and who pays for it*. Stalwart does everything to do with mail.

```mermaid
flowchart LR
  subgraph Portals["Portals: Next.js, shadcn/ui and ReUI"]
    A[Admin] & R[Reseller] & C[Customer]
  end
  Portals -->|REST /api/v1| API[Axum API]
  API --> PG[(PostgreSQL<br/>resellermail_platform)]
  API --> RD[(Redis)]
  W[Workers] --> PG
  W --> RD
  W -->|DNS over HTTPS| D[Public resolvers]
  API -->|customer's token, one request| CF[Cloudflare]
  W -->|billing worker only| RP[Razorpay]
  RP -->|signed notifications| API
  W -->|own DNS zone| CF
  W -->|JMAP, private network| S1[Stalwart node 01]
  W -->|JMAP, private network| S2[Stalwart node 02]
  M[Move worker, normally off] -->|moves a domain| S1 & S2
  I[Import worker] -->|adds old mail| S1 & S2
  I -->|IMAP, POP3| O[Old providers of customers]
  B[Webmail] --> G[Gateway: HAProxy] --> S1 & S2
  S1 --> D1[(stalwart_mail_node01)]
  S2 --> D2[(stalwart_mail_node02)]
  S1 & S2 -->|events| W
  BK[Backup containers] -->|encrypted| S3[(S3 storage elsewhere)]
  PG & D1 & D2 --> BK
  P[Prometheus, Alertmanager] -->|email, Telegram| T[Team]
  U[Mail users] -->|SMTP, IMAP, JMAP| S1 & S2
```

## Decisions

| Decision | Reason |
|---|---|
| Modular monolith plus worker binaries | One schema and one deployable image. Workers are separate processes so a stuck job cannot slow the API. |
| Mail changes go through workers, not API requests | A mail node may be slow or down. The API records intent and answers at once. Exceptions are the mail queue and Cloudflare, where someone waits for the answer. |
| PostgreSQL holds every durable fact; Redis only speeds things up | Losing Redis must lose no job, payment or mailbox, and must not stop the portals. |
| `MailEngine` trait between platform and Stalwart | Business code never sees Stalwart types, so upgrades are contained in one crate. |
| Payment behind a `PaymentProvider` trait, asked by the worker | A notification is only a hint, so nobody can credit money by forging one. See [13](13-billing.md#online-payment-razorpay) |
| One PostgreSQL server per mail server, and one for the platform | Independent Stalwart servers cannot share one database. Going back in time works for a whole PostgreSQL server only, so repairing the platform must not throw back anybody's mail. This refines the blueprint's single `stalwart_mail`. |
| Every domain has a permanent mail name, `<code>.<zone>` | Customers and mail programs know only this name, so a domain can move to another server without anybody changing DNS or settings. See [09](09-provisioning-workflow.md#permanent-names-phase-8) |
| Moves in a process of their own, normally off | Copying mail needs keys that open every mailbox. No process that always runs has them |
| Old mail from other providers in a process of its own | It is the only one that connects to servers that strangers name, so it is alone in a network with that way out, and its key at the mail servers can add mail but not open, change or delete it. See [08](08-stalwart-integration.md#importing-old-mail) |
| Alarms do not go through the platform | They must arrive while the platform or its database is down. The platform keeps only a history |
| After a restore everything stands still until both sides are compared | Otherwise an old deletion would destroy a mailbox that was taken back since. See [15](15-monitoring-and-recovery.md) |
| HAProxy between webmail and mail servers | The webmail knows one server only, or shows its list of domains to every visitor. The gateway chooses the server by domain and never by what the browser asks for |
| Stalwart built from source without `enterprise` | No proprietary code in our image. See [08](08-stalwart-integration.md). |
| Look of shadcn/ui, ReUI and React Bits | Product decision of 2026-12-26, replacing daisyUI. The parts are copied into `packages/portal/src/ui` and are ours. [Base UI](https://base-ui.com) gives windows and menus their behaviour. Everything else is the browser's own: fields for a choice, accordions, bars. A brand sets two variables, and all colours follow. |

## Trust boundaries

1. **Browser to API.** Nothing from the client is trusted, tenant IDs included. The portal forwards `/api/v1`, so the browser sees one origin; it adds no rights of its own.
2. **Control plane to mail node.** Each process holds one key with only the rights it needs. The key that can change domains and mailboxes is with the provisioning worker, not with the API, which faces the internet. Portals and customers never receive one. The keys of the move worker open mailboxes, so they lie in a file that only this process gets.
3. **Control plane to the outside.** DNS answers are written by strangers: bounded, cleaned. Only configured hosts are contacted, never one that a customer names, with **one exception: the import worker** connects to old mail servers of customers. It opens the ports 143, 993, 110 and 995 only, and only at public addresses that are not ours. It looks up the name itself, checks every address and connects to exactly the one that it checked. Whatever the server says counts as hostile: limits for time, size and folders, and people see fixed texts, never its answer. The API never connects to such a server, not even to test a password.
4. **Platform to Stalwart data.** Separate database roles that cannot connect to each other's database. The platform never reads or writes Stalwart tables.

## What the Community edition does not give us

Tenants with their own administrators, restoring deleted accounts, SCIM and stored metrics are Enterprise features. Isolation between customers is therefore **our** responsibility, enforced in the Rust API; Stalwart sees one flat list of domains.
