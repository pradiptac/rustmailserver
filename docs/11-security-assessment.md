# 11. Security assessment

Status: **done** is in the code and tested, **planned** has a phase.

| Threat | Control | Status |
|---|---|---|
| Tenant reads another tenant's data | Scoped queries, matrix test over every route, row-level security | Done; each phase extends the matrix |
| Domain hijack: adding a domain someone else hosts here | Nothing reaches the mail server before a proof in DNS, seen by two resolvers and different for each claim; proven names are unique; ownership marker, refused by the engine | Done |
| Unproven claims block the real owner | Claims may overlap and end after 30 days; 50 per customer | Done |
| Domain expires and gets a new owner | The old customer keeps it here until the platform decides. Nobody is told automatically | Accepted: manual |
| Customer's Cloudflare token leaks | Used for one request, `SecretString`, removed from messages of Cloudflare; not stored, logged or audited (tested) | Done |
| Cloudflare changes break the customer's DNS | Preview first; replaced only with consent; nothing happens if DNS changed since; one transaction | Done against a simulated server; open with a real zone, see [12](12-development-plan.md) |
| DNS answers as an attack | Fixed resolvers over HTTPS, no redirects, limits on time and size, control characters removed | Done |
| Provisioning key leaks | Held by the provisioning worker only, not by the API. Cannot create administrators, read settings or act as another user; `SecretString`; no redirects, no proxies | Done |
| Queue key leaks | Would open the messages that are waiting at that moment, because Stalwart has no narrower permission. Only the API holds it; monitoring has a key that cannot | Accepted by decision |
| Monitoring key leaks | Counts messages by address, which lets a patient holder guess who writes to whom. No content. Stalwart has no narrower permission | Accepted for now |
| Stolen provisioning key is used to make another key | Issuing new keys removes every key of the service account | Done |
| Key holder manages every mailbox, and can reset its password | Unavoidable for this role. Private network now; `allowedIps` on the key and rotation in production | Partly; 10 |
| Recovery administrator left active | Removed by `dev-up.sh`, also when a step fails, and checked | Done |
| Passwords, tokens or links in logs | Bodies and query strings are never logged; links carry tokens in the fragment; log scan in the environment test | Done |
| Internal errors reveal details | Generic message, details only in the log | Done |
| Database takeover through the API | Runtime role without DDL; separate databases | Done |
| Audit tampering | Insert-only privileges | Done |
| Double spending | Row lock, unique reference, balance constraints | Planned, 6 |
| Forged or repeated payment webhook | Signature over the raw body, unique event ID | Planned, 6 |
| Outbound spam from one customer hurts everyone | Limits per sender and domain (`x:MtaOutboundThrottle`, `x:MtaQueueQuota`), signals, `FullyBlocked` | Planned, 9; **needed before the first external customer** |
| Credential stuffing | Delay per account, limit per address, MFA | Done |
| Stolen refresh token | Single use; reuse ends the session | Done |
| Second factor bypassed or replayed | A half-finished session can do nothing else; each code works once, also in parallel | Done |
| Staff raise their own rights | Rank check on every change, no change to oneself | Done |
| Personal permissions give too much | Short fixed list, only for reseller staff, enforced by foreign keys; granted only by administrators who hold them; staff never act on colleagues | Done |
| Suspension or block lifted from below | Authority of whoever set it is stored and compared; nobody changes their own tenant | Done |
| Customer slips under a reseller that is being closed | Lock on the reseller's row, see [04](04-database-schema.md#locks) | Done |
| Previous reseller keeps access to a moved customer | Scope is read from the database on every request | Done |
| Cancelling an invitation deletes a real user | Refused by the code and by a database policy once a password is set | Done |
| Stolen database backup | Passwords, tokens and recovery codes hashed; TOTP secrets and queued emails encrypted with a key outside the database | Done |
| XSS in portals | React escaping, no raw HTML, strict CSP | Done: CSP with a nonce per page, access token in memory only |
| Malicious branding by a reseller | Colours from a validated list, no custom CSS, uploads re-encoded | Planned, 7 |
| Supply chain | Lock files, pinned Stalwart commit, `cargo audit` and `pnpm audit` in CI | Done |

