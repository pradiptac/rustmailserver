# Changelog

The version is in `Cargo.toml`. The API, the workers and the portals show the same number. The middle number is the development phase; the last one is raised with every release within a phase.

## 0.15.0

Another portal can sell and bill, and companies set rules for their mail.

**Repaired**

- Whoever was suspended for abuse could come free by a bill. A suspension for another reason replaced the one for abuse, and restoring then ended both, for resellers, customers, domains and mailboxes. Now abuse stays the reason until somebody restores it, and only a person who is signed in can do that. An API key gets `403`.

## 0.14.0

Stricter sign-in, phones and a new look.

**New look**

- The portals look like a dashboard in navy and teal, or in white and blue, as the device is set. The colours of a brand stay.
- Dashboards with cards, charts and a list of what needs attention. On phones the most used pages are in a bar at the bottom.

**Two-step sign-in**

- A company can require two-step sign-in for its mailboxes, with 3 to 30 days to set it up, and for its people in the portal from a date on. Owners and administrators are reminded. Single mailboxes can be exempt. Whoever chooses the first password later, or was suspended, has all the days from then on, and nobody is locked who was not reminded at least a day before.
- When the time is over, only the password alone stops working. Mail arrives, and app passwords that exist go on.
- Owners have a page of their own, "Security of my mailbox": two-step sign-in, app passwords for phones and mail programs, a new password, and 10 recovery codes for a lost phone.

**Where people sign in from**

- A company can limit its mailboxes and its portal to its own networks. It sees first whose mailbox was opened from elsewhere in the last 30 days, and nobody locks out themselves by accident.
- Owners hear by email about a sign-in from a country that is new for them, administrators get a summary. Nothing is blocked, the first 14 days are only for learning, and a company can turn it off.
- Sign-ins show their country, and lists of people show their last sign-in.
- Before the mail server blocks an office because of too many refused sign-ins, its administrators get an email.
- A reseller, or the platform, can lift a rule for a company that locked itself out. Whoever is shut out of the portal reads whom to ask.
- Whoever changes where mail goes, or lets a blocked person in again, enters the own password again, once in ten minutes. Programs with an API key need nothing new.

**Phones**

- Calendar and contacts work on phones and in other programs, by CalDAV and CardDAV. An administrator can switch it off for a mailbox.
- iPhone: a QR code on "Security of my mailbox" sets up mail, calendar and contacts. There is no password in it.
- ActiveSync, off for everybody until the operator switches it on (`ACTIVE_SYNC=on`), then for each company and mailbox. **Ask a lawyer about the licence of Microsoft before.** People see and remove their phones. Nobody can erase a phone from here.
- App passwords open mail programs and phones only, no longer the webmail.

**Repaired**

- Brands without a logo showed that of the webmail's maker. Now they show their name.
- **Operators:** a changed `MAIL_FORWARDED_PER_HOUR`, `MAIL_REPORTS_TO` or `MAIL_POSTMASTER_TO` in `.env` never reached the mail server, although `apply` said that the settings are in use. Now `apply` gives it all its settings again.
- Reports name gaps of the mail log only from the time when the mailbox existed.
- Whoever invites somebody has to choose the role. Before, the most powerful one was chosen already.
- **With about 5,000 mailboxes and more, the mail log stopped taking in what happened,** since 0.13: one look at who had an address before was made again for each mailbox of the platform, and ran into the time limit. The watch for stolen mailboxes asked in a similar way. Now each name is looked up once.
- A search for a rare text in all mailboxes of a large company could run into the time limit. It now takes about a second for 350,000 messages, also when nothing is in memory.
- Mailboxes that were deleted together held up each other: each one that was finished began the 15 minutes anew in which the addresses of the others rest.
- Whoever had a mailbox could ask the mail server when somebody else is busy, also at another customer. It told only the times, no titles. This is closed; colleagues who want to see each other's times share their calendar.

**Before the upgrade**

- **API keys cannot set the password of a mailbox any more,** nor remove two-step sign-in, change roles, send an invitation as a link or hand over old mail. These now need the password of the person who does it, and a key has none.
- The webmail no longer has its own pages for app passwords, masked addresses, API keys and encryption keys. App passwords are on the new page.
- The first visit of the worker after the upgrade closes the open connections of each mailbox once. Mail programs connect again by themselves.
- The way back to 0.13 is refused while companies have such rules, because 0.13 would drop them silently, and for some minutes after they were taken away.

