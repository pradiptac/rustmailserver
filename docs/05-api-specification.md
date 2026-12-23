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
| `/api/v1/domains/...` | Add, prove, check and delete domains, suspend, records at Cloudflare |
| `/api/v1/mailboxes/...` | Create, import, change and delete mailboxes, aliases, passwords, suspend |
| `/api/v1/forwarders/...` | Addresses that pass mail on |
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

### Domains

| Endpoint | Notes |
|---|---|
| `GET /domains` | Filters `status`, `customer`, `search` (part of the name) |
| `POST /domains` | `{"name": "example.com"}`, and `customer` unless the caller belongs to one. `409` if the customer has the domain already, is suspended, or has 50 unproven ones. Says nothing about other customers with the same name |
| `GET /domains/{id}` | With `records`: what to publish, and what was found |
| `DELETE /domains/{id}` | `204`. Without proof it is gone at once, otherwise `deleting` until the mail server has removed it. `409` while it has mailboxes or forwarding addresses; deleted mailboxes count until they are destroyed |
| `POST /domains/{id}/check` | `202`. Looks again within seconds |
| `POST /domains/{id}/suspend`, `/restore` | Not for the customer. Also while `deleting`, because mail works until the deletion is done. Effects in [08](08-stalwart-integration.md) |
| `POST /domains/{id}/cloudflare/preview` | `{"token": "..."}`. Changes nothing. Each record is `keep`, `add`, `conflict` with the existing ones, or `manual`: a conflict we do not resolve, because not all records can be shown or existing senders would be lost |
| `POST /domains/{id}/cloudflare/apply` | `token`, the `fingerprint` of the preview, and in `replace` the conflicts to resolve. All or nothing; `409` if DNS has changed since |

- **Status:** `pending` (waits for the proof, 30 days), `verified` (being set up), `active`, `suspended`, `deleting`. `name_taken` means: proven, but another customer has this domain, so the platform has to decide. It does not expire while the proof is there.
- **Records:** `missing`, `incorrect` (see `found`, for SPF also `suggestion`), `propagating` (one of two resolvers sees it), `verified`, `provider_failure` (nothing known yet). If lookups fail later, the last state stays and `failing_since` is set. `dns_ok` sums up the records for mail; it turns false when lookups have failed for 24 hours.
- **Sending:** `sending_since` is when SPF and all DKIM keys were right for the first time. Until then mailboxes of the domain cannot send; later faults do not stop them. `unknown_mailboxes` counts mailboxes that only the mail server knows; only the platform sees it.
- **Cloudflare token:** used for the one request and never stored or logged. It needs `Zone: Read` and `DNS: Edit` for this zone only.
- **Audit:** `domain.cloudflare_requested` is recorded before the request, `domain.cloudflare_failed` after a failure.
- **Limits per user:** 60 checks and 20 Cloudflare requests in 10 minutes; adding shares the limit for creating tenants.

### Mailboxes

| Endpoint | Notes |
|---|---|
| `GET /mailboxes` | Filters `status`, `customer`, `domain`, `import`, `search` (part of the address) |
| `POST /mailboxes` | `202`. `address` and `password`; if needed `display_name`, `quota_bytes` (1 GiB if absent, 10 MiB to 10 GiB) and `aliases`. The domain must be `active`. `409` if an address is taken, the customer, a reseller above it or the domain is suspended, or the customer has 200 mailboxes |
| `GET`, `PATCH /mailboxes/{id}` | `PATCH` changes `display_name` and `quota_bytes`, not below what the mailbox holds |
| `DELETE /mailboxes/{id}` | `202`. Closed at once, destroyed after 30 days. `?permanent=true` destroys it now, also one that is already deleted |
| `PUT /mailboxes/{id}/aliases` | Replaces the whole list, at most 20, in the domain of the mailbox. Taking one away needs the authority to lift every suspension that applies |
| `POST /mailboxes/{id}/password` | `202`. Mail programs are signed out within seconds, and app passwords and API keys of the mailbox are removed |
| `POST /mailboxes/{id}/suspend` | `{"reason": "billing"}`, `abuse` or `admin`. Also for the customer |
| `POST /mailboxes/{id}/restore` | Takes a deletion back, otherwise lifts the suspension. A mailbox that was suspended when it was deleted is suspended again |
| `POST /mailboxes/import` | `202`. `{"csv": "..."}`, see below |
| `GET /mailboxes/imports/{id}` | `total` and `done`: how many the mail server has |

