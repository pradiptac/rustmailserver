# 07. Authorization

A user has one home tenant and one role in it. Someone who works for two tenants needs two addresses. Two questions, both answered in Rust for every request:

1. **Role:** may this user perform this *kind* of action?
2. **Ownership:** does this *particular* resource lie inside the user's scope?

| Role | Rank | Scope | Reaches |
|---|---|---|---|
| `SUPER_ADMIN` | 100 | platform | Everything |
| `SUPPORT_AGENT` | 90 | names; one customer at a time | Names of resellers and customers, alarms and mail servers. Reads one customer for an hour after giving a reason; changes nothing. See [Support access](#support-access) |
| `MASTER_RESELLER` | 80 | reseller subtree | Own resellers and all their customers |
| `RESELLER_ADMIN` | 70 | reseller | Own customers |
| `RESELLER_STAFF` | 60 | as the reseller or master they work for | All its customers, limited by their permissions; no assignment to single customers |
| `CUSTOMER_ADMIN`, `CUSTOMER_STAFF` | 50, 40 | customer | Own users, domains and mailboxes (admin); mailboxes if permitted (staff) |
| `MAILBOX_USER` | | mailbox | Own mailbox settings; not a platform login |

## Permissions

"yes" comes with the role, "+" can be added for one person, "open" holds only for a customer that support has opened.

| Permission | `SUPER_ADMIN` | `SUPPORT_AGENT` | `MASTER_RESELLER` | `RESELLER_ADMIN` | `RESELLER_STAFF` | `CUSTOMER_ADMIN` | `CUSTOMER_STAFF` |
|---|---|---|---|---|---|---|---|
| `users:read` | yes | open | yes | yes | yes | yes | |
| `users:manage` | yes | | yes | yes | + | yes | |
| `users:support` | yes | | yes | yes | + | yes | |
| `audit:read` | yes | open | yes | yes | + | yes | |
| `resellers:read` | yes | | yes | yes | yes | | |
| `resellers:manage` | yes | | yes | | + in a master | | |
| `customers:read` | yes | open | yes | yes | yes | | |
| `customers:manage` | yes | | yes | yes | + | | |
| `domains:read` | yes | open | yes | yes | yes | yes | |
| `domains:manage` | yes | | yes | yes | + | yes | |
| `mailboxes:read` | yes | open | yes | yes | yes | yes | + |
| `mailboxes:manage` | yes | | yes | yes | + | yes | + |
| `mail-log:read` | yes | open | yes | yes | + | yes | + |
| `plans:assign` | yes | | | | | | |
| `billing:read` | yes | open | yes | yes | + | yes | + |
| `billing:manage` | yes | | yes | yes | + | yes | |
| `plans:manage` | yes | | yes | yes | | | |
| `wallets:manage` | yes | | yes | | | | |
| `api-keys:manage` | yes | | yes | yes | | yes | |
| `branding:manage` | yes | | yes | yes | + | | |
| `mail-nodes:read` | yes | yes | | | | | |
| `mail-nodes:manage` | yes | | | | | | |
| `mail-queue:manage` | yes | | | | | | |
| `abuse:read` | yes | | yes | yes | + | | |
| `abuse:manage` | yes | | yes | yes | + | | |
| `support:access` | yes | yes | | | | | |
| `monitoring:read` | yes | yes | | | | | |
| `backups:read` | yes | | | | | | |

A permission opens a kind of action; scope and rank still limit it. `RESELLER_ADMIN` sees only its own reseller. Mail nodes belong to the platform: their two permissions cannot be given to single persons. Reading the queue needs `mail-queue:manage` too, because it shows who writes to whom. The permissions for mailboxes cover aliases, forwarding addresses, another address and giving an address away. Whoever gives one away needs the authority to lift every suspension that applies; a block for abuse must end first, because a new mailbox at the address would not have it.

**Permissions of single staff members**

- For staff of resellers and of customers. Given by an administrator of the same tenant or someone above, who can add only permissions they hold themselves.
- They work from the next request on, and a change of role clears them.
- Whoever has at least one needs two-step sign-in. Without it, open sessions can only set it up, and nobody can turn it off while they have a permission. See [06](06-authentication.md).
- Staff never act on colleagues, whatever permissions they have. With `users:manage` they manage users of customers, and [the rules for signing in](06-authentication.md#rules-of-a-company) of customers, but not those of their own company.
- Staff of a customer can get only `billing:read`, `mail-log:read` and the two permissions for mailboxes. They do not see the domains.
- Staff of a master with `resellers:manage` can create a reseller but not invite its administrator, whose role ranks higher.

## Making the check hard to forget

A tenant query needs a transaction, a transaction needs a `Scope`, and a `Scope` comes only from an `Identity` that was loaded from a valid session:

```rust
let mut tx = db.begin(identity.scope()).await?;  // also sets the scope for row-level security
```

Queries filter by the scope explicitly, and [row-level security](04-database-schema.md#row-level-security) repeats the check in the database. Each was tested with the other switched off.

A reseller's scope resolves through the closure table:

```sql
WHERE c.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy WHERE ancestor_id = $scope)
```

## Rules

- IDs in paths, bodies and headers name a resource; they never grant access to it.
- Nobody grants a role above their own, acts on someone above them, or changes their own role, permissions or status.
- Administrators of equal rank may act on each other. Support agents and staff may not.
- A block can be lifted only by someone of at least the authority of whoever set it (see below).
- One active super administrator always remains, also when two block each other at the same moment.

## Support access

Support staff see lists of names. To look at a customer they give a reason of at least 10 characters (`POST /support-grants`) and send the ID of the answer as `X-Support-Grant` with each request.

- **It lasts an hour at most,** and ends earlier with the session, a new password, a block of the person, or when the customer is closed. Database triggers do that, so no way to end a session can forget it.
- **The request runs in the scope of that customer,** with the permissions marked "open" above. Everything that keeps customers apart also holds here. Nothing can be changed.
- **The customer and its reseller see it** in the audit log, with the reason. The end is written down only if it came before the hour was over.
- **Without it,** requests run in the scope `support:<user>`, which sees names and the person's own grants. Each route is closed for support staff unless it is listed in `apps/api/src/support.rs`.
- **Not for support at all:** resellers beyond their names, cases of abuse, backups, usage history. In an opened customer they see what a mailbox sends, the DMARC reports of a domain, the sign-in rules of the company, and where people signed in from. They change none of it.
- **At most 20 a day** for each person (`RM__SUPPORT__GRANTS_PER_DAY`).

Whoever adds a permission decides in `Permission::for_support` and `for_api_keys` whether support staff and API keys get it. The compiler asks.

## Status of a tenant

| Change | Allowed when |
|---|---|
| Suspend | Not closed. Needs a reason: `billing`, `abuse` or `admin`. Suspending again replaces reason and authority, but not `abuse`: that is `409` until it is restored |
| Close | A reseller has no open customers or resellers |
| Restore, from suspended or closed | The reseller above is not closed |

- While a tenant is suspended or closed, nobody in it or below it can sign in, and open sessions stop working. No data is deleted.
- **Mail of a customer** follows its status at once: suspended for `billing` or `admin`, or closed, nobody can sign in to a mailbox or send, and incoming mail is stored. For `abuse` it is refused too, and forwarding addresses are removed from the mail server until the customer is restored. Closing does not soften that: the reason is no longer shown, but kept for the mail.
- **Mail of a suspended reseller's customers** keeps working, because the suspension is not about them. Nobody can create mailboxes for them meanwhile.
- Nobody edits their own reseller or changes its status. A master manages the resellers below it, not itself.
- No customer or reseller can be created under, and no customer moved to, a reseller that is suspended or closed, or whose master is.

**Who can lift it.** The tenant keeps the authority of whoever suspended or closed it (`Identity::authority`). Only someone with at least the same can change that status in any way:

`SUPER_ADMIN` 100 > `MASTER_RESELLER` 80 > staff of a master 75 > `RESELLER_ADMIN` 70 > staff of a reseller 60

Authority is the rank of the role, except for staff of a master. They act for the master, so a reseller administrator cannot undo what they did, although the role `RESELLER_STAFF` ranks lower. This applies to suspensions, closures and blocks, not to who may act on whom.

The reason does not decide who can lift a suspension. One for `abuse` set by the platform can be lifted only by a super administrator; one set by a reseller can be lifted by that reseller.

**Abuse stays abuse.** No other reason replaces it, and no API key ends it, also not by closing and opening again. Otherwise a program that stops a company for an unpaid bill and later lets it go would free whoever was blocked for abuse. This holds for resellers, customers, domains and mailboxes.

## Erasing a customer

For somebody who asks to have their data deleted.

1. If they want a copy: `docker compose exec -T api resellermail-api export-customer <ID> > customer.json`. The ID is in the address of the customer's page. It is one JSON object with a list for each kind of record. It has no passwords, keys or other secrets, and no mail: people take that with a mail program. It is written to the audit log. The file has personal data, so delete it when you have handed it over.
2. Delete the domains, mailboxes and forwarding addresses, and close the customer. Deleted mailboxes can be brought back for some days, see [09](09-provisioning-workflow.md). Until they are gone, nothing is erased.
3. On the page of the customer: "Erase data". It asks for the name and a reason. Only an administrator of the platform can do it. A second person is not needed.

The usage worker does the work within minutes, in small pieces, and goes on after a break. If the restore of a mail server brings mail of the customer back meanwhile, the work waits until that mail is deleted for good again. Others do not have to wait.

| Goes | Stays |
|---|---|
| Name and contact of the customer | Its ID, so that invoices and history still belong together |
| Email addresses and names of its users, sign-ins, sessions, API keys, second factors | The users as "Erased user" |
| Names, addresses and network addresses in the audit log | What happened, when, by which ID, and entries of the erasure itself |
| Names of deleted mailboxes, forwarding addresses and domains | Usage in numbers |
| Notes about abuse, reasons of support, messages of the payment provider | Invoices, credit notes, payments, ledger, and the billing address if there is an invoice |

Backups still have the data until they expire. **After a restore from a backup from before,** the customer is erased again by itself, because its ID is also kept outside of the database, see [15](15-monitoring-and-recovery.md#customers-who-must-stay-erased). Read the report of `after-restore` nevertheless: it says until when that list knows everybody.

## Names in lists

A name says as much as an ID, so it follows the same scope, at the time of the request:

- **Upwards nobody sees anything:** a reseller finds no `parent_name`, and a customer nothing about its seller's level or above.
- **A plan** has the name that the direct seller gives it (`billing.plan_name`), also in the search for plans. A search in the names of higher levels would reveal them by its hits.
- **`balance_minor`** of a reseller is there for itself, for the one right above and for the platform, with `billing:read`.
- **`plan_name` and `subscription_state`** of a customer need `billing:read`.
- **`actor_name`** in the audit log is hidden together with the email address if the person is outside the scope. After a move, the new reseller reads the history without the names of the old one.

## The own tenant

The row policies let nobody write their own tenant: a reseller could otherwise change its parent or status if a check in the code were missing. The contact is the one exception. `identity.change_own_contact` (`SECURITY DEFINER`) writes only `contact_email` and `contact_phone`, and takes the tenant from the scope, not from its caller. A further policy would have been wrong: policies choose rows, not columns, so it would have opened the whole row.

Only administrators may call it, in a session of their own. Every change is audited with the old and the new contact. The name stays with whoever is above.

## Domains

- **Ownership first.** A name is only a claim until a random value, different for each claim, is found in its DNS. Only then does it reach the mail server. Otherwise anyone could add a large mail provider's domain and receive what our other customers send there.
- **A claim blocks nobody.** The first proof wins; a later one is shown as `name_taken` and changes nothing.
- **Names of the platform** (portals, webmail, the domain of the brands, all mail servers, the zone of the permanent names and those in `RM__DNS__RESERVED_NAMES`, with everything below) cannot be added.
- **Suspension** follows the authority rule above. It also covers deletion: whoever cannot lift a suspension cannot delete the domain either, because adding it again would lift it. A customer can neither suspend nor restore.
- **A suspended or closed customer** gets no new domain, and its claims rest. Its active domains stay on the mail server; what happens to the mail is decided per mailbox, see [above](#status-of-a-tenant).

## Mailboxes

- **Suspension** follows the authority rule above. Unlike domains, a customer can suspend and restore its own mailboxes, but not lift what someone above set.
- **Deletion** needs the authority to lift the suspension of the mailbox and of its customer. Otherwise a new mailbox under the same address would lift it, and evidence of abuse would be gone.
- **Only a person deletes a mailbox.** It can be restored for 30 days, so that a mistake can be undone. Whoever may manage mailboxes can also destroy it at once. No status of a customer or reseller ever leads to deletion.
- **Many mailboxes at once** need the same permission, and for each mailbox the same rules hold as for one: nobody gets around a suspension from above, the limit of the plan or that of an hour. It cannot destroy anything at once. When several are deleted, all administrators of the customer get an email, also about their own people: it can be a mistake, or somebody with a stolen password.
- **A new password** can be set by everyone with `mailboxes:manage`, also by the reseller, who could then read the mail. The audit log shows it to the customer.
- **An automatic reply** can be set and ended by everyone with `mailboxes:manage`, also by the reseller; then the administrators of the customer get an email. Its text needs the same permission, the list shows only that there is one. The owner can always turn it off in the webmail, and that counts: the platform does not turn it on again.
- **Handing a mailbox over** gives colleagues the address of somebody who has left and, if wanted, a copy of the old mail. Everyone with `mailboxes:manage` can do it, also the reseller. The copy needs a reason. The audit log shows both to the customer, and if somebody outside the customer did it, the administrators of the customer get an email. Whoever chose the colleagues should know what the law says about private mail.
- **An invitation** is the better way: the owner chooses the password, and nobody else knows it. Whoever has the link shown knows it too, so the audit log says `link_shown` and the owner is told. The reseller can do both, as with a password.
- **A forgotten password** is replaced by the owner alone, with a private address. Whoever has `mailboxes:manage` can remove that address, see only a hint of it, and switch this help off for the whole customer. Nobody can enter an address for somebody else, except by inviting it: then the owner decides whether it stays. See [06](06-authentication.md#owners-of-mailboxes).
- **While its domain moves to another mail server,** nobody can change a mailbox for up to an hour. Suspending works all the time.
- **Limits** come from the plan. Deleted mailboxes that can still be restored count.

- **A block of sending** is a state of its own with a rank, not the switch `allowed.sending`. The customer cannot lift it. It ends only when the password was changed after the block **and** someone with `abuse:manage` of at least the same rank lifts it. The third block within 30 days, a block set by an administrator of the platform, and cases the platform has kept for itself need the platform, until it hands the case back (`platform_only`: false). Deleting the mailbox and creating it again does not end it. See [08](08-stalwart-integration.md#abuse).
- **A block of a whole customer** can be set and ended only by the platform. Resellers see its case. Suspending and restoring the customer, new mailboxes and new forwarding addresses do not get around it.

## Mail log

It shows who writes to whom, so `mail-log:read` is a permission of its own. No API key can have it, and staff only if an administrator gives it. Last sign-ins in the list and the file of mailboxes need it as well.

- **The customer** searches all its mailboxes at once.
- **A reseller, the platform and support** enter one complete address. An address that does not exist and one of somebody else get the same answer. Support reads it only in a customer that it has opened.
- **The customer sees each of these requests** in its audit log. For support, whose transaction can only read, the entry is written before in one of its own; without it nothing is read.
- **A sender sees all recipients of its message,** also those in Bcc, but of a list only the list. **A recipient sees only itself.** Whether a message went to other customers of the same mail server is said to nobody.

## Usage history

`GET /usage` and `GET /usage/total` need `customers:read`: a reseller sees its own customers, a master also those of its resellers. Customers have no access, because the storage of single days says how a team works. After a move the history goes with the customer; the previous reseller no longer sees it.

## Billing

- **A seller deals only with those right below it:** sets their prices, keeps their wallets, enters their payments. Nobody changes their own price, balance or credit limit.
- **Only the platform** makes plans, refunds, credit notes and tax settings.
- **A customer** orders for itself only if it is directly under the platform.
- **After the check in the caller's scope,** an order goes on in the scope `system` in the same transaction, because it charges levels the caller must not see. What comes back is filtered again: own amounts only.
- **Audit entries of a customer have no amounts,** because they move with it to another reseller.
- **The billing block** is lifted by payment only, and payment lifts nothing else, see [13](13-billing.md#subscriptions). If another portal sells, only `plans:assign` sets it. That, a first plan or a first share lifts it; what the platform had set, no share lifts.
- **`plans:assign`** gives plans, says who has not paid and invites the first administrator of a tenant that nobody administers yet. It opens nothing else about users. Its changes are made in the scope `system`, after the customer was found in the scope of the caller.
- **Numbers of another portal** (`external_id`) are for the platform only: others get `null`, and `403` if they send one. Otherwise they could find out which exist.
- **Totals and shares:** nobody changes their own total, and a master only those right below it, out of its own. What the platform gave a customer directly, only the platform changes. Whose customer it is not, hears `404`, also while the switch is off. See [13](13-billing.md#totals-and-shares).

## Brands

- **Which one applies:** for a customer that of its reseller, else of the master, else of the platform. Staff of the platform and resellers see the look of the platform in their portals.
- **Who changes it:** each reseller its own, with `branding:manage`. A master reads those below it but does not change them. The platform can change every brand and switch one off.
- **Switched off:** the address no longer works as a portal, the logo is gone, and customers get the brand above. Name and help link are not shown in the support contact either. A new name does not switch it on again.
- **An address is never given to anybody else,** also after the reseller has changed it or was closed, because old emails and bookmarks lead there. Old addresses go on showing the brand. Five per reseller at most.
- **Names and addresses cannot imitate** the platform or another brand. They are compared with accents, digits for letters and `rn` for `m` made equal. Only Latin and Indian letters are possible, and not both within a word, because some Indian digits look like an o. `<subdomain>-mail` is the webmail of a brand, so no subdomain ends like that. Imitations of companies outside the platform are not recognised: the platform must look at brands and switch them off.
- **Emails to customers** have the name of the brand as sender, subject and text. The address of the sender stays that of the platform.
- **A suspended or closed reseller** keeps its brand and addresses, so that its customers find their mail as before. Signing in to the portal follows the [status](#status-of-a-tenant).
- **Logos** are PNG, JPEG or WebP. They are checked by their structure and written anew without metadata, animation or anything behind the end, but not decoded. EXIF rotation is lost with the metadata.

**Support contact.** Everybody sees the contact of whoever sells to them: a customer its reseller, a reseller its master or the platform. If nothing was entered, that is what is shown, and never the contact of a level above.

## Moving a customer

Needs `customers:manage`, and both the customer and the new reseller in the caller's scope. A super administrator can move to anywhere, a master within its tree. Only the platform can take a customer directly under itself.

| Who | Sees afterwards |
|---|---|
| Previous reseller and its staff | Nothing of the customer, from the next request on. One audit entry `customer.moved_away` with its name, not where it went |
| New reseller | The customer, its users, domains, mailboxes and whole history. Email and IP address of actors outside its scope are hidden |
| A master above both | Everything, as before |

The customer keeps its own status and its paid period. The new reseller and everyone above it must sell the plan. What the old one was charged stays with the old one. A share of a total moves into the total of the new reseller, which needs room for it, and gets the plan of that one; directly at the platform it becomes a plan of its own. If anything does not fit, the customer stays where it is. A suspension of the previous reseller no longer reaches it. Taking it out of a suspended or closed reseller therefore needs the authority to lift that suspension.

## Cancelling an invitation

`users:manage` can delete a user of a lower or equal role, by the rules above, as long as they never set a password. This frees the address; the links stop working and the audit entries stay. If the invited user was blocked, the authority rule applies. Accepting and cancelling lock the user first, so only one of them succeeds.

## Tests

`scripts/test-integration.sh`. A matrix test (`apps/api/tests/integration/matrix.rs`) calls **every** route as a user of tenant A with IDs of tenant B and expects `404`. It reads the route list from the OpenAPI document, so a new endpoint without coverage fails the build.
