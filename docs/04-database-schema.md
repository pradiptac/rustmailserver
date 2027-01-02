# 04. Database schema

Database `resellermail_platform`. Phase 0 created the schemas and privileges, Phase 1 tenants, identity and audit, Phase 2 what is needed to manage them, Phase 3 mail nodes and their checks, Phase 4 domains, Phase 5 mailboxes; each phase adds its tables. Sections of later phases are the target design.

## Roles

| Role | May |
|---|---|
| `platform_owner` | Own objects and run migrations. Used only by the one-shot `migrate` process. |
| `platform_app` | Read and write data. No DDL. No `UPDATE` or `DELETE` on `audit` or on ledger tables, no `DELETE` on resellers, customers, mail nodes, domains, mailboxes, forwarding addresses and imports, no `UPDATE` on checks of mail nodes. |
| `stalwart_node01` | Own `stalwart_mail_node01`, in the PostgreSQL server of this mail server. The platform is in another one. |

## Conventions

UUIDv7 primary keys; `timestamptz` in UTC; money as `bigint` minor units plus `currency char(3)`; `deleted_at` on recoverable resources, except resellers and customers, which are `closed` instead; states as `text` with `CHECK`; an index on every foreign key and ownership column.

## Hierarchy (Phases 1 and 2)

`migrations/0002_identity.sql`, `0005_tenant_management.sql` and `0006_tenant_write_policies.sql`. Two levels: platform → master reseller → reseller → customer.

| Table | Key points |
|---|---|
| `reseller.resellers` | `kind` is `master` or `reseller`. A foreign key on `(parent_id, parent_kind)` allows only a master as parent. Moving a reseller is refused. |
| `reseller.reseller_hierarchy` | Closure table, one row per (ancestor, descendant), self included. Maintained by a trigger; the application cannot write to it. |
| `customer.customers` | `reseller_id` is a master or reseller, or `NULL` for a direct customer of the platform. |

Both `resellers` and `customers` have:

