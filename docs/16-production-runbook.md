# 16. Production runbook

For whoever runs the platform. It says **what to do and when**. How each step works is behind the links, and only there.

| You want to | Go to |
|---|---|
| Install for the first time | [Going live](#going-live) |
| Know what to do today | [Regular work](#regular-work) |
| Repair something now | [Emergency](#emergency) |
| Know whether you may take money | [Launch checklist](#launch-checklist) |
| Stop for good | [Closing the platform](#closing-the-platform) |

## Going live

Take the steps in this order. Some need days, because others have to answer.

### 1. Weeks before

- [ ] **Lawyer:** open-source licences (AGPL), privacy law, terms of use, how long [records are kept](11-security-assessment.md#how-long-records-are-kept). Ask by name about the [mail log](11-security-assessment.md#the-mail-log): it says who wrote to whom, and we keep it for 30 days, while India may ask for 180. If you want to offer ActiveSync: whether it needs a licence of Microsoft.
- [ ] **Accountant:** vouchers, service code, gaps in invoice numbers, whether you need e-invoicing.
- [ ] **Razorpay account,** approved for live payments. A production server refuses test keys; those are for a development system.
- [ ] **Server** as in [10](10-docker-deployment.md#the-server). Ask in writing: "Is port 25 open in both directions, and can I set the reverse DNS name?" Look its address up on blocklists before you keep it.
- [ ] **Domains:** one for the portals and brands. Another one, neutral, for the permanent mail names, so that no customer sees the name of a competitor.
- [ ] **Cloudflare tokens,** one for each use, each for its own domain only.
- [ ] **Backup storage** at another company, [with versions switched on](15-monitoring-and-recovery.md#settings).
- [ ] **Alarms:** an email address that is not ours, a Telegram bot and group (their token and number go into `.env` [after the installation](10-docker-deployment.md#install)), and an outside service that calls when the server is silent. **It must also watch the addresses of the admin, reseller and customer portal and of the webmail:** inside, only a fault of the proxy or its certificate is noticed, not a portal that is down.
- [ ] **Microsoft,** if customers come from Microsoft 365: [register the app](10-docker-deployment.md#the-app-at-microsoft). Without it, everything else can be imported.
- [ ] **Two people** who keep the [offline key](15-monitoring-and-recovery.md#the-key-that-must-not-be-on-the-machine) at different places.

### 2. The day of the installation

1. [Install](10-docker-deployment.md#install). The questions are listed there, so prepare the answers. Set the DNS records that it shows, also the reverse DNS name at the provider of the server.
2. Put what the installer does not ask for into `.env`: Telegram and the size of the backup storage, see [there](10-docker-deployment.md#install). Then `scripts/deploy.sh apply`.
3. Wait until both [test restores](10-docker-deployment.md#install) have succeeded. They run by themselves after the first backups.
4. Look from both sides until nothing is red. Yellow means that a person has to look:

   ```bash
   scripts/doctor.sh                                         # on the server
   ./doctor.sh --outside mail1.example.com post.example.com  # on another machine: mail server, own mail domain
   ```
5. [Cause one alarm](15-monitoring-and-recovery.md#checking), and see that it arrives everywhere.
6. Everything under [What only the real server can show](10-docker-deployment.md#what-only-the-real-server-can-show).
7. Sign in to the admin portal, set up two-step sign-in, and invite a second administrator at Tenants → Staff. One alone can lock everybody out.

### 3. Before the first customer

Set up what is sold, and buy it yourself once. The names are those of the menu and the buttons. Why it works like this: [13](13-billing.md).

In the admin portal:

1. **Capacity.** Infrastructure → Mail servers → your server → "Edit": the storage capacity in GB. Without it no alarm says that it is full.
2. **Tax settings.** Billing → Tax settings → "New settings": your company with address, state and GSTIN, the tax rate and the service code, as your accountant says. Nothing can be sold before. An entry is never changed, only followed by a new one. Numbers of invoices begin by themselves, there is nothing to set up.
3. **Plan.** Billing → Plans → "New plan". Its contents cannot be changed later. Then "Set price" there, without tax.
4. **Razorpay.** [Set it up](13-billing.md#setting-it-up) with live keys.
5. **Reseller.** Tenants → Resellers → "New reseller": one of your own. On its page: Billing → "Billing address", then Staff → "Invite someone" with a second email address of yours.

In the reseller portal, signed in as this person:

6. **A real payment.** Finance → Wallet → "Top up" with a small amount, a little more than a month of your cheapest plan with tax. After you have paid at Razorpay, it is in the wallet within minutes.
7. **Give a part back.** In the admin portal: Billing → Payments → "Pay back". It gives back only what is still in the wallet. Leave enough for the next step. Then look into the dashboard of Razorpay, and at the documents in Billing → Invoices.
8. **Customer.** In the reseller portal again: Customers → "New customer", then on its page "New subscription": choose the plan, look at the amount that appears, then "Order". The wallet pays.
9. **Domain.** On the page of the customer: Domains → "Add domain". First one record proves that the domain is yours, then come those for mail. The page shows both and checks them.
10. **Mailbox.** Mailboxes → "Create mailbox". Sign in to it in the webmail.

**How others pay:**

| Who | Pays |
|---|---|
| Reseller | From the wallet: "Top up" online, or a bank transfer. Enter that in Billing → Wallets → the reseller → "Enter a payment", and only when the money is there: it makes a tax document |
| Customer of a reseller | The reseller, outside of the platform |
| Direct customer: "Belongs to this reseller" stays empty | Online only, for each period. It has no wallet, so a bank transfer cannot be entered. Without Razorpay, the order is refused |

A direct customer who cannot pay online has to become the customer of a reseller, perhaps one of your own. Then the platform writes its invoices to that reseller, and you write those to the customer yourself.

**A direct customer's payment** cannot be paid back in the portal: "Pay back" is only for money in a wallet. Talk to your accountant before you give it back in the dashboard of Razorpay.

### 4. The first week, only with your own mailboxes

- [ ] Write to Gmail, Outlook, Yahoo and Zoho, and back. Look into the spam folder. In Gmail, "Show original" must say `PASS` for SPF, DKIM and DMARC.
- [ ] Register at Google Postmaster Tools and at Microsoft SNDS. They tell how your address is seen.
- [ ] [Practise](15-monitoring-and-recovery.md#practise) one restore with real sizes, and write down how long it took. Our tests had only little mail, see [18](18-load.md#how-long-a-mail-server-takes-to-come-back). Promise customers no shorter time.
- [ ] Look at the use of memory and disk in [Grafana](10-docker-deployment.md#ports-and-firewall). The user is `admin`, the password is `GRAFANA_PASSWORD` in `.env`.

### 5. The first customers

**Begin slowly.** A new address that suddenly sends much looks like a spammer. Take a few customers a week for the first month, and none who sends newsletters. If mail to one big provider is refused, stop taking new ones until it is solved.

## Regular work

| When | What | How |
|---|---|---|
| **Every day** | Is all well? | `scripts/deploy.sh status`. Ends with an error if not |
| | Alarms and cases of abuse | Admin portal: Alarms, Abuse |
| | Mail to `postmaster@` and `abuse@` of the platform. It arrives at `MAIL_POSTMASTER_TO` | [Answer complaints](#a-complaint-about-spam) within a day, or the address lands on blocklists |
| **Every week** | Did the test restore succeed? | Admin portal, or no alarm `BackupTestRestoreMissing` |
| | Mail queue, disk, memory | Grafana |
| **Every month** | Updates of the operating system | `apt-get upgrade`, then a restart at a quiet hour, then `scripts/deploy.sh status` and `scripts/firewall.sh status` |
| | A new version of the platform | [Upgrade](10-docker-deployment.md#upgrade) |
| | Is the server still ready? | `scripts/doctor.sh`, also from outside |
| | Who has access? | Admin portal: Tenants → Staff, Security → API keys. Remove what nobody needs |
| **Twice a year** | Practise a restore on another machine | [15](15-monitoring-and-recovery.md#practise) |
| | Both people try the offline key | [15](15-monitoring-and-recovery.md#the-key-that-must-not-be-on-the-machine) |
| **Once a year** | [Replace the secrets](10-docker-deployment.md#replacing-secrets) | At once if somebody leaves who could read `.env` |
| | A new secret for the [app at Microsoft](10-docker-deployment.md#the-app-at-microsoft) | Before the old one ends; Microsoft shows the day. Then `scripts/deploy.sh apply`. If you forget it, imports from Microsoft 365 stand still, and the alarm `ImportStandsStill` says so |
| | A new API key for the [selling portal](19-selling-portal.md#a-new-key), if there is one | Its owner gets an email 30 and 7 days before the old one ends. Without a key that portal can change nothing here, and everybody keeps what they have |
| | Domains, storage and tokens: when do they end? | At their providers. A domain that expires takes everything with it |

**Before planned work** write to your resellers and direct customers yourself. The platform sends nothing. Their addresses are on their pages, as "Contact email".

Then, if the mail server will be away: Infrastructure → Mail servers → your server → "Start maintenance". This only stops the alarms about this server and gives it no new domains. Nobody else sees it. Afterwards "Put into use", or a real fault has no alarm.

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
| `password authentication failed`, after a change in `.env` | Depends | [The way back](10-docker-deployment.md#if-it-says-password-authentication-failed) |
| An upgrade went back by itself | All, with the version before | [Look into `failed.log`](10-docker-deployment.md#upgrade). No hurry |
| Data is missing or wrong | Perhaps much | **Change nothing more.** [Recovery](15-monitoring-and-recovery.md#recovery): begin with "First" |
| One mailbox lost mail | All others | [One mailbox](15-monitoring-and-recovery.md#one-mailbox) |
| `ClockJumped`, or the time is wrong | Most. For three days nothing old is destroyed, and nobody pays or is blocked | `timedatectl`, then [A wrong clock](15-monitoring-and-recovery.md#a-wrong-clock) |
| The disk is full | Little | [Make room](15-monitoring-and-recovery.md#a-full-disk), in the order given there. Never delete a volume |
| Browsers warn about the certificate, or `PortalCertificate` | Mail or portals | [Certificates](10-docker-deployment.md#certificates) |

What users notice when a single part fails, measured, and what to do: [15](15-monitoring-and-recovery.md#what-users-notice-when-a-single-part-fails).

### A customer asks where an email is

The answer is in "Find an email". Customers can look themselves: customer portal, Reports → Find an email. For you it is on the page of the mailbox: Mail → Mailboxes → the mailbox → "Find an email", or Mail → Shared mailboxes. It shows only who wrote to whom, when and what happened, never subject or content. **Each search is in the audit log of the customer,** so look only when asked.

| It says | It means |
|---|---|
| On its way | Our server has it and is sending it |
| Delayed | The other server did not take it yet. The reason and the next try are there. We try again by ourselves |
| Arrived, Junk | In the mailbox here, or in its folder for spam. If it is not to be seen, somebody moved or deleted it |
| Accepted | Another server took it. What it did then, only its people know, so the receiver looks into the spam folder and asks there. Or a rule of the mailbox moved or removed it, or it went on to a list or forwarding address; the sentence says which |
| Not delivered, Given up | Refused, or tried for days without success. The sender got a message about it. The answer of the other server is under "Details" |
| Cancelled | Somebody took it out of the queue, mostly because the sending of this mailbox was stopped |
| Not known | Nobody reported how it ended |

- **"A rule of the company refused it":** the company set that itself (Mail rules in its portal). It can allow the sender. If a rule stops too much and nobody there can help, you can switch a part off, and its administrators get an email.
- **Nothing was found:** compare the spelling of both addresses first. Then it never reached us, or it was refused at the door as spam: that is not in the log. In both cases the sender got a message back, and its text says why. Ask for it.
- **The log goes back 30 days** (`MAIL_LOG_DAYS`), and not further than the day it was switched on.
- **The alarm `ExchangeIsOn`:** an address of Exchange answers at a mail server, and with it an API key could open every mailbox. Run `scripts/deploy.sh mail` at once: it sets the rule again, and switches Exchange off unless `ACTIVE_SYNC=on`. Then `scripts/doctor.sh` must say that all five addresses are closed.
- **"Network not allowed"** at the sign-ins: the password is right, but the company lets its mailboxes be opened only from certain networks. Add the network, or exempt the mailbox.
- **Nobody in an office can open mail, neither in programs nor in the webmail,** and elsewhere it works: the mail server has blocked the address of the office after 100 refused sign-ins within an hour. The administrators got an email at 50. Find the phone or program with the old password, or add the network to the sign-in rules: the sign-ins of the mailboxes show which one. **The block ends by itself an hour after it began.** The portal has no button to end it sooner, and a restart does not help. Until then people can use another network, such as that of a phone.
- **Somebody asks about an email "from a new country":** ask whether the owner was there, or uses a VPN. If not, set a new password at once. The addresses are at the sign-ins of the mailbox.
- **"The log has a gap"** means that our reporting was down at that time. The mail was delivered all the same and can be missing in the list. Do not tell the customer that it never came.

### An import stands still

Look in this order; the first that fits is mostly it.

1. **Admin portal, Mail → Bring old mail,** at the top. Are all imports stopped? Then the reason is there, and "Let imports go on" ends it. "The import worker gives no sign of life": `docker compose logs --tail 100 import-worker`, then `docker compose restart import-worker`. It goes on where it was.
2. **The page of the import.** Each mailbox with a problem says what is wrong and what helps. Much of it passes by itself: a daily limit of the old provider ends the next day, too many failed sign-ins after an hour. A wrong password needs the customer.
3. **"Now change the MX record"** is not a fault. Everything old is here, and the import waits for the domain.
4. **Alarm `ImportStandsStill`** names one of three reasons: `microsoft` is the app or its secret, see [10](10-docker-deployment.md#the-app-at-microsoft). `mail_server`: ours does not answer, look at it first. `idle`: the worker runs and does nothing, so read its log.

### The selling portal gets no messages

Alarm `SellingPortalNotTold`. Customers notice nothing: orders, plans and blocks come from the other portal to us, and that is another way. Administrator's portal, **Selling portal**: each message shows its problem.

| Problem | Do |
|---|---|
| `status` with a number, `timeout`, `unreachable` | The other side is broken or slow. Tell those who run it. When it works, all that waits leaves by itself |
| `redirect` | The address has moved. Enter the new one |
| `certificate` | The certificate there has ended or is for another name |
| `unknown_name` | The name does not exist. Or our resolver is away: then emails stand still too |
| `private_address`, `own_address` | The name leads into a private network or to one of our servers. Somebody has changed its DNS, or the other portal must get a public address |
| `restored` | It waited when the backup was made, and was not sent again on purpose. Nothing to do: the other portal was asked to compare everything |
| `secret` | Our key `EMAILS_ENCRYPTION_KEYS` for it is missing. "New secret", and enter it there |

Afterwards "Send again" for those given up. If there are many, let the other portal [compare all](19-selling-portal.md#each-night) instead. That is enough.

### A provider blocks us or complains

Google, Zoho and others see all imports come from one address. If many fail there at once, or somebody writes to `abuse@` about sign-ins:

1. **Stop at once:** admin portal, Mail → Bring old mail → "Stop all imports", with the reason. Nothing is lost, and mail in both directions goes on. Do not stop the container: that raises an alarm and explains nothing to customers.
2. **Look who caused it.** An import with many wrong passwords is a mistake, or somebody who tries out stolen ones. Then "Stop" on its page, and look at the customer.
3. **Answer the provider:** the owners of the mailboxes asked us to copy them and gave us their passwords. Ask when we may go on.
4. "Let imports go on". Watch the first hour.

### Mail does not arrive elsewhere

1. Admin portal, mail queue: many messages from **one sender** mean a stolen mailbox. Block it; the platform mostly did already.
2. Many messages to **one receiver**: read the answer of the other server there. It names the reason, often with a link.
3. Alarm `AddressOnBlocklist`: first find and stop the sender, then ask the list to remove the address. If you ask first, it lists you again, and longer.
4. `scripts/doctor.sh`: a DNS record may have been changed.

### A complaint about spam

It comes to `abuse@`, or as a case in Security → Abuse. The platform blocks a mailbox that sends unusually much by itself, but not one that sends little and bad mail.

1. **Find the sender.** The complaint mostly has the message with its headers. Look for the address in Mail → Mailboxes.
2. **One mailbox:** on its page "Block sending". It can still get mail.
3. **The whole customer:** on its page "Block sending". Its mail still arrives, and its administrators and those of its reseller are told by email. Only the platform can end this, with "Allow sending".
4. **If it was on purpose,** and your terms allow it: "Suspend" with the reason for abuse. Then incoming mail is refused too. Nothing is deleted.
5. **Answer the complaint** in one or two sentences: what you found, and that it has stopped. Name no customer.

### Somebody has broken in

**One mailbox:** it is blocked by itself. The customer sets a new password. Ask how it was stolen.

**Several mailboxes of one customer** (alarm `CustomerBlocked`): the whole customer cannot send. Somebody has probably got into its computers or its portal. Look at the customer's users and sessions first, then new passwords for all, and end the block at the case last.

**A user of a portal:** Tenants → Staff → the person: "End all sessions", then reset two-step sign-in. Security → Audit log says what they did.

**The server itself:**
1. Close it at the firewall of the provider, but do not switch it off: the memory shows what happened.
2. Take a new machine. **Never clean the old one.** Restore to a moment before the attack.
3. Read what `after-restore` says about erased customers. Whoever asked to be erased must not come back, see [15](15-monitoring-and-recovery.md#customers-who-must-stay-erased).
4. [Replace **all** secrets](10-docker-deployment.md#replacing-secrets), also those at Cloudflare, Razorpay, the storage and the registry.
5. Call the lawyer the same day. Data protection laws have short terms for telling authorities and customers.

### Money

| Alarm | Do |
|---|---|
| `WalletBooksDiffer` | Change nothing by hand. The log of `billing-worker` names the wallets with both sums. Call the developer |
| `PaymentKeyRefused` | Compare the key with the dashboard of Razorpay |
| `PaymentNotificationGivenUp` | Compare the payments of the last day with the dashboard. Money may have arrived that is missing here |

### Somebody wants their data deleted

[Erasing a customer](07-authorization.md#erasing-a-customer): first a copy if they want one, then delete domains and mailboxes and "Close" the customer. "Erase data" works when the mailboxes are gone for good, after 30 days. The backups have the data for some weeks more.

## Closing the platform

For the day when you stop for good, or the server is no longer needed. Not tried as a whole.

1. **Weeks before:** tell all resellers and customers, and give them time to copy their mail with a mail program. Take no new customers, and settle the money in the wallets.
2. **Keep what the law wants:** invoices and the ledger. Ask the accountant how long and in which form. A copy of the database of the platform: `docker compose exec -T postgres pg_dump -U postgres -Fc resellermail_platform > platform.dump`. It has personal data, so store it encrypted, and not on this server.
3. `docker compose down`. **Without `-v`,** until you are sure that nobody needs anything any more.
4. Take back all tokens: Cloudflare, Razorpay with its webhook, registry, email provider. Stop the watchdog, or it calls you.
5. Delete the DNS records. **Keep the domains registered** for some years: whoever gets them later also gets the mail to them.
6. Erase the disk with the means of the provider, or have them confirm it. At last delete the bucket with all versions, and then the offline key.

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
| Bringing old mail along | Simulated | One test import each from Google, Zoho, GoDaddy and Microsoft 365, with a small mailbox of your own: the servers in our tests are simulated. For Microsoft first [the app](10-docker-deployment.md#the-app-at-microsoft) |
| How long the mail log is kept | You | The lawyer decides between 30 and 180 days, then `MAIL_LOG_DAYS`. The privacy notice has to name the log |
| Calendar and contacts on phones | Simulated | One iPhone with the profile and one Android phone: mail, an event and a contact both ways |
| ActiveSync | You | Stays off until a lawyer has answered whether it needs a licence of Microsoft. Then [switch it on](10-docker-deployment.md#phones-with-activesync), and try an iPhone, a Samsung and the Gmail app before you offer it |
| Monitoring and alarms | Simulated | One real alarm by email, one by Telegram, and the call of the watchdog. The outside service watches the addresses of the three portals and of the webmail: stop each once and wait for its call |

An attack test by an outside company is not on the list. Have one done before you have many customers.