## Review of Phase 1

An independent review of the finished code found no way around sign-in, MFA or the tenant boundary, and eleven smaller defects. Ten are fixed: a password change could overwrite a reset that happened meanwhile; audit searches could occupy all database connections; the portal buffered requests of any size; customers saw the IP address of platform staff; a block from above could be lifted from below; a copied refresh token survived a password change; strangers could use up someone's reset links; a key rotation could lose queued emails; signing out and blocking could deadlock; a forwarded address was believed without a proxy.

The eleventh, an invitation that was never accepted and occupies its address, can now be cancelled.

## Review of Phase 2

An independent review found no access across tenants, and five defects, all fixed: masters could not create resellers, because the row policy refused the insert; moving a customer out of a suspended reseller let its users sign in again; the audit entry of a move named the new reseller; the database alone would have let a customer's scope change its owner; a NUL character in a filter caused an internal error. The tests found one more: signing in while the invitation is cancelled caused an internal error.

It also found that staff with permissions such as `users:manage` or `resellers:manage` did not need two-step verification, unlike administrators. Now everyone with a permission of their own needs it. This applies at once, also to open sessions and to staff who had permissions before.

## Review of Phase 3

An independent review found no way around the two-step rule and no access across tenants or roles, and seven defects. Six are fixed: the queue listed the latest attempt first instead of the next; the search missed addresses with capital letters; a key made with a stolen provisioning key survived the issue of new keys; cancelling a message that had already left the queue looked like a success; a node that never answered was shown as `up`, and failures from before a gap in monitoring counted; a failed `dev-up.sh` left the recovery administrator active. The seventh cannot be fixed, only documented: the monitoring key can count by address, see above.

Our own tests found two more: deleting a domain that is in use removed its DKIM keys before the server refused, and a build could leave out a new migration.

## Review of Phase 4

An independent review found no access across tenants, no domain without proof and no leak of the Cloudflare token, but twelve defects, all fixed:

- A lost answer of the mail server could leave a suspension undone; a domain waiting for its deletion could not be suspended.
- Many slow claims could delay everyone's suspensions.
- `dns_ok` stayed true when DNS broke for good; SPF records with errors, or with a refusing term before ours, counted as right; our suggestion could exceed ten lookups.
- At Cloudflare, replacing an alias could weaken a DMARC policy, the preview could hide records that would go, existing senders could be lost, and very long names caused an internal error.
- `name_taken` outlived the proof, and a proven claim expired; international reserved names had no effect; the check that each key is held by one process passed when a container was missing.

Limits that remain: SPF lookups inside included records are not counted. Claims have no limit per reseller, only 50 per customer and 200 an hour per user, so many of them can still delay the proof of other new domains.

## Accepted for now

- The API image contains all worker binaries. One image is simpler, and each process still has only the settings it needs.
- Development certificates are self-signed; the live test accepts them. The production client has no option to skip verification.
- Base images are pinned by tag, not digest, until Phase 10.

- Inviting an address that is already registered answers "in use", which reveals that it exists. Only signed-in staff who may invite can see it, and invitations are limited to 100 an hour.
- A stolen refresh token used within 10 seconds of its owner's refresh is not noticed. The window is needed for several tabs. Both stay in the same session until it is replaced or ended.
- Someone who has the password of an account that must have MFA, but has not set it up yet, can set it up first. The invitation link is the protection until then.
- Reads by staff are not audited, only changes and views of the mail queue. Support access to customer data gets its own rule in Phase 9.

## Order matters

Abuse controls are in Phase 9, but one spamming customer can put the server's IP address on blocklists within hours. Basic outbound limits should move into Phase 5.