| Column | Key points |
|---|---|
| `status` | `active`, `suspended` or `closed`. Rules in [07](07-authorization.md#status-of-a-tenant). |
| `suspension_reason` | `billing`, `abuse` or `admin`; only while suspended |
| `status_rank` | Authority of whoever suspended or closed the tenant; empty while active |
| `contact_email`, `contact_phone` | Optional |
| `external_id` | Number of another portal that sells, unique. Two requests at the same moment with one number make one tenant |
| `updated_at` | Last change |

### Locks

A change locks the tenant itself first (a reseller `FOR UPDATE`, a customer `FOR NO KEY UPDATE`), then the reseller above it (`FOR SHARE`). A new tenant has no row yet, so only the reseller is locked.

- **One order everywhere,** so that two changes cannot block each other.
- **Closing a reseller** takes `FOR UPDATE` on its row before it looks for open customers and resellers. Creating, moving or restoring something below it needs the shared lock on the same row, so one waits for the other and then sees the result.
- **Not `FOR UPDATE` on a customer:** whoever adds a row that refers to it would wait for that lock, perhaps while holding a mailbox that the change needs. Both would wait for ever.
- **Totals of resellers come before all of that.** Whoever gives a part of a total, or moves one, first locks the totals: masters, then resellers, each by ID. It is a lock by number and not a row (`billing/given.rs`), because a reseller may have no total yet, and closing must not wait for it. Nobody who has locked a customer asks for a total afterwards. Taking away needs no total.
- **Below the tenant:** customer, domain, mailboxes, forwarding addresses, then the move.
- **Shared,** so that several customers can be created under one reseller at the same time.

## Identity (Phase 1)

| Table | Key points |
|---|---|
| `users` | One home tenant (`tenant_kind`, `reseller_id`, `customer_id`); email unique across the platform, lower case; status `invited`, `active` or `blocked`; `blocked_rank` is the authority of whoever blocked them. `last_sign_in_at` (`0056`) outlives the history of sign-ins. Only a user without a password, who never accepted the invitation, can be deleted; a policy enforces it. |
| `roles`, `role_tenants`, `permissions`, `role_permissions` | Seeded by migration, read-only for the application. A test compares them with the Rust enums. |
| `grantable_permissions` | Which permission may be added to which role in which kind of tenant. Seeded by migration, read-only for the application. |
| `user_roles` | One role per user. Foreign keys refuse a role that does not fit the tenant. |
| `user_permissions` | Permissions of one person on top of the role, with who granted them. Foreign keys refuse anything not grantable, and a new role while any are left. |
| `user_sessions` | Stage (`mfa_pending`, `mfa_setup`, `active`), address, device, `revoked_at` and reason; `confirmed_at` (`0056`): when the own password was entered [again](06-authentication.md#the-own-password-once-more) |
| `refresh_tokens` | SHA-256 of the token, `used_at` |
| `mfa_settings`, `mfa_recovery_codes` | TOTP secret encrypted with an application key, last used time step; hashed codes. The hash of the emailed code for the first setup, with its end and tries (`0032`) |
| `user_tokens` | Invitations, password resets and new email addresses (`new_email`): hashed, single use, expiring |
| `attempt_delays` | Growing delay per hashed address or user |
| `login_history` | Insert and read only. When an invitation is cancelled, its entries stay without the user. |
| `customer.sign_in_rules`, `reseller.sign_in_rules` | [Rules of a company](06-authentication.md#rules-of-a-company) (`0055`). `portal_reminded` (`0056`): the last reminder, 7 or 1 days before, empty for a new date. The function `identity.portal_rules` finds the one for a person |
| `outgoing_emails` | Encrypted queue; the content is erased once handled. `valid_until` and `link_hash` (`0039_failures.sql`): an email whose link has ended or was replaced is not sent. `given_up` says why one was not |
| `api_keys` | Phase 6. SHA-256 of the key, its first characters to recognise it, permissions, networks, expiry. Belongs to a user |

## Domains (Phase 4)

`migrations/0008_domains.sql`, `0009_domain_work.sql`; `0010_mailboxes.sql` adds the last three columns named below.

| Table | Key points |
|---|---|
| `mail.domains` | `id` is also the owner marker on the mail server. `status` is `pending`, `verified`, `active`, `deleting` or `deleted`; a suspension is stored beside it, and the generated column `state` shows both together. `next_run_at`, `leased_until`, `failures` and `last_error` are the worker's: no separate job table is needed. `engine_enabled` is empty while a call to the mail server is not confirmed; the generated `server_work` puts changes there first. `sending_since` is set once, when SPF and all DKIM keys were right; `unknown_mailboxes` and `mailboxes_compared_at` are the result of the daily comparison. Rows are never deleted. |
| `mail.domain_dns_records` | One row per record to publish: value, `state`, what was found, last check, since when lookups fail. Before the proof its only row is the `ownership` record, which holds the token. `former_value` (`0019`) is what we asked for before. |

`migrations/0040_groups_and_domains.sql` adds:

- **`main_domain_id`:** this domain is a second name of that one. A trigger keeps it to one step, the foreign key to one customer. `suspended_with_main` marks a suspension that came from there.
- **`catch_all_mailbox_id`,** and `mail.catch_all_address`, which says where unknown names go right now. Nowhere while `takes_over_from` of a mailbox of the domain says that it is getting the address of another one (`0052`).
- **`settings_revision` and `applied_settings`** for what the worker tells the mail server about both.
- **`mx_elsewhere`** (found in DNS) and **`sent_elsewhere`** (told to the mail server, empty while unknown).
- **`infrastructure.mail_nodes.rules_version`:** which rules the mail server has.

- **Unique names:** one *proven* domain per name (`verified`, `active` or `deleting`) on the platform, and one claim per name and customer. Claims of different customers may overlap.
- **Records belong to the customer of their domain,** enforced by a foreign key on `(domain_id, customer_id)`.
- **Lock:** adding a domain locks the customer, so that parallel requests cannot pass the limit of 50 open claims.

## Mailboxes (Phase 5)

`migrations/0010_mailboxes.sql`, `0015_mailbox_access.sql`

| Table | Key points |
|---|---|
| `mail.mailboxes` | `status` is `provisioning`, `active`, `purging` or `deleted`. A suspension (`suspension_reason`, `suspension_rank`) and a deletion that can still be taken back (`purge_at`) are stored beside it, so restoring a mailbox brings its suspension back. The generated column `state` shows all together. `password_hash` is filled only until the mail server has it. `missing_since`: the mail server lost the mailbox. `allow_imap`, `allow_pop3`, `allow_manage_sieve` and `allow_sending` are the choice of the customer. `credentials` (descriptions and dates, no secrets) and `two_step` are what the worker saw last. `revoke_requested_at` and `remove_two_step` are wishes, which the worker clears when done. `password_lost_at` (`0032`): a restore took the last password away, and nobody can sign in until there is a new one. Rows are never deleted. |
| `mail.addresses` | Every address in use: of a mailbox, an alias (`alias`) or a forwarding address. The primary key `(domain_id, local_part)` makes it unique across all three. `mirrored` (`0040`) marks the name of a main domain in its second domain: written and removed by triggers only, never shown or counted. The main address of a mailbox is therefore the row with neither `alias` nor `mirrored`. `id` is for paging through aliases. The row of an alias goes at once when it is taken off the mailbox, the others when the mail server has removed the address. |
| `mail.mail_forwarders` | One to five `destinations`; `left_out` are those to which the mail server passes nothing on. `on_server` is empty while a call to the mail server is not confirmed. `automatic` marks `postmaster` and `abuse` that the platform keeps (`0030_contact_addresses.sql`); the function `mail.wrong_contacts` lists what the worker has to change. Rows are never deleted. `hidden_name` (`0045`) is a random value: what the mail server calls a list. It is a secret, so no answer, export or log has it, see [08](08-stalwart-integration.md#shared-mailboxes-and-lists). |
| `mail.mailbox_members` | Who can open a shared mailbox (`mail.mailboxes.kind` is `shared`; it has no password). `0040_groups_and_domains.sql`. Both in one domain, which the foreign keys refuse otherwise |
| `mail.list_members` | Mailboxes chosen for a list (`mail.mail_forwarders.kind` is `list`). With `everyone` they are kept but not used; `destinations` are up to five addresses elsewhere, and `internal_only` lets only own people write |
| `mail.mailbox_absences` | The automatic reply of a mailbox, one row (`0051_automatic_replies.sql`). `on_server` and `rested_filter` are written before the mail server is asked: they say that it may be there, and which filters come back at the end. `careful` is set by a restore: look before you change. Removed 30 days after its end, and with the mailbox |
| `mail.program_dns_records` | What was found about the recommended SRV records (`0031_program_records.sql`). A table of its own, because everything in `domain_dns_records` counts as a fault when it is missing. |
| `mail.mailbox_imports` | One row per CSV import, with the number of mailboxes. No passwords and no file. |
| `mail.mailbox_usage_snapshots` | Used bytes and quota per mailbox and day, for 90 days. Removed with the mailbox. |

- **`revision` and `applied_revision`** instead of a job table. Each change raises the first; the worker stores in the second what the mail server has. A new password shows as a filled `password_hash` instead. Only the latest state counts, so ten changes need one call, nothing can run in the wrong order, and a change during the work stays visible as a difference. `next_run_at`, `leased_until`, `failures` and `last_error` work as for domains; `urgent` marks blocking, deleting and new passwords, which have a job loop of their own. `bulk_revision` is the revision that one action for many mailboxes made (`0050_bulk_and_warnings.sql`): as long as it is the last one, `bulk` is true and single urgent work goes first.
- **One function decides access:** `mail.mailbox_access` turns suspension, deletion, status of the customer and `sending_since` into `full`, `no_sending`, `blocked` or `refused`. The worker and the view `mail.mailbox_details`, which the API reads, both use it, so what is shown is what is applied. The rules are in [09](09-provisioning-workflow.md#access).
- **Warnings before a mailbox is full:** `full_level` is the last one its owner got (0, 80, 95), `full_untold` that the administrators have not read of it, `customers.full_told_at` when they last got their email. The function `mail.full_level_now` says what the level should be. A partial index holds only mailboxes where the two differ.
- **Triggers pass changes on:** a new status or suspension reason of a customer raises the revision of its mailboxes and forwarding addresses, and `sending_since` that of the mailboxes of the domain. Whoever changes a customer, by whatever way, cannot forget its mail.
- **Mailbox, address and domain belong to the same customer,** enforced by foreign keys that include `customer_id`.
- **Locks:** from the customer down to the domain (`FOR SHARE`) and the mailbox. The lock on the customer keeps parallel requests within the limits of the plan; the one on the domain keeps it from being deleted while an address is added.
- **`request_key`** is the `Idempotency-Key` of the client, unique per customer.

Still to come: `mail_groups`, `mailbox_settings`, `mail_node_assignments`.

`0048_names.sql` (Phase 13): `mail.former_names` has the names that a mailbox had, `until` when, and whether they were given away (`released`) or the address changed (`renamed`). `mail.holder_before()` asks it who had an address at a time. `release_requested_at` and `address_free_at` of `mail.mailboxes` are the two steps of [giving an address away](09-provisioning-workflow.md#another-address).

`0053_names_rest.sql` (Phase 13): how long a name rests before somebody else can have it, `mail.name_rest()`. In `mail.mailboxes`, `refused_since` says since when the mail server takes no mail for the mailbox, `rested` how much of the rest has passed, `rest_seen_at` when the worker last counted, and `waited_for` which messages the queue had for it after that. `mail.resting_names` has the same for single names: old addresses that were taken away from a mailbox that goes on. A trigger on `mail.addresses` keeps everybody else from them. `mail.still_passed_on()` says whether a list, a contact address or a catch-all may still lead there. When a restore is finished, every rest begins again.

`0049_mailbox_links.sql` (Phase 13): `mail.mailbox_links` holds all links and codes for owners of mailboxes, as hashes; only connections without tenant limits write it, so links are made at the end of a transaction (`into_system`). `mail.mailbox_recovery` has the private address, and for some days the one before. `mail.password_refused()` is the only place that says why no link may change a password now: whatever closes a mailbox in a new way belongs there. `mail.opens_a_portal()` says whether mail to a portal user arrives in a mailbox; `0054_ways_into_a_portal.sql` has its present form.

`0057_mailbox_security.sql` (Phase 14): what owners do on the page "Security of my mailbox". `mail.mailbox_security` is work for the worker that takes seconds: a two-step sign-in that is being set up (its secret is sealed, and gone as soon as the mail server has it), a place for one app password, app passwords to remove. `mail.mailbox_recovery_codes` and `mail.mailbox_sessions` hold only hashes. A trigger on `mail.mailboxes` ends sessions and unfinished work with every new password, and everything with a deleted mailbox. The rule itself and the date of each mailbox are in `0055_sign_in_rules.sql`; another date makes the reminders begin again. `two_step_asked_at` says since when the company asks, and `vouched` at a private address that an administrator sent an invitation there: `mail.waits_for_two_step()` and these two decide whether the address helps. `two_step_told_at` is when the first reminder about the date had left, and `two_step_days_again` that the days have begun again once after a suspension (`mail.two_step_days_begin_again()`, called by triggers, so that no way to lift one is forgotten). `infrastructure.mailbox_key` holds a word that the API has sealed, and whether the worker can open it.

## Billing (Phase 6)

`migrations/0012_billing.sql`. The rules behind it are in [13](13-billing.md). A seller is a reseller, or `NULL` for the platform.

| Table | Key points |
|---|---|
| `billing.plans` | What a plan includes. Only name, description and status can change |
| `billing.prices` | Per plan, interval, seller and, if wanted, single buyer. Never changed, only ended; one current price each |
| `billing.subscriptions` | At most one per customer that has not ended. `next_*`: ordered for the next period. `version` counts every change; an open payment belongs to one version. `notices`: messages sent about this period. Worker columns as for domains |
| `billing.subscription_prices` | What each level was sold the running period at |
| `billing.given_plans` | If another portal sells: the plan of a customer, without price or end. With `reseller_id` it is a share of that reseller's total. Goes before a subscription |
| `billing.reseller_totals` | Mailboxes and storage that a reseller divides among its customers, a master also among its resellers. What is given away counts, not what is used |
| `billing.charges` | One per level, with tax. Unique per subscription, seller and reference, such as `renewal:2026-04-01`, so nothing is charged twice |
| `reseller.reseller_wallets` | Balance and credit limit. Opened by a trigger with each reseller |
| `reseller.wallet_ledger` | Append-only. Balance before and after, unique reference per kind, unique `request_key` |
| `billing.payment_requests` | What we asked to be paid online. For a subscription at most one open at a time, with the charges it pays |
| `billing.payments` | Money that arrived: one row per payment of the provider. Only one can be `applied` per request |
| `billing.refunds`, `billing.disputes` | Money that went back |
| `billing.payment_webhooks` | Notifications, stored before anything else; unique by the hash of their content. Bodies are erased after 90 days |
| `billing.tax_settings` | The platform as a seller, with a start date. Only new rows |
| `billing.profiles`, `billing.profile_versions` | Address, state and GSTIN of a buyer, and every earlier version, for invoices about earlier months |
| `billing.documents`, `billing.document_items` | Invoices, credit notes, receipt and refund vouchers. Each charge is on one invoice only |
| `billing.document_advances` | Which vouchers an invoice uses up |
| `billing.document_files` | The PDF file of a document, written once |
| `billing.document_file_work` | Which files are open, and when to try again. Filled by a trigger. Only for `system` |
| `billing.payment_reversals` | Which correction took back which payment. `settled_at`: the refund voucher is decided |
| `billing.summary_entries` | What resellers are told in the next summary. Erased 30 days after it was sent. Only for `system` |
| `billing.number_series` | Last number per kind and financial year, because sequences leave gaps |

- **Append-only** for the application: ledger, charges, payments, documents, their files and tax settings.
- **Balances** change only through `reseller.post_wallet_entry`, which runs with the rights of the owner and only in the scope `system`. The application cannot write the ledger or a balance itself, only a credit limit.
- **Reading and writing have separate policies.** Outside `system` and `platform`, a reseller can write only its own prices and the addresses of tenants it sees. It could otherwise give itself a balance or a price if one check in the code were missing.
- **What belongs to a customer directly** (payments, invoices, charges by the platform) is shown to that customer only, so that moving it reveals nothing to its new reseller.
- **`billing.limits(customer)`** says what a customer may have. The answer is valid as long as the customer is locked; every change of a subscription takes the same lock.
- **Customer:** `billing_blocked_at`, `billing_exempt` and `billing_owed_days`. `billing_block_kept` says that the platform had set the block before a plan ended, so a reseller cannot lift it with a new share. The trigger that passes a status on to the mail also watches the first.
- **Lock order:** see [13](13-billing.md#wallet).

## Brands (Phase 7)

`migrations/0014_brands.sql`. The rules are in [07](07-authorization.md#brands). In these tables `reseller_id` `NULL` is the platform.

| Table | Key points |
|---|---|
| `reseller.brands` | At most one per reseller. `name_key` is the name with everything that looks alike made equal, and unique. The logo is in the table: 200 KB at most, few rows, and a backup covers it |
| `reseller.subdomains` | Every address a reseller ever had; `current` marks the one in use. The application can only add rows and change `current` |
| `reseller.brand_blocks` | Brands the platform switched off. Written in the scopes `platform` and `system` only |
| `reseller.support_contacts` | Whom customers ask |

- **Reading** covers one's own and those below, **writing** one's own; separate policies as in Billing.
- **`reseller.applicable_brand`** and **`reseller.seller_of_scope`** run with the rights of the owner, because a customer cannot see its reseller. They answer only for tenants inside the scope.
- **Nothing is copied to the customer,** so a move changes brand, links and contact at once.

## Infrastructure, monitoring, audit

- `infrastructure.mail_nodes` (Phase 3, `0007_mail_nodes.sql`): unique name, host name for people, status. How to reach it and its keys stay in the settings. The monitoring worker registers the node. Phase 8 (`0017_several_mail_nodes.sql`) adds region, public addresses for DNS, limits and the statuses `new`, `active`, `maintenance`, `draining` and `removed`; the row of a removed node stays.
- `infrastructure.mail_node_usage` (Phase 8, `0018_mail_node_usage.sql`): a view with the domains, mailboxes and used storage of each node, whether one more domain fits (`has_room`), its load relative to its limits, and whether its last three checks failed. Domains on their way to a node by a move count for `has_room` already.
- `infrastructure.mail_names` (Phase 8, `0019_mail_names.sql`): one row per entry in our own DNS zone: what must be there (`value`, empty while it is being removed), what Cloudflare has confirmed (`published_value`, empty while an answer is missing), and what public DNS shows. `works_since` says since when customers can rely on it.
- `infrastructure.mail_zone` (Phase 8): one row with the zone, the last run, the last error and the lease of the worker. Both tables are for the platform only.
- `mail.uses_permanent_name(domain, zone)` answers whether MX and SPF of the owner use the permanent name, from the stored checks.
- `infrastructure.mail_moves`, `mail_move_items` (Phase 8, `0017`, `0020_moving_domains.sql`): one row per move and one per mailbox or forwarding address in it, with the IDs on both servers. One open move per domain. `lease_id` belongs to one step of the worker; a cancellation replaces it, so that the worker cannot store anything any more. An item can only be `finished_at` after `compared_at`. `target_enabled` (`0021`): whether the new server accepts mail for the domain between the redirection and the opening. `unconfirmed` (`0022`), here and in `mail.domains`, `mail.mailboxes` and `mail.mail_forwarders`: the last work was cut off, so the next one makes the mail server read its database again, see [08](08-stalwart-integration.md).
- `infrastructure.move_worker` (Phase 8): one row, sign of life of the move worker and the servers in its settings.
- `monitoring.mail_node_checks` (Phase 3): one row per check, every 30 seconds: reachable, response time, queue length, or the kind of failure, never a message of the server. `shows_secrets` (`0021`): it showed the password hash of our own account; `monitoring.shows_secrets()` makes an alarm of two in a row. Kept for 30 days. The state of a node is not stored; it follows from the latest checks.
- `monitoring.service_alerts` (Phase 9, `0023_alerts.sql`): the history of alarms, one row for each alarm and time that it began. Prometheus and the Alertmanager do not need it. Kept for a year.
- `monitoring.findings` (Phase 9): what only one process can find out, such as wallets whose books differ.
- `infrastructure.backup_servers`, `backup_jobs` (Phase 9, `0024_backups.sql`): the latest state of each backup, and what was done. Written only through `infrastructure.report_backup`, the one thing that the database role of the backup containers may call.
- `infrastructure.planned_upgrades` (`0039_failures.sql`): an upgrade of PostgreSQL that a person announced, and what the database held before. While one is open, `infrastructure.recovery_needed()` names its server, so the platform is locked.
- `infrastructure.clock` (`0037_wrong_clock.sql`): one row, when a worker last looked at the clock, and until when nothing happens only because of the time. Changed only by `infrastructure.clock_seen()` and `confirm_clock()`. `infrastructure.time_is_sure()` is asked by everything that destroys by age, takes money or ends a service, in the transaction that does it. `mail.mailboxes.destroy_at_once`: a person ordered it, so it does not wait. `infrastructure.times_ahead()` is the list of all times that cannot be later than some limit, and `put_times_right()` corrects them each minute. **Every new column with a time** goes into this list, or into the one of the test in `clock.rs` that says why it does not matter.
- `infrastructure.recovery_state` (Phase 9): the history (timeline) and the ID of the last restore of every database that the platform works with. `infrastructure.recovery_needed()` compares it with what is there now. While they differ, no job runs, see [15](15-monitoring-and-recovery.md).
- `infrastructure.recoveries`, `recovery_steps` (Phase 9): each run of `after-restore` and its report. Steps are never changed.
- `infrastructure.webhook_receiver`, `webhook_messages` (Phase 15, `0063_selling_webhook.sql`): the address of the portal that sells, with its sealed secret, and what it is told. Triggers on `audit.audit_logs`, `mail.mailboxes` and `abuse.cases` write a message in the transaction of what happened, if there is a receiver that wants this kind. A message has IDs only. So it is nothing of a customer's own that an export or an erasure would have to know, and `external_id` is read when it is sent. For the platform only. The worker takes a message by moving `next_attempt_at` two minutes ahead; if it dies, the next one sends it again with the same ID.
- `identity.api_keys.warned_days` (`0063`): which of the two emails about its end the owner had, 30 or 7 days before.
- `audit.audit_logs` (Phase 1): category, actor, action, resource, tenant of the resource, IP address, request ID, detail. Insert and read only.

## Abuse (Phase 9)

`0025_abuse.sql`, in the schema `abuse`. Everything here comes from events that can be lost, so it is a hint and never a record of what was sent. `0033` adds `customer.customers.sending_blocked_at`: nothing of this customer leaves. The view `mail.mailbox_details` and `mail.customer_forwards()` include it, and a trigger tells the workers.

| Table | Content |
|---|---|
| `sending_counts` | Per mailbox and hour: messages, recipients, refusals, sign-ins. Never who the recipients are. `judged_*` is what an administrator has already looked at. 30 days |
| `sign_in_networks` | Networks (`/24`, `/48`) from which mail programs signed in, per day. 30 days |
| `cases`, `case_events` | One open case per mailbox and kind, and its history. Events are only added |
| `dmarc_days` | What other providers report about a domain. 90 days |
| `blocklist_states` | What each blocklist said about our addresses, as periods. One year |
| `seen`, `queued`, `connections`, `event_sources` | Working memory: repeated events, whose message is in the queue, who is signed in, and when each mail server last reported |

**Lists and shared mailboxes follow their members** (triggers in `0040`): whatever changes the `state` of a mailbox raises the revision of every list and shared mailbox it belongs to, in the same transaction, and a destroyed one loses its member rows. A domain that becomes active or ends raises the lists for own people only. `mail.recipients(id)` is who gets the mail of a list now. Locks are always taken in this order: customer, people, shared mailboxes, lists, each by ID.

`mail.mailboxes` has the block itself: `sending_blocked_at` and `sending_block_rank`. A trigger copies it to a mailbox that is created again under the same address.

## Mail log (Phase 12)

`0042_mail_log.sql`, in the schema `trace`: what became of each message for each recipient, and who signed in where. **Never subject or content.** The rules are in `crates/mail-log`, how the reports arrive is in [08](08-stalwart-integration.md#mail-log). Like the figures of abuse it comes from reports that can be lost: it is never used for money or blocks.

| Table | Content |
|---|---|
| `deliveries` | One row for one recipient **and one customer**. Mail between two customers makes two rows, and neither says anything about recipients of the other. `received` never has the answer of a server; the database refuses it. `received` with `other_server` was passed on to the new mail server of the domain, which has its own row; nobody is shown it. One partition for each day |
| `sign_ins` | Per mailbox, day, way, address and result: how often, first and last time. At most 50 addresses with wrong passwords a day, the others are one row. By day |
| `last_sign_ins` | One time for each mailbox and way, and the one before it (`0058`), for a success that the mail server takes back. Stays as long as the mailbox |
| `sign_in_countries` (`0058`) | From which countries each mailbox was opened: first and last time, no address. `new_at` is when it was new, or came back after half a year. `judged` and `warn_*` are the work of the warnings. One year after the last sign-in |
| `wrong_networks` (`0058`) | How often a mailbox was refused because of the networks of the company, in the hour that began at `since`. Gone 30 days after the last one |
| `refused_addresses` (`0061`) | Refusals at the mailboxes of a customer, for each address (IPv6: the /64) and hour of the clock, and how many of them only because of the network. For the warning before a ban. Two days |
| `unknown_recipients` | Mail to names that nobody has, at most 200 a day for each domain. By day |
| `lists_written_to`, `unproven`, `batches` | Working memory of two days: which list a connection wrote to, what happened to mail before its sender was proven, which reports were taken in |
| `servers`, `gaps` | Since when each mail server reports, and when it did not |
| `cancelled` (`0044`) | Messages that we took out of a queue, because the server does not report that: written before, and `done` after. `trace.state_now()` makes `cancelled` and `unknown` from it when somebody reads; `deliveries` never has these two |

- **The ID of a delivery** begins with the number that the mail server gave the message, and that begins with the time. So rows are in the order of the messages, and a late report finds its day alone.
- **Days go as whole partitions.** `trace.drop_day(keep)` takes 7 to 180 days and nothing else, and only while the time is sure. `trace.make_days()` makes them a week ahead. The usage worker calls both every hour.
- **`trace.erase(customer, most)`** deletes the rows of a customer, `true` while there are more. `customer.erase_step()` calls it.

## Mail rules of a company (Phase 15)

`0064_mail_rules.sql`. What they do is in [08](08-stalwart-integration.md#rules-of-a-company), how they get to the servers in [09](09-provisioning-workflow.md#mail-rules-of-a-company).

| Table | Content |
|---|---|
| `mail.rules` | One row for each company that ever set something: footer, kinds of files, what happens with false names, strictness of the spam filter, and how far the worker is |
| `mail.rule_senders` | Blocked and allowed senders, at most 500 of each kind |
| `mail.rule_names` | Up to 20 protected names with the addresses that may use them |
| `mail.rule_copies` | Who gets copies of whose mail, and in which direction |
| `mail.rules_due` | Companies whose rules have to be written again. Rows are only added, by triggers, so nobody who changes a mailbox or a domain waits for it |

`mail.mailboxes.inside_only` marks mailboxes that are only for the inside. A mailbox that is deleted leaves all copies. The automatic `postmaster@` and `abuse@` are not led into a mailbox for the inside.

## Usage (Phase 9)

`tenant.usage_daily` (`0026_support_and_usage.sql`): domains, mailboxes and storage of each customer per day, kept for three years. A finished day never changes; a trigger refuses it. The one exception is `messages_sent`, filled in once an hour after the day has ended. It is empty when nobody's mail was counted on that day.

## Imports (Phase 12)

`0041_imports.sql`, schema `imports`: old mail from other providers. Not to be mixed up with `mail.mailbox_imports`, which are files with new mailboxes.

| Table | Content |
|---|---|
| `jobs` | One import of a domain: provider, server, choices, state (`checking`, `running`, `waiting_for_mx`, `finishing`, `ended`, `stopped`) |
| `mailboxes` | One old mailbox and where it goes: sealed password and who entered it (`password_by`), state, problem in one word, counts, lease. `server_changes` tells the worker that the server was corrected while it tried the former one (`0046_import_servers.sql`). One open import for each mailbox |
| `folders` | Folders there, how far the round is |
| `batches` | What was copied: number, time, size and the first half of the SHA-256 of each message, 40 bytes for each. No subject, no sender. Stored **before** a batch is sent, with the number of messages of the same time and size at the mail server, so a batch that was cut off can be counted |
| `failures` | Messages that did not come: folder, date, size, reason |
| `microsoft_tenants`, `microsoft_consents` | Companies at Microsoft that accepted our app |
| `failed_sign_ins` | Of the last hour, for the limits. `unreached` is empty if the server refused the password; otherwise it says in one word why nobody got as far as that |
| `switch`, `worker` | One row each: all imports stopped, and the process that runs |

- `imports.hindrance(mailbox)` says why nothing may be added to a mailbox now: `blocked`, `suspended`, `domain_moving`, `mail_server`. The worker asks before every batch.
- A trigger on `mail.mailboxes` stops the import of a mailbox that is deleted, and removes the password. Another one sets `careful` for a new import if something may have come before: then time and size decide what is there already.
- `imports.erase()` is a part of `customer.erase_step()`. `imports.forget()` deletes the notes 30 days after the end.

## Old records (Phase 10)

`0034_old_records.sql`. `audit.forget_entries()`, `identity.forget_sign_ins()` and others delete what is older than the time written in them, at most 10,000 rows in one call. They run as the owner; the application role may call them, but cannot delete those rows itself. The usage worker calls them every hour. How long each record is kept is in [11](11-security-assessment.md#how-long-records-are-kept). A table with a time and personal data needs a line there and a place in `crates/tenants/src/forget.rs`.

`0035_erasure.sql`: `customer.erase_step()` erases a closed customer for which `erase_requested_at` is set, one piece in each call, and sets `erased_at` at the end. It is the only way to change an audit entry. A new table with names or addresses of customers needs a line in it; the test `a_closed_customer_is_erased_everywhere` searches every table.

`0036_large_platforms.sql`: two indexes, and `mail_node_usage` and `customer.erase_step()` read each table once instead of once for each server or domain. The results are the same. With 100,000 mailboxes the migration takes less than a second.

`0038_gone_customers.sql`: `infrastructure.gone_customers()` gives the IDs and times of closed and erased customers to the container `backup-files-reports`, which keeps them outside of the database, see [15](15-monitoring-and-recovery.md#customers-who-must-stay-erased). `customer.erase_step()` also erases what a restore noted about mailboxes and forwarding addresses.

**Tables with policies and times:** a condition such as `hour >= (d.day::timestamp AT TIME ZONE 'Asia/Kolkata')` never uses an index there, because PostgreSQL checks the policy first. Work out the times in a query before, and hand them over as parameters.

## Row-level security

A second line of defence behind the checks in [07](07-authorization.md). Every transaction of the application sets `app.scope`, and policies compare ownership columns with it:

| `app.scope` | Sees |
|---|---|
| `system` | Everything. For sign-in, links, workers and server commands. |
| `platform` | Everything except attempt counters |
| `reseller:<id>` | The reseller, those below it, their customers, and all their users, domains, mailboxes, subscriptions, wallets and prices |
| `customer:<id>` | The customer, its users, domains, mailboxes, subscription and own payments |
| `support:<user>` | Resellers and customers, of which the application reads only the names, and the support access of this person |
| missing or unknown | Nothing |

Only the scopes `platform` and `system` see mail nodes and their checks. These two tables also force the policy on their owner, so `platform_owner` sees no rows without a scope.

Writing is stricter: outside the platform, a reseller or customer can only be written below a visible reseller, so nobody can create or move one elsewhere, or change their own owner. The own contact has [one exception](07-authorization.md#the-own-tenant). A user with a password cannot be deleted.

Policies find the visible tenants once per statement and compare IDs. Never call a function with a column of the row in a policy: that cost 0.1 ms per row and made one search take minutes on 600,000 entries.

The setting ends with the transaction; a session-wide one would leak to the next user of the pooled connection. The pool is private to `rbac::Db`, so a query without a scope cannot be written elsewhere. A test fails if a new table with tenant data has no policy.
