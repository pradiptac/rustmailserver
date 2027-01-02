# 08. Stalwart integration

Pinned: **v1.3.2**, commit `afc56f6ed00d7cf58a03fff6d44afeff26f24ce4`. Checked against the tagged source, the official documentation and running servers.

## Interface

Management is JMAP (RFC 8620): `POST /jmap/` with capability `urn:stalwart:jmap` and objects such as `x:Domain` and `x:Account`. The OpenAPI file covers only sign-in, the schema, tokens and live streams. There is no REST endpoint for accounts.

| `MailEngine` method | Stalwart call |
|---|---|
| `health` | `x:Domain/query` with limit 1, which also proves the key works |
| `create_domain`, `find_domain` | `x:Domain/query`, `/get`, `/set` create |
| `get_domain_dns_records` | `x:Domain/get`, property `dnsZoneFile` |
| `set_domain_enabled` | patch `enable` |
| `delete_domain` | destroy the domain; if only `x:DkimSignature` objects are left, set DKIM to manual, destroy them and try again |
| `create_account` | `x:Account/set` create, `@type: User`, closed until the first settings arrive |
| `find_new_account` | `x:Account/query`, `/get`: one that was created, but the answer was lost |
| `configure_account` | `x:Account/get`, which also returns `usedDiskQuota` and `credentials` without secrets, then a patch of what differs: `permissions` first, then `description`, `quotas/maxDiskQuota`, `aliases`. An alias carries the ID of its domain, so names in a second domain are aliases with another one. It also writes the permanent mark, and the name if that differs |
| `waiting_to` | `x:QueuedMessage/query` with the filter `to`, which finds what contains the text |
| `set_password` | patch `credentials/<slot>/secret`, and all other slots to `null`; with `TwoStep::Remove` also `credentials/<slot>/otpUrl` |
| `revoke_app_passwords` | patch the slots of type `AppPassword` and `ApiKey` to `null` |
| `delete_account` | `x:Account/set` destroy. Success also if the mailbox is gone, but only on the server that has its domain; a wrong ID is an error |
| `set_catch_all` | patch `catchAllAddress` of the domain, read first |
| `set_elsewhere`, `set_quiet`, `set_list`, `set_everyone`, `lookups`, `rules` | `x:MemoryLookupKeyValue/query`, `/get`, `/set` for the lists `elsewhere`, `quiet-domains`, `lists` and `everyone`, then `x:Action/set` with `ReloadLookupStores`. `rules` reads the version of our rules from the rules themselves: `x:SieveSystemScript/get`, `x:MtaOutboundStrategy/get` |
| `list_accounts` | `x:Account/query` for one domain, in pages, then `/get` |
| `provide_forwarder`, `delete_forwarder` | `x:MailingList/set`, `/get`; `recipients` is a set of addresses. The first creates the address or corrects its destinations |
| `create_group` | `x:Account/set` create, `@type: Group`: a shared mailbox, closed until the first settings arrive |
| `set_members` | `x:Account/query` by `memberGroupIds`, then patches `memberGroupIds/<id>` of the people who come or go, and reads back |

| `MailQueue` method | Stalwart call |
|---|---|
| `queue_length` | `x:QueuedMessage/query` with `calculateTotal`; also the health check of the monitoring worker |
| `queued_messages` | `x:QueuedMessage/query` sorted by `due`, then `/get` without `blobId`. The server's filter compares the case, so it only finds the domain and the engine compares the rest |
| `retry_message` | patch `nextRetry` to now |
| `cancel_message` | `x:QueuedMessage/set` destroy |

`verify_domain` from the blueprint is not here: proving that a customer owns a domain is our DNS logic (crate `dns`), not a Stalwart operation.

## Behaviour that shapes the design

- **Errors come on three levels:** HTTP status, a method-level `error`, and per-object `notCreated`/`notUpdated`/`notDestroyed` inside HTTP 200. The client checks all three.
- **Lists are objects** keyed by position (`{"0": ...}`). Arrays are refused.
- **Creation is not idempotent**, but a duplicate returns `primaryKeyViolation` with the existing ID. The engine looks up, creates, and looks up again when the answer was lost. Forwarding addresses cannot be searched exactly, so there the engine uses the ID in the refusal.
- **A call without an answer can leave the server with the old state.** It stores a change first and then drops what it had in memory. If the connection ends in between (timeout, killed worker), it stays with the old state until it is restarted: a suspended domain stays open, or an open one closed. Repeating the change does nothing, because nothing differs. Shown on 1.3.2 by `after_a_lost_answer_the_server_needs_a_refresh`. So:
  - Each claim notes that the work is not confirmed (`unconfirmed` in `mail.domains`, `mail.mailboxes`, `mail.mail_forwarders`, `infrastructure.mail_moves`).
  - The next work calls the server, then `MailEngine::refresh` (the action `InvalidateCaches`), and only then stores its result. In another order a deleted address could be done for good while the server still forwards its mail.
  - The mark goes only when a refresh has succeeded. `MailError::Unreached` (no connection, HTTP 429) sets none, because nothing happened on the server; otherwise a server would drop its memory thousands of times after an outage.
  - A move refreshes both servers at its beginning, so that a key without the right to it stops the move while it can be cancelled, and always before the domain opens.
  - Not covered: a request that hangs in a paused server and takes effect after the repeated one with the opposite value. Then suspend and restore the domain once more. And if the server is cut off just after creating a domain, it may never make its signing keys: the domain shows `keys_missing`; delete it and add it again. If it is cut off while destroying a mailbox, the messages may stay in its database. Nobody can open them, because the ID never comes back.
