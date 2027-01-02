# 05. API specification

The generated contract is served at `/api/v1/openapi.json`, and `resellermail-api openapi` prints it without needing any settings. Every operation has a unique `operationId` made of method and path, such as `post_customers_id_suspend`. [API.md](../API.md) lists every operation with its fields; it is made from the contract. This page has the conventions, the rules and the reasons.

## Available now

| Endpoint | Purpose |
|---|---|
| `GET /health/live` | Process runs |
| `GET /health/ready` | PostgreSQL, Redis and mail engine answer, and each has its state. `503` if one is down without which the API cannot work; without Redis it can (without PostgreSQL that includes the mail engine when both share a server, as in development) |
| `GET /api/v1/openapi.json` | Contract |
| `/api/v1/auth/...` | Login, second factor, refresh, logout, forgotten password, invitation, new email address |
| `/api/v1/me/...` | Own user with name of the tenant, sessions, login history, password, email address, two-step sign-in; contact of the own tenant |
| `GET /api/v1/summary`, `/search` | Figures for the first page, and the search at the top |
| `/api/v1/users/...` | List, invite, rename, role, permissions, block, restore, reset MFA, end sessions, cancel an invitation |
| `/api/v1/resellers/...` | List, create, read, edit, suspend, restore, close |
| `/api/v1/customers/...` | The same, and move |
| `/api/v1/domains/...` | Add, prove, check and delete domains, suspend, records at Cloudflare |
| `/api/v1/mailboxes/...`, `/aliases` | Create, import, change and delete mailboxes, aliases, passwords, suspend |
| `/api/v1/mailbox-password/...`, `/mailbox-recovery/...` | Without a sign-in: the owner of a mailbox chooses a password with a link or a code, see [below](#links-for-owners-of-mailboxes) |
| `/api/v1/forwarders/...` | Addresses that pass mail on |
| `/api/v1/lists/...` | Lists: one address for many mailboxes |
| `/api/v1/mail-names` | Entries the platform needs in its own DNS zone |
| `/api/v1/mail-nodes/...` | State of the mail servers, messages waiting for delivery |
| `/api/v1/plans`, `/prices`, `/subscriptions` | Catalogue, own prices, orders and changes |
| `/api/v1/wallets/...` | Balance, ledger, top-ups, corrections, credit limit |
| `/api/v1/payments`, `/payment-requests` | Money that arrived or is asked for, refunds |
| `/api/v1/invoices`, `/charges`, `/credit-notes`, `/billing-profiles`, `/tax-settings` | Tax documents and addresses |
| `/api/v1/brands/...`, `/brand`, `/subdomains`, `/me/brand` | Look and address of the portals |
| `/api/v1/me/support`, `/me/support-contact` | Whom to ask for help |
| `/api/v1/api-keys` | Access for programs |
| `/api/v1/selling-webhook/...` | Where the portal that sells is told what happened here |
| `POST /api/v1/webhooks/razorpay` | Notifications of the payment provider |
| `GET /api/v1/audit-logs` | Search by category, action, actor, resource, tenant and time |
| `GET /api/v1/audit-logs/export` | The same as [a file](#files) |

Handlers are registered through their OpenAPI description, so an endpoint missing from the contract cannot exist.

A sign-in returns `stage`: `active`, `mfa_pending` (send a code to `/auth/mfa/verify`) or `mfa_setup` (`/me/mfa/setup/email-code`, then `/me/mfa/setup` with that code as `email_code`, then `/me/mfa/confirm`). Until it is `active`, other endpoints answer `MFA_REQUIRED`.

Some routes need [the own password once more](06-authentication.md#the-own-password-once-more): send `confirm` with `password` and, with two-step sign-in, `code`. Routes with `DELETE` or without other fields take it as a JSON body as well. First try without it: for ten minutes after the last time it is not needed. `401 NETWORK_NOT_ALLOWED` means that the company does not allow this network; a new token does not help.

`GET`, `PUT /customers/{id}/sign-in-rules/portal` and `/resellers/{id}/sign-in-rules/portal`: [the rules of a company](06-authentication.md#rules-of-a-company). `PUT` takes `two_step` (`"optional"` or `{"required_from": time}`), `networks` and `confirm`. The answer also says how many people there are, how many have no two-step sign-in, and whether your own address is covered.

Changing the password, setting up MFA and ending all other sessions replace the current session as well. The response carries the new tokens (`sign_in`, or the whole answer for the password).

### First page and search

Both need a complete session; API keys are refused.

- **`GET /summary`** returns `kind` and one block for each subject: `resellers`, `customers`, `domains`, `mailboxes`, `subscriptions`, `payments_this_month`, `wallet`, `mail_nodes`, `mail_moves`, `mail_names`, and for customers `usage` and `subscription`. A block is `null` if it does not apply to the caller or the permission for its data is missing.
- **`domains.problems`** counts active domains with `dns_ok: false`. Suspended and pending ones have their own figures.
- **`mail_moves` and `mail_names`** need `mail-nodes:read`. `mail_moves` has `planned`, `running` (`copying`, `closing`, `redirecting`) and `waiting_for_worker` (those with `waits_for_worker`). `mail_names.problems` counts what `GET /mail-names?problems=true` lists.
- **`subscriptions.renewals_in_7_days`** is a number without an amount: prices, tax and ordered changes of each one would have to be worked out.
- **Months** begin at midnight in India. `payments_this_month` has what was used for its purpose, before refunds.
- **`GET /search?q=`** (2 to 200 characters) returns up to 5 `resellers`, `customers`, `domains` and `mailboxes`: first those that begin with the text, then the newest. A list is empty as well without the permission.
- **Limits per user:** 120 summaries and 60 searches a minute. The search shares its limit with lists that have a search text.

### Own data

Not for API keys.

| Endpoint | Notes |
|---|---|
| `PATCH /me` | `display_name` |
| `POST /me/email` | `202`. `email` and `current_password`. Sends a link to the new address and a notice to the old one, see [06](06-authentication.md) |
| `POST /auth/email/confirm` | `204`. `token` from the link `confirm-email#token=...` |
| `GET`, `PATCH /me/tenant` | For administrators of a reseller or customer, others get `403`. `PATCH` changes `contact_email` and `contact_phone`. Also `kind`, `name`, `direct` (buys from the platform), and for customers `billing_state` (`paid`, `unpaid`, `none`, `exempt`) and `billing_blocked` |

`GET /me` has `direct` too; it is `null` for the platform.

### Resellers and customers

Paths are below `/api/v1`.

| Endpoint | Notes |
|---|---|
| `GET /resellers` | Filters `status`, `parent`, `search` (part of the name) |
| `POST /resellers` | `kind` is `master` (platform only) or `reseller`. `parent` is a master; its own users may leave it out |
| `GET`, `PATCH /resellers/{id}` | `PATCH` changes name and contact; an absent field stays, empty text removes a contact. A reseller does not see the ID of its parent |
| `POST /resellers/{id}/suspend` | `{"reason": "billing"}`, `abuse` or `admin` |
| `POST /resellers/{id}/restore` | Also reopens a closed one |
| `POST /resellers/{id}/close` | `409` while it has open customers or resellers. With an API key only if [another portal sells](#plans-from-another-portal), also for customers |
| `GET /customers` | Filters `status`, `reseller` (directly under it), `search` |
| `GET /customers/export` | The list of customers as [a file](#files), with domains, mailboxes and storage |
| `POST /customers` | `reseller` is the caller's own tenant if absent |
| `GET`, `PATCH /customers/{id}`, `POST .../suspend`, `/restore`, `/close` | As for resellers |
| `POST /customers/{id}/erase` | `202`. Only the platform, only when it is closed and has no domain, mailbox or forwarding address. `name` as shown and `reason`. Cannot be taken back. `erased_at` says when it was done |
| `POST /customers/{id}/move` | `{"reseller": "<id>"}`, or `null` for the platform. The field must be present, so that a forgotten one moves nothing |

**Totals and shares,** if another portal sells (`BILLING_ELSEWHERE=on`; otherwise `409`). All of them also with an API key. What counts is in [13](13-billing.md#totals-and-shares).

| Endpoint | Notes |
|---|---|
| `GET /resellers/{id}/total` | Plan, `mailboxes`, `storage_bytes`, what is `given` away, `blocked`. `404` without one |
| `PUT /resellers/{id}/total` | `plan`, `mailboxes`, `storage_bytes`. The platform with `plans:assign`; a master for a reseller right below it, without `plan` or with its own |
| `DELETE /resellers/{id}/total` | `409` while somebody has a part of it. Twice is fine |
| `GET /resellers/{id}/shares` | Who has which part, and what each uses |
| `PUT /customers/{id}/share` | `mailboxes`, `storage_bytes`. Needs `customers:manage` |
| `DELETE /customers/{id}/share` | Nobody can send then; mail is kept and still arrives |

### Users of a tenant

| Endpoint | Notes |
|---|---|
| `GET /users` | Filters `status`, `role`, `search` (name or address), and `reseller` or `customer`: users of exactly this tenant, not of those below it. Both together are refused |
| `GET /roles` | The roles you can give in your tenant, or in that of `reseller` or `customer`, each with the `permissions` you can add |
| `GET /users/{id}/permissions` | `granted`, and `grantable`: what `PUT` accepts from you. Empty if you cannot change this user |
| `POST /users` | Also invites the first administrator of a new tenant |
| `PUT /users/{id}/permissions` | Replaces the whole list; an empty one removes all |
| `DELETE /users/{id}` | Cancels an invitation and frees the address. `409` once the user has accepted; block them instead |

### Domains

| Endpoint | Notes |
|---|---|
| `GET /domains` | Filters `status`, `customer`, `reseller`, `search` (part of the name), `problems=true` (active, but DNS records are wrong or missing), `being_prepared=true`, `customer_active=true` (without those of suspended and closed customers), and `mail_node`, which needs `mail-nodes:read` (otherwise `403`, whether there is such a server or not) |
| `POST /domains` | `{"name": "example.com"}`, and `customer` unless the caller belongs to one. `409` if the customer has the domain already, is suspended, has 50 unproven ones, or has all domains of its plan. Says nothing about other customers with the same name |
| `PUT /domains/{id}/mail-node` | `{"mail_node": id or null}`, only `SUPER_ADMIN`: the server on which the domain is to be placed. `409` once it is on one |
| `GET /domains/{id}` | `being_prepared`: proven, and waiting for a mail server with room; the owner has nothing to do. `moving`: closed while it goes to another server, see [Moves](#moves-between-mail-servers); mailboxes and forwarding addresses have this field as well. With `records`: what to publish, and what was found. `recommended`: optional SRV records with which mail programs find their servers; nothing depends on them |
| `DELETE /domains/{id}` | `204`. Without proof it is gone at once, otherwise `deleting` until the mail server has removed it. `409` while it has mailboxes or forwarding addresses; deleted mailboxes count until they are destroyed. `409` too while it has second names |
| `PUT /domains/{id}/main` | `{"main": id}`: makes the domain a second name of another one of the same customer. `422` for a domain that is not there for this customer; `409` if either is not active, on another mail server, about to move, or already part of such a pair the other way round |
| `DELETE /domains/{id}/main` | Ends that. Its names of the main domain go, mail stays, and so does a suspension |
| `PUT /domains/{id}/catch-all` | `{"mailbox": id}`: mail to unknown names goes to this active mailbox of the domain. `409` for a second name, which follows its main domain |
| `DELETE /domains/{id}/catch-all` | Unknown names are refused again |
| `POST /domains/{id}/check` | `202`. Looks again within seconds |
| `POST /domains/{id}/suspend`, `/restore` | Not for the customer. Also while `deleting`, because mail works until the deletion is done. Effects in [08](08-stalwart-integration.md) |
| `POST /domains/{id}/cloudflare/preview` | `{"token": "..."}`. Changes nothing. Each record is `keep`, `add` (`existing` then shows an earlier value of ours that goes), `conflict` with the existing ones, or `manual`: a conflict we do not resolve, because not all records can be shown or existing senders would be lost |
| `POST /domains/{id}/cloudflare/apply` | `token`, the `fingerprint` of the preview, and in `replace` the conflicts to resolve. All or nothing; `409` if DNS has changed since |

- **Status:** `pending` (waits for the proof, 30 days), `verified` (being set up), `active`, `suspended`, `deleting`. `name_taken` means: proven, but another customer has this domain, so the platform has to decide. It does not expire while the proof is there.
- **Records:** `missing`, `incorrect` (see `found`, for SPF also `suggestion`), `propagating` (one of two resolvers sees it), `verified`, `provider_failure` (nothing known yet). If lookups fail later, the last state stays and `failing_since` is set. `dns_ok` sums up the records for mail; it turns false when lookups have failed for 24 hours.
- **Sending:** `sending_since` is when SPF and all DKIM keys were right for the first time. Until then mailboxes of the domain cannot send; later faults do not stop them. `unknown_mailboxes` counts mailboxes that only the mail server knows; only the platform sees it.
- **`mail_arrives`:** where mail of other customers of the platform goes: `here`, `elsewhere` (to the MX of another provider, like all other mail) or `split`: the MX names another provider, but such mail already comes here. `split` is a warning and ends with the upgrade of the mail server or the change of the MX.
- **Second names:** `main_domain` (`id`, `name`), and `second_domains` for a single domain. No new addresses in a second name: `409`.
- **`catch_all`:** `mailbox`, `address` and `works`, which is `false` while the mailbox is suspended or deleted.
- **Cloudflare token:** used for the one request and never stored or logged. It needs `Zone: Read` and `DNS: Edit` for this zone only.
- **Audit:** `domain.main_changed` and `domain.catch_all_changed` with old and new value. `domain.cloudflare_requested` is recorded before the request, `domain.cloudflare_failed` after a failure.
- **Limits per user:** 60 checks and 20 Cloudflare requests in 10 minutes; adding shares the limit for creating tenants.

### Mailboxes

| Endpoint | Notes |
|---|---|
| `GET /mailboxes` | Filters `kind` (`person`, `shared`), `status`, `customer`, `reseller`, `domain`, `import`, `search` (part of the address), `nearly_full=true` (80% or more), `absence=true` (an automatic reply is set, also one that waits for its first day), `awaiting_password=true` (the owner has not chosen a password yet), `two_step` (`on`, `missing`, `locked`, `exempt`), `unused_since` (a day in India: active mailboxes of persons, older than that day, that nobody has signed in to since. `422` with the first day that is possible if the mail log does not go back that far. Only then `last_sign_in_at` is filled; it is `null` if nobody has signed in since the log began. It needs `mail-log:read` too, otherwise `403`, and each customer reads in its audit log who asked) |
| `GET /mailboxes/export` | The same as [a file](#files) |
| `POST /mailboxes` | `202`. `address`, and either `password` or `invite`, see [below](#links-for-owners-of-mailboxes); if needed `display_name`, `quota_bytes` (1 GiB if absent, at least 10 MiB, at most what the plan allows), `aliases` and `allowed`. The domain must be `active`. `409` if an address is taken, [with who has it](#an-address-that-is-taken), the customer, a reseller above it or the domain is suspended, or the subscription does not include another mailbox |
| `GET`, `PATCH /mailboxes/{id}` | `PATCH` changes `display_name`, `quota_bytes`, not below what the mailbox holds, `allowed`, `two_step_exempt` and `networks_exempt` |
| `DELETE /mailboxes/{id}` | `202`. Closed at once, destroyed after 30 days. `?permanent=true` destroys it now, also one that is already deleted; it then stays `purging` for 15 to 30 minutes, until its address is free. `?release_address=true` gives its address and aliases to others, also for one that is already deleted; not together with `permanent`. `409` while the mailbox or its customer is blocked for abuse, and while a move of the domain is planned or running. Giving an address away is also `409` while somebody signs in to a portal with it |
| `POST /mailboxes/{id}/address` | `202`. `{"address": "..."}`: another address in the same domain. The old one stays as an alias, and signing in with it goes on. At most 3 times in 30 days. `409` if the address is taken, the subscription has no room for the old one as an alias, the mail server does not have the mailbox yet, or a move of the domain is planned or running |
| `PUT /mailboxes/{id}/aliases` | Replaces the whole list, in the domain of the mailbox. Taking one away needs the authority to lift every suspension that applies. An alias is free for others at once, with the mail that still waits for it. One that was once the address of the mailbox is free only after 15 to 30 minutes, and not before mail that waits for it is gone. `409` while somebody signs in to a portal with a name that would go |
| `GET /aliases` | Across all mailboxes. Filters `customer`, `reseller`, `domain`, `search`. The `id` is only for paging: it changes with each `PUT` |
| `POST /mailboxes/{id}/password` | `202`. Mail programs are signed out within seconds, and app passwords and API keys of the mailbox are removed. Two-step sign-in stays, unless `remove_two_step` is `true`. The private address goes, unless `keep_recovery` is `true` and it is older than 30 days. If somebody outside the customer does it, the administrators of the customer get an email. Needs `confirm` |
| `POST`, `DELETE /mailboxes/{id}/invitation` | `202`, `200`. Sends the owner a link to choose a password, or shows it; cancels it. `POST` needs `confirm`. See [below](#links-for-owners-of-mailboxes) |
| `DELETE /mailboxes/{id}/recovery` | `200`. Removes the private address with which the owner can replace a forgotten password. The owner is told |
| `GET`, `PUT /customers/{id}/sign-in-rules/mailboxes` | `{"two_step_days": 14, "networks": ["203.0.113.0/24"]}`, see [below](#two-step-sign-in-and-networks-of-mailboxes) |
| `POST /mailboxes/{id}/two-step/link` | `202`. `{"email": "..."}` or `{"link": true}`: a link with which the owner sets up two-step sign-in, also again after a lost phone. Once, 24 hours, only together with the password. With `link` the answer has `security_link`, only this once. The owner is told |
| `GET`, `PUT /customers/{id}/password-help` | `{"enabled": true}`: whether owners of the customer's mailboxes can replace a forgotten password themselves. On at first |
| `GET /mailboxes/{id}/connection` | What to enter in a mail program: `username`, `servers` (IMAP, POP3 and two for SMTP, each with port and `encryption`: `tls` from the start, or `starttls`), `webmail_url` under the customer's brand. The host is the permanent name of the domain once it works, otherwise that of its mail server |
| `GET /mailboxes/{id}/app-passwords` | `items` (`kind`: `app_password` or `api_key`, `description`, `created_at`, `expires_at`), `two_step`, `checked_at`, `checking`, `revoking`. Never a secret |
| `DELETE /mailboxes/{id}/app-passwords` | `202`. Removes them all. The password of the mailbox stays |
| `GET`, `PUT /mailboxes/{id}/members` | Who can open a shared mailbox, at most 20 people of its domain. `PUT` replaces all; none is allowed. `active: false` is somebody suspended or deleted, who comes back when restored. `409` for the mailbox of a person |
| `GET /mailboxes/{id}/memberships` | The shared mailboxes and lists that a mailbox belongs to, and in `catch_all` the domain whose mail to unknown names it gets |
| `GET /mailboxes/{id}/absence` | The [automatic reply](09-provisioning-workflow.md#automatic-replies) with its text, or `null`. One that has ended can be read for 30 days. Needs `mailboxes:manage` |
| `PUT /mailboxes/{id}/absence` | `202`. `subject` (at most 200 characters and 511 bytes), `text` (at most 2,047 bytes), if needed `starts_at`, `ends_at` (at most a year after the start) and `replace_filters`. Replaces the whole reply, also one that the owner has set. `409` for a shared or deleted mailbox |
| `DELETE /mailboxes/{id}/absence` | `202`. Ends it now, and the owner's filters come back |
| `POST /mailboxes/{id}/suspend` | `{"reason": "billing"}`, `abuse` or `admin`. Also for the customer |
| `POST /mailboxes/{id}/restore` | Takes a deletion back, otherwise lifts the suspension. A mailbox that was suspended when it was deleted is suspended again. If its address was given away, it gets it back; if somebody else has it by now, `409` with the code `ADDRESS_TAKEN`, and `{"address": "..."}` gives it another one |
| `POST /mailboxes/{id}/handover` | `202`. Somebody has left: `{"members": ["<id>"], "old_mail": true, "reason": "...", "display_name": "..."}`. Needs `confirm`. An API key needs none, but cannot do it with `old_mail`. Closes the mailbox and gives its address and aliases to a new shared mailbox with 1 to 20 people of the domain. An automatic reply ends for good, and so do an invitation and all links of the owner, who is told at the private address. Meanwhile a new password, an invitation or an automatic reply is `409`. `old_mail` copies the old mail there and needs a `reason` of 5 to 500 characters, which stays in the audit log. `409` for a shared or deleted mailbox, one that is blocked for abuse or handed over already, one whose address or alias is a sign-in address of a portal, while an import has not ended or a move of the domain is planned or running, and if the subscription has no room: the closed mailbox counts until it is deleted |
| `DELETE /mailboxes/{id}/handover` | `202`. `{"address_for_shared": "..."}`: the person gets the address and aliases back, and the shared mailbox goes on under this one, with all its mail. If old mail was copied, the person has no password any more: `awaiting_password` is `true`. `409 ADDRESS_TAKEN` if the shared mailbox was destroyed or has given the address away, and somebody else has it: then `"address": "..."` names another one for the person. While the shared mailbox still has it, `address` is refused with `422` |
| `POST /mailboxes/bulk` | One action for 1 to 100 mailboxes: `suspend`, `restore`, `delete` or `change`, see below |
| `POST /mailboxes/import` | `202`. `{"csv": "..."}`, see below |
| `GET /mailboxes/imports/{id}` | `total` and `done`: how many the mail server has |

- **Status:** `provisioning` (not on the mail server yet), `active`, `suspended`, `deleting` (can be restored until `purge_at`), `purging` (being destroyed; its mail is gone soon, and its address stays taken for 15 to 30 minutes).
- **`access`** says what the mailbox may do, with everything taken into account: `full`, `no_sending`, `blocked` or `refused`, see [09](09-provisioning-workflow.md#access). `domain_suspended` stops mail besides.
- **`address_releasing`, `address_released`:** the address was asked to be given away, and others can have it now. `address` still says what it was. In between are usually 15 to 30 minutes, because the mail server may still be receiving mail that somebody began to send before. If mail from other servers still waits for the address, it takes until that is gone, which can be days: whoever has the address next must not get it.
- **`address_with`, `address_taken`:** only for a mailbox that has given its address away. `address_with` is the mailbox that has it now, also as an alias: `mailbox`, `address` (its own), `display_name`, `kind`. `address_taken` is `true` as long as nobody new can have the address: then a mailbox, a list or a forwarding address has it, or it is just being freed again.
- **`handed_over`:** `null`, or `to` (the shared mailbox), `address` (the one it has today), `at` and the state of the copy in `old_mail`: `none`, `waiting`, `copying`, `done`, `failed`. `copied` and `total` count messages. `unreadable` are those that were encrypted for the person: they are copied, but nobody else can read them. `old_mail_problem` says why it failed: `encrypted`, `full`, `shared_deleted`, `messages_refused` (all others were copied), `other`. `restore` of a deleted one takes only the deletion back.
- **`came_from`:** for a shared mailbox that got the address of somebody who left: the `mailbox` of that person, its `address` and `display_name`, and `at`. `null` once that cannot be taken back: it was, or the other mailbox is deleted.
- **`pending`** is `true` until the mail server has the latest change. `used_bytes` is from the last check (`checked_at`), at most a day old while the server answers, and an hour from 75% on.
- **`allowed`:** `imap`, `pop3`, `manage_sieve` (filters from mail programs) and `sending`. Only the fields that are sent change. Sending covers mail programs and webmail. IMAP and POP3 do not concern the webmail. **Every change closes all open connections of the mailbox.** `access` applies besides, and the choice stays when a suspension ends. POP3 is off for new mailboxes: most programs that use it take the mail off the server, which people notice when it is missing elsewhere. Mailboxes from before this choice existed keep it.
- **`absence`** is `null`, or `enabled`, `state`, `paused`, `starts_at` and `ends_at` of the automatic reply. `state`: `waiting`, `on`, `ended`, `own_filters` (nothing is on, because the owner has filters and `replace_filters` was `false`) or `failed` (the mail server does not take it; it is tried again). `paused` is `true` while the mailbox may not send: then nobody is answered. If somebody outside the customer sets or ends a reply, the administrators of the customer get an email.
- **App passwords** are created by the owner on the page "Security of my mailbox". The list is what the worker saw at `checked_at`. Asking for it starts a new look if that is older than a minute: `checking` is `true` until then, so ask again after a few seconds.
- **`two_step`** is `on`, `off`, or `unknown` until the first look; `null` for a shared mailbox. `two_step_due_at`: until when the owner has time. `two_step_locked`: that is over, and the password alone opens nothing.
- **Only for the platform:** `last_error`, and `missing_since` when the mail server lost the mailbox.
- **Addresses:** letters, digits and single `.`, `_` or `-` in between, stored in lower case. No `+`, because the mail server delivers `name+anything` to `name`. A deleted mailbox keeps its addresses until it is destroyed.
- **Shared mailboxes** are made with `"kind": "shared"` and `members`, without a `password` (`422` with one). `POST .../password`, both `.../app-passwords` and `.../connection` answer `409`: people open them with their own sign-in. Of `allowed` only `sending` can be chosen; off means that nobody writes as this address. Every member can read, answer and delete everything.
- **Import:** a CSV file with a header row, separated by commas or semicolons: `address`, and if needed `name`, `password`, `quota_mb`, `aliases` (separated by spaces) and `invite` (another address of the person, which gets a link instead of a password). At most 200 rows, all of one customer. All or nothing: `fields` names wrong cells as `row.column`, with the header as row 1. The form of all rows is checked first, then addresses, then passwords, so correcting one kind can reveal the next. Missing passwords are generated and appear only in this answer.
- **Many at once:** `{"mailboxes": [id, ...], "action": "suspend", "reason": "admin"}`. `reason` is only for `suspend`, and `admin` if absent. `change` has `{"change": {"quota_bytes": ..., "allowed": {...}}}`, without names. The answer is `200` with `results` in the order of the request: `mailbox`, `address`, `ok`, and `error` with `code` and `message`. Each mailbox is checked, changed and audited by itself, as with the request for one, so what fails for one is done for the others. One of another customer is `NOT_FOUND`, like one that does not exist. Each counts in the limit of an hour. If that is reached on the way, the rest is `RATE_LIMITED`; if 20 seconds are over or something of ours failed, the rest is `SERVICE_UNAVAILABLE`. Both were not touched, and the same request can be sent again. Deleting for good, giving an address away and new passwords are not possible here; a deleted mailbox whose address somebody else has by now is `ADDRESS_TAKEN` and gets another one by itself. Administrators of the customer get an email when several are deleted.
- **Limits per user:** 300 new mailboxes and forwarding addresses, 600 changes to them, 60 new passwords and 10 imports an hour. Lists have a limit of 300 a minute; with a search text it is 60.
- **Audit:** `mailbox.created`, `.changed`, `.password_reset` (with whether two-step sign-in was removed), `.app_passwords_revoked`, `.suspended`, `.restored`, `.deletion_requested`, `.deletion_cancelled`, `.deleted` `.members_changed` (with the addresses of who came and who went) `.imported`, `.absence_set` and `.absence_ended` (with who or what ended it, never with the text). The customer sees who set a password.

### Mail rules of a company

| Endpoint | Notes |
|---|---|
| `GET /customers/{id}/mail-rules` | Footer, kinds of attachments, protected names, strictness of the spam filter, and how many senders, mailboxes and copies there are. `state`: `active` on every mail server, `pending` for some seconds, `waiting` while a mail server is not ready or does not answer. `may_change` is false from above |
| `PUT /customers/{id}/mail-rules` | The whole document. Only an administrator of the company itself, or its key: whoever is above would change what people of the company write and get |
| `POST /customers/{id}/mail-rules/off` | `part`: `footer`, `attachments`, `names`, `spam`, `senders` or `copies`. Also from above, if a rule stops mail; then the administrators get an email |
| `GET`, `POST /customers/{id}/mail-rules/senders`, `DELETE .../{sender}` | `kind` `blocked` or `allowed`. An address, or `@` and a domain. At most 500 of each (`409`). Own addresses are refused |
| `PATCH /mailboxes/{id}` with `inside_only` | `409` while strangers can reach it through a list or a forwarding address, and the other way round for lists and forwarding addresses |
| `GET`, `PUT /mailboxes/{id}/copies` | Up to three supervisors. Only a signed-in administrator of the company, with the own password once more and `staff_told`. No key, nobody from above. The owner gets an email at the beginning, at each change and at the end, and sees it on "Security of my mailbox" |

### Two-step sign-in and networks of mailboxes

- **`two_step_days`** (3 to 30, `null`: do not ask) is the time that each owner has, from the moment of the rule or of the new mailbox. Then the mailbox is locked: nobody signs in with the password, mail arrives, app passwords from before go on. It opens as soon as the owner has set it up, or is exempt, or the rule ends. Another number of days gives everybody who is not locked the new time.
- **`networks`**: at most 20, no `/0`. They apply to the password and to every app password. Empty: from everywhere.
- **The answer** counts `people`, `set_up`, `missing`, `locked`, `exempt` and `networks_exempt`.
- **`two_step_exempt: false`** gives the owner the whole time once more.
- **The own password** (`confirm`, else `403 CONFIRMATION_NEEDED`) is needed for the rule, for turning an exemption on and for `two-step/link`: an open portal that somebody finds must not be a way into the mailboxes. So an API key cannot do these.
- **`remind`** as an action of `POST /mailboxes/bulk` sends the reminder now, at most once a day for each mailbox.
- **Audit:** `sign_in_rules.mailboxes_changed`, `mailbox.locked`, `.unlocked`, `.two_step_link`, `.two_step_set`, `.two_step_off`, `.app_password_created`, `.app_password_removed`, `.password_changed_by_owner`, never with a secret.

**The page of owners** has no account and no token: `POST /mailbox-security/open` with `address`, `password` and, with two-step sign-in, `code` or `recovery_code` sets a cookie for 15 minutes. It answers after at least a second, with `INVALID_CREDENTIALS` for whatever is wrong and `MFA_REQUIRED` if only the code is missing. `409` with the right password means that two-step sign-in was just set up and the mail server does not have it yet: a few seconds. Why each step needs what it needs is in [06](06-authentication.md#security-of-my-mailbox).

| Endpoint below `/mailbox-security` | Notes |
|---|---|
| `GET /` | The state: `two_step`, `asked`, `locked`, `app_passwords`, `recovery_codes_left`, `pending`, and `proof`: what is needed before two-step sign-in is set up (`none`, `code`, `private`, `mailbox`, `administrator`) |
| `POST /link`, `/close` | Looks at a link without using it; signs out |
| `POST /two-step/link` | `202`. Sends the owner the link that `proof` asks for |
| `POST /two-step/begin`, `/two-step/confirm` | `password`, and `code` or a link before; gives `secret` and `url` for the app. Then the first `code` of the app: 10 `recovery_codes`, shown once |
| `POST /two-step/remove`, `/recovery-codes` | `password` and `code`. The first is `409` while the company asks |
| `POST /app-passwords` | `201`. `description`, `days`, `password`, `code`. The password is shown once. Takes some seconds |
| `DELETE /app-passwords`, `/app-passwords/{id}` | All, or one |
| `POST /password` | `password`, `code`, `new_password`. App passwords and all other sign-ins end |

### An address that is taken

A new mailbox, alias, list or forwarding address, and another address for a mailbox, get `409` with `CONFLICT` if somebody has the address. `fields.address` or `fields.aliases` says who, for the people who manage the mailboxes of this customer anyway, and `message` says the same:

- `rv-bina@example.com is the address of Bina Roy.`, or whose alias it is, or that it is a shared mailbox, a list or a forwarding address.
- `... belongs to a deleted mailbox. To give it to somebody new, open that mailbox and choose “Use the address again”.`
- `... is being freed. This usually takes 15 to 30 minutes.`

Of several aliases, three are explained and the others counted. An import has the same texts in its cells. If a mailbox cannot have its own address back, the code is `ADDRESS_TAKEN`, with the same text in `fields.address`. For an `address_for_shared` that is taken it is `422`.

### Links for owners of mailboxes

A person who owns a mailbox has no account in the portals. A link or a code is the proof instead. The reasons for each rule are in [06](06-authentication.md#owners-of-mailboxes).

**For administrators,** with `mailboxes:manage`. Changes need a person: an API key gets `401`, except for `POST /mailboxes` and the import. `409` for a shared mailbox and while the domain moves.

- **`invite`** is `{"email": "ravi@gmail.com"}` or `{"link": true}`. With `link`, the answer has `invitation_link`, only this once. The mailbox gets a random password that nobody knows.
- **`POST /mailboxes/{id}/invitation`** takes the same, and `lock`. Without it, the present password works until the owner has chosen a new one. With it, the password and all app passwords end at once. An earlier invitation stops working. A shown link is told to the owner, because whoever sees it can open the mailbox; if somebody outside the customer does it, its administrators get an email too.
- **Fields of a mailbox:** `awaiting_password`; `invitation` with `sent_to` (`null` if it was shown), `expires_at` and `expired`; `recovery` with `email_hint` (`r•••@gmail.com`, never the whole address) and `usable_from`.
- **Limits:** a customer can send 200 invitations a day and as many more as its plan has mailboxes; one address gets 20 a day from all customers together. Then `409`.
- **Audit:** `mailbox.invited`, `.invitation_cancelled`, `.password_chosen`, `.password_recovered`, `.recovery_set`, `.recovery_removed` and `customer.password_help_changed`, with hints instead of addresses.

**Without a sign-in.** All are `POST`, so that no token is in an address.

| Endpoint | Notes |
|---|---|
| `/mailbox-password/open` | `token`. For whom it is: `address`, `purpose` (`invite`, `reset`), `product`, `webmail_url`, `expires_at`, and `sent_to_hint` if the address of the invitation may help later |
| `/mailbox-password/set` | `204`. `token`, `password`, and `keep_recovery` to keep that address |
| `/mailbox-password/forgot` | Always `202`. `address`. Sends a code to the private address, if there is one that works. Sets a cookie |
| `/mailbox-password/code` | `address`, `code`, in the same browser. A `token` for the two above |
| `/mailbox-recovery/request` | Always `202`. `address`. Sends a link **into** the mailbox. While the company asks for two-step sign-in and it is not set up, the email says to do that first, and `open`, `change` and `confirm` answer `409` |
| `/mailbox-recovery/open` | `token`. `address`, `purpose` (`address`, `confirm`, `undo`), `email_hint` |
| `/mailbox-recovery/change` | `202`. `token`, `email`. Sends a link to the new address |
| `/mailbox-recovery/confirm` | `200` with `email_hint` and `usable_from`. The new address counts, after 7 days if somebody used the mailbox before |
| `/mailbox-recovery/undo` | `204`. The address from before is back |

A wrong, used or expired link is `422` with `INVALID_LINK`, a code `INVALID_CODE`; the answer never says which. `409`: the mailbox is closed at the moment, or its domain moves; the link stays good.

### Forwarding addresses

| Endpoint | Notes |
|---|---|
| `GET /forwarders` | Filters `kind` (`forwarder`, `list`), `customer`, `reseller`, `domain`, `search` |
| `POST /forwarders` | `202`. `address` in an active domain, and one to five `destinations`, here or elsewhere. How many per domain, the plan says |
| `GET`, `PATCH /forwarders/{id}` | `PATCH` replaces all destinations |
| `DELETE /forwarders/{id}` | `204`. `deleting` until the mail server has removed it. Cannot be restored |

`automatic: true` marks `postmaster@` and `abuse@` that the platform keeps, see [09](09-provisioning-workflow.md#postmaster-and-abuse). They cannot be deleted (`409`). `PATCH` makes one the customer's own, and creating a mailbox, alias or forwarding address of that name replaces it.

A destination cannot be a forwarding address or a list of the same customer, so that mail makes one hop here at most. `pending` and `last_error` are as for mailboxes. Audit: `forwarder.created`, `.changed`, `.deletion_requested`, `.deleted`.

### Lists

| Endpoint | Notes |
|---|---|
| `GET /lists` | Filters `customer`, `reseller`, `domain`, `search`. `members` is how many mailboxes belong to it, also suspended ones; with `everyone`, the people who can get mail now |
| `POST /lists` | `202`. `address`, then `members` (up to 500 mailboxes of the domain, also shared ones) or `everyone: true`, and up to five `destinations` elsewhere. `internal_only`: only people of the customer may write; if absent it is on with `everyone` and off otherwise. `Idempotency-Key` as for mailboxes |
| `GET`, `PATCH /lists/{id}` | `PATCH` changes `everyone`, `internal_only`, `destinations` and `members`, whichever is sent. Members that were chosen are kept while `everyone` is on |
| `GET`, `PUT /lists/{id}/members` | `PUT` replaces all, `409` while `everyone` is on |
| `DELETE /lists/{id}` | `204`. `deleting` until the mail server has removed it. No mailbox is touched |

A list needs at least one member or destination (`422`). It counts as a forwarding address of the plan, and `/forwarders` shows it with `kind: list`, but `PATCH` and `DELETE` there answer `409`. No list or forwarding address can be a destination, also not as `list+x@`. That is about the customer's own ones. `left_out` names destinations that get nothing, because they do not take mail that is passed on. Audit: `list.created`, `.changed`, `.members_changed`, `.deletion_requested`, `.deleted`.

### Mail log

"Where is my email?" What it means and its limits are in [08](08-stalwart-integration.md#mail-log), who may read it in [07](07-authorization.md#mail-log).

| Endpoint | Notes |
|---|---|
| `GET /mail-log` | One entry for each recipient, newest first. `address`: one complete address of the caller, also an alias, a list, a forwarding address or one in a second domain. **Required for everybody who is not the customer.** `from`, `to`: with an address as far back as the log goes, without one at most 7 days. `other`: part of the address of the other side, at least 3 characters. `direction`: `sent`, `received`, `passed_on`. `problems=true`: delayed, refused, expired, cancelled and not known |
| `GET /mailboxes/{id}/sign-ins` | `last`: one time for each way, also from before the log. `sign_ins`: per day, way, address and result, at most 500, with the `country` if it is known. Result `wrong_network`: the password was right, but the company does not allow this network. `countries`: from where the mailbox was opened within a year. `country_source` has to be shown wherever a country is |
| `GET /domains/{id}/unknown-recipients` | Mail that was refused because nobody has the address, most tries first, at most 200. In the audit log: `mail_log.unknown_viewed`. While `mail_arrives` is not `here`, another provider refuses mail that we never see |

- **All three** also say `kept_days`, `since` (nothing is known from before) and `gaps`. Always show the gaps: mail of that time can be missing in the log, but it was delivered. For the sign-ins of a mailbox only those since it was made.
- **Whom would a list of networks keep out?** `POST /customers/{id}/sign-in-rules/mailboxes/preview` with `networks`, before the list is saved: the mailboxes that were opened from outside of it in the last 30 days, or that were refused there by the list of now (`refused`), at most 200 lines and `total`, and whether the caller's own address is inside (`your_address`, `covers_you`). `also_at` is an address inside the list from which the same mailbox was opened with the other kind, IPv4 or IPv6: most often the same office. Without `mail-log:read` only numbers come. At most 20 networks, `/8` or smaller with IPv4 and `/16` with IPv6, none that is only valid inside a company.
- **Emails about new countries:** `GET` and `PUT /customers/{id}/sign-in-rules/countries` with `warnings`. On from the beginning. `GET /me/sessions` and `/me/login-history` have the `country` as well.
- **Each request is in the audit log of the customer:** whose mailbox and which days, and whether another address was looked for, but not which one, because that log is kept for years.
- **`cancelled`:** we took the message out of the queue. `reason` is `sending_stopped` if the mailbox may not send any more, and only its owner sees that. **`unknown`:** nobody reported the end, and the queue cannot have the message any more.
- **`answer.text` was written by strangers.** At most 200 characters without control characters. Show it only as text.
- **Limits:** 30 requests a minute. After 5 seconds the database ends a search: `422` for `from`, choose one address or fewer days. No export.

### Files

`GET /mailboxes/export`, `/customers/export`, `/audit-logs/export` and `/usage/export` give CSV with the filters of their lists. At most 100,000 lines, otherwise `422` for `limit`. 10 an hour. Each is noted in the audit log of whoever takes it. The file of the mailboxes has the last sign-ins only with `mail-log:read`; then each customer in it finds `mail_log.sign_ins_exported` in its own log. The file of the audit log says everything in words, not with the names of the API. Times are those of India, and the first line says so. In the file of the mailboxes, sizes are in MB of 1024 × 1024 bytes, and its name says the filter: `nearly-full-mailboxes.csv`, `unused-mailboxes.csv`, `shared-mailboxes.csv`. What a spreadsheet would run as a formula gets an apostrophe in front (`crates/core/src/csv_file.rs`).

### Abuse

| Endpoint | Notes |
|---|---|
| `GET /abuse-cases` | Filters `state` (`open`, `blocked`, `closed`), `kind` (`sending`, `complaint`), `severity`, `customer`, `reseller`, `mailbox`. Not for customers |
| `GET /abuse-cases/{id}` | With history and the figures of the mailbox |
| `PATCH /abuse-cases/{id}` | Adds a note, or keeps the decision for the platform (only the platform) |
| `POST /abuse-cases/{id}/close` | What was counted until now opens no new case. `409` while the mailbox is blocked |
| `POST /mailboxes/{id}/sending-block` | Stops sending. Mail still arrives and can be read, app passwords end, waiting mail is cancelled. Administrators of the customer and the reseller get an email |
| `POST /customers/{id}/sending-block`, `DELETE` | Only the platform. Stops all mailboxes and forwarding addresses of a customer, or ends that. The automatic `postmaster@` and `abuse@` stay open: they lead to a mailbox of the same domain. It also happens automatically. Customers, mailboxes and forwarding addresses show since when |
| `DELETE /mailboxes/{id}/sending-block` | `409` until the mailbox has a new password. Who may do it is in [07](07-authorization.md#mailboxes) |
| `GET /mailboxes/{id}/sending` | The last 24 hours and 30 days, also for the customer |
| `GET /domains/{id}/dmarc` | Reports of other providers, 90 days. Anybody can send such a report |
| `GET /blocklists` | Only for the platform. `unknown` means that a list does not answer us |

### Support access

| Endpoint | Notes |
|---|---|
| `GET /support/customers`, `/support/resellers` | Names, for support staff. Filters `status`, `reseller`, `search` |
| `GET /support-grants` | One's own; administrators of the platform see all. Filter `customer` |
| `POST /support-grants` | `{"customer": id, "reason": "..."}`. The `id` in the answer goes into the header `X-Support-Grant`. `409` after 20 in a day |
| `DELETE /support-grants/{id}` | Ends it early |

### Usage

| Endpoint | Notes |
|---|---|
| `GET /usage` | `from`, `to` (at most 400 days), `by` (`day`, `month`), `of` (`customers`, `resellers`), `reseller`. A month shows its last recorded day, and the sum of the messages sent |
| `GET /usage/total` | `from`, `to`, `by`. One sum of everything in the scope for each day or month, for the charts and changes of a dashboard. The lists give at most 50 tenants at once |
| `GET /usage/export` | The same as CSV, at most 100,000 lines. A name that a spreadsheet would run as a formula gets an apostrophe in front |
| `GET /customers/{id}/usage` | One customer, also a closed one |

### Monitoring and backups

Only for the platform; support staff cannot see the backups.

| Endpoint | Notes |
|---|---|
| `GET /service-alerts` | History of the alarms. Filters `state`, `severity`, `name` |
| `GET /monitoring/figures` | `range` is `24h`, `7d` or `30d`. `available` is `false` without Prometheus; nothing else depends on it |
| `GET /backups` | Per database: since when and until when it can be restored, size, next backup, open recovery |
| `GET /backup-jobs` | Filters `server`, `kind`, `result` |

There is no route to restore anything. That takes a command on the server, see [15](15-monitoring-and-recovery.md).

### Billing

What happens and why is in [13](13-billing.md).

| Endpoint | Notes |
|---|---|
| `GET /plans`, `/plans/{id}` | What is offered to you, at your price and under your seller's name. The platform sees all. Filters `status`, `search` (in the name that you see) |
| `POST /plans`, `PATCH /plans/{id}` | Platform only. `shared_mailboxes` is 5 if absent. `PATCH` changes name, description and `status` (`active`, `retired`) |
| `GET /prices`, `POST /prices`, `DELETE /prices/{id}` | Your own prices. `POST` replaces the current one for the same buyer. Without `reseller` or `customer` it is for everybody directly below you. `plan_display_name` is your own name for the plan, or the one you know it by |
| `POST /subscriptions/preview`, `/subscriptions/{id}/preview` | What an order or a change costs you, `effect` (`now`, `payment`, `renewal`), and in `too_much` why it does not fit |
| `POST /subscriptions`, `/subscriptions/{id}/change` | `amount_minor` repeats the preview; `409` if it has changed |
| `POST /subscriptions/{id}/cancel`, `/resume` | At the end of the period, or at once if it is over. `resume` takes it back |
| `GET /subscriptions`, `/subscriptions/{id}` | Filters `customer`, `reseller`, `status`. `payment.url` is where a direct customer pays |
| `GET /wallets` | Your own and those below you. Filters `below_minor` (0 finds those in debt), `search` |
| `GET /wallets/{reseller}`, `/entries` | Balance, credit limit, ledger |
| `POST /wallets/{reseller}/top-ups` | Online, for wallets kept by the platform. `GET /wallets/top-ups/{id}` returns the address to pay at |
| `POST /wallets/{reseller}/adjustments` | `kind` is `payment` (money arrived outside) or `correction`. By whoever is right above. `reverses`: ID of the payment entry that a debit takes back; entries show `reverses` and `reversed_by` |
| `PUT /wallets/{reseller}/credit-limit` | The same |
| `GET /payments`, `/payment-requests` | `outcome`: `applied`, `unapplied` (paid back), `unmatched` (the platform looks into it). Payments also filter by payer (`reseller`, `customer`) and time (`from`, `to`), requests by `status` |
| `POST /payments/{id}/refund` | Platform only; what is left of a top-up |
| `GET /invoices`, `/invoices/{id}`, `/charges` | Documents of the platform. `/invoices` filters by `kind`, buyer (`reseller`, `customer`) and day of issue (`from`, `to`, both included). `/charges` is also the statement for resellers of a master |
| `GET /invoices/{id}/pdf` | The file. `503` with `Retry-After` until it is written; `pdf_ready` in the document says so. 120 a minute per user |
| `POST /credit-notes` | Platform only |
| `GET`, `PUT /billing-profiles/{tenant}` | Address, state, GSTIN |
| `GET`, `POST /tax-settings` | Platform only; valid from a day |

- **A payment link** exists a few seconds after the order: read the resource again until `url` is there.
- **Errors about levels above you** say only that your provider cannot deliver at the moment.
- **Webhook:** `403` for a wrong signature, `404` while online payment is not set up. Everything signed is answered with `2xx` at once, because processing comes later.

### Plans from another portal

For a portal that sells and bills in place of this platform, see [13](13-billing.md#when-another-portal-sells). With `BILLING_ELSEWHERE=off` the calls that write answer `409`. Needs `plans:assign`, which only super administrators and their keys have; a key with it needs `networks`, each at most /24 or /64 wide.

| Endpoint | Notes |
|---|---|
| `PUT /customers/{id}/plan` | `plan`, `extra_mailboxes`, `storage_bytes` (of the whole company; absent: no such limit). The same again changes nothing. `409 DOES_NOT_FIT` says in `fields` what is too much |
| `GET /customers/{id}/plan` | `customers:read`. Also the share that a reseller gave. `404` if there is none |
| `DELETE /customers/{id}/plan` | `204`, also if there is none. Ends a subscription of ours as well. All mail stays |
| `PUT`, `DELETE /customers/{id}/billing-block` | Not paid, and paid again. `409 NO_PLAN` if nothing is there that could be paid |
| `PUT`, `DELETE /resellers/{id}/billing-block` | Its total gives away nothing more. Its customers go on |
| `POST /customers/{id}/first-administrator`, `/resellers/{id}/first-administrator` | `email`, `display_name`. Also with `off`. Only while nobody administers the tenant. The same address again: a new link and `200`. Another one takes the place of an open invitation. People confirm it with their password |

**A new customer, and an answer that got lost:** send `external_id`, your own number, with `POST /customers` or `/resellers`. If it exists, the answer is `409` and `fields.external_id` is the ID of the customer that has it. So the same request can be sent until one of both comes. Then `PUT` the plan and invite the administrator; both can be repeated as well. `?external_id=` finds it later. Only the platform sees and uses these numbers.

`GET /me` says with `billing_elsewhere` whether another portal sells, and with `selling_portal_url` where. The address is absent for whoever buys from a reseller.

### Brands and support

`{id}` is a reseller, or `platform`. All changes are limited to 60 an hour per user. No endpoint accepts API keys.

| Endpoint | Notes |
|---|---|
| `GET /brand?host=` | Without sign-in. Name, `colors`, `logo_url`, `is_brand`, and `portal_url`: where this portal is now. An unknown host gets the look of the platform and `portal_url` `null`. May be cached for a minute under its full address |
| `GET /brand/logo/{hash}` | Without sign-in. The address changes with the logo. May be cached for an hour, so that the logo of a brand that was switched off disappears |
| `GET /me/brand` | The look for the caller, `portal_url` (where this account belongs) and `webmail_url` |
| `GET`, `PUT /brands/{id}` | `name`, `color` (`#rrggbb`), `subdomain`. The answer has `own`, `applies` (what customers see), `blocked`, `subdomains` and `max_subdomains` |
| `PUT`, `DELETE /brands/{id}/logo` | The body is the file, with its content type |
| `POST`, `DELETE /brands/{id}/block` | Platform only. `reason`, which the reseller sees |
| `GET /subdomains?name=` | `free`, and `reason` if not. For the caller's own reseller. 60 in ten minutes |
| `GET /me/support` | Whoever sells to the caller: `name` and `contact`, which is `null` if nothing was entered. `null` for the platform |
| `GET`, `PUT /me/support-contact` | What the caller's tenant shows: `email`, `phone`, `help_url`, `opening_hours` |

**Colours.** `colors` has the chosen `color` with `text_color`, and `light` and `dark`: the same colour, made darker or lighter until it stands out from the page of that theme (3:1), each with a readable `text` (4.5:1). A colour on which neither black nor white can be read is refused.

### API keys

| Endpoint | Notes |
|---|---|
| `POST /api-keys` | `name`, `permissions`, `expires_at` (at most a year), your `password`, `networks` if wanted (needed for `plans:assign`). The key `rm_live_...` appears only in this answer |
| `GET /api-keys` | Your own, or with `user` those of somebody you manage. `ends_soon`: it works and ends within 30 days |
| `DELETE /api-keys/{id}` | Works from the next request on |

Send it as `Authorization: Bearer rm_live_...`. Endpoints that accept keys say so in the contract. See [06](06-authentication.md#api-keys).

`GET /me` has `api_keys`: how many of your keys end if you change your password. `POST /me/password` and `POST /auth/password/reset` answer with `api_keys_ended`.

### Messages to the selling portal

For super administrators who are signed in; API keys get `403`. What the other portal receives and how it checks it: [19](19-selling-portal.md#messages-from-us).

| Endpoint | Notes |
|---|---|
| `GET /selling-webhook` | The address and how it goes, or `receiver: null`; all kinds in `events` |
| `PUT /selling-webhook` | `url`, `events` if not all, `confirm`. `201` the first time with the `secret`, later `200` |
| `DELETE /selling-webhook` | `confirm`. What waits is not sent |
| `POST /selling-webhook/secret` | `confirm`. A new secret; for 24 hours both count |
| `POST /selling-webhook/test` | A message of the kind `test`, tried once |
| `GET /selling-webhook/deliveries` | Newest first, with `state` if wanted |
| `POST /selling-webhook/deliveries/{id}/again` | With the same ID |

### Old mail from other providers

Not to be mixed up with `POST /mailboxes/import`, which creates mailboxes from a file. Reading needs `mailboxes:read`, also with an API key; changing needs `mailboxes:manage` and a person, because it brings or uses passwords. The API never contacts an old server: the import worker does, seconds later. Ask again while something is `checking` or `running`.

| Request | Notes |
|---|---|
| `GET /import-providers` | Servers, steps at the old provider and what kind of password it wants. `host` is `null` where people enter it. `available` is `false` for Microsoft 365 if the platform has no app there |
| `GET /imports` | Filters `state`, `customer`, `reseller`, `domain` |
| `POST /imports` | `domain`, `provider`, either `mailboxes` or `csv` (`address,user,password`), at most 200 at once and 500 in one import. Optional `server`, `recent_mail` (`after_switch` or `now`), `include_junk`, `include_trash`, `pop3_read`, `microsoft_tenant`. `422` names all rows with errors, such as `2.password` |
| `GET /imports/{id}` | With `mailboxes`: numbers, and `problem` in one word |
| `PATCH /imports/{id}` | Another `server` (`protocol`, `host`, `port`), as long as no sign-in worked at the present one; everything is checked again. `409` after that, and for Microsoft 365. If the name of the server changes, only passwords that the caller entered are kept; the others get the problem `password_other_server` |
| `POST /imports/{id}/mailboxes` | More of them |
| `PATCH`, `DELETE /imports/{id}/mailboxes/{mailbox}` | New `password` or `source_user`, checked again; or takes it out. Another `source_user` only before mail came from the first |
| `POST /imports/{id}/check` | Tries again what has a problem |
| `POST /imports/{id}/start` | `mailboxes`: `ready` or `all`. `409` while something is being checked. A mailbox whose sign-in never worked stays `checking`, with a `problem`, and is not started |
| `POST /imports/{id}/finish`, `/stop` | One last round and then the end; or the end at once. Both delete the passwords, and what came stays |
| `GET /imports/{id}/failures` | Messages that did not come along: folder, date, size. No subject |
| `GET /microsoft-tenants` | Companies at Microsoft that accepted our app |
| `POST /microsoft-tenants/consent` | A link for an administrator of the company. Works once, for 15 minutes |
| `GET /microsoft/consented` | Microsoft sends the browser here. `303` to the portal of whoever asked, `?microsoft=connected`, `refused` or `expired` |
| `DELETE /microsoft-tenants/{id}` | `409` while an import needs it |
| `GET /microsoft-tenants/{id}/commands` | Lines for PowerShell, for the mailboxes of `import` |
| `GET /mail-nodes/{id}/imports` | Platform: open imports into domains of this server |
| `GET`, `PUT /import-switch` | Platform: pauses all imports, with a `reason` that only the platform sees. Says whether the worker runs |

- **Passwords** come back in no answer, no log and no audit entry. `has_password` says whether we still have one.
- **Audit:** `mail_import.created`, `.server_changed` (both servers, and how many passwords have to be entered again), `.mailboxes_added`, `.mailbox_changed`, `.mailbox_removed`, `.started`, `.finish_requested`, `.stopped`, `.ended`; `microsoft_consent.given` and `.removed`; `mail_imports.halted` and `.resumed`. If somebody starts an import for a customer, its administrators receive an email.
- **Limits:** 20 new imports or links to Microsoft and 300 changes an hour, per user. The worker counts failed sign-ins and servers that do not answer, see [09](09-provisioning-workflow.md) and [10](10-docker-deployment.md).

### Moves between mail servers

Only for the platform: `mail-nodes:read` to see, `mail-nodes:manage` to change. API keys are not accepted.

| Endpoint | Notes |
|---|---|
| `GET /mail-moves` | Filters `status`, `node` (old or new server), `domain` and `search` (part of a name); both also find second domains. `second_domains` go along with the domain |
| `POST /mail-moves` | `domain`, `mail_node`, `close_at`, optional `short_notice`. `409` says what is missing |
| `GET /mail-moves/{id}` | With `items`, the numbers of the comparison and `domains`: the main one first, each with its own `status` once they are open |
| `PATCH /mail-moves/{id}` | New `close_at`, optional `short_notice`; only before the domain is closed |
| `POST /mail-moves/{id}/cancel` | While `planned`, `copying` or `closing`; afterwards `409` |
| `POST /mail-nodes/{id}/drain` | `mail_nodes`, `close_at`, `per_day`, optional `short_notice`. Plans at most 200 domains per request; repeat it while `more` is `true`. `left` names domains that cannot move and why |

- **Status:** `planned`, `copying`, `closing`, `redirecting`, `opened`, `finished`, `cancelled`. Workflow: [09](09-provisioning-workflow.md#moving-a-domain-to-another-server).
- **`step`:** only while `redirecting`: `redirect` until the new server takes the mail, then `compare`.
- **`waits_for_worker`:** there is work for the move worker, but it does not run. Start it.
- **`dns_by_hand`:** the platform has no key for its own DNS zone. A person must change the address of the permanent name right after the status is `opened`.
- **A second domain** cannot be moved alone: `409` with the name of its main domain, which takes it along.
- **`kind` of an item:** `mailbox`, `shared_mailbox`, `forwarder`, `list`.
- **`cancel_reason`:** `person`, `not_ready`, `took_too_long`, `domain_deleted`, `no_second_domain` (of a single domain in `domains`: it left the main one during the copy), or why something cannot move, as in `problem` of the items.
- **`problem` of an item:** `encrypted_mailbox` (its key cannot be read; the owner switches the encryption off), `folders_too_deep` (more than 10 levels; the owner moves them up), `unknown_kind_of_mailbox` (look at it on the server), `refused_message` (the new server does not accept a message; `problem_message` is its ID on the old server, and the owner has to delete it).
- **While a domain is closed,** every change of it, its mailboxes, aliases, app passwords and forwarding addresses, and moving its customer, answers `409` with the time to try again. Suspending and checking the DNS are always possible. The domain, its mailboxes and its forwarding addresses then have `moving: true`, for everyone who may read them.
- **Audit:** `mail_move.planned`, `.changed`, `.cancelled`, `.closed`, `.opened`, `.finished`, for the platform only, because they name servers.
- **Limit:** 300 plans and changes an hour per user, 300 cancellations an hour.

### Mail names

`GET /mail-names`, for the platform with `mail-nodes:read`. Filters `search` (part of the name or domain) and `problems=true`. Unlike other lists, `data` is an object:

- **The zone:** `zone`, `automatic` (written at Cloudflare, otherwise by a person), `last_run_at`, `last_success_at`, `last_error`, `compared_at`, `unknown_entries`, `total`, `problems`, `nodes_without_address`. It is the same on every page.
- **`entries`:** `name`, `type`, `value` (absent while it is being removed), `domain`, `domain_name`, `mail_node`, `state` and `found` as for the records of customers, `checked_at`, `failing_since`, and `error`: `in_the_way` if somebody made another entry at this name, `refused` by Cloudflare.

### Mail nodes

| Endpoint | Notes |
|---|---|
| `GET /mail-nodes`, `GET /mail-nodes/{id}` | `status`, `region`, `ipv4`, `ipv6`, the limits `max_domains`, `max_mailboxes` and `storage_bytes`, what it holds (`domains`, `mailboxes`, `used_bytes`), `has_room`, `queue_available` (this API has a key for its queue), `state`, `down_since`, `shows_secrets` (`true`: critical, the server shows password hashes; start the move worker once. `null`: not known), and `last_check` with time, response time, queue length or kind of failure |
| `PATCH /mail-nodes/{id}` | Region, addresses, limits, `status`. Absent fields stay, `null` empties one. Status: `new` to `active`; between `active`, `maintenance` and `draining` one step at a time, otherwise `409`. In production only public addresses. `409` also for emptying the last address while there are domains, because their DNS entries point to it |
| `DELETE /mail-nodes/{id}` | `204`. Only a `new` or `draining` server without domains and without an unfinished move from or to it, and, for a `draining` one, a latest check that is at most two minutes old, succeeded and found an empty mail queue; otherwise `409` says what is missing. The row stays, and the name cannot be used again |
| `GET /mail-nodes/{id}/queue` | `address` finds part of a sender or recipient in any case; `limit` as usual. Returns `messages`, `total` and `complete`. No cursor: the messages whose next attempt comes first. A search looks at 1,000 messages at most; `complete` is `false` if there were more, and a domain (`@example.org`) narrows it. Never subject or content |
| `POST /mail-nodes/{id}/queue/{message}/retry` | `204`. Next attempt now |
| `DELETE /mail-nodes/{id}/queue/{message}` | `204`. Removes the message for good; its sender is not told |

- **State:** `down` after three failed checks in a row, otherwise `up`. `unknown` without a check for two minutes, for example when the worker stopped, and until there is a success or a third failure after that. `down_since` reaches back 30 days at most.
- **Alarms:** `mail_nodes` in `GET /summary` counts `up`, `down` and `unknown` only for `active` and `draining` servers. `maintenance` and `new` are counted apart. `shows_secrets` counts all that show password hashes.
- **Limits of a server** count when a domain is placed. New mailboxes in domains that are there already are not refused. See [09](09-provisioning-workflow.md#choosing-a-mail-server).
- **Errors of the queue:** `404` message gone, also when it is to be cancelled, because then it may have been delivered, `409` being delivered right now or a node this API is not connected to, `503` no answer from the mail server.
- **Audit:** every request to the queue is recorded before the mail server is asked: `mail_queue.viewed` (with or without filter, not its text), `mail_queue.retry_requested`, `mail_queue.cancel_requested`. If a retry or cancellation fails, `mail_queue.request_failed` follows.
- **Audit of servers:** `mail_node.changed` with the new values, `mail_node.removed`, and from monitoring `mail_node.shows_secrets` and `mail_node.masks_secrets`.
- **Limit:** 60 requests to the queue a minute, 120 changes of servers an hour, per user.

Who may call what is in [07](07-authorization.md). Creating tenants is limited to 200 an hour per user; their lists have the common limit of 300 a minute, 60 with a search text.

## Conventions

- **Success:** `{"data": ...}`. Lists add `"page": {"next_cursor": "..."}`.
- **Error:** `{"error": {"code": "NOT_FOUND", "message": "..."}}`. `code` is stable, `message` is for people. Validation errors add `fields`. `RATE_LIMITED` comes with `Retry-After`.
- **Limits have codes of their own,** all with `409`, and `fields` names each limit with its numbers: `mailboxes`, `shared_mailboxes`, `mailbox_size`, `storage`, `domains`, `forwarders`, `aliases`.

  | Code | Meaning |
  |---|---|
  | `LIMIT_REACHED` | The plan or the total has no room for that |
  | `DOES_NOT_FIT` | More is in use, or was given away, than the new plan, share or total allows |
  | `UNPAID` | Nothing can be added or grow until somebody has paid |
  | `NO_PLAN` | There is no subscription, plan or total yet |
- **Request ID:** `x-request-id` on every response and log line.
- **Pagination:** `?limit=50&cursor=...`, at most 200. Cursors, because offsets skip rows while data changes.
- **Filter:** `?status=active`, from a fixed list per endpoint. Lists are always sorted by age. `reseller` as a filter of domains, mailboxes, aliases, forwarding addresses and subscriptions means this reseller and all below it; for customers, users, payments, invoices and the audit log it means exactly this one.
- **Names:** rows carry the names of what they refer to, such as `customer_name`, `reseller_name` or `payer_name`, so that no request per row is needed. A name outside your scope is `null`, see [07](07-authorization.md#names-in-lists).
- **Idempotency:** `Idempotency-Key` (1 to 100 characters) is optional when creating mailboxes, imports and forwarding addresses. The same key returns what the first request created, an import without the passwords. `409` if it was used for something else: another address of a mailbox, another address or other destinations of a forwarding address, another number of rows of an import. Other differences are not noticed. **Where money moves it is required:** orders, changes, top-ups, wallet entries, refunds and credit notes.
- **Asynchronous work:** the answer is the resource itself; read it again until `pending` is `false`. There are no job IDs.
- **Someone else's resource is `404`,** not `403`, so that IDs cannot be probed.

