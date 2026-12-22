# 06. Authentication (Phase 1)

| Topic | Design |
|---|---|
| Passwords | Argon2id, 19 MiB, 2 iterations, 1 lane as a minimum; tuned on production hardware. Rehash at sign-in when parameters change. |
| Access token | JWT, 10 minutes, EdDSA, with `kid` for key rotation. Contains user and session ID, **no roles**, so a role change applies at once. |
| Refresh token | 256 random bits, 30 days, stored as SHA-256, replaced on every use. |
| Reuse detection | A used refresh token seen again revokes the whole session. A 10-second grace window covers two tabs refreshing together. |
| Browser storage | Refresh token in an `HttpOnly; Secure; SameSite=Strict` cookie limited to `/api/v1/auth`. Access token in memory. |
| CSRF | State-changing calls need the `Authorization` header, which another site cannot send. The refresh endpoint also checks `Origin`. |
| MFA | TOTP with replay protection and ten single-use recovery codes. **Mandatory** for `SUPER_ADMIN`, `MASTER_RESELLER` and `SUPPORT_AGENT`. |
| Lockout | Growing delay per account and per IP address. No permanent lock, which would let anyone lock out a customer. |
| Enumeration | Login and reset give the same answer and take the same time for unknown addresses. |
| Revocation | Session state cached in Redis for at most 30 seconds, with PostgreSQL as the authority. |
| API keys | `rm_live_<prefix>_<secret>`, hashed, scoped, optional network list. |

`MAILBOX_USER` is not a platform login: mailbox users authenticate against Stalwart. Portal features for them use Stalwart's own sign-in rather than a second copy of the password.

Mailbox passwords pass through the API to a worker exactly once. Because the job survives restarts, the password is stored encrypted in the job and erased when the job finishes. See [09](09-provisioning-workflow.md).
