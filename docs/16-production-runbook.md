# 16. Production runbook

For whoever runs the platform. It says **what to do and when**. How each step works is behind the links, and only there.

| You want to | Go to |
|---|---|
| Install for the first time | [Going live](#going-live) |
| Know what to do today | [Regular work](#regular-work) |
| Repair something now | [Emergency](#emergency) |
| Know whether you may take money | [Launch checklist](#launch-checklist) |

## Going live

Take the steps in this order. Some need days, because others have to answer.

### 1. Weeks before

- [ ] **Lawyer:** open-source licences (AGPL), privacy law, terms of use, how long [records are kept](11-security-assessment.md#how-long-records-are-kept).
- [ ] **Accountant:** vouchers, service code, gaps in invoice numbers, whether you need e-invoicing.
- [ ] **Razorpay account** with test keys first.
- [ ] **Server** as in [10](10-docker-deployment.md#the-server). Ask in writing: "Is port 25 open in both directions, and can I set the reverse DNS name?" Look its address up on blocklists before you keep it.
- [ ] **Domains:** one for the portals and brands. Another one, neutral, for the permanent mail names, so that no customer sees the name of a competitor.
- [ ] **Cloudflare tokens,** one for each use, each for its own domain only.
- [ ] **Backup storage** at another company, [with versions switched on](15-monitoring-and-recovery.md#settings).
- [ ] **Alarms:** an email account that is not ours, a Telegram bot and group, and an outside service that calls when the server is silent. **It must also watch the addresses of the admin, reseller and customer portal and of the webmail:** inside, only a fault of the proxy or its certificate is noticed, not a portal that is down.
- [ ] **Two people** who keep the [offline key](15-monitoring-and-recovery.md#the-key-that-must-not-be-on-the-machine) at different places.

### 2. The day of the installation

1. [Install](10-docker-deployment.md#install), and set the DNS records that it shows, also the reverse DNS name at the provider of the server.
2. `scripts/doctor.sh` on the server, `./doctor.sh --outside` on another machine, until nothing is red. Yellow means that a person has to look.
3. Both [test restores](10-docker-deployment.md#install) by hand. Without a good one there is no backup, only hope.
4. Everything under [What only the real server can show](10-docker-deployment.md#what-only-the-real-server-can-show).
5. Sign in, set up two-step sign-in, and invite a second administrator. One alone can lock everybody out.

### 3. The first week, only with your own mailboxes

- [ ] Write to Gmail, Outlook, Yahoo and Zoho, and back. Look into the spam folder. In Gmail, "Show original" must say `PASS` for SPF, DKIM and DMARC.
- [ ] Register at Google Postmaster Tools and at Microsoft SNDS. They tell how your address is seen.
- [ ] A real payment of a small amount, and give it back.
- [ ] [Practise](15-monitoring-and-recovery.md#practise) one restore with real sizes, and write down how long it took. Our tests had only little mail, see [18](18-load.md#how-long-a-mail-server-takes-to-come-back). Promise customers no shorter time.
- [ ] Look at the use of memory and disk in Grafana.

### 4. The first customers

**Begin slowly.** A new address that suddenly sends much looks like a spammer. Take a few customers a week for the first month, and none who sends newsletters. If mail to one big provider is refused, stop taking new ones until it is solved.

## Regular work

| When | What | How |
|---|---|---|
| **Every day** | Is all well? | `scripts/deploy.sh status`. Ends with an error if not |
| | Alarms and cases of abuse | Admin portal: Alarms, Abuse |
| | Mail to `postmaster@` and `abuse@` of the platform | Answer complaints within a day, or the address lands on blocklists |
| **Every week** | Did the test restore succeed? | Admin portal, or no alarm `BackupTestRestoreMissing` |
| | Mail queue, disk, memory | Grafana |
| **Every month** | Updates of the operating system | `apt-get upgrade`, then a restart at a quiet hour, then `scripts/deploy.sh status` and `scripts/firewall.sh status` |
| | A new version of the platform | [Upgrade](10-docker-deployment.md#upgrade) |
| | Is the server still ready? | `scripts/doctor.sh`, also from outside |
| | Who has access? | Admin portal: users and API keys. Remove what nobody needs |
| **Twice a year** | Practise a restore on another machine | [15](15-monitoring-and-recovery.md#practise) |
| | Both people try the offline key | [15](15-monitoring-and-recovery.md#the-key-that-must-not-be-on-the-machine) |
| **Once a year** | [Replace the secrets](10-docker-deployment.md#replacing-secrets) | At once if somebody leaves who could read `.env` |
| | Domains, storage and tokens: when do they end? | At their providers. A domain that expires takes everything with it |

Tell customers before planned work, in the admin portal under maintenance.

## Emergency

### Always first

1. **Read the alarm.** It says what to do first.
2. `scripts/deploy.sh status` shows which part is broken.
3. `df -h`. A full disk looks like twenty other faults.
4. `docker compose logs --tail 100 <part>`.
5. **Starting one part again is safe:** `docker compose restart <part>`. Every job goes on where it stopped. The mail server last, and only while `monitoring-worker` runs: [why](15-monitoring-and-recovery.md#events-that-are-lost).

**Never** `docker compose down -v`, never delete files of a database, never change balances or rows by hand.

### What is broken

| You see | What still works | Do |
|---|---|---|
| Portals do not open, mail works | Mail | Parts `proxy`, `api`, `postgres`. After an upgrade: `scripts/deploy.sh rollback` |
| Nobody can read or send mail | Portals | Parts `stalwart`, `mail-postgres`. Other servers try again for days, so no mail is lost |
| Nothing answers | Nothing | The console of the provider. If the machine is gone: [a new machine](15-monitoring-and-recovery.md#a-new-machine) |
| Data is missing or wrong | Perhaps much | **Change nothing more.** [Recovery](15-monitoring-and-recovery.md#recovery): begin with "First" |
| One mailbox lost mail | All others | [One mailbox](15-monitoring-and-recovery.md#one-mailbox) |
| `ClockJumped`, or the time is wrong | Most. For three days nothing old is destroyed, and nobody pays or is blocked | `timedatectl`, then [A wrong clock](15-monitoring-and-recovery.md#a-wrong-clock) |
| The disk is full | Little | Find what grows: `docker system df`. Delete old images, never volumes. Then enlarge the disk |
| Browsers warn about the certificate, or `PortalCertificate` | Mail or portals | [Certificates](10-docker-deployment.md#certificates) |

What users notice when a single part fails, measured, and what to do: [15](15-monitoring-and-recovery.md#what-users-notice-when-a-single-part-fails).

### Mail does not arrive elsewhere

1. Admin portal, mail queue: many messages from **one sender** mean a stolen mailbox. Block it; the platform mostly did already.
2. Many messages to **one receiver**: read the answer of the other server there. It names the reason, often with a link.
3. Alarm `AddressOnBlocklist`: first find and stop the sender, then ask the list to remove the address. If you ask first, it lists you again, and longer.
4. `scripts/doctor.sh`: a DNS record may have been changed.

### Somebody has broken in

**One mailbox:** it is blocked by itself. The customer sets a new password. Ask how it was stolen.

**Several mailboxes of one customer** (alarm `CustomerBlocked`): the whole customer cannot send. Somebody has probably got into its computers or its portal. Look at the customer's users and sessions first, then new passwords for all, and end the block at the case last.

**A user of a portal:** end their sessions, set two-step sign-in back, and read the audit log for what they did.

**The server itself:**
1. Close it at the firewall of the provider, but do not switch it off: the memory shows what happened.
2. Take a new machine. **Never clean the old one.** Restore to a moment before the attack.
3. Read what `after-restore` says about erased customers. Whoever asked to be erased must not come back, see [15](15-monitoring-and-recovery.md#customers-who-must-stay-erased).
4. Replace **all** secrets, also those at Cloudflare, Razorpay, the storage and the registry.
5. Call the lawyer the same day. Data protection laws have short terms for telling authorities and customers.

### Money

| Alarm | Do |
|---|---|
| `WalletBooksDiffer` | Change nothing by hand. The log of `billing-worker` names the wallets with both sums. Call the developer |
| `PaymentKeyRefused` | Compare the key with the dashboard of Razorpay |
| `PaymentNotificationGivenUp` | Compare the payments of the last day with the dashboard. Money may have arrived that is missing here |

## Launch checklist

The list of the blueprint, line by line. **Do not take money from a customer before every line is done.**

- **Proven:** a test shows it, and runs again with every release.
- **Simulated:** built and tested here with a simulated counterpart. The real one has to be seen once.
- **You:** nobody else can do it.

| Line | State | What is left |
|---|---|---|
| Licence of Stalwart Community reviewed | You | We build the free edition only, without the paid parts ([08](08-stalwart-integration.md)). A lawyer has to confirm it |
| AGPL reviewed | You | Source and notes are on the page "Licences" of the portals. The same lawyer |
| Clean addresses for the mail server | You | With the server |
| Reverse DNS | You | `scripts/doctor.sh` checks it |
| SPF, DKIM, DMARC | Simulated | Records are made and checked. See "The first week" for the real proof |
| TLS certificates | Simulated | Given out and renewed by a test authority. Then by Let's Encrypt |
| Outbound port 25 | You | `scripts/doctor.sh` checks it |
| Limits for sending | Proven | |
| Abuse reporting | Proven | Somebody has to read `abuse@` |
| No MongoDB | Proven | PostgreSQL is the only database |
| Backups of PostgreSQL | Simulated | Storage was simulated. Both test restores on the real one |
| Backups of mail | Simulated | The same |
| Restoring a mailbox | Proven | |
| Isolation of tenants | Proven | Every route, with every role |
| Payment webhooks | Simulated | A real payment |
| Ledger of the wallets | Proven | |
| Failure of a mail server | Proven | |
| Disaster recovery documented | Proven | Practise it with real sizes |
| Monitoring and alarms | Simulated | One real alarm by email, one by Telegram, and the call of the watchdog. The outside service watches the addresses of the three portals and of the webmail: stop each once and wait for its call |

An attack test by an outside company is not on the list. Have one done before you have many customers.