## 0.13.0

Everyday work with users: people help themselves with passwords, and an administrator can deal with many mailboxes, new names and somebody who leaves.

**Passwords**

- Invite the owner of a mailbox by email instead of making up a password: one by one, or with a CSV file. The link is valid for 3 days, works once and can be sent again.
- Who forgot the password gets a code at a private address, from a link in the webmail. The owner confirms that address once; a new one works after 7 days. A company can turn this off, and its administrators get one email a day about it. Not for a mailbox whose address opens a portal.
- A new password from an administrator removes the private address, unless the administrator says that the person is still the same.

**Many mailboxes at once**

- Suspend, restore, delete, change the size or the allowed programs of up to 100 mailboxes, with a result for each.
- Owners are warned at 80 and 95 percent, and administrators get one email a day about full mailboxes.

**Automatic replies**

- An administrator can set a reply with dates for somebody who is away, and sees who has one. The owner sees it in the webmail and can turn it off. Filters that the owner made are never switched off by it.

**Names**

- Another address for a mailbox in the same domain. The old one stays as an alias.
- An address that is taken comes with an answer to who has it and what to do.
- The address of a deleted mailbox can be given away at once instead of after 30 days. It is usually free after 15 to 30 minutes, once no mail for the person before can arrive any more. The same holds after a permanent deletion.

**Somebody leaves**

- Close the mailbox and give its address to a shared mailbox of up to 20 colleagues, with only new mail, or with a copy of the old mail. Old mail needs a reason, which stays in the audit log. It can be taken back.

**Repaired**

- Deleting a mailbox whose name had changed on the mail server reported success and left the mail there.
- After a restore, mailboxes are recognised by a mark of the platform. The address alone is no longer enough, because somebody else can have it by now.
- The usage page no longer says after midnight that yesterday was not counted. The platform counts a day an hour after its end.

**Before the upgrade**

- The mail servers get new settings and a key for automatic replies; `deploy.sh upgrade` does that.
- The way back to 0.12 is refused while mailboxes are handed over, addresses are given away or invitations are open. `deploy.sh` says what there is.

## 0.12.0

Moving in: a company brings its old mail along and finds out what happened to a message.

**Old mail**

- Import from Google, Microsoft 365, Zoho, GoDaddy, Yahoo, iCloud and others, or from any server with IMAP or POP3: one mailbox, or many with a CSV file. Folders, times, read and unread stay. Nothing is changed or deleted at the old provider.
- An import goes on after every interruption, without bringing a message twice. It names each folder and message that it could not bring.
- Mail of the last 7 days waits until new mail arrives here. "Bring everything now" does not wait.
- Old passwords are encrypted, never shown again, and deleted when the import ends or after 60 days. An email 7 days before asks to enter the password again if it is still needed.
- Microsoft 365 stays off until the platform has an app registered with Microsoft.
- If a reseller starts an import, the customer gets an email. The platform can stop all imports with one switch.

**Lists, shared mailboxes, domains**

- Lists with up to 500 members of the company and 5 addresses outside, also with everybody in it, and on request only for writers of the company.
- Shared mailboxes in the webmail and in mail programs. Each plan includes some; each further one counts as a mailbox.
- A second domain with the same addresses. It counts as a domain of the plan.
- Mail to unknown names can go to one mailbox. This is off at first.
- A mailbox can send only as names that belong to it, also where mail to unknown names is on.

**Reports**

- "Find an email" says what became of a message, for 30 days (a setting). Where the log has a gap, it says so. Each search is in the customer's audit log.
- Sign-ins of each mailbox, mailboxes that are nearly full or unused, and customers, mailboxes and the audit log as CSV. The file of the audit log says in words what happened, and in which time zone.
- The mail server knows the address of a visitor of the webmail. A ban no longer meets everybody who uses the webmail.

**Repaired**

- Before a new customer pointed its domain to us, mail from our other customers already went to the new mailboxes here. Now it goes to the old provider until the domain points to us.
- Only the API reaches Redis. The workers and the webmail do not need it and are no longer in its network.

