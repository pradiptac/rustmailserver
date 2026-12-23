# 05. API specification

The generated contract is served at `/api/v1/openapi.json`. This page fixes the conventions and lists the planned groups.

## Available now

| Endpoint | Purpose |
|---|---|
| `GET /health/live` | Process runs |
| `GET /health/ready` | PostgreSQL, Redis and mail engine answer; `503` names those that do not (without PostgreSQL that includes the mail engine when both share a server, as in development) |
| `GET /api/v1/openapi.json` | Contract |
| `/api/v1/auth/...` | Login, second factor, refresh, logout, forgotten password, invitation |
| `/api/v1/me/...` | Own user with name of the tenant, sessions, login history, password, two-step verification |
| `/api/v1/users/...` | List, invite, rename, role, permissions, block, restore, reset MFA, end sessions, cancel an invitation |
| `/api/v1/resellers/...` | List, create, read, edit, suspend, restore, close |
| `/api/v1/customers/...` | The same, and move |
| `/api/v1/mail-nodes/...` | State of the mail servers, messages waiting for delivery |
| `GET /api/v1/audit-logs` | Search by action, actor, resource and time |

Handlers are registered through their OpenAPI description, so an endpoint missing from the contract cannot exist.

A sign-in returns `stage`: `active`, `mfa_pending` (send a code to `/auth/mfa/verify`) or `mfa_setup` (use `/me/mfa/setup` and `/me/mfa/confirm`). Until it is `active`, other endpoints answer `MFA_REQUIRED`.

Changing the password, setting up MFA and ending all other sessions replace the current session as well. The response carries the new tokens (`sign_in`, or the whole answer for the password).

### Resellers and customers

Paths are below `/api/v1`.

| Endpoint | Notes |
|---|---|
| `GET /resellers` | Filters `status`, `parent`, `search` (part of the name) |
| `POST /resellers` | `kind` is `master` (platform only) or `reseller`. `parent` is a master; its own users may leave it out |
| `GET`, `PATCH /resellers/{id}` | `PATCH` changes name and contact; an absent field stays, empty text removes a contact. A reseller does not see the ID of its parent |
| `POST /resellers/{id}/suspend` | `{"reason": "billing"}`, `abuse` or `admin` |
| `POST /resellers/{id}/restore` | Also reopens a closed one |
| `POST /resellers/{id}/close` | `409` while it has open customers or resellers |
| `GET /customers` | Filters `status`, `reseller` (directly under it), `search` |
| `POST /customers` | `reseller` is the caller's own tenant if absent |
| `GET`, `PATCH /customers/{id}`, `POST .../suspend`, `/restore`, `/close` | As for resellers |
| `POST /customers/{id}/move` | `{"reseller": "<id>"}`, or `null` for the platform. The field must be present, so that a forgotten one moves nothing |

### Users of a tenant

| Endpoint | Notes |
|---|---|
| `GET /users?reseller=<id>` or `?customer=<id>` | Users of exactly this tenant, not of those below it. Both together are refused |
| `POST /users` | Also invites the first administrator of a new tenant |
| `PUT /users/{id}/permissions` | Replaces the whole list; an empty one removes all |
| `DELETE /users/{id}` | Cancels an invitation and frees the address. `409` once the user has accepted; block them instead |

### Mail nodes

| Endpoint | Notes |
|---|---|
| `GET /mail-nodes`, `GET /mail-nodes/{id}` | `state`, `down_since`, and `last_check` with time, response time, queue length or kind of failure |
| `GET /mail-nodes/{id}/queue` | `address` finds part of a sender or recipient in any case; `limit` as usual. Returns `messages`, `total` and `complete`. No cursor: the messages whose next attempt comes first. A search looks at 1,000 messages at most; `complete` is `false` if there were more, and a domain (`@example.org`) narrows it. Never subject or content |
| `POST /mail-nodes/{id}/queue/{message}/retry` | `204`. Next attempt now |
| `DELETE /mail-nodes/{id}/queue/{message}` | `204`. Removes the message for good; its sender is not told |

- **State:** `down` after three failed checks in a row, otherwise `up`. `unknown` without a check for two minutes, for example when the worker stopped, and until there is a success or a third failure after that. `down_since` reaches back 30 days at most.
- **Errors of the queue:** `404` message gone, also when it is to be cancelled, because then it may have been delivered, `409` being delivered right now or a node this API is not connected to, `503` no answer from the mail server.
- **Audit:** every request to the queue is recorded before the mail server is asked: `mail_queue.viewed` (with or without filter, not its text), `mail_queue.retry_requested`, `mail_queue.cancel_requested`. If a retry or cancellation fails, `mail_queue.request_failed` follows.
- **Limit:** 60 requests to the queue a minute per user.

Who may call what is in [07](07-authorization.md). Creating tenants is limited to 200 an hour per user; their lists share the limit of audit searches, 60 a minute.

## Conventions

- **Success:** `{"data": ...}`. Lists add `"page": {"next_cursor": "..."}`.
- **Error:** `{"error": {"code": "NOT_FOUND", "message": "..."}}`. `code` is stable, `message` is for people. Validation errors add `fields`. `RATE_LIMITED` comes with `Retry-After`.
- **Request ID:** `x-request-id` on every response and log line.
- **Pagination:** `?limit=50&cursor=...`, at most 200. Cursors, because offsets skip rows while data changes.
- **Filter and sort:** `?status=active&sort=-created_at`, from a fixed list per endpoint.
- **Idempotency:** `Idempotency-Key` is required on `POST` requests that create paid resources or move money. The same key with a different body is `409`.
- **Asynchronous work:** `202` with `{"data": {"job_id": "..."}}`; follow it at `/provisioning/jobs/{id}`.
- **Someone else's resource is `404`,** not `403`, so that IDs cannot be probed.

## Planned groups

| Group | Phase | Main operations |
|---|---|---|
| `/domains`, `/dns` | 4 | add, verify, records, check, suspend, delete |
| `/mailboxes`, `/aliases`, `/forwarders`, `/provisioning` | 5 | lifecycle, password, quota, CSV import, jobs |
| `/plans`, `/subscriptions`, `/invoices`, `/payments`, `/wallet` | 6 | catalogue, renewals, webhooks, ledger |
| `/mail-nodes` | 8 | register, maintenance, drain, migrate |
| `/usage`, `/monitoring`, `/abuse`, `/support` | 9 | reports, alerts, cases |

Provisioning exists only as a crate and tests today; its endpoints come with Phases 4 and 5.
