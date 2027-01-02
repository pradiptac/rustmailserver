# 09. Provisioning workflow

## Domains (Phase 4)

```mermaid
stateDiagram-v2
  [*] --> pending: added
  pending --> verified: both resolvers see the proof
  pending --> deleted: deleted, or 30 days passed
  verified --> active: on its mail server, both DKIM keys known
  active --> deleting: deleted
  verified --> deleting: deleted
  deleting --> deleted: removed from the mail server
```

The API only writes what is wanted. `provisioning-worker` claims a due domain (`FOR UPDATE SKIP LOCKED` with a lease of two minutes) and does one step.

- **Every step can be repeated.** A worker that dies is replaced when its lease ends. The mail server recognises our domain by its marker; deletion removes only a domain that carries it.
- **A request during the work is not lost:** the worker postpones the next step only if nobody asked for one meanwhile.
- **Failures** are repeated after 10 seconds, then ever later, at most hourly. The platform sees the kind of failure in `last_error`.
- **Order:** changes on the mail server, such as suspensions, go before lookups. Two of the four parallel slots never take claims without proof, because anyone can add those and make their lookups slow.
- **Checks:** every minute in the first hour, every 10 minutes on the first day, then hourly, after a month daily. Daily once all records are right. After a failed lookup between 5 minutes and an hour, depending on the age.
- **The proof** is a TXT record `_mail-verify.<domain>` with `mail-verify=<code>`. It does not name the platform, because customers of a reseller see it.
- **Two resolvers** (Cloudflare and Google) must agree on a proof. They see the names of checked domains. If one fails, nothing is concluded and the last result stays. After 24 hours of failures `dns_ok` turns false.
- **A proven claim to a name in use** does not expire while the proof is there.
- **A suspended domain** is switched off on the mail server, also while its deletion waits. Before each call the state there is stored as unknown, so a lost answer leads to another call. See [08](08-stalwart-integration.md#behaviour-that-shapes-the-design).

- **A result belongs to one server.** Every result is stored only if the domain is still on the same mail server with the same ID there. After a move, a late answer of the old server changes nothing; this also holds for mailboxes and forwarding addresses.

### Mail before the MX changes

- **The worker looks at the MX** with the other records and stores whether it is ours in `mx_elsewhere`. What the mail server was told last is in `sent_elsewhere`, empty while its answer is missing.
- **Ours** is an MX that names one of our servers or our permanent names, also with others beside it. No MX, or one that refuses all mail, counts as ours too: nobody else would take the mail.
- **A lookup that failed, or resolvers that differ, change nothing.** A new domain counts as elsewhere until its first lookup.
- **`mail_arrives`** tells people: `here`, `elsewhere`, or `split` as a warning, when the mail server cannot send such mail on yet.

### Second domains

A domain can be a second name of another one of the same customer: every address of the main domain works there too.

- **Mirrored addresses** are rows in `mail.addresses` with `mirrored`. Triggers write them in the same transaction as the address itself, so no way of adding one can forget them. A name that is in use in the second domain already stays with its owner; when it becomes free, the main domain gets it.
- **One level only,** both domains on the same mail server. The second has its own DKIM keys and its own proof, and counts as a domain of the plan. New addresses are made in the main domain only.
- **Sending** from it waits for its own SPF and DKIM records. Receiving does not.
- **Suspension:** the main domain takes its second names with it, and brings back those that it took (`suspended_with_main`). Ending the connection does not lift a suspension.
- **Deletion:** the main domain only without second names. A second name goes after its addresses have left the mailboxes on the mail server.

### Mail to unknown names

One active mailbox of the domain can take it (`catch_all_mailbox_id`). While that mailbox is suspended or waits for its deletion, unknown names are refused as usual; when it is destroyed, the choice ends. Second domains follow the main domain. While an address goes from one mailbox to another in a [hand-over](#somebody-leaves), unknown names are refused as well.

**In a [move](#moving-a-domain-to-another-server)** all of this goes along, and it can still be changed until the domains are closed. A domain with an open move of its own cannot become a second one: it would go two ways.

### Choosing a mail server

When the ownership is proven, any worker chooses the server in the same transaction that makes the domain `verified`. The worker of that server creates it there. The rows of all servers are locked meanwhile, so limits are exact with several workers.

1. The server that an administrator chose (`PUT /domains/{id}/mail-node`), if it can take the domain.
2. Otherwise, with a zone for permanent names, one with a public address: only there do domains get such a name.
3. Otherwise the one that has most domains of this customer.
4. Otherwise the one with the smallest load relative to its limits: domains, mailboxes or storage, whichever is closest to full.

A server can take a domain if it is `active`, has room in all its limits, and its last three checks did not all fail. A server without limits always counts as empty, so set limits on all or none.

- **No server has room:** the domain stays `pending` with `last_error` `no_server`, is tried again at least every 5 minutes, and does not expire while the proof is there. `domains.being_prepared` in the summary counts these. Their owners see `being_prepared` and nothing about servers.
- **Limits count only here.** They do not stop new mailboxes in domains that are there already, because the customer has paid for them. Leave some room, and set a server to `maintenance` or `draining` to keep new domains away.
- **A removed server** stays removed, even while it is still in the settings: it is not checked, gets no domain and is not shown.

## Permanent names (Phase 8)

With a zone of our own (`RM__MAIL_NAMES__ZONE`), customers publish names that never change. A domain can then move to another mail server while only our entries change.

| Who | Record | Value |
|---|---|---|
| Customer | MX | `10 <code>.<zone>` |
| Customer | SPF | `v=spf1 include:_spf.<zone> ~all` |
| Platform | A, AAAA of `<code>.<zone>` | Addresses of the server in `mail_node_id`, never of another |
| Platform | TXT of `_spf.<zone>` | Addresses of all servers that are not removed |

- **Three loops** in the provisioning worker, every two seconds: write our entries, look them up, and change what customers have to publish. Only one worker writes at a time, with a lease of two minutes.
- **The order matters.** Customers are asked for the new values only once our entries work: Cloudflare has confirmed the address, and public DNS shows the list for SPF. A new domain waits up to 20 seconds for its name; without it, it starts with the name of its server.
- **Existing domains** show MX and SPF as `incorrect` until the owner changes them. Mail goes the old way meanwhile, `sending_since` stays and nothing is blocked. The set-up at Cloudflare replaces our earlier values without a question, and only those.
- **We touch only our own entries,** which carry a comment. An entry with the right value is taken over. Another one at the same name stays and is reported as `in_the_way`. Entries with our comment that we do not know are counted, not deleted: after a lost database they may be all that keeps mail working.
- **Every hour** the whole zone is compared. In between only changes are sent.
- **A deleted domain** keeps its name for 30 days, because its MX record may still be there.
- **Cloudflare is down:** repeated after 10 seconds, then at most every minute. Existing entries stay, so mail is not affected.
- **A server without any address** gets no names. If its addresses are emptied, the last entries stay.
- **Without a key** a person makes the entries from `GET /mail-names`. After a move the name leads to the old server until that person has changed it.

## Mailboxes (Phase 5)

```mermaid
sequenceDiagram
  participant C as Customer
  participant A as API
  participant P as PostgreSQL
  participant W as Worker
  participant S as Stalwart
  C->>A: POST /mailboxes (Idempotency-Key)
  A->>A: permission, scope, limit, password rules, hash
  A->>P: one transaction: mailbox, addresses, audit
  A-->>C: 202, provisioning
  W->>P: claim (FOR UPDATE SKIP LOCKED)
  W->>S: create_account: closed
  W->>P: ID on the mail server
  W->>S: configure_account: name, quota, aliases, access
  W->>P: active, applied_revision, hash removed
```

```mermaid
stateDiagram-v2
  [*] --> provisioning: created
  provisioning --> active: on the mail server
  active --> deleting: deleted
  provisioning --> deleting: deleted
  deleting --> active: restored within 30 days
  deleting --> purging: 30 days passed, or permanent
  purging --> deleted: destroyed on the mail server
```

A suspension is stored beside the status and survives a deletion that is taken back.

- **No job table.** Each change raises `revision`; the worker brings the mail server to the latest state and stores it as `applied_revision`. A job per change would need an order, and old jobs could undo newer decisions. PostgreSQL is the only record; the worker asks it for due rows.
- **Lease, repetition and failures** are as for domains. After a failed call the worker waits 10 seconds, then ever longer, at most an hour, and never gives up. While the mail server is down, whoever has to be blocked is tried at least once a minute, so that nobody can send for an hour after an outage.
- **Four loops:** one only for blocking, deleting and new passwords, two for all mailboxes, one for forwarding addresses and the comparison. So a suspension never waits behind an import. The other loops take rows in turn and do not prefer urgent ones: a customer that keeps asking for urgent work must not hold up everybody. The rows of an import start 0.2 seconds apart, so that single mailboxes of others get their turn. So do those of one action for many mailboxes, unless they are urgent. **In the urgent loop such an action comes last:** a block for abuse, a new password or a single suspension goes before a hundred bulk suspensions (`bulk` in `mail.mailboxes`; any later change of the mailbox ends it).
- **`password_missing`** in `last_error`: the mailbox is not on the mail server and there is no hash to create it with. That happens only after a repair by hand; a new password helps.
- **Exchanging aliases:** if a new alias still belongs to another mailbox on the mail server, the worker first removes the ones that are no longer wanted. Two mailboxes that swap names thus do not wait for each other.
- **A lost answer to a creation:** the account carries our marker until its first settings, so the next attempt finds it. If the mailbox was deleted meanwhile, the worker looks for such an account too and removes it.
- **Passwords** are checked and hashed (Argon2id) by the API at once and never stored. The hash is removed from the platform database once the mail server has it. A mailbox opens only after a waiting new password is set; blocking does not wait for one.

## Access

The strictest rule that applies wins. `mail.mailbox_access` decides, and nothing else does.

| `access` | When | Sign-in | Sending | Incoming mail |
|---|---|---|---|---|
| `refused` | Mailbox deleted; mailbox or customer suspended for `abuse`, also if the customer was closed afterwards | no | no | refused |
| `blocked` | Mailbox or customer suspended for `billing` or `admin`; subscription blocked or ended; customer closed without a suspension for `abuse` | no | no | stored |
| `no_sending` | SPF and all DKIM keys of the domain were never right; mailbox or customer blocked from sending | yes | no | stored |
| `full` | Otherwise | yes | yes | stored |

- **What the customer switched off** (IMAP, POP3, filters from mail programs, sending) applies besides, and stays when `access` changes. Switching off is urgent, like blocking.
- **Removing app passwords** is a wish with the time it was made. The worker repeats it until the mail server has done it, and clears it only if no newer one came meanwhile.
- **Two-step sign-in that is asked for:** the worker visits a mailbox when its time is over, looks once more whether the owner has set it up, and only then locks it. It never locks while the time is not sure, and only whoever could have set it up: see "Nobody is locked unprepared" in [06](06-authentication.md#security-of-my-mailbox). If the rule ends while the worker is at a mailbox, the mailbox gets a new revision, so the worker comes back at once and no lock stays. When a rule begins or changes, or an exemption ends, every mailbox concerned is due at once: app passwords from before open the webmail no longer. The end of the rule, an exemption and the owner's set-up are urgent. The first visit after the upgrade to 0.14 also closes the rights that owners had until then, which ends the open connections of each mailbox once.
- **The page of owners waits for the worker:** it writes a row in `mail.mailbox_security`, makes the visit urgent and looks every 0.3 seconds for at most 12 seconds. If the worker is slower, the page says that the change is on its way.
- **An unpaid subscription** blocks through a column of its own, see [13](13-billing.md#subscriptions). Forwarding addresses keep working.
- **Billing keeps mail coming in,** so that a late payment costs nobody mail. There is no second stage that refuses mail later.
- **Abuse stops everything at once,** in both directions. For a customer it also removes the forwarding addresses from the mail server; restoring the customer brings them back.
- **A suspended reseller** changes nothing for the mail of its customers.
- **Sending opens once and stays open.** Without SPF and DKIM mail would arrive as spam and harm the server's reputation. Later faults in DNS are shown but stop nobody, because a short DNS problem must not stop a company's mail.
- **A suspended domain** is switched off as a whole, whatever its mailboxes may do.
- **Changes close open connections,** so nobody keeps reading with an old sign-in.

## Deletion

Deleting is always a person's request. The mailbox gets `refused` at once and `purge_at` 30 days later; until then it can be restored with all mail, and its addresses stay taken. Then the worker sets `purging`, from where there is no way back, destroys the account, and frees the addresses once they have [rested](#another-address). `?permanent=true` skips the 30 days. Nothing is destroyed for three days after the clock of the platform jumped, except what was deleted with `permanent`, see [15](15-monitoring-and-recovery.md#a-wrong-clock). A subscription that ends, a suspension or a closed customer never deletes mail.

Not done: mail that waits in the queue for a deleted mailbox is not cancelled, see [08](08-stalwart-integration.md#queue).

## Another address

A mailbox is known by its ID, on the mail server by the [permanent mark](08-stalwart-integration.md#behaviour-that-shapes-the-design). So its address can change (`crates/mailboxes/src/names.rs`).

- **A new address:** the names change places in `mail.addresses` in one transaction, and the worker brings the mail server to that state in one patch. The old address stays as an alias. It always has room, also in a plan without aliases, but only one.
- **Lists, shared mailboxes, catch-all and second domains** follow by triggers. An import goes on: it knows the mailbox by its ID.
- **From the planning of a move until the domain is open again** no address changes. The move finds a mailbox by its address.

**An address is given away in three steps,** so that nobody ever gets the mail of somebody else:

1. `release_requested_at`. Every row in `mail.addresses` stays, so the address is still taken. The worker closes the account and gives it its closed name in one patch, and repeats that until the server has confirmed it.
2. The names rest for 15 minutes: `mail.name_rest()`, 10 for the longest connection to the mail server and 5 to spare. Who gets a mail is decided when its transfer ends, so somebody who began before the closing could still reach the next holder. The rest begins when the server refuses the mailbox and no list, contact address or catch-all there leads to it any more. The worker comes every minute and counts at most two minutes for each visit, so a clock that jumps ahead shortens nothing. Whatever opens the mailbox, and every restore, begins the rest again. Without `release_waits_for_mail`, when a colleague takes over the address with its mail, nothing rests.
3. The worker asks the queue. Mail that waits for the address goes back to its senders, because the server refuses it at its next attempt. A message can be for several people, and the search also finds longer addresses (`joanna@` for `anna@`), so nothing that it finds is taken off. Instead the worker remembers what it finds at the first look after the rest (`waited_for`) and waits until none of that is left. What comes later does not count: the server refuses the name by then, so it is for somebody else. A message keeps its number until it leaves the queue. A restore and a move to another server clear that memory together with the rest. When nothing is left, one transaction sets `address_free_at`, takes the rows away and writes them to `mail.former_names`. From here on others can have the address.

`mail.former_names` says which mailbox had a name until when. The mail log, the signs of abuse, a restore and bringing mail back ask it, because their events and copies can be older than the present holder. A row goes when the mailbox is erased or forgotten.

- **Taken back** before the last step, the mailbox just opens again. Afterwards it gets the names that are still free.
- **A block for abuse** cannot be shaken off: no address is given away before it ends, and a mailbox that is created again under any address that the blocked one had is blocked too.
- **An old address of a mailbox that goes on** follows the same rule when somebody takes it away from the aliases (`mail.resting_names`): it leaves the mailbox at once, but others can have it only after it has rested and nothing waits for it. The same mailbox can have it back at any time. That is so for every name that was once the address of the mailbox, or of the person who handed it over.
- **An ordinary alias is free at once,** without rest. `sales@` goes from one colleague to another every day, and mail that is on its way or waits for it belongs to the new one.
- **Limits:** the search in the queue finds a message to several people until all of them have it, so a release can wait for days, also because of a message that is only for a longer address. If the mail server has lost the account, the address stays taken. A foreign server that keeps mail in its own queue and first tries again when the address has a new holder reaches that one; nobody can see such mail. The names of a second domain that ends are free at once, without rest. If a filter of somebody passes mail on to the address just when it gets its next holder, that one gets it. An address that was given away after the last backup of the platform gets no rest when that backup is restored, because its new holder may be on the mail server already.
- **A destroyed mailbox** follows the same rule. Its account and mail go at once, and it stays `purging` until its names have rested and no mail waits for them. One that the server has refused for more than a day and a quarter of an hour, as after the 30 days, does not rest again.
- **Lists and forwarding addresses need no rest.** The server replaces their name with the recipients as soon as it hears it, so no transfer and no queue ever has the name itself.

## Somebody leaves

The address does not [rest](#another-address) here, neither on the way to the colleagues nor back: a letter whose transfer began before the change goes to whoever has the address when it ends, and both are meant to get it.

One request (`crates/mailboxes/src/handover.rs`) closes the mailbox, gives its address away and creates the shared mailbox with its members, in one transaction. A row in `mail.handovers` says so. The rest is work that can be repeated:

1. **The address** goes the way of [another address](#another-address), with one difference: the transaction that would make it free gives it, with the aliases, to the shared mailbox. So nobody else can take it in between. Mail that arrives while neither account has it is refused by the server with an error that the sender sees, usually for a few seconds. See below for a domain with a mailbox for unknown names.
2. **The shared mailbox** is made like every other one, once it has the address.
3. **The copy** (`crates/mailboxes/src/old_mail.rs`), if wanted, into a folder with the name of the person. It is a lane of its own, so that it never keeps other work waiting.

**No mail to the mailbox for unknown names:** while neither account has the address, it is an unknown name for the server, and the mail would go to somebody who has nothing to do with it. So the server has no mailbox for unknown names during that time, in the domain and its second domains:

1. The transaction of the hand-over writes `takes_over_from` at the mailbox that gets the address. From then on `mail.catch_all_address` says "nobody", and a trigger raises `settings_revision` of the domains.
2. The mailbox that has the address keeps it on the server until the worker for domains has applied that (`mail.keeps_names`).
3. Once the server has confirmed the address at its new mailbox, the worker for domains takes the mark away (`mail.names_arrive`), and the old choice comes back. All of it is in the database, so it goes on after a worker has died at any step.

The same holds when a hand-over is taken back. The price: mail to names that nobody has is refused during these seconds too, instead of going to the mailbox for it. A new address, an address that is given away and a restore are different: the old name belongs to nobody then, and mail to it goes where unknown names go.

**Which names come back** says `returns` in `mail.former_names`, not a time: after a wrong clock each table is corrected on its own.

**An automatic reply** ends with the hand-over, and it stays off when that is taken back. The worker takes it off the server and gives the filters back once the mailbox is closed; until then nothing can come in that it could answer. While the mailbox is handed over, no new one can be set.

**Links and the private address:** all links and codes of the person end, because colleagues read the mail that brings them. The private address stays, only to tell the person what happened; nothing opens with it. See [06](06-authentication.md#owners-of-mailboxes) for what becomes of it afterwards.

**The copy opens the closed mailbox,** for nobody but this worker, see [08](08-stalwart-integration.md):

- `open_there` is written before the server opens it and taken away after the server has confirmed that it is closed. Whatever kills the worker, the next one finds the mark and closes first. While it stands, no other work touches the mailbox there, the domain does not begin to move, and the mailbox is not destroyed.
- The worker closes it after a minute at the latest and opens it again for the next turn.
- **Nothing twice:** it goes by the time of arrival, at most 200 messages in one request, and stores the last second that is finished (`reached_at`). Before each batch it compares what the folder has beyond that second, message by message. A message that the person had twice is there twice.
- **It ends** as `failed` before the shared mailbox is 90% full, if that is deleted, if the mailbox is encrypted, or after the server has refused the same five times. What was copied stays.
- **It waits** while one of the two is suspended, and while the domain is closed for its move.

**Limits:** the person counts in the subscription until deleted. Memberships of the person in lists and other shared mailboxes do not go to the colleagues, and neither does the catch-all. Filters and automatic replies are not copied, nor contacts and calendars.

**Taken back:** the shared mailbox gets another address first, then the person gets the old one with its aliases. Until the mail server has done that, usually for seconds, new mail still reaches the colleagues. A copy that is on ends, and what it has copied stays with the colleagues. If the shared mailbox was destroyed or gave the address away, and somebody new has it, the person gets another address, chosen in the request, and with it all the old mail.

## Shared mailboxes

Same steps as for a mailbox, without a password, and then the members (`step_shared` in `crates/mailboxes/src/work.rs`): create, store the ID, settings, members. Each can be repeated, so a worker that dies in between is followed by another that finishes. A change of a member raises the revision of the shared mailbox; if somebody leaves, it goes to the urgent loop.

| State of the shared mailbox | Mail to it | Members on the server |
|---|---|---|
| Active, also stopped from sending | Stored | Those who are active |
| Suspended, or its customer is suspended or has not paid | Stored | None |
| Suspended for abuse, or deleted | Refused | None |

A block of sending is lifted without a new password, because there is none; the email asks to change those of the members.

## Automatic replies

An administrator sets a reply for a mailbox of a person: a subject, a text, and if wanted a first and a last day. `mail.mailbox_absences` holds it, and a loop of the provisioning worker (`crates/mailboxes/src/absence/work.rs`) brings the mail server to it, with a `revision` and a lease as for mailboxes.

```mermaid
stateDiagram-v2
  [*] --> waiting: set
  waiting --> on: first day
  waiting --> own_filters: the owner has filters, and nobody allowed to replace them
  waiting --> failed: the mail server does not take it
  failed --> on: tried again
  own_filters --> on: allowed, or the filters are gone
  on --> ended: last day, the owner, or a person
```

- **The owner's filters rest meanwhile,** because the mail server runs only one script, see [08](08-stalwart-integration.md#automatic-replies). Before the worker turns the reply on, it writes down which filters ran. So another worker can give them back if this one dies in between.
- **It ends once.** On the last day the worker turns it off and switches the filters on again. If the owner has other filters by then, those stay.
- **The owner decides.** The reply is in the webmail like one of the owner's own. The worker looks every ten minutes. If the owner has turned it off, or has switched on other filters, the reply has ended (`ended_by: owner`) and is not turned on again. If the owner has changed the text or the last day, the platform takes that over.
- **A mailbox that is suspended, deleted or may not send** answers nobody, and the reply stays as it is. If its last day passes meanwhile, it ends all the same. Destroying a mailbox removes the reply with it.
- **A new name of a mailbox** changes nothing: the reply belongs to the account.
- **After a move to another server** the worker looks at the reply on the new one. While a domain moves, nobody can change a reply.
- **After a restore** the worker looks at each reply before it changes one. What the owner has turned off meanwhile stays off. **A reply that was set after the moment to which the platform went back is unknown to it:** it answers until its last day, and the owner's filters do not come back by themselves.
- **After a jump of the clock** no reply begins or ends by its date until the time is sure, see [15](15-monitoring-and-recovery.md#a-wrong-clock).
- **If the mail server refuses,** the state is `failed` after three attempts, and the worker goes on trying. The alarm `AutomaticRepliesStandStill` comes after half an hour.
- **Kept for 30 days after the end,** so that the text can be used again. Then it is deleted here. The text also stays at the mail server, turned off, for the owner.

## Forwarding addresses

They follow the same rules with `revision`, but have only one state on the mail server: there or not. Before each call the state is stored as unknown, so a lost answer leads to another call. Deleting removes them at once, without 30 days, because they hold no mail. The mail server may refuse a destination, for example with an unknown top-level domain; then `last_error` is `invalid_input`, also for the customer, and the address can be corrected or deleted.

### Lists

A list is worked on like a forwarding address. Its recipients are computed at each step from the mailboxes that are active then. **Whoever is suspended or deleted leaves, and comes back when restored;** with `everyone`, new mailboxes join by themselves. A list whose members are all away is taken off the server, because it would swallow mail; senders get an error until somebody is back.

### postmaster and abuse

Strangers write to `postmaster@` and `abuse@` when something is wrong with the mail of a domain. Every active domain with a mailbox has both.

- **Made by the platform,** as forwarding addresses to the oldest mailbox of the domain; to a shared one only if there is no person, because it may have no members. The provisioning worker looks every 30 seconds for domains where something is missing or wrong (`crates/mailboxes/src/contacts.rs`), so domains from before 0.10 get them too. If that mailbox is deleted or blocked for abuse, the next one takes over. Without a mailbox there is nobody to write to, and they go.
- **The customer decides.** A mailbox, alias or forwarding address of that name replaces the automatic one at once. Another destination makes it the customer's own, and the platform never touches it again.
- **An automatic one cannot be deleted,** and deleting the customer's own one brings it back. They go only with the last mailbox or the domain, and do not count towards the limits of the plan, whoever made them.
- **While a domain moves** nothing is changed; they are copied like all forwarding addresses.

## Mail rules of a company

Three loops in the provisioning worker write them (`crates/mailboxes/src/rules/work.rs`), so that one company with a server that hangs does not hold up the others.

- **Whatever touches a rule asks for it again,** by triggers: a rule, a domain that comes, goes or moves, an address, a mailbox that is suspended or deleted, a hand-over. `mail.rules_due` gets a row; the worker writes the whole state of the company and removes the rows that it had seen before. So a killed worker repeats, and a change during the work is not lost.
- **First to all servers, then `active`.** A server whose rules are older than version 4 gets nothing, and the state is `waiting`.
- **Copies:** whoever takes over an address by a [hand-over](#somebody-leaves) is not the person whose mail was copied, so the copies end, and everybody concerned gets an email.
- **Moves:** the new server has the rules before it gets the first email. The move waits for that before it closes the old one.
- **Restore:** `after-restore` asks for the rules of all companies again.
- **Erasure** removes them with the customer, and the worker takes them from the servers.

## Comparison

The worker visits every mailbox and forwarding address at least once a day, mailboxes that are 75% full each hour (see [08](08-stalwart-integration.md#full-mailboxes)), and compares the mailboxes of every active domain once a day.

| Finding | Action |
|---|---|
| Mailbox known here, missing on the server | Reported: `missing_since`, and an error in the log. **Never created anew,** because an empty mailbox would hide that mail was lost |
| Mailbox on the server, unknown here | Counted in `unknown_mailboxes` of the domain, and an error in the log. Not touched |
| Other name, quota, aliases or access | The platform's value is applied again, with a warning in the log |
| Other members of a shared mailbox | Corrected |
| Rule about who may write to a list that is gone | Removed |
| Forwarding address or list missing or with other destinations | Created or corrected; it holds no mail that could be lost |
| Forwarding address on the server, unknown here | Not found: the server cannot list them by domain |

Reports appear in the API for the platform and in the log. Alerts follow in Phase 9.

## Moving a domain to another server

The move worker (`apps/move-worker`, `crates/mail-moves`) does this. Copying itself is in `mail-engine` behind the traits `Movers` and `Mover`. `scripts/test-moves.sh` tests everything together with two running mail servers.

| Status | What happens | People |
|---|---|---|
| `planned` | Nothing until two days before `close_at` | work on the old server |
| `copying` | Domain created on the new server, switched off. Everything is copied, again an hour before `close_at` and then every few minutes. New, changed and deleted mailboxes are followed | work on the old server |
| `closing` | `moving_since` is set. The provisioning worker closes the old server; then the last copy, the rest and the comparison | cannot sign in |
| `redirecting` | The new server accepts mail, the old one passes on what arrives. What it had accepted before is copied as well and compared again | cannot sign in |
| `opened` | One transaction changed server, IDs and status. The provisioning worker of the new server opens the mailboxes | work on the new server |
| `finished` | The copy on the old server was deleted, seven days later | |

**Rules**

- **One step per claim,** with a lease of three minutes and a heartbeat. Every step can be repeated, whatever a killed worker did before.
- **Blocking always wins.** The provisioning worker of the server where the domain is remains the only one that opens mailboxes. During a move it still applies suspensions there at once, but never opens anything while `moving_since` is set. The new server learns the wanted state of the mailboxes when it opens, from its own provisioning worker, after the switch. In a suspended domain no mailbox opens before the domain is switched off there.
- **A suspended domain gets no mail on the new server either.** If the domain is suspended, or its customer for `abuse` (`mail.domain_refuses_mail`), the domain stays off there. The move worker looks when it redirects, every few seconds while it works after that, and once more in the transaction that opens the domain: whoever suspends at the last moment wins. The provisioning worker of the new server does the same without the move worker, but only ever switches off. `mail_moves.target_enabled` is what the new server does; an advisory lock (`infrastructure.lock_target`) lets only one of them switch at a time. Mail that the old server had accepted already goes back to its sender with an error message. When the suspension ends, the domain is switched on again. An unpaid customer goes on getting mail, as [always](#access).
- **After a move, the domain of a customer suspended for `abuse`** is switched on only when all its mailboxes refuse mail and its forwarding addresses are gone.
- **Results of an old lease do not count.** Provisioning workers store a result only if their lease is still the current one, so nobody writes the state of the old server over the IDs of the new one.
- **Compared before anything is final.** A single missing or different object keeps the domain closed, and after 60 minutes the move is cancelled. The marks that connect copies with their originals are removed (`finish_item`) only after the result of the comparison is stored; after that the mailbox is never copied again.
- **The old server is switched off for the domain** (`leave_source`) right after it begins to pass mail on, and once more after the opening. While the domain is on, Stalwart asks its own old list of addresses first: it would refuse addresses that are new, and forward mail to destinations that were removed since. The price: it now accepts any address of the domain, and the new server refuses the unknown ones, so their senders get an error message by mail.
- **Mail that arrives on the new server** after the redirection, and folders that filters make for it, are no difference: nobody could stop them. So a folder that exists only there is accepted from then on. The last copy before the redirection removes and compares all folders.
- **Holiday replies:** nobody gets one while the domain is closed. The list of people who had one stays on the old server, so each of them can get one more after the move.
- **The same name again:** if a domain is deleted after its move and added again at once, and gets its old server, it waits there with `conflict` until the move worker has removed the old copy.
- **If the move worker dies** while a domain is closed, the billing worker cancels the move after the same 60 minutes, because it always runs. In `redirecting` only the move worker can help: the billing worker writes an error to its log every minute until it runs again.
- **Cancelling** works until `redirecting`. It takes effect in one transaction; the worker removes the copy later, and until then the domain cannot be planned again. After that point there is only forward: failed steps are repeated with growing pauses, and `failures` and `last_error` show them.
- **A main domain moves with all its second domains,** because each has addresses of the other. Choosing a second one is refused with the name of its main domain. Each domain has a row in `mail_moves`; `main_move_id` leads to the one of the main domain, which the worker works on, and triggers copy its status to the others. All are closed in one transaction, and opened or cancelled in one. A foreign key and a trigger refuse a row for another customer or other servers, and a status that only part of them has. After the opening the old copy of each is deleted by itself.
- **What changes during the copy counts.** Before each round and right before closing, the worker looks which second domains there are (`change::follow`). A new one gets a row, one that is no second domain any more is cancelled (`no_second_domain`) or `domain_deleted`, and everything is copied once more. A new one keeps the domains from closing while it does not show the permanent names (`mail_names`); 30 minutes after `close_at` the move then cancels itself. While they are closed, no second domain, list, member or mailbox for unknown names can be added, changed or ended.
- **Shared mailboxes** move like the others, but without a password. Their members are let in by the provisioning worker of the new server, after the opening. **Lists** are written there with their members, and who may write to them comes first, so no outsider gets through.
- **Lists:** the new server gets each list under its hidden name from the database, also if the old server still has another one, with the names that people know switched off, its rules (`lists`), the way to it (`doors`) and whether everybody is a member (`everyone`), see [08](08-stalwart-integration.md#shared-mailboxes-and-lists). They are not compared as mailboxes are, because the old server may lag behind: the move writes what the platform wants once more after the domain has closed. They leave the old server with the old copy. Until then the old server still refuses strangers at a list for own people, and passes the rest on: to each member as long as it still has the domain, and then under the name that people know, because the new server accepts no other. If it used that name earlier, the mail would go to the mailbox for unknown names. What own people wrote before the switch goes to each member, because a list is opened when the message is accepted. `lists_go_on_while_a_domain_moves` shows it on two real servers.
- **What is known about unknown names:** when a domain gets its mail from another provider as well, the new server passes unknown names on to that one only after the old copy is gone. For these seven days, mail from customers of the old server to such a name goes back to the sender. This can only happen if the MX leaves us after the move was planned.
- **Running imports of old mail go on** after the opening. They wait while the domain is closed; the counts of a batch without an answer fit the copy, because it has the same times and sizes.
- **An older rule set** on the new server refuses the move (`409`, or `old_rules` as `last_error`): run `scripts/add-node.sh` for it again, as after an upgrade.
- **Cancelled by itself:** `not_ready` if the domain could not be closed within 30 minutes after `close_at`, `took_too_long`, `domain_deleted`, or a mailbox that cannot move: checked before anything is closed, and again in the last copy. If the new server refuses a message, repeating does not help, so this cancels as well. The mailbox and the ID of the message are shown to the platform, never its subject or content; the email names the mailbox and what to do. After the redirection the same shows as `last_error` and waits for a person.
- **Deleting the old copy** needs all of this: seven days have passed, the domain is not suspended (the new server would refuse mail that the old one still passes on), the domain is on the new server according to the database, public DNS shows the new address at its permanent name (`old_address` otherwise), the queue of the old server has nothing for it, and no old mailbox has more messages than were compared (`late_mail` otherwise; a person has to look). The redirection goes last. If the domain is deleted meanwhile, the old copy goes at once.
- **After a restore of the old server** to before the move, it knows nothing of the redirection. `Movers::pass_on` puts it back before the server is reachable: the domain is on at the new server, that one passes nothing back, the old one passes on, and only then its copy is switched off. `after-restore` waits for it (`crates/recovery/src/pass_on.rs`). Only the move worker has the keys, so its commands `pass-on` and `settle` do it.
- **A held move goes on** only when all its domains are settled, and only if its servers still know what it has done: before the redirection neither may have gone back, after the opening the new one not to before it. Otherwise the last copy would make the newer mailboxes like the older ones.
- **Known limit:** Stalwart keeps what it knows of a mailbox for five seconds. If the request of a mail program is broken off while it stores a message in the last moment before the closing, and the last two copies both came within these five seconds, they would miss that message. In practice they come later, because each mailbox is visited first. The old copy would then stay with `late_mail`, so nothing is lost. A batch that is sent twice for the same reason carries the same mark, and the next round removes the second copy.
- **Emails** go to the administrators of the customer when a move is planned, gets another time, is cancelled, and when the domain is open again. They never name servers.

## Old mail from another provider

The import worker (`apps/import-worker`, `crates/mail-imports`) does this. One process works at a time. It holds a mailbox by a lease of three minutes and works on it for about a minute, then the next one has its turn. `scripts/test-imports.sh` brings mail from one running mail server to another one and kills the worker again and again.

| State of the import | What happens |
|---|---|
| `checking` | Signs in, counts, copies nothing. Only a sign-in that worked makes a mailbox `ready` |
| `running` | Rounds: every message that is not here yet comes in batches |
| `waiting_for_mx` | All is here except the mail of the last days, which waits until our own DNS check sees the MX record. Otherwise the old provider might still take mail that then would come before it |
| `running` again | A round every three hours, from the third day on once a day |
| `finishing`, `ended` | After 14 days one more round, then the password is deleted. Not while the first round of a large mailbox goes on: some providers hand out 2 GB a day |

**Rules**

- **The old mailbox is never changed.** Mail that was deleted or read here stays so: a message comes once.
- **The same message** is recognised at a new place by its content, so moving mail there or making a folder anew brings nothing twice. Two copies there stay two copies here.
- **"Finished" means that everything was read or is named.** A round is done when each folder in the list of the old server was read. A refusal to open a folder does not mean that it is gone: that says only the list. After five attempts (two if the customer waits for the end) it is left out, and the portal, the API (`unread_folders`) and the last email name it. Each round tries it again. The same happens with a server that renumbers a folder at each connection, so that nobody gets through. The import does not end while mail waits: the last round is one that began after somebody asked for the end.
- **A second import into the same mailbox** knows by the content what the one before brought, also after a change from POP3 to IMAP, as long as our notes are there: 30 days after its end. Without them, time and size say it if it is the same address at the old provider. **POP3 and IMAP give different times, so after 30 days a change between them brings everything twice.** From another old mailbox time and size are not enough: in doubt a message comes twice, because nobody would notice a missing one. A new import first waits until the last request of a stopped one has ended, at most three minutes.
- **A batch without an answer is counted only when the lease has ended,** also if the turn was only broken off, for example by the switch of the platform or by somebody who changed the password. The request can still run. And Stalwart keeps what it knows of a mailbox for five seconds: messages of a request that was broken off while it stored them are missing in its counts for that long. Whoever counts at once sends them all again.
- **It never fills a mailbox.** At 90 % it waits and goes on by itself when there is room.
- **Whoever waits:** suspended mailboxes, domains that move, and all while the switch of the platform is off. A move does not begin to close a domain while a batch is under way. Blocked for abuse or deleted: it stops, and the password is gone.
- **A wrong password is tried once.** After that only the customer can go on. Five failed sign-ins in an hour for one old mailbox, 15 for it by all customers together, 20 of one customer, 100 of a reseller with all below it: then nobody can try more for an hour. Otherwise somebody would guess passwords through us.
- **A server that cannot be reached** is no wrong password and has limits of its own, only during a check: 20 different ones of a customer in an hour, 100 of a reseller with all below it. The next one is not contacted, or somebody would search networks through us. The same one is tried at most 30 times in 15 minutes. The mailbox keeps the real cause, and other imports go on.
- **A check that never signed in is no success,** whatever the reason. It is tried again, more and more slowly, and people can correct the server until one sign-in worked. While mail is copied, a server that is away only makes the import wait.
- **An old password goes only where the person who entered it wants.** If somebody else changes the name of the server, it is deleted. Otherwise an administrator could have the password of a colleague sent to a server of their own.
- **The MX record** can be changed when everything old is here. Mailboxes from which nothing came do not keep the others waiting; the email and the portal name them.
- **Fair places.** Four mailboxes at the same time, two of one customer, and the last place only for a customer that has none. After a minute a mailbox makes room, looked at after every folder and page. No old server has more than ten minutes in one turn, and whoever took long waits as long. A check that signed in but cannot count, or not within a minute, goes on without the numbers.
- **After an answer that broke off** messages come one by one in the next turn. The one that broke it five times in a row is left out and named to the customer, so the rest can come.
- **The old server says wrong sizes** (`wrong_sizes`): several messages together may be twice as large as it said, and 4 MB more. Then the turn ends, and the next one comes 15 minutes later.
- **After a restore** (`crates/recovery/src/imports.rs`) running imports look at every message again and count what the mail server has of its second and size. What people deleted here since the backup can come once more then. If two different messages have the same second and size, and only one of them is here, the wrong one can be taken for it: the key cannot read what is here.
