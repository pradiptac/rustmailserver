# 05. API specification

The generated contract is served at `/api/v1/openapi.json`. This page fixes the conventions and lists the planned groups.

## Available now

| Endpoint | Purpose |
|---|---|
| `GET /health/live` | Process runs |
| `GET /health/ready` | PostgreSQL, Redis and mail engine answer; `503` names those that do not (without PostgreSQL that includes the mail engine when both share a server, as in development) |
| `GET /api/v1/openapi.json` | Contract |

## Conventions

- **Success:** `{"data": ...}`. Lists add `"page": {"next_cursor": "..."}`.
- **Error:** `{"error": {"code": "NOT_FOUND", "message": "..."}}`. `code` is stable, `message` is for people. Validation errors add `fields`.
- **Request ID:** `x-request-id` on every response and log line.
- **Pagination:** `?limit=50&cursor=...`, at most 200. Cursors, because offsets skip rows while data changes.
- **Filter and sort:** `?status=active&sort=-created_at`, from a fixed list per endpoint.
- **Idempotency:** `Idempotency-Key` is required on `POST` requests that create paid resources or move money. The same key with a different body is `409`.
- **Asynchronous work:** `202` with `{"data": {"job_id": "..."}}`; follow it at `/provisioning/jobs/{id}`.
- **Someone else's resource is `404`,** not `403`, so that IDs cannot be probed.

## Groups

| Group | Phase | Main operations |
|---|---|---|
| `/auth` | 1 | login, MFA, refresh, logout, password reset, sessions |
| `/users`, `/audit` | 1 | users and roles; audit search |
| `/resellers`, `/customers` | 2 | CRUD, staff, suspend, restore |
| `/domains`, `/dns` | 4 | add, verify, records, check, suspend, delete |
| `/mailboxes`, `/aliases`, `/forwarders`, `/provisioning` | 5 | lifecycle, password, quota, CSV import, jobs |
| `/plans`, `/subscriptions`, `/invoices`, `/payments`, `/wallet` | 6 | catalogue, renewals, webhooks, ledger |
| `/mail-nodes` | 8 | register, maintenance, drain, migrate |
| `/usage`, `/monitoring`, `/abuse`, `/support` | 9 | reports, alerts, cases |

Provisioning exists only as a crate and tests today. It gets no endpoint until authentication exists.
