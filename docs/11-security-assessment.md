# 11. Security assessment

Status: **done** is in the code and tested, **planned** has a phase.

| Threat | Control | Status |
|---|---|---|
| Tenant reads another tenant's data | Scoped repositories, matrix test, row-level security | Planned, 1 and 2 |
| Domain hijack: adding a domain someone else hosts here | Unique domain name; ownership marker, refused by the engine | Marker done; ownership proof planned, 4 |
| Control-plane key leaks | Cannot create administrators, read settings or act as another user; `SecretString`; no redirects, no proxies | Done |
| Key holder manages every mailbox | Unavoidable for this role. Private network now; `allowedIps` on the key and rotation in production | Partly; 10 |
| Recovery administrator left active | Removed by `dev-up.sh` and checked | Done |
| Passwords in logs | Bodies are never logged; log scan in the environment test | Done |
| Internal errors reveal details | Generic message, details only in the log | Done |
| Database takeover through the API | Runtime role without DDL; separate databases | Done |
| Audit tampering | Insert-only privileges | Privileges done; tables planned, 1 |
| Double spending | Row lock, unique reference, balance constraints | Planned, 6 |
| Forged or repeated payment webhook | Signature over the raw body, unique event ID | Planned, 6 |
| Outbound spam from one customer hurts everyone | Limits per sender and domain (`x:MtaOutboundThrottle`, `x:MtaQueueQuota`), signals, `FullyBlocked` | Planned, 9; **needed before the first external customer** |
| Credential stuffing | Delay per account and IP address, MFA | Planned, 1 |
| XSS in portals | React escaping, no raw HTML, strict CSP | Basic headers done; CSP planned, 7 |
| Malicious branding by a reseller | Colours from a validated list, no custom CSS, uploads re-encoded | Planned, 7 |
| Supply chain | Lock files, pinned Stalwart commit, `cargo audit` and `pnpm audit` in CI | Lock files done; audit planned, 1 |

## Accepted for now

- The API image contains all worker binaries. One image is simpler, and each process still has only the settings it needs.
- Development certificates are self-signed; the live test accepts them. The production client has no option to skip verification.
- Base images are pinned by tag, not digest, until Phase 10.

## Order matters

Abuse controls are in Phase 9, but one spamming customer can put the server's IP address on blocklists within hours. Basic outbound limits should move into Phase 5.