- **Status:** `provisioning` (not on the mail server yet), `active`, `suspended`, `deleting` (can be restored until `purge_at`), `purging` (being destroyed).
- **`access`** says what the mailbox may do, with everything taken into account: `full`, `no_sending`, `blocked` or `refused`, see [09](09-provisioning-workflow.md#access). `domain_suspended` stops mail besides.
- **`pending`** is `true` until the mail server has the latest change. `used_bytes` is from the last check (`checked_at`), at most a day old while the server answers.
- **Only for the platform:** `last_error`, and `missing_since` when the mail server lost the mailbox.
- **Addresses:** letters, digits and single `.`, `_` or `-` in between, stored in lower case. No `+`, because the mail server delivers `name+anything` to `name`. A deleted mailbox keeps its addresses until it is destroyed.
- **Import:** a CSV file with a header row, separated by commas or semicolons: `address`, and if needed `name`, `password`, `quota_mb` and `aliases` (separated by spaces). At most 200 rows, all of one customer, because it can have no more mailboxes. All or nothing: `fields` names wrong cells as `row.column`, with the header as row 1. The form of all rows is checked first, then addresses, then passwords, so correcting one kind can reveal the next. Missing passwords are generated and appear only in this answer.
- **Limits per user:** 300 new mailboxes and forwarding addresses, 600 changes to them, 60 new passwords and 10 imports an hour. Lists share the limit of audit searches.
- **Audit:** `mailbox.created`, `.changed`, `.password_reset`, `.suspended`, `.restored`, `.deletion_requested`, `.deletion_cancelled`, `.deleted` and `.imported`. The customer sees who set a password.

### Forwarding addresses

| Endpoint | Notes |
|---|---|
| `GET /forwarders` | Filters `customer`, `domain`, `search` |
| `POST /forwarders` | `202`. `address` in an active domain, and one to five `destinations`, here or elsewhere. At most 20 per domain |
| `GET`, `PATCH /forwarders/{id}` | `PATCH` replaces all destinations |
| `DELETE /forwarders/{id}` | `204`. `deleting` until the mail server has removed it. Cannot be restored |

A destination cannot be a forwarding address of the same customer, so that mail makes one hop here at most. `pending` and `last_error` are as for mailboxes. Audit: `forwarder.created`, `.changed`, `.deletion_requested`, `.deleted`.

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
- **Idempotency:** `Idempotency-Key` (1 to 100 characters) is optional when creating mailboxes, imports and forwarding addresses. The same key returns what the first request created, an import without the passwords. `409` if it was used for something else: another address of a mailbox, another address or other destinations of a forwarding address, another number of rows of an import. Other differences are not noticed. Phase 6 requires the key where money moves.
- **Asynchronous work:** the answer is the resource itself; read it again until `pending` is `false`. There are no job IDs.
- **Someone else's resource is `404`,** not `403`, so that IDs cannot be probed.

## Planned groups

| Group | Phase | Main operations |
|---|---|---|
| `/plans`, `/subscriptions`, `/invoices`, `/payments`, `/wallet`, API keys | 6 | catalogue, renewals, webhooks, ledger, access for programs |
| `/mail-nodes` | 8 | register, maintenance, drain, migrate |
| `/usage`, `/monitoring`, `/abuse`, `/support` | 9 | reports, alerts, cases |