**Documents**

- [API.md](API.md) lists every operation of the API, [FEATURES.md](FEATURES.md) everything the product can do. A check refuses old ones.

**Upgrade**

- **All existing plans now include 5 shared mailboxes.** That number cannot be changed, as with everything a plan includes: nobody may lose what they pay for. For another number, "New plan" in Billing → Plans, "Shared mailboxes" from 0 to 1,000, then retire the old one. Subscriptions change to it one by one. Without shared mailboxes in use, nothing costs more.
- Every mail server is set up again during the upgrade; `deploy.sh` does it.
- `deploy.sh rollback` to 0.11 refuses while there are lists, shared mailboxes, second domains or running imports, and says what the old version would do to them. `--anyway` goes back nevertheless. Going up again repairs them.

## 0.11.0

The new look of the three portals. Nothing that worked before is gone.

- Every page has a new look, in light and dark, on a computer and on a phone. The device decides between light and dark, as before. The dark theme is darker.
- Ordering shows the exact amount, with tax, while you choose. One button orders. If a price changes meanwhile, nothing is ordered: you see the new amount first.
- The search opens with Ctrl K, or ⌘ K, and also finds the pages of the menu.
- The page "Brand" lists the addresses of your customers' portal, also earlier ones that go on working. While you type a price, you see the margin.
- The colours of brands are chosen anew for the darker theme, so that every one can be seen and read.
- Repaired: pressing Escape twice closed a window with a new password or key, and it was lost. Now such a window closes only after you confirm that you have saved it.
- Repaired: on a slow connection, a password sent before the page was ready could get into the address, and so into the history of the browser.
- Repaired: "Cancel" below new recovery codes closed them before they were saved.
- The page "Licences" also names the font and the parts of the design.

## 0.10.0

Ready for a real server.

**Deployment**