- **Ownership marker.** The `description` of a domain or forwarding address holds `resellermail:<platform ID>`. A retry recognises its own object; one with another marker is a conflict and is never touched. A mailbox has the marker only until its first settings, because its `description` is the display name that people see. From then on it has the permanent mark.
- **Permanent mark of a mailbox.** An alias that is switched off, `resellermail-id-<platform ID>`, from the creation on; accounts from before 0.13 get it with their next settings, within a day. Whoever writes to it gets `550`. An account with the mark of another mailbox is a conflict and is never touched. People cannot use names that begin with `resellermail-id-`, `-closed-` or `-list-`.
- **Another name for an account** is one patch with `name`, `aliases` and `permissions`. The ID, password, folders and app passwords stay. If one of the names belongs to somebody else, the server refuses the whole patch (`primaryKeyViolation`), and nothing of it holds. `InvalidateCaches` comes after it, or the server would know the old name for some time.
- **An address is given away** with the name `resellermail-closed-<platform ID>`, no aliases but the mark, and no sign-in, sending or receiving, all in one patch.
- **Copying old mail to colleagues** (`crates/mail-engine/src/moving/old_mail.rs`) needs no right of its own for the platform. The mail server lets an account copy into a group that it is a member of. So in one patch the closed account gets a random password that nobody keeps, membership of the new shared mailbox and of nothing else, and exactly the 7 permissions that this needs. Then its own session asks for `Email/import` with the ID of the message as `blobId`: the server copies the content itself, with time and marks. Closing takes all of it away in one patch and sets another random password. Junk and trash are left out, and so are folders that others had shared with the person, because only the account's own folders are read.
- **Encryption at rest:** a mailbox that keeps its mail encrypted with a key of its owner is not copied (`encryptionAtRest`). Single messages that somebody encrypted for the person are copied and counted.
- **Mail in the queue belongs to whoever has the address at the next attempt,** not to the mailbox that it was sent to. So the platform asks `waiting_to` before anybody else can have an address.
- **The end of a transfer decides who gets the mail,** also if the recipient was accepted while somebody else had the address. The server ends every connection on ports 25, 465 and 587 after `MtaInboundSession.maxDuration` with `421 4.3.2`, whatever it is doing (`valid_until` in `crates/smtp/src/inbound/spawn.rs`). That is 10 minutes by default, and `stalwart_bootstrap.py sending` writes it down, because the [rest of an address](09-provisioning-workflow.md#another-address) depends on it. Never raise it without `mail.name_rest()`. `scripts/doctor.sh` looks. What people send by JMAP, what a filter passes on and what a list sends out is in the queue at once, where `waiting_to` finds it.
- **IDs are only valid on one server.** Each server counts up from the beginning, so two servers use the same IDs for different objects. (Within one server the ID of a deleted account does not come back; an earlier version of this document said so wrongly.) Every call for a mailbox therefore compares the mark first, and without one the address and the names it had, so that no password or deletion reaches someone else's mailbox. Whatever happens in a domain (switching it, creating or listing its mailboxes, forwarding addresses) therefore reads the marker of the domain first; a foreign one is a conflict, and nothing is changed.
- **Passwords** are accepted as an Argon2id hash, so the platform never has to hand over the password itself.
- **Passwords that people set in the webmail** are checked by the mail server alone. Its default is 8 characters; `stalwart_bootstrap.py webmail` sets the 12 of our portals. `scripts/test-mailboxes.py` shows it.
- **A new password or any change of permissions closes all open connections** of the mailbox, also those of other protocols. The engine therefore compares first and patches only what differs.
- **A reset with only the secret is not enough:** app passwords would keep working. The engine removes them, and API keys, in the same patch. OAuth tokens end with the password. The live test keeps both.
- **Two-step sign-in survives a new password.** Mail users cannot switch it on themselves: since Phase 14 the permissions for passwords, app passwords and API keys are always off for persons, and `maxAppPasswords` and `maxApiKeys` are 0. The new password alone then gets `402`, so somebody who lost the phone stays out until `otpUrl` is removed as well.
- **App passwords work without the second step.** Each gets the permissions of mail, contacts and calendars only (`Replace`), and no JMAP: it cannot open the webmail or change settings. Only those for phones with ActiveSync have a little of it, see "Phones with ActiveSync".
- **A locked mailbox** has an `otpUrl` that nobody knows, with `expiresAt` in 2001 as our mark. The password then gets "code missing", app passwords go on, mail arrives. The mark survives a new password. The server masks the secret, so only the mark tells ours from that of an owner. `scripts/test-sign-in.py` tries it with every protocol, while our programs are killed.
- **`allowedIps`** of a credential is checked by the server for every protocol. It comes back without `/32` and `/128`, so the engine compares in that form.
- **What an owner does** goes through `owner.rs`: the API signs in as the owner for one request, always with `X-Forwarded-For`. The server counts wrong passwords for that address, and believes it only from trusted addresses (`stalwart_bootstrap.py bans`).
- **Mail users can create masked addresses** (`x:MaskedEmail`) in their domain. The platform does not see them and they do not count as aliases. **Open:** whether to forbid this with the permission.
- **`name+anything` is delivered to `name`,** so addresses with `+` are not offered.
- **Suspension has no flag.** `NoSending` disables the permission `emailSend` and what belongs to it (next points), `Blocked` also `authenticate`, `Refused` also `emailReceive`. Other permission changes on the account are kept.
- **What the owner of a mailbox allows** uses the same list: `imapAuthenticate`, `pop3Authenticate`, `sieveAuthenticate` and `emailSend`. The engine sends the union of both, so the strictest wins, and lifting a suspension brings the choice back.
- **IMAP and POP3 switched off look like a fault:** the server drops the connection at sign-in, and mail programs show an error of the network or the password. ManageSieve and sending give a clear refusal. `emailSend` covers SMTP, JMAP, mail rules (redirect, holiday reply) and read receipts.
- **`emailSend` does not cover the calendar.** With `emailSend` off, a mailbox still sent invitations to events and polls to any outside address, with a title and text of its own. The engine therefore always switches off `calendarSchedulingSend`, `calendarPollInvite`, `calendarPollPublicLink` and `calendarBookingPublish` together with it. The event can still be saved without sending. The live test keeps this.
- **A mailbox with `Refused` bounces mail.** The server accepts the message from an authenticated sender, then returns a permanent failure. That mail is lost to the recipient.
- **An active domain is local at once** for the mail server, also while its MX still points to the old provider. The lookup list `elsewhere` corrects that, see [Where mail between customers goes](#where-mail-between-customers-goes).
- **A disabled domain** (`enable: false`, shown on a running server): nobody in it can sign in or send, outside senders get `550 5.7.1 Relay not allowed`, and stored mail is kept and back after enabling. Mail from other customers on the same server is accepted and then sent to the domain's public MX. That is this server again, so it should be refused there; **to be proven on the first real mail server**, because development sends outside mail to Mailpit.
  - **The webmail remembers** who may read, for up to an hour (seen on a running server: 20 seconds later the folders still opened). A change of the domain does not end that, only a change of the account or `InvalidateCaches`. So `set_domain_enabled` always sends that action after switching off.
- **DKIM keys appear moments after the domain**, first Ed25519, then RSA, and sign immediately. Read the DNS records right after creation and one key is missing, so the worker waits for both before a customer sees the records. Until the customer publishes them, receivers see failing signatures. Mailboxes can therefore send only after SPF and all DKIM keys were right once.
- **DKIM keys are not replaced by themselves.** Stalwart does that every 90 days only when it publishes DNS itself, which we do not use. Published records stay valid.
- **We propose softer policies than the server.** It suggests SPF `-all` and DMARC `p=reject`, which loses mail of a domain that also sends through other services. Customers get `~all` in SPF (see [09](09-provisioning-workflow.md#permanent-names-phase-8)) and `v=DMARC1; p=none`, and any valid DMARC policy of their own counts as right.
- **Deleting an account is final** in the Community edition. Retention happens on our side, before the call.
- **Settings such as routes** take effect when the server restarts. **Sending limits** also after `ReloadSettings`.
- **Five SMTP connections per second** are accepted from one IP address, whatever is sent in them, and **10 messages in one connection** (then `452 4.4.5`). JMAP is not affected, so the webmail needs no exception.
- **`x:Http` takes effect** after the action `ReloadSettings` or a restart.
- **Domain names** must end in a public suffix or a reserved name such as `.test`. International names must be given in punycode.

## Shared mailboxes and lists

A shared mailbox is an account of the type `Group`: it has no credential, so nobody signs in to it. The membership is stored with the person (`memberGroupIds`), not with the group. Seen on a running server (`shared_mailbox_lifecycle` in `crates/mail-engine/tests/live.rs`):

- **A member finds it in their own account:** by JMAP as a further account, by IMAP under `Shared Folders`. Everybody has all rights in it; the server knows no lesser ones. POP3 and filters do not reach it.
- **Who is taken out is out at once,** also in an IMAP connection that is open.
- **Only members can send as its address,** and with `sending` off nobody can. The message usually shows which of them wrote: in the account of each member, the server makes an identity for the address of the shared mailbox and gives it the name of the **member** (`identity_get_or_create` in the source). The webmail writes as `Neha Kulkarni <support@…>`, and mail programs use the name that is set in them. The server has no setting for it. Changing it would need a key that opens the account of every member, and ours must not. So the name of a shared mailbox is only for the portal, which says so.
- **Closing it means taking the members out:** the permissions of the group do not stop people who signed in as themselves. So a suspended or deleted one has none, and the worker puts them back afterwards.
- **A group with members cannot be destroyed** (`objectIsLinked`), so `delete_account` removes them first. Destroying a person takes them out of every group.

A list is an `x:MailingList` like a forwarding address, with the members as `recipients`. The server does not know that they are mailboxes, so the worker computes them. Without a recipient it would refuse with a permanent error; the worker takes the list off the server then. **Who may write** is not in the list: for each one the engine keeps an entry in a lookup list (`set_list`), before the list appears and until it is gone. A second one, `everyone` (`set_everyone`), names the lists of which every mailbox is a member. No rule reads it: without it, a platform that was restored could not tell such a list from one with chosen members.

**The server has a list only under a hidden name** (`resellermail-list-<random value>`). When Stalwart passes mail on by itself, for a forwarding address, a rule of a mailbox, a holiday reply or a report, it opens the next address without asking our rules. So the names that people know are aliases that are switched off: they stay reserved and lead nowhere. Only the rule for recipients opens the way, after it has asked who writes: the lookup list `doors` holds the hidden address for each name. Direct mail to the hidden name is refused like an unknown one.

**The hidden name is a secret,** because whoever knows it can let the server pass mail there without a question, see below. It is `mail.mail_forwarders.hidden_name`, a random value of its own and not the ID, which stands in the address of the portal. No answer of the API, export, audit entry or log of ours has it: `HiddenName` does not print itself, the mail log shows the name that people know, and it is cut out of errors and of the queue that operators see (`without_hidden_names`). The API refuses `resellermail-list-` in any address that a person gives, at any domain, in any case and with `+x`. A list that still has another name on the server is renamed when the worker comes to it (`0045` makes all of them due), and after a restore of an older mail server. While it is renamed its doors are closed, so senders get `451` and come back.

**What the server cannot refuse:** redirects of filters, forwarding addresses, lists in lists, holiday replies and reports go to `expand_and_add_recipient` in its queue. A name that does not exist is refused with `550`, or its mail goes to the mailbox for unknown names; an existing one gets it. No script, filter program or expression is asked there about the first recipient (seen in the source and tried: `who_knows_the_id_of_a_list_does_not_reach_it_past_its_rules`). Filters do not pass our API either: people write them in the webmail or by ManageSieve. So there only the secret protects a list.

**Where the name could show itself:** members see the public name in all headers, because the server keeps the address from before our rule. They get no reports about members. The directory (`Principal/get`) shows lists only if `x:Sharing` allows both lists and questions to the directory; both are off, and must stay off. The hidden name is in the server's own log and queue, which only operators can read, and in the headers of a message that somebody redirected to it, who knew it before.

An alias that is gone closes nothing: whoever writes or deletes a list also takes away the doors of names that it no longer has. A name with writers but without a door answers `451`, so senders come back. `scripts/test-delivery.py` tries each way around it.

**A destination that is a list of another customer gets nothing.** The worker does not write it to the server (`mail.recipients`) and stores it in `left_out`, which the portals show without saying why or whose it is. When a list is made or deleted, all addresses that lead to it are compared again, at the latest within a day.

## Sending limits

| Counted for | Recipients |
|---|---|
| Mailbox | 100 an hour and 500 a day |
| Domain of the sender | 1,000 an hour |
| One sender domain to one address elsewhere | 25 an hour |
| One sender domain to one of our mailboxes | 500 an hour |

They keep one stolen password from putting the server's IP address on blocklists. The mail server enforces them, because all mail passes there, whatever program sent it. `scripts/stalwart_bootstrap.py limits` sets them as `x:MtaInboundThrottle`, which works in the Community edition. The rule names the recipient, so the server counts each one and not only messages, over SMTP and JMAP. It counts by account and not by address, so aliases share the limit of their mailbox. The live test proves this and the hourly limit of a mailbox over SMTP.

The last two replace a rule of Stalwart, "Sender address to recipient throttle": 25 an hour from one domain to one recipient, everywhere. Inside it hit normal businesses, because it counts per *domain*: alerts and a scanner that write to one mailbox of their own company reach 25 soon, and so do all senders at one big provider together. The live test proves both numbers.

The limits are the same for everyone. Different ones per plan would need a rule per customer in the mail server. Forwarded mail has a limit of its own, see below.

Over the limit the server answers "452 4.4.5 Rate limit exceeded, try again later". Servers outside try again by themselves. A mail program shows the error, and the person has to send again later. The webmail gets the same answer for each recipient and no message comes back; read in its source, not tried.

## Who may send as whom

`scripts/stalwart_bootstrap.py sending` sets this up on every server, through `scripts/add-node.sh`. `scripts/test-delivery.py` proves it over SMTP on 465 and 587, over JMAP and with people's own filters.

- **People write only as themselves.** The address in `From`, and in `Sender`, `Resent-From` and `Resent-Sender` if they are there, must belong to the mailbox: its own, or an alias. Otherwise the message is refused with a sentence that says so. The sender of the envelope was always checked by Stalwart; the visible one was not, and the message even got our signature.
- **If the rule itself fails,** the message is refused for now and the program tries again. Forged mail never gets through because of an error.
- **Own filters** cannot change these headers. The commands `replace`, `enclose` and `enotify` are switched off, because they write new messages with any sender. Known gap: a holiday reply can carry another name in `From`. It goes only to somebody who wrote, and without our signature.
- **Date and Message-ID** are added if a program leaves them out.
- **A blocked mailbox** answers `550 5.2.1` at once. So the other server tells the sender, and we send no messages of our own to forged addresses.

| Port | Encryption | Sign-in |
|---|---|---|
| 25 | STARTTLS offered | none |
| 465 | from the start | after it |
| 587 | STARTTLS | only after it |

Limits, events and rules count the account and are the same on 465 and 587. Port 587 is for programs and devices that know nothing else.

### Lists, second domains and quiet domains

- **A mailbox may write as its aliases in other domains** too: Stalwart checks the envelope against them, and our rule the headers.
- **Members of a shared mailbox** write as it over SMTP and JMAP, but not as each other. `Sender` may name either of the two. Nobody gets the right to an address by receiving its mail: the owner of a catch-all cannot write as an unused name, and a member not as a list.
- **`quiet-domains`:** nobody writes from such a domain. A second domain is in it until its SPF and DKIM records were right once.
- **`lists`:** every list, with the domains whose people may write to it, after sign-in, or `*`. `list+anything@` is refused, because it would get past the limit: each list takes 30 messages an hour, by all its names together. The limit counts the hidden name.
- **Invitations of the calendar** pass with the mailbox as sender. The server writes them itself.

### Rules of a company

The same two scripts of the server (`resellermail-sender` after the message, and one for each recipient) apply what a company sets for its mail. `stalwart_bootstrap.py sending` writes the scripts; its version is number 4 (`RULES` in `crates/mail-engine`). The provisioning worker writes the rules as `x:MemoryLookupKeyValue`, **one value for each company and domain** and not one for each entry: 1,000 objects instead of 500,000. At most 200,000 bytes each.

| List | Value for a domain | What it does |
|---|---|---|
| `company` | all domains of the company, on all servers | who is a colleague |
| `footers` | the text, and `html|<domain>` the same for HTML | added before the signature, so DKIM is right |
| `blocked`, `allowed` | senders and domains | sender of the envelope and `From` |
| `kinds` | endings | refuses a message with such an attachment |
| `names`, `junk-names` | protected names with the addresses that may use them | header `X-Resellermail-Warning: name`, or a score for the spam filter |
| `inside` | numbers and addresses of mailboxes | only colleagues |
| `copies` | `in<number>=...`, `out<number>=...` | a copy for the supervisor |
| `spam` | `gentle`, `strict` | a score for the spam filter |

- **The check of the sender comes first and is the one of before.** `compare` in `scripts/test-rules.py` asks it and the rule of 0.14 (`scripts/test-rules-old.sieve`) the same questions and wants the same answers, except where the new one is stricter.
- **If a script breaks,** nothing goes through unchecked: the script sets the sender of the envelope to one that a queue quota refuses, and only its last line sets the right one. The other server or program gets `451` and comes again.
- **Written only when every mail server has version 4,** and then to all that have a domain of the company. Until all took it the state is `pending` or `waiting`. Compared every 24 hours, after each start, and after a restore.
- **The footer** is added once, to text and HTML, and never inside the company unless it wants that. Not to signed or encrypted mail, and not to a calendar message alone.
- **Attachments: only the names of the files count,** not what is in them. **Nobody looks into a ZIP file or into an email that is attached to an email:** `foreverypart` does not go in there.
- **A blocked domain with an allowed address in it:** the address wins only if SPF or DMARC prove it. An allowed sender who is proven is never put into junk.
- **Several companies in one message from outside:** if one has rules, the others get `452`, and the sending server comes again for them. So no rule of one company touches the mail of another.
- **False names** are compared without capitals, order of the words, double spaces and letters that look alike. `junk` compares exactly, apart from capitals. Our webmail shows the header as a [notice](#webmail), other programs do not.
- **Only inside:** checked at each recipient and at each sender. What a colleague passes on, and mail to a shared mailbox of which the person is a member, can still be read. The mailbox's own filters cannot send outside either, and nobody is told.
- **Copies** are made for each side once. A supervisor whose mailbox is missing or closed never stops the mail of others.

## Where mail between customers goes

A new customer keeps the old MX for some days. During this time all mail has to reach the same place.

- **The list `elsewhere`** names active domains whose public MX is not ours. Mail that people of other customers send there goes to the public MX, like mail from anywhere. The rules for it are in `route` and `allowRelaying`.
- **Whoever has no mailbox here yet** gets mail there as well, also from colleagues who have one. Strangers reach the public MX without us, so such names are refused to them. The script `resellermail-unknown` does not refuse them itself: after a refusal by a script the server neither waits nor counts, so nobody who guesses names would be banned. It asks instead for `resellermail-unknown-name=domain` on our own domain, which nobody has, and the server refuses, waits, counts and bans as for any other domain. From that name the mail log has the address for "Refused: unknown addresses".
- **Mail inside the domain** to an existing mailbox stays here.
- **`moved` wins:** a server that a domain has left passes the mail to the new one, which decides.
- **Who decides:** the worker, from the lookup of the MX. See [09](09-provisioning-workflow.md#mail-before-the-mx-changes).
- **No loop:** only mail of people who signed in here is sent out. When it comes back because the MX is ours after all, it arrives on port 25 and stays.
- **Limits** for outgoing mail count such mail as any other. An error message about it goes to the mailbox here.
- **What remains:**
  - Mail of strangers who write directly to this server goes to the mailbox here, also through a forwarding address or a list.
  - `name+tag@` is sent out as `name@`.
  - Between the creation of a domain and its first entry in the list there are moments in which it is local.

`scripts/stalwart_bootstrap.py` sets the rules. Their version stands in the rules themselves, so an older script takes it away with them. The worker reads it from every server about once a minute into `infrastructure.mail_nodes.rules_version`. An older server gets no catch-all, second domain or entry in `elsewhere`; an upgrade sets the rules and a new key, because `mail_setup` in `scripts/lib.sh` was raised. The lists are in the database of the server, so they survive a restart. After a restore the platform writes them again.

## Our own domain

`STALWART_PLATFORM_DOMAIN` is the domain of the servers themselves. Use one without other mail, such as a part of the company's domain.

- **Every server signs with keys of its own,** whose names begin with the name of the server. Before, two servers could have the same name for different keys, and DNS can hold only one of them.
- **`postmaster@` and `abuse@`** of it go to `MAIL_POSTMASTER_TO`, which must be an address elsewhere. If it is empty, `MAIL_REPORTS_TO` is used if that is elsewhere. Mail to `postmaster` without a domain arrives there as well.
- **DNS records:** `scripts/own-dns.sh` prints them all (A, AAAA, PTR, MX, SPF, DKIM, DMARC). `scripts/doctor.sh` compares them with DNS, see [10](10-docker-deployment.md#is-the-server-ready).

## Forwarding

Administrators get **forwarding addresses**: an address without a mailbox that passes mail on to several others, here or outside. Forwarding from inside a mailbox, with or without a copy, is a rule of its owner (`x:MailRule`). Setting it for someone else needs `impersonate`, which opens every mailbox, so we do not do it: owners set it themselves in the webmail.

Shown by the live test:

- The sender is not rewritten. SPF therefore fails at an outside destination. The sender's DKIM signature is still on the message (the test checks that it is there, not that it verifies). Without a valid one, strict receivers may refuse the mail.
- An address belongs to one mailbox, alias or forwarding address; the server refuses a second use.

Known limits:

- Forwarded mail uses the reputation of our IP address, and a forwarding address does not rewrite the sender: this mail server cannot do it. A rule of the owner does (seen on a running server).
- **Limit:** 1,000 forwarded messages an hour to one outside domain (`MAIL_FORWARDED_PER_HOUR` in `.env`, then `scripts/deploy.sh apply`), shared by all customers of the mail server. What is above it waits in the queue for up to three days. It does not count what a member writes to its own list. Besides, there are at most five destinations per address and 20 addresses per domain, and no forwarding from one of a customer's addresses to another.
- Loops through other servers end only when a server counts too many hops.
- `x:MailingList/query` cannot filter by domain. Forwarding addresses that only the mail server knows are therefore not found by the daily comparison.

## Queue

- A message with several recipients is one queue entry. A retry delivers only to those still missing.
- **What foreign servers do to us** (`scripts/test-delivery.py`, with simulated ones): greylisting and slow servers get the message later; one that demands TLS gets it encrypted; after a final refusal or a full mailbox the sender gets a message with the reason.
- **One case arrives twice:** a server that takes the message and breaks off before its answer. Nobody can know then whether it has arrived. Both have the same Message-ID, so most programs show one.
- Cancelling is final, and the sender is **not** told.
- While a message is being delivered it is locked; the engine reports `Busy`.
- Mail for a full mailbox waits in the queue and stays there when the mailbox is deleted. **Open:** nothing cancels it. The platform can do it by hand. Waiting mail *from* a mailbox is cancelled when its sending is blocked.

## Full mailboxes

A full mailbox gets nothing new: its mail waits in the queue and goes back to the sender in the end. So the platform warns before (`crates/mailboxes/src/full.rs`). The figure is `usedDiskQuota` of the account, which the worker reads at each visit anyway. The server sends nothing itself.

- **At 80% and at 95%,** once each, into the mailbox itself. The text says how to make room and whom to ask. It has no link, so nobody learns to follow links in such emails. For a shared mailbox its members get it.
- **Again only after it fell** by 5 points, below 90% or 75%. `full_level` of the mailbox is the last warning. Another size counts like other mail.
- **From 75% on the worker comes each hour** instead of once a day. A mailbox that goes from below 75% to full within a day gets its warning late or not at all.
- **Administrators of the customer** get at most one email a day, and only when another mailbox has passed a level. It names all from 80% on, the fullest first.
- **Nobody is warned** while the mailbox, its domain or its customer is suspended, deleted or moving, while it needs a new password after a restore, while the clock may be wrong, or if the figure is older than 26 hours. It comes once that has ended.
- **No flood:** the upgrade to 0.13 notes what is full already and sends nothing; the filter "nearly full" shows those from 80% on. After that the notification worker warns for at most 20 mailboxes a minute, so that emails with codes and links do not wait behind thousands.

## Addresses of clients and bans

| Reason | Failures of one address in an hour |
|---|---|
| Wrong password (`authBan`) | 100 |
| Mail to addresses that do not exist (`abuseBan`) | 100 |
| Idle connections (`loiterBan`) | 150 |
| Requests that look like a scan (`scanBan`) | 30, or one request to a path such as `/wp-login.php` |

`scripts/stalwart_bootstrap.py bans` sets them. **A ban ends after an hour.** Stalwart's own bans never end, and a phone with an old password would lock out its whole office for good. 100 guesses an hour are far too few to find a password that passes our rules.

- **A ban covers all protocols:** too many wrong passwords in a mail program also close the webmail for that address.
- **Failures also count per mailbox.** While somebody guesses the password of one mailbox from many addresses, its owner can sign in, but a single typo bans the owner's address for the hour.
- **Visitors of the webmail** come through our gateway to a port of its own, 8081 (`stalwart_bootstrap.py visitors`, listener `webmail`). There the gateway says at the begin of each connection which address the visitor has (PROXY protocol). The server believes only this one address of the gateway (`overrideProxyTrustedNetworks`). The gateway takes the last entry of `X-Forwarded-For`, which our proxy writes. So bans, events and the mail log know each visitor, also in a two-step sign-in. A banned visitor gets error 502 of the gateway, and nobody else notices, not even over the same connection of the proxy. **With IPv6 a ban covers the whole /64,** and wrong passwords are counted for all of it together: that is one home or office, or one server, and a guesser there has more addresses than anybody can count. So a colleague in the same network is shut out too, as behind one IPv4 address. The next /64 notices nothing. Only the count per mailbox bans the one complete address. The mail log shows the complete address. The gateway itself is never banned: it stands for what the webmail asks for itself.
- **At port 8080** the address of the client is the last one in `X-Forwarded-For` (`clientIpSource: xForwardedFor`, `forwardedHops: 1`). It is only for our own processes now.
- **Whoever reaches the HTTP port directly can claim any address** and get it banned. The port must therefore be reachable only from the proxy, the webmail and our own processes, see [10](10-docker-deployment.md#networks-of-the-mail-server).
- **Our own processes** send no such header, so their own address counts. Their network is in `x:AllowedIp` and is never banned.
- **A warning comes before the ban.** The server counts wrong passwords and refused networks of an address together, over all mailboxes and by the hour of the clock. The intake of the mail log counts the same (`trace.refused_addresses`), and at 50 the administrators of each company concerned get an email, once for an address and hour (`tell_of_a_ban` in `crates/mailboxes/src/sign_in_warnings.rs`). Concerned is who had refusals there, and whose people are really there: somebody had the right password there during the last 30 days. So a guesser cannot send emails to everybody, and nobody learns that another company is at the same address. Not counted are guesses at addresses that do not exist and refusals that the server reports without an address (the first one on an open IMAP connection), so the warning can come a little late.
- **Correcting the cause does not lift a ban.** It ends by itself after an hour.
- **To lift a ban early,** destroy the `x:BlockedIp` and run the action `ReloadBlockedIps`. None of our keys may do that; it needs the recovery administrator.

## Abuse

Stalwart has no figures per mailbox. It sends events (`x:WebHook`), and the monitoring worker counts them per mailbox and hour. Proven on the running server: sign-in, message queued and delivered, refusal, reached limit, each with the account.

- **Events arrive at `/hooks/mail-events`** on the port for metrics, signed with a secret that every mail server has for itself. The worker refuses a wrong signature and events about mailboxes of another server. Repeated ones count once, and events older than 23 hours not at all, because the signature has no time and a recorded batch could come back.
- **Mail counts for whoever signed in,** also when he writes as a shared mailbox: `auth.success` and the message have the same `spanId`. So a stolen member is blocked, and the others go on. The webmail is the exception: Stalwart sends its mail as the account of the shared mailbox, without a connection. Then the shared mailbox is blocked for all.
- **They can be lost:** when the connection breaks, or when the mail server restarts while the worker is down. So they are hints. If a server reports nothing for 15 minutes, there is an alarm.
- **Block of sending.** The worker blocks a mailbox that reached its limit in two hours of one day, whose mail many recipients refuse or do not exist, or that sends much while people sign in from many networks at once. One weak sign alone only opens a case. The thresholds are `RM__ABUSE__*`; `RM__ABUSE__HOURLY_RECIPIENTS` must be the same as the hourly limit of the mail server.
- **What a block does:** the mail server refuses to send, waiting mail is cancelled, app passwords and open sessions end. Mail still arrives, and its owner can read it with the password. `scripts/test-abuse.py` shows it on the running system, about a minute after the mailbox starts to misbehave.
- **Block of a whole customer.** If enough mailboxes of one customer were blocked automatically within 24 hours, somebody has probably broken in there. Then none of its mailboxes can send, its forwarding addresses are taken off the mail server, and rules of its owners pass nothing on. Mail still arrives in mailboxes, and people can sign in. Enough means 10% of its mailboxes, but at least 3 and at most 20: three of five are a break-in, three of 500 are three people. The settings are `RM__ABUSE__CUSTOMER_MAILBOXES`, `CUSTOMER_PERCENT`, `CUSTOMER_MAILBOXES_MOST` and `CUSTOMER_HOURS`. Mail that already waits is cancelled only for the mailboxes that look stolen. Only the platform ends the block.
- **Complaints and DMARC reports** are read from the mail server, which keeps them (`x:ArfExternalReport`, `x:DmarcExternalReport`). They go to an address of the platform (`MAIL_REPORTS_TO`). Anybody can send such a report, so a complaint opens a case and blocks nothing.
- **Blocklists** are asked every hour for the addresses of all mail servers. Spamhaus does not answer public resolvers, so the state stays `unknown` until you use a resolver or an account of your own.

Known limits:

- A limit reached in the webmail is not reported; the number of messages is.
- Hardly any DMARC report will arrive, because the record that we propose names no address for reports. Each customer would have to agree to it.
- While a domain moves, waiting mail on its old server is not cancelled.

## Mail log

A second `x:WebHook` reports to `/hooks/mail-log/<name>` with the same secret (`stalwart_bootstrap.py mail-log`). It is not one with the events for abuse, because the server keeps at most 65,536 reports in memory **for each webhook** and drops further ones: the many reports of the log must not push out those that find a stolen mailbox. In the monitoring worker it has its own limit of two batches at once. If the log is broken, the detection of abuse goes on.

What the events of 1.3.2 are like, recorded from a running server (`crates/mail-log/tests/recorded.jsonl`):

- **One message has one `queueId` for the recipients of all customers,** and many events name all of them. Only what an event says about a single recipient, or about an account, is used.
- **Only `queue.authenticated-message-queued` proves a sender.** Mail from outside with our address as sender looks the same in every later event. What happens to such a message waits in `trace.unproven` and is shown to nobody.
- **A list** is only in `smtp.rcpt-to`, with the `spanId` of the connection; the event of the message names the members. The sender sees "handed to the list", and the list has the rows for its members. If the list leads to an address of somebody else, only that address is shown, without what became of the message: never a name that the owner did not write himself.
- **A forwarding rule** makes a `queue.autogenerated-queued` in the name of the mailbox, right after `sieve.send-message` of the same `spanId`.
- **`delivery.dsn-success` for a mailbox here means accepted.** The folder comes from `message-ingest.*`. Without that event, a rule of the mailbox has moved or removed the message.
- **A mailbox that may not sign in** first gives `auth.success`, then `security.unauthorized`.
- **A network that is not allowed** gives `security.ip-unauthorized`, only after the right password. With the main password nothing comes before it. With an app password `auth.success` comes first, and the refusal up to a second later, sometimes in the next batch. So the worker takes a success back: it leaves the log, the last sign-in and the countries. IMAP names neither the listener nor a `spanId` for a main password, and no address when it ends a connection that was open before the rule. Tried with IMAP, POP3, SMTP, ManageSieve and HTTP; the reports are in `crates/mail-log/tests/networks.jsonl`.
- **When a domain moves,** the new server's reports count from the moment the old one passes mail on, before the domain has changed its server in our tables, and late reports of the old one count for an hour. A message that waited at the old server has two numbers, one on each. The old one's entry then has `other_server` for a direction of `received`: it stays, so that the order of the reports does not matter, but no list and no export shows it. If the new server refuses the message, only the old entry exists, and it is shown. The begin and the gaps of the log are those of each server for the time the domain was there.
- **Events come again and in any order.** Everything about one recipient is joined so that the order does not matter; the tests try them all.
- **A missing code** of a two-step sign-in is an event of the level `trace`, so this webhook has that level. It names its events one by one, none with content of mail.
- **Warnings about countries** come from the same reports, see [11](11-security-assessment.md#countries-of-sign-ins).
- **HTTP sign-ins** are remembered by the server for about an hour, so in the webmail "last sign-in" is exact to an hour. Whoever uses the same password in the webmail from another address within that hour is not in the list of sign-ins; wrong passwords always are.

- **Mail that a rule of a company refused** never gets a `queueId`. The only event is `sieve.action-reject` with our own text, so the text names both sides at its end, and `crates/mail-log/src/refusal.rs` reads them. Only the first recipient is there, and the same again within a minute is one entry. A message that could not be checked (`451`) is not in the log.

**What it cannot know:** mail that is refused at the door as junk, because the event names no recipient. And an address of ours that does not exist, written in the webmail: the server takes it without any event.

If the server reports nothing for 11 minutes, although a sign of life comes every 5, or says itself that it dropped reports, people see a gap.

**A restart is always a gap,** from the last report until the start (`server.startup`). The server keeps its reports in memory only, so those that the worker had not taken yet are lost, also if it was away for a minute. Usually nothing is missing, but nobody can tell.

**When we cancel mail** (a blocked mailbox, or the queue in the platform portal), the server reports nothing. So we write it into `trace.cancelled` before, and that it is done after. After a crash in between, the next attempt finds it there. If there is none, the log does not know the end. The block of a mailbox never waits for the log. If the server reports an end after all, its word counts.

**The queue keeps a message for 3 days** (`x:MtaDeliverySchedule`, the value of Stalwart, which we do not change), from the time that its sender chose, at most 30 days ahead. Whoever changes it also changes `trace.state_now`. If the last word about a message is "on its way" or "delayed" and this time is over, the log says "not known". That happens after a gap.

## Several mail servers

Each has its own database, queue, certificates and bans; Stalwart Community has no cluster for this. `stalwart_bootstrap.py peers` tells a server about the others:

| Setting | Why |
|---|---|
| `x:MtaRoute` with the name of each other server | Where mail for a moved domain goes |
| Lookup list `moved` (domain, name of the server), first rule in `x:MtaOutboundStrategy.route` and `x:MtaStageRcpt.allowRelaying` | A server that a domain has left accepts its mail and passes it on, and relays nothing else. A move adds one entry (`x:MemoryLookupKeyValue`) and runs `ReloadLookupStores`; no restart. Without entries nothing changes |
| `x:MtaTlsStrategy` `nodes` for this mail | TLS with a valid certificate, or the mail waits. Stalwart's own strategy accepts any certificate, or none, on the second try |
| `x:AllowedIp` for their addresses | Mail to unknown addresses, passed on, would ban the other server after 100 |
| Lookup list `nodes`, "Sender IP throttle", `x:MtaStageRcpt.maxFailures` and `waitOnFail` | Otherwise 5 connections a second, 5 seconds for each unknown recipient, and the end of the connection after 5 of them. Honest mail in the same connection would wait |
| `x:MtaConnectionStrategy` `judged`, rules `RM_NODE_HAM` and `RM_NODE_SPAM` of the spam filter | See below |

**Passed-on mail keeps its verdict.** It comes from our server, so SPF fails for the sender, and with DMARC `reject` and no DKIM signature honest mail would land in junk. The first server has already judged it and written `X-Spam-Score`. The second one takes this over, only from the addresses in `nodes`. A stranger's forged header gains nothing: "spam" weighs more than "ham". The first server does not judge what its own customers send, so they could write "ham" themselves. For mail that came from a stranger it therefore introduces itself as `passed-on.invalid` (`x:MtaConnectionStrategy` `judged`), and only then "ham" counts. An exception in `x:SenderAuth` would be simpler, but it opens a way for forged mail.

An update of Stalwart's spam rules adds and changes rules by name and deletes none (`apply_upstream` in `spam_classifier.rs`), so ours stay. If they are ever missing, repeat `scripts/add-node.sh`.

- **`waitOnFail` must be more than zero.** With `0s` the expression counts as failed, and Stalwart waits 30 seconds.
- **A rule that cannot be evaluated** falls back to the route named `default`. In development that is Mailpit, so no mistake can send mail to the internet.

## Webmail

[Bulwark](https://github.com/bulwarkmail/webmail) 1.25.1, unmodified, AGPL-3.0. It speaks JMAP; the browser signs in at the mail server with the address and password of the mailbox.

The JMAP endpoint serves mail and management. All 140 `x:*` objects of this version were tried as a mail user: only things of the own mailbox answer (password, app passwords, rules, masked addresses, calendar settings and the like), everything else is `forbidden`. Other mailboxes are `accountNotFound`, and names of others cannot be searched. `scripts/test-webmail.mjs` keeps the important ones.

**Busy times are closed.** `Principal/getAvailability` takes the number of any mailbox, and numbers are short and consecutive. The Community version takes all domains for one company, so it told everybody when somebody of another customer was busy (only the times). `x:Calendar.shareFreeBusy` is therefore off, for all mail servers and also within a company: the server has no setting per domain. A calendar that its owner shares stays readable. The live test asks across two customers.

People with two-step sign-in get OAuth tokens instead: `sw1.<random>.<address>`. The client for this, `resellermail-webmail`, may only reach mail, contacts, calendars and files. Our page for owners has a client of its own, for one request at a time.

**Notice about false names.** An add-on of ours (`infrastructure/webmail/addons`, 30 lines) reads the header `X-Resellermail-Warning` and lets the webmail show its own red notice above the email. The webmail itself stays unchanged: it loads add-ons from a folder and signs them with a key of ours for the browser. Nobody can switch this one off or add others. Not in the list of messages, because the list does not load headers. Whoever writes the header himself only warns about himself. `scripts/test-rules.py webmail` looks at it in a browser.

How it is set up and updated: [10](10-docker-deployment.md#webmail).

## Credentials

`scripts/stalwart_bootstrap.py` creates a service account with three API keys in `Replace` mode. `scripts/test-environment.sh` checks their limits, and that no other container holds them.

| Key | Permissions | Held by |
|---|---|---|
| `STALWART_API_KEY` | User role plus `sysDomain*`, `sysAccount*`, `sysDkimSignature*`, `sysMailingList*`, `sysMemoryLookupKeyValue*`, and `sysActionCreate` with `actionInvalidateCaches` for calls without an answer and `actionReloadLookupStores`; `sysSieveSystemScriptGet` and `sysMtaOutboundStrategyGet` to read the version of our rules; `sysMtaInboundSessionGet` for `doctor.sh` | Provisioning worker |
| `STALWART_QUEUE_KEY` | `sysQueuedMessage*` | API |
| `STALWART_MONITOR_KEY` | `sysQueuedMessageQuery`: counts messages, also those of a given sender or recipient. `sysAccountPasswordGet`: the password field of its own account, and of no other | Monitoring worker |

Stalwart only lets a caller manage accounts whose permissions the caller holds. As a result the first key **cannot create or change administrators, or read server settings**. It cannot open a mailbox directly either, but it can set a new password for one, so it must be guarded like a master key. That is why the API does not have it: what a user asks for goes through the database to the worker. A new mailbox password goes that way only as a hash.

Each server has its own keys, `STALWART_NODE02_API_KEY` and so on.

**The move worker** has two accounts of its own, `svc-move` and `svc-move-accounts`, each with one key: only then do the short-lived keys that it makes inherit the restriction to addresses. `create-move-keys` issues both, limited to given networks (`allowedIps`). The first reads every mailbox and switches `includeSecrets`, the second is for provisioning. They are in `.env.move` and in no other process. Whoever has the first one can read all mail: rights cannot prevent that, because a key can only pass on what it holds.

**The import worker** has an account of its own, `svc-import`, with one key, see [below](#importing-old-mail).

**Automatic replies** have an account of their own, `svc-absence`, with one key, see [below](#automatic-replies). The provisioning worker holds it beside its own.

**Whoever may read queue entries may also download the waiting messages.** Stalwart has one permission for both (`BlobClass::Queued` in `crates/jmap/src/blob/download.rs`, confirmed on a running server). That is why the queue has a key of its own, which only the API holds. The engine never asks for the content or its ID.

**The provisioning key can change every lookup list,** also `moved`: Stalwart has one permission for all. Whoever holds it could send mail of a domain to another of our servers, but not out of the platform. It could set new passwords before as well, so nothing worse is possible than before.

**The monitoring key cannot read an entry, but whoever holds it can guess addresses.** The server counts messages that contain a given text in an address, so repeated questions reveal who writes to whom. Stalwart has no narrower permission, and the Community edition does not report the queue length in its metrics.

**The provisioning key can create further keys** with at most its own rights. It cannot do without that permission: the server then refuses to create mailboxes. `create-keys` therefore removes every key and app password of the service account, not only its own three, so that nothing made with a stolen key survives.

After a Stalwart upgrade that adds User permissions, the key must be reissued, or it can no longer manage mailboxes. `dev-up.sh` issues all three together and renews them when one is missing. App passwords act on behalf of a user and would also need `impersonate`; they stay with the owner.

## Moving a domain

`StalwartMovers` (`crates/mail-engine/src/moving/`) copies a domain between two servers. The workflow is in crate `resellermail-mail-moves`; the trait `Mover` says what may be called when. Tested with two servers by `scripts/test-move-engine.sh`.

**Exactly one copy of each message.** Nothing is stored about what was copied. Each message gets a mark at the target, the keyword `rmv-<part of the move ID>-<number at the source>`, in the same request that creates it. Each run lists both mailboxes and changes only what differs, so a kill at any point does no harm. Messages without a mark have arrived at the target and are never touched. `finish_item` removes the marks. After that the mailbox at the target has lost its ownership marker, and every further copy is refused.

**Everything else** (contacts, calendars, files, identities, filters, holiday reply, blocked and safe senders, working hours, shares) is written again where it differs. No invitations are sent.

**Several domains at once.** A job has the main domain and its second ones. All are prepared before anything in them, because an address in a second domain needs its ID, which is another one on each server. Deleting the copy of one takes the names in it away from mailboxes of the others, and nothing else of them.

**Shared mailboxes** are groups. On Stalwart 1.3.2 a group has no password, no `x:AccountSettings` (encryption at rest) and no `x:CalendarSettings`, so these are neither read nor written.

**Lists and rules:** the lookup entries of `lists` are written before the list and removed after it. Before the redirection `prepare_rules` sets the mailbox for unknown names and the entries in `quiet-domains` and `elsewhere`. `leave_source` takes the domain out of `elsewhere` at the source: it would win over `moved`. It gives up the main domain last, because the hidden names of lists are there. Nothing of the domain stays in the lookup lists when a copy is deleted.

**The comparison** reads both servers: SHA-256 of each message, time, size, folders and flags; all folders; all other objects with the content of their files. A message never changes, so its content is compared only once per process.

### Access of the moving process

It has a permanent key per server. The key belongs to **an administrator account of its own, with no other key**: the restriction to IP addresses is passed on to the short-lived keys only if all permanent keys of the account have the same one. Otherwise the move stops with an error. And `create-keys` deletes all keys of the normal service account. `MOVE_KEY` in `scripts/stalwart_bootstrap.py` lists its rights. Without any of them a move fails on a real server, except for two kinds: the rights to destroy are needed only when a copy is repaired, and `unlimitedUploads` only when much is uploaded in a short time. It holds every right that it passes on, `impersonate` among them, so **whoever has it can read all mail of the server**. It is used only to create and destroy these keys, which live one hour. An account may have 5 keys, and a move needs up to 3 per server, so the account gets `quotas.maxApiKeys: 50`.

| Key | Can |
|---|---|
| Read (source) | read all mailboxes |
| Write (target) | read and write all mailboxes |
| Reveal (either) | read password hashes and signing keys, for seconds |
| Route (either) | read the queue and the list `moved`, and change that list |

The domain, the mailboxes and the forwarding addresses are made with the provisioning key of the move worker.

**Password hashes and signing keys** are masked, unless `includeSecrets` is on. That setting counts for the whole server, so it is on only while one request is answered. A task of its own switches it off, also after an error or a panic, and proves it: the password of the own account must read `****`. If that fails five times, the log has an error and the step fails. A killed process cannot do that; the next start does.

**Monitoring notices if it stays on.** Each check reads the password field of our own account (`x:AccountPassword/get`): `****` or a hash. If it sees a hash, it looks again three times within two seconds, because a move shows hashes for moments. Two checks in a row are an alarm: `shows_secrets` in `GET /mail-nodes`, a count in `GET /summary`, an error in the log and `mail_node.shows_secrets` in the audit log, later `mail_node.masks_secrets`. The alarm ends only with a check that sees `****`. **What to do:** start the move worker once (see [10](10-docker-deployment.md)); it masks all servers before anything else and ends by itself. A monitoring key from before 0.8 lacks the right, so `shows_secrets` is empty: issue the keys anew with `create-keys`.

### What the servers need

`peers` in `scripts/stalwart_bootstrap.py` sets all of this up, on real servers through `scripts/add-node.sh`.

- A `Relay` route named like the other server, in both directions.
- The first rule of `route` in `x:MtaOutboundStrategy` and of `allowRelaying` in `x:MtaStageRcpt` must use the lookup list `moved` (domain, name of the route). `prepare_domain` refuses a source without them.
- `x:Email.maxFlagsPerEmail` of 101 instead of 100. A message with the full number of flags cannot take the mark, and the move stops with an error.

### What to know

- **Masked addresses** belong to one server. At the target they become normal aliases, so mail to them still arrives. The owner no longer sees them in the list of masked addresses, and one with an end date does not end any more.
- **Encryption at rest** is copied last, with the key. If the key cannot be read, `check_item` answers `encrypted_mailbox`.
- **Folders more than 10 levels deep** cannot be created at the target. `check_item` answers `folders_too_deep`. Keep `x:Email.maxMailboxDepth` at its default of 10.
- **A message with only unknown headers** can be stored over IMAP, but the target refuses it. The error names its ID; the owner has to delete it.
- **The spam filter of the target learns** from copied messages in the junk folder and from messages marked as junk or not junk, as if the owner had put them there. Inboxes teach it nothing. Junk there includes what only the filter of the source judged, so its mistakes are learned too. Learning starts after 100 messages of each kind, and both kinds count equally. Samples are kept for 180 days, also when the message is deleted.
- **Alarms by email and incoming invitations** are off at the target until `finish_item`.
- **Not copied:** app passwords, passkeys, booking pages, polls, and what others have set for folders shared with them, so members of a shared mailbox may have to subscribe to its folders again. A share with a mailbox outside the domain is lost, and the log says so.
- **Conversations** are formed by each server itself. A difference is only a warning in the log.
- **Changing only `isSubscribed` of a folder** with a key that acts for others changes the account of the key. Together with another property it is right.

## Importing old mail

`StalwartImporters` (`crates/mail-engine/src/importing/`) adds old mail to mailboxes. The workflow is in crate `resellermail-mail-imports`, the reading of other servers in `resellermail-mail-source`. The trait `Importer` can do five things: how much room there is, whether the mailbox encrypts, make a folder, count messages of a given time and size, add messages.

**The key can neither open, change nor delete mail.** `create-import-keys` in `scripts/stalwart_bootstrap.py` makes it for an account of its own, limited to our network. `IMPORT_KEY` lists its rights: upload, `Email/import`, `Email/query`, reading and making folders, quota. It is in `.env.import` and with no other process. `crates/mail-engine/tests/importing.rs` proves on a running server that `Email/get`, `Email/set`, `Mailbox/set` with a change and signing in to IMAP are refused.

**What it can do nevertheless: search every mailbox by content.** `Email/query` finds words in subject, body, sender and recipient, and answers with numbers only. By many questions somebody with the key learns a lot. Stalwart has one permission for every search (`jmapEmailQuery`), none for time and size alone. The worker cannot do without: after a crash, a restore or a second import only the count of messages of the same time and size says what is there already. It can also download a message by HTTP **if it knows the full ID of its content**, which is a fingerprint of the content itself. It never learns such an ID: a search gives other numbers. So whoever can name it has the message already. Whoever takes over the worker can also add forged mail to every mailbox. That is why it alone has this key, and nothing else.

**Exactly one copy of each message.** Nothing is written to the message, as a move does it, because the key cannot remove a mark. Before a batch is sent, the platform stores its messages and how many of the same second and size are at the server. After a crash the difference says how much of the batch arrived: the server takes messages in the order of the request. For that nobody else may add one of the same second and size meanwhile, which only a move does; both exclude each other.

**Differences to the original:** the server adds the keywords `$hasattachment` and `$hasnoattachment` itself. `$junk` and `$notjunk` are left out, or the spam filter would learn from them. Folders more than 10 levels deep are joined. A message above 75 MB does not come.

## Automatic replies

`StalwartAbsences` (`crates/mail-engine/src/absence.rs`) reads and sets the automatic reply of a mailbox, which is `VacationResponse` of JMAP. When it is set and ended, and what happens to the owner's filters, is in [09](09-provisioning-workflow.md#automatic-replies).

- **The server keeps the reply as a filter script named `managed`,** and only one script runs at a time. Turning the reply on switches the owner's filters off. Turning it off switches `managed` off, but **not the filters on again**, and the end date passing changes nothing but the answers. So the platform ends each reply itself and names the script that has to run again (`onSuccessActivateScript`).
- **Filters that include `managed`,** as the webmail writes them, answer by themselves. Then the reply is changed and the filters go on.
- **A script that does not exist gives no error.** The answer has to name it under `updated`.
- **`ifInState`** refuses a change if the owner has changed something since we looked.
- **Subject and text arrive as they were written,** also with quotes, `${}` and other alphabets. Each sender gets one answer in 30 days, which is the server's own setting.
- **A mailbox that may not send answers nobody,** and starts again by itself when it may.

**The key** (`create-absence-keys` in `scripts/stalwart_bootstrap.py`) may sign in, act for a mailbox (`impersonate`), read and change automatic replies, and read and delete filters. Deleting is what the server asks for before it switches a script on. It must **never** get `jmapSieveScriptCreate` or `jmapSieveScriptUpdate`: with these it could send all mail of every mailbox to a stranger. What it can do nevertheless is in [11](11-security-assessment.md#the-key-for-automatic-replies). `crates/mail-engine/tests/absence.rs` tries it on a running server.

**The addresses of Exchange must be closed,** as they are after the installation. That interface looks only at `impersonate`, so it would open every mailbox to this key. The worker therefore asks five addresses without a key before each use (`/ews`, `/mapi`, `/oab`, `/autodiscover` and ActiveSync, `EXCHANGE` in `crates/mail-engine/src/absence.rs`): `404` means closed. Anything else, and the key is not sent; the alarm `ExchangeIsOn` says so.

## Phones with ActiveSync

Tried with 1.3.2 on a running server; `scripts/test-phones.py` repeats it.

- **One switch for everything.** `x:Exchange.enable` turns on ActiveSync, EWS, MAPI, the address book and autodiscover together. There is no switch for ActiveSync alone, and none for a mailbox. An API key opens EWS for every mailbox.
- **`x:Http.allowedEndpoints` closes the rest.** Our rule (`ENDPOINTS` in `scripts/stalwart_bootstrap.py`) answers 404 at every port except 8082, and there everything except ActiveSync. It works after `ReloadSettings`. Requests from the server itself (loopback) pass, and so does everything in recovery mode.
- **The order matters.** `phones on` writes the rule, then asks an address that only this rule answers with 403. Only then does it turn Exchange on, and then it asks all addresses again. If one is open, it turns Exchange off and fails.
- **Port 8082 believes the gateway** about the address of the visitor, as 8081 does. A new port needs a restart, and so does `x:Jmap.maxConcurrentRequests`, which is 32 instead of 4: each phone that waits for mail holds one request.
- **Phones of a mailbox:** `GET` and `DELETE /Microsoft-Server-ActiveSync/devices[/n]?account=` at port 8080, with the provisioning key. 404 while Exchange is off. At most 16 for a mailbox. The numbers are places in a list and move up, so the worker looks for the ID of the phone right before it removes one.
- **Erasing a phone** would be `PATCH` at the same address. The rule refuses this method, and the gateway stops an answer that orders it.
- **The rights of JMAP count for ActiveSync too:** without them the server hides folders, and sending answers 130. There is no permission for ActiveSync itself. An app password that was made for it has `jmapMailboxGet`, `jmapEmail{Get,Update,Destroy}` and `jmap{CalendarEvent,ContactCard}{Get,Create,Update,Destroy}` besides those of mail and DAV, and no `sieve*` (docs/11). `jmapEmailCreate`, `jmapCalendarGet` and `jmapAddressBookGet` are not needed. The mark of such a password is `emailReceive` without `sieveAuthenticate`: it stays when the worker takes the rights away. The server reads `app`, any one character and 36 more as an app password; the gateway lets none of them come to JMAP.
- **A removed phone comes back** while its password is right. The server does not say which app password a phone uses.
- **A move does not carry the list of phones.** They synchronize anew at the other server by themselves.

## Licence

Stalwart and Bulwark have the AGPL: whoever uses them over a network has a right to exactly the source that we run. The page `/licences` of every portal links to it, also for people who are not signed in, and "About" in the webmail links to the source of Bulwark. The page takes the versions from the Dockerfiles: after an update run `node scripts/licences.mjs --write`, or the check on GitHub fails. If we ever change the code, our source must be public and the link must lead there.

The official image compiles in code under the proprietary Stalwart Enterprise License, inactive without a key. We build with `--no-default-features` and without `enterprise`, and the build fails if any dependency turns it on. The resolved feature list is in the image at `/usr/share/doc/stalwart/build-features.txt`.

Upstream does not publish or test this variant as its main image, so every upgrade must pass our live test. **The use of the AGPL needs legal review before launch.**

## Upgrades

Change version, commit and, if needed, the Rust image in the Dockerfile (upstream declares no minimum; v1.3.2 needs Rust 1.98) → build → `scripts/test-live.sh` and `scripts/test-webmail.mjs` → staging node → backup → production, one node at a time.
