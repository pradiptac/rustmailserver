# Changelog

The version is in `Cargo.toml`. The API, the workers and the portals show the same number. The middle number is the development phase; the last one is raised with every release within a phase.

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