- `scripts/deploy.sh` installs, upgrades, rolls back and shows the state of a server. An upgrade makes a backup first. If the new version does not work, the old one runs again by itself.
- HTTPS for all portals, brands and the webmail, with certificates that renew themselves. The mail server renews its own, without a restart. An alarm comes if browsers would refuse the portals, or if the proxy does not answer.
- Secrets are files. Each part gets only its own, and `docker inspect` does not show them.
- `install`, `apply`, `mail`, `upgrade` and `rollback` first check the settings in `.env`. One that no program can use, such as a database password with `/`, is named, with the command for a new one. Before, every program started again and again.
- `deploy.sh status` names all parts that do not work, each with its last error. It also fails when the disk is more than 80% full, as the alarm does.
- `deploy.sh apply` also gives the databases new passwords of the monitoring and the backup reports. `deploy.sh mail` and `restore.sh` use what is in `.env` now.
- After `install`, `apply`, `mail`, `upgrade` and `after-restore.sh`, new settings and keys are in the backup storage at once, encrypted. If that fails, it says that they are only on this machine.
- `scripts/dev-up.sh` refuses a production system, and a release has no scripts for development any more. No alarm, portal or program names them.
- Repaired: after a restore of the platform, alarms from before stayed open for hours. They end with `after-restore`, and those that are still true come back within minutes.
- `restore.sh --to` a moment that is not in the storage yet says that you should wait a minute. Before, it advised `--newest`, which would bring the mistake back too.
- A firewall that also covers the ports of Docker, and `scripts/doctor.sh`: says whether a server is ready, from inside and from outside.
- Repaired: if nobody had decided yet where a domain belongs after a restore, the next restore forgot the question and advised to delete a copy, which could have the newer mail.
- Repaired: a mail server that went back to before a domain moved away refused its mail for good. Now it passes the mail on again before anybody can reach it, and `settle` puts the way of the mail right too. A move goes on after a restore only if it can.
- After a restore of the platform to before a change of its encryption keys, `after-restore` changes nothing and names the key that is missing. Before, people could not sign in with a code.
- If the platform and a mail server both went back, the report also speaks of passwords that were set in a portal since.
- When the clock jumps, for three days nothing old is destroyed and nobody pays or is blocked because of the time. An alarm says so. What was written with a time that lies ahead is put right, so that work goes on and alarms see again.
- Repaired: `restore.sh` did not count the room that the log needs, up to 4.3 GB. On a disk that got full meanwhile it waited without a word. Now it refuses before anything stops, or names the full disk and goes on by itself when there is room. The weekly test restore counts that room too.
- Repaired: a restore that was cut off and started again kept its own unfinished copy as if it were old data, and newer than the original. Now only the original stays.
- Every container has limits, no rights of root, and a file system that it cannot write to.
- Every key and password can be replaced, see [10](docs/10-docker-deployment.md#replacing-secrets).
- A runbook for whoever runs the platform, see [16](docs/16-production-runbook.md).

**Mail**

- People write only as themselves: the visible sender must be the mailbox or one of its aliases.
- Mail to a blocked mailbox is refused at once, and not returned later to somebody innocent.
- A message without a date or a number gets both. Without them, big providers may refuse it.
- Every domain has `postmaster@` and `abuse@`. They reach its oldest mailbox until the customer changes that.
- Port 587 beside 465, and DNS records with which mail programs find their settings.
- A mail server asks its own DNS resolver, because blocklists do not answer public ones.

**Security and privacy**

- If several mailboxes of one customer look stolen, the whole customer cannot send until somebody has looked.
- After a restore of a mail server, an old password opens nothing. The mailbox waits for a new one, and its mail still arrives.
- The first setup of two-step sign-in needs a code from an email.
- A customer gets an email when the reseller changes a password.
- Sign-ins and sent emails are deleted after one year, the audit log after three. A closed customer can be erased; invoices stay.
- After a restore, customers who were erased since the backup are erased again, and those who were closed are named.
- An export of all data about a customer, by command.
- A page with all licences and the source of the mail server and the webmail.
- Repaired: a webmail session that was open could go on reading for up to an hour after its domain was switched off.

**Size and failures**

- Measured with 5,000 customers and 100,000 mailboxes: portals, jobs and mail stay fast. What one machine carries, and when to buy a second one, is in [18](docs/18-load.md).
- Repaired: with that many customers, the messages of each day were missing in the usage history.
- Without Redis the portals work on, with half of each limit.
- Emails of the platform are tried for a day if the provider is away. A link that has ended is not sent any more.
- A full disk during `deploy.sh` leaves the settings as they were. If Docker itself crashes, everything runs on.
- A new alarm if the email provider refuses everything, and one that also sees a database that hangs.
- Repaired: on a production server, one mailbox could not be brought back from a backup.
- Repaired: after more than a day off, a false alarm about the backup of the settings could stay for a day.
- Repaired: whoever chose two filters of a list quickly one after the other lost the first one.
- Repaired: a damaged file in the backup storage looked like the end of the changes. A restore then said "is back", and everything after that file was missing without a word. Now nothing is opened, and `restore.sh` says what to do. The weekly test finds such a file too, if it is newer than the last backup.
- `restore.sh --backup` takes an older backup if the newest one is damaged.
- Repaired: after one failed backup, the next one that was needed at once, for example after a gap in the log, could wait for half an hour, although others had worked since.
- A command for upgrades of PostgreSQL that proves that nothing got lost: `scripts/accept-database.sh`.
- What people notice when each part fails, and what to do, is in [15](docs/15-monitoring-and-recovery.md#what-users-notice-when-a-single-part-fails).

**Changed promise:** passwords of mailboxes need 12 characters, in the webmail too. Old ones go on.

**Upgrading from 0.9:**

- Everybody signs in to the portals once more.
- Programs that send with somebody else's address, like some scanners and shops, are refused. Give them a mailbox or an alias of their own.
- 0.9 had no form for production. `scripts/deploy.sh install` takes over its database. There is no way back to 0.9 with emails that wait under a new key.

## 0.9.0

Monitoring, backup, abuse.

- Alarms by email and Telegram, also while the platform itself is down, and a second message when a problem is over.
- Dashboards for servers, databases, queues and jobs. The admin portal shows alarms, backups and the most important figures.
- Encrypted backups of all databases, settings and certificates, continuously, with a test restore every week.
- Commands that bring back the platform, a mail server or both to a moment of your choice. Until both sides have been compared, nothing works on, so a restore cannot destroy newer mail.
- One mailbox can be brought back from a backup, into a folder "Restored".
- A mailbox that looks stolen is blocked from sending. Mail still arrives. The block ends only after a new password.
- Cases of abuse with a history, spam complaints, DMARC reports, and a check of our addresses against blocklists.
- Forwarded mail has a limit of its own.
- Support staff see names only. They open one customer for an hour with a reason, which the customer sees.
- Usage history for each customer and reseller, with download as CSV.
- Entries in the audit log name what they are about.
- Every process offers metrics on a port of its own.
- Each mail server has its own PostgreSQL server.
- Repaired: a mailbox that may not send could still send mail as invitations to events and polls. Older mailboxes with sending switched off get this within a day after the upgrade.

**Changed promise:** a mailbox is destroyed 30 days after its deletion, and is gone from the backups at most 21 days later.

**Upgrading from 0.8:**

- Move the database of each mail server into a PostgreSQL server of its own. `scripts/dev-up.sh --build` does this in development. The old database stays as `<name>_before_0_9`: remove it when everybody has found their mail, because the backups of the platform contain it. See [10](docs/10-docker-deployment.md#upgrade-from-08).
- Support staff lose their access to customers until they give a reason. They can no longer end sessions or reset two-step sign-in of others.
- Settings for monitoring and backups are new, see [15](docs/15-monitoring-and-recovery.md). Without them everything runs, but nobody is told about problems and there is no backup.

## 0.8.0

Several mail servers.

- Mail servers in the admin portal: add, edit, limits, maintenance, empty, remove.
- New domains go to a server with room, preferably where the customer already is. The administrator can choose another.
- Every domain has a permanent mail name. It stays when the domain changes servers, so customers change nothing.
- The platform keeps its own DNS entries at Cloudflare, or shows what to enter by hand.
- Domains move to another server with mail, folders, filters, calendars, contacts, files and passwords. Customers get an email before and after. A move can be cancelled until new mail is redirected.
- One address of the webmail for the customers of all mail servers.
- If one mail server fails, the API and the other servers go on working.
- An alarm if a mail server shows password hashes.
- Repaired: after a call to the mail server without an answer, a suspended domain or mailbox could stay open, or a restored one closed.
- Repaired: a person with two-step sign-in was signed out of the webmail by reloading the page.

**Upgrading from 0.7:**

- `RM__MAIL__...` became `RM__MAIL_NODES__<NAME>__...`. While an old name is set, the programs stop with a message that says so.
- `RM__WEBMAIL__DOMAINS_DIR` is new and required. `RM__WEBMAIL__MAIL_URL` now points to the gateway.
- The keys of the mail server are issued again, because the platform and the monitoring need further rights. `scripts/dev-up.sh --build` does this in development; elsewhere see [10](docs/10-docker-deployment.md).
- Without `RM__MAIL_NAMES__ZONE` everything stays as it was, but no domain can move.

## 0.7.0

Portals for the platform, resellers and customers.

- Admin, reseller and customer portal on shared parts.
- Resellers show their customers their own name, logo, colour and address.
- Webmail (Bulwark), with the brand of the reseller.
- Switches for IMAP, POP3, filter access and sending; app passwords can be listed and revoked, and end with every password reset.
- Invoices and vouchers as PDF. A bank transfer can be taken back, with a refund voucher.
- One email a day for each reseller instead of one for every renewal.
- First orders that nobody pays end after 14 days.
- Everybody can change their name and email address, administrators their company data and support contact.
- Each mailbox shows what to enter in a mail program.
- A CSV import reports everything that is wrong with a file at once.
- Dashboards, search, list of wallets, and names instead of IDs in all lists.
- Billing screens say when a payment is awaited, has arrived, came too late or could not be made, and what is missing before an order.
- The portals can be used with a keyboard and a screen reader; a test checks every page against WCAG 2.2 AA.
- New resellers see their first steps on the dashboard.
- One version number for everything, shown in the footer of every page.
- The API describes every operation with a unique name. `resellermail-api openapi` prints the description.
- Lists have a request limit of their own (300 a minute). Searching stays at 60.

## Before 0.7.0

Phases 0 to 6 had no version numbers of their own: foundation, sign-in and roles, resellers and customers, mail nodes, domains and DNS, mailboxes, billing.
