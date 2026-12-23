# 05. API specification

The generated contract is served at `/api/v1/openapi.json`. This page fixes the conventions and lists the planned groups.

## Available now

| Endpoint | Purpose |
|---|---|
| `GET /health/live` | Process runs |
| `GET /health/ready` | PostgreSQL, Redis and mail engine answer; `503` names those that do not (without PostgreSQL that includes the mail engine when both share a server, as in development) |
| `GET /api/v1/openapi.json` | Contract |
| `/api/v1/auth/...` | Login, second factor, refresh, logout, forgotten password, invitation |
| `/api/v1/me/...` | Own user, sessions, login history, password, two-step verification |
| `/api/v1/users/...` | List, invite, rename, role, block, restore, reset MFA, end sessions |
| `GET /api/v1/audit-logs` | Search by action, actor, resource and time |

Handlers are registered through their OpenAPI description, so an endpoint missing from the contract cannot exist.

A sign-in returns `stage`: `active`, `mfa_pending` (send a code to `/auth/mfa/verify`) or `mfa_setup` (use `/me/mfa/setup` and `/me/mfa/confirm`). Until it is `active`, other endpoints answer `MFA_REQUIRED`.

Changing the password, setting up MFA and ending all other sessions replace the current session as well. The response carries the new tokens (`sign_in`, or the whole answer for the password).

## Conventions

- **Success:** `{"data": ...}`. Lists add `"page": {"next_cursor": "..."}`.
- **Error:** `{"error": {"code": "NOT_FOUND", "message": "..."}}`. `code` is stable, `message` is for people. Validation errors add `fields`. `RATE_LIMITED` comes with `Retry-After`.
- **Request ID:** `x-request-id` on every response and log line.
- **Pagination:** `?limit=50&cursor=...`, at most 200. Cursors, because offsets skip rows while data changes.
- **Filter and sort:** `?status=active&sort=-created_at`, from a fixed list per endpoint.
- **Idempotency:** `Idempotency-Key` is required on `POST` requests that create paid resources or move money. The same key with a different body is `409`.
- **Asynchronous work:** `202` with `{"data": {"job_id": "..."}}`; follow it at `/provisioning/jobs/{id}`.
- **Someone else's resource is `404`,** not `403`, so that IDs cannot be probed.

## Groups

| Group | Phase | Main operations |
|---|---|---|
| `/resellers`, `/customers` | 2 | CRUD, staff, suspend, restore |
| `/domains`, `/dns` | 4 | add, verify, records, check, suspend, delete |
| `/mailboxes`, `/aliases`, `/forwarders`, `/provisioning` | 5 | lifecycle, password, quota, CSV import, jobs |
| `/plans`, `/subscriptions`, `/invoices`, `/payments`, `/wallet` | 6 | catalogue, renewals, webhooks, ledger |
| `/mail-nodes` | 8 | register, maintenance, drain, migrate |
| `/usage`, `/monitoring`, `/abuse`, `/support` | 9 | reports, alerts, cases |

Provisioning exists only as a crate and tests today; its endpoints come with Phases 4 and 5.
