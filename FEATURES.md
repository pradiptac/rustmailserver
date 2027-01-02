# Features of ResellerMail

ResellerMail is a platform on which resellers sell hosted email to companies, with portals for everybody involved and mail servers of its own.

Version 0.14.0

Change this file together with every new, changed or removed feature; all routes are in [API.md](API.md).

## Who can do what

"Own" means: only their own company and what belongs to it. For a reseller that includes its customers, for a master reseller also its resellers and their customers.

| Area | Platform administrator | Master reseller | Reseller | Customer administrator | Mailbox user |
|---|---|---|---|---|---|
| Portal | Admin | Reseller | Reseller | Customer | Only the webmail |
| Master resellers | Yes | No | No | No | No |
| Resellers | Yes | Own | No | No | No |
| Customers | Yes | Own | Own | No | No |
| Give a customer to another reseller | Yes | Own | No | No | No |
| Erase the data of a closed customer | Yes | No | No | No | No |
| Staff and their permissions | Yes | Own | Own | Own | No |
| Domains and DNS | Yes | Own | Own | Own | No |
| Suspend a domain | Yes | Own | Own | No | No |
| Mailboxes, aliases, lists, forwarding | Yes | Own | Own | Own | No |
| Automatic reply of a mailbox | Yes | Own | Own | Own | Own |
| Filters, app passwords, two-step sign-in of a mailbox | Only remove app passwords and two-step sign-in | The same, own | The same, own | The same, own | Own |
| Bring old mail | Yes | Own | Own | Own | No |
| Stop all imports | Yes | No | No | No | No |
| Make plans | Yes | No | No | No | No |
| Set selling prices | Yes | Own | Own | No | No |
| Order subscriptions | Yes | Own | Own | Only if it buys from the platform | No |
| Enter payments and credit limits of wallets | Yes | Of its resellers | No | No | No |
| Invoices | Yes | Own, reads | Only if it buys from the platform | Only if it buys from the platform | No |
| Refunds, credit notes, tax settings | Yes | No | No | No | No |
| Brand | All | Own | Own | No | No |
| Find an email, sign-ins | One address at a time | One address at a time, own | One address at a time, own | All of the company | No |
| Usage history of customers | Yes | Own | Own | No; it sees its present use | No |
| Cases of abuse | Yes | Own | Own | No; it sees that sending is stopped | No |
| Audit log | Yes | Own | Own | Own | No |
| API keys | Yes | Yes | Yes | If the plan includes it | No |
| Mail servers, moves, mail queue, alarms, backups | Yes | No | No | No | No |

Three more kinds of people:

- **Support agent** of the platform: reads one customer for an hour after giving a reason, sees mail servers and alarms, changes nothing.
- **Staff of a reseller:** reads customers, domains and mailboxes. An administrator can add single permissions, such as managing mailboxes or orders.
- **Staff of a customer:** sees only the dashboard and support, until an administrator adds permissions for mailboxes, billing or the mail log.
- Details: [07 Authorization](docs/07-authorization.md#permissions).

## Portals

- Three portals: admin, reseller and customer. In each a person sees only the entries that they may use.
- Light and dark look, chosen by the device. For computers and phones.
- Search with Ctrl K or ⌘ K for resellers, customers, domains, mailboxes and pages, as far as the person may see them.
- A dashboard with figures, charts, the newest entries and what needs attention. It leads new resellers and customers through the first steps.
- A bell on every page with what needs attention, each entry with a link to where it is solved.
- On phones a bar at the bottom with the four most important pages and the menu.
- Usable with the keyboard and with screen readers. Every page is tested against WCAG 2.2 AA.
- Mailboxes can be ticked in the list, also over several searches, and changed together.
- Owners of mailboxes have pages of their own, without an account in the portal: choose a password, replace a forgotten one, set a private address for that.
- **If another portal sells,** nothing about orders, prices and payments is left in the three portals. Customers see their plan and how much of it is used, resellers what is left of their total, and a button leads to where the plan is bought. Old bills can still be read.
- Version, copyright and developer at the foot of each page, and a page with all licences. The admin portal also has "What is new".
- Details: [14 Portals](docs/14-portals.md).

## Sign-in and security

- Accounts are made by invitation only. An invitation works for 3 days and can be sent again or cancelled.
- Passwords have 12 to 128 characters; ones that are easy to guess are refused. Only a hash is stored.
- Forgotten password by email. The link works once, for 30 minutes.
- Two-step sign-in with an app, and 10 recovery codes. It is required for platform administrators, support agents, master resellers and staff with extra permissions; for others it is a choice, unless their company asks for it.
- A company can require two-step sign-in from all its people in the portal, from a day at most 30 days ahead. Whoever has none gets an email seven days and one day before.
- A company can limit the portal and its API keys to certain networks. Nobody can shut themselves out with that, and whoever is above the company can always help.
- Inviting people, changing roles, permissions, passwords of mailboxes and rules for signing in needs the own password again, and a code with two-step sign-in. It counts for ten minutes.
- The same holds for whoever changes where mail goes: members, lists, forwarding, unknown names, hand-overs and addresses that become free. Somebody at an open portal cannot lead mail to a mailbox of his own. API keys go on as before.
- The last sign-in of each person is shown.
- After 5 wrong passwords or codes, waiting times grow. Nobody is locked out for good.
- Each person sees their open sessions and last sign-ins, and can end one session or all. A session ends after 90 days at the latest, or after 30 days without use.
- A new sign-in address counts only after the link sent to it was used, within 24 hours. The old address is told.
- An email when somebody signs in to your account from a country that is new for it, at most one a day. A company can switch this off.
- Administrators can block a user, end their sessions and reset a lost second factor.
- **Sign-in rules** are one page in the portal of a company or reseller, and a tab for whoever is above it. The start page of a company shows mailboxes that wait for two-step sign-in.
- Audit log: who changed what, when and from which address. It is kept for 3 years.
- Customers are separated twice: in the program and again in the database.
- Details: [06 Authentication](docs/06-authentication.md), [11 Security](docs/11-security-assessment.md).

## Resellers and customers

- Up to four levels: platform, master reseller, reseller, customer. A customer can also be directly under the platform.
- Create, edit, suspend, restore and close resellers and customers. Closing deletes no mail and can be undone.
- Reasons to suspend a customer: unpaid, abuse or other. Unpaid and other: nobody can sign in or send, and new mail is still stored. Abuse: new mail is refused too.
- If a reseller is suspended, the mail of its customers keeps working.
- What somebody above has suspended, nobody below can lift.
- Give a customer to another reseller with users, domains, mail and history. The former reseller loses access at once.
- Erase the personal data of a closed customer. Invoices stay, because tax law asks for them. A copy of the records can be made before with a command on the server.
- A support contact with email, phone, help page and opening hours. Each level shows it to those it sells to.
- **Support access:** a support agent opens one customer with a reason of at least 10 characters, for an hour at most and only to look. At most 20 a day for each agent. The customer and its reseller see the visit and the reason in their audit log.
- **If another portal sells:** a reseller gets a total of mailboxes and storage and divides it among its customers as shares, a master also among its resellers. Nobody can give away more than there is, and less than is in use is refused with the numbers.
- A customer who moves takes its share along, if the new reseller has room for it.
- Details: [07 Status of a tenant](docs/07-authorization.md#status-of-a-tenant), [Erasing a customer](docs/07-authorization.md#erasing-a-customer), [Moving a customer](docs/07-authorization.md#moving-a-customer), [Support access](docs/07-authorization.md#support-access).

## Domains and DNS

- Add a domain and prove with a DNS record that it is yours. Without the proof within 30 days, the entry goes.
- The portal shows the records to publish: MX, SPF, two DKIM keys and DMARC. Two public DNS services are asked, and the portal says what is missing or wrong.
- Four optional records with which mail programs find the servers by themselves.
- "Check now", and regular checks by the platform: often at first, daily once all is right.
- Publish all records at Cloudflare in one step, with a preview. The customer's token is used for this once and never stored.
- Mailboxes of a domain can send once SPF and DKIM were right for the first time. Later faults in DNS stop nobody.
- Until the MX record leads here, mail from other customers of the platform still goes to the old provider.
- `postmaster@` and `abuse@` are made by the platform for each domain that has a mailbox. The customer can change where they lead.
- Permanent server names, if the platform has a zone for them: a domain can go to another mail server without new DNS records at the customer.
- Suspend, restore and delete a domain. It can be deleted only when it has no mailboxes and forwarding addresses.
- Without a subscription a customer can prepare up to 10 domains.
- Details: [09 Provisioning](docs/09-provisioning-workflow.md).

## Mailboxes, aliases and forwarding

- Create, change, suspend, restore and delete mailboxes. Size: 10 MB to 1 TB, at most what the plan allows. If another portal sells, the whole company can have a limit for all mailboxes together as well.
- Create up to 200 mailboxes at once from a CSV file. Missing passwords are made and shown once.
- Suspend, restore, delete, or change the size and the allowed programs of up to 100 mailboxes at once, with a result for each. New passwords and deleting for good stay one by one.
- Give a mailbox another address in its domain, up to 3 times in 30 days. Mail, password and folders stay, and the old address goes on as an alias. For shared mailboxes too.
- Give the address of a deleted mailbox to somebody else without waiting 30 days: a new mailbox, an alias, a list or a forwarding address. It is usually free after 15 to 30 minutes, also when a mailbox is destroyed at once, so that nobody gets mail that was already on its way to the person before. The deleted mailbox can still be restored, with another address if needed.
- If an address is taken, the answer says who has it: a person, an alias, a shared mailbox, a list, a forwarding address, or a deleted mailbox that can give it away.
- **Somebody leaves:** close the mailbox and give its address and aliases to a new shared mailbox for up to 20 colleagues, in one step. If wanted with a copy of the old mail, in a folder with the name of the person, without junk and trash. That needs a reason, which stays in the audit log. It can be taken back: the person gets the address again, or another one if somebody new has it by now, and the colleagues keep their mailbox under another one. The person is told at the private address, if there is one. An automatic reply ends.
- A deleted mailbox can be restored for 30 days. "Delete for good" does not wait. Only a person deletes a mailbox, never an unpaid bill.
- Invite the owner of a mailbox to choose the password, by an email to another address or with a link to pass on. The email names the company and who invites. The link works once, for 3 days. Nobody else knows the password then. Also as a column in the CSV file.
- See who has not chosen a password yet, send the invitation again, or cancel it.
- Remove the private address that an owner set for a forgotten password, or switch this help off for the whole company.
- A new password from an administrator, or by an invitation, also removes that address, so that a person who has left does not come back with a code. The administrator can keep it for the same person.
- Set a new password. This also ends all app passwords. If somebody outside the company does it, the company's administrators get an email.
- See and remove the app passwords of a mailbox, and remove its two-step sign-in after a lost phone.
- **Phones with ActiveSync,** if the operator offers it: a switch for the company and one for each mailbox. See the phones of a mailbox and remove one.
- **Two-step sign-in for all mailboxes of a company:** each owner has 3 to 30 days to set it up and gets reminders 7, 3 and 1 day before the end; the administrators get a summary. After that the password alone opens nothing until it is set up. Mail still arrives, and app passwords from before go on working. Nobody is locked who was not reminded a day before, and whoever comes later or was suspended gets the days again, once. A single mailbox can be exempt. When the company stops asking, everything opens again.
- **Only from certain networks:** up to 20 networks from which the mailboxes of a company can be opened, also with app passwords. A single mailbox can be exempt.
- See, filter and export who has two-step sign-in, who has not, who waits and who is exempt; remind up to 100 owners at once; give an owner a link to set it up again after a lost phone.
- Set an automatic reply for a mailbox, with a first and a last day if wanted. The owner sees it in the webmail and can turn it off. Filters of the owner that have to rest for it come back at its end. If a reseller or the platform sets it, the customer gets an email.
- A list of the mailboxes with an automatic reply, also as a CSV file. The list of all mailboxes says who is away, and until when.
- Allow or forbid for each mailbox: IMAP, POP3, filters from mail programs, and sending. POP3 is off at first.
- Before a mailbox is full, its owner gets an email at 80% and at 95%, with advice on how to make room; for a shared mailbox its members. The company's administrators get one email a day about full mailboxes.
- Up to 100 aliases for each mailbox, as many as the plan allows. An alias that is taken away can go to somebody else at once; an old address of the mailbox after 15 to 30 minutes. One with which somebody signs in to a portal cannot be taken away.
- Forwarding addresses without a mailbox, to 1 to 5 addresses here or elsewhere. The plan says how many for each domain.
- The settings for mail programs are shown for each mailbox.
- A daily comparison with the mail server. A mailbox that is missing there is reported and never replaced by an empty one.
- Details: [09 Mailboxes](docs/09-provisioning-workflow.md#mailboxes-phase-5), [Access](docs/09-provisioning-workflow.md#access), [Forwarding](docs/08-stalwart-integration.md#forwarding).

## Mail rules of a company

- **Footer** under mail to people outside, if wanted also inside the company. Once, in text and HTML. Not under signed or encrypted mail.
- **Blocked and allowed senders:** addresses or whole domains, up to 500 of each. Blocked mail is refused, and its sender is told.
- **Kinds of attachments** that nobody gets or sends, by the ending of the name. A list is suggested. Nobody looks into ZIP files or into emails that are attached to emails.
- **False names:** up to 20 names, such as that of the managing director. If a stranger uses one, the webmail shows a red notice, or the email goes to junk. Other mail programs do not show the notice.
- **Spam filter** gentle, normal or strict.
- **Only inside the company:** a mailbox that gets mail only from colleagues and writes only to them.
- **Copies for a supervisor,** up to three, of incoming or outgoing mail or both. Only an administrator of the company can set this, with the own password, and only after saying that the staff were told. The owner always gets an email and sees it on "Security of my mailbox".
- Every rule works for mail programs, the webmail and phones, and reaches the mail servers within seconds. Resellers and the platform see the rules and can switch them off, but not change them.
- "Find an email" says if a rule refused an email.
- Details: [08 Rules of a company](docs/08-stalwart-integration.md#rules-of-a-company), [09 Mail rules](docs/09-provisioning-workflow.md#mail-rules-of-a-company).

## Lists and shared mailboxes

**Lists:** one address, and every member gets the mail.

- Up to 500 mailboxes of the domain as members, or everybody in it, and up to 5 addresses elsewhere.
- A choice that only people of the company may write to it. On at first for lists with everybody.
- 30 messages an hour for each list. It counts as a forwarding address of the plan.

**Shared mailboxes:** one mailbox that several people open with their own sign-in.

- Up to 20 people of the domain. All of them can read, answer and delete.
- They can write with the shared address, unless that is switched off.
- Each plan includes some, 5 unless chosen otherwise. Each further one counts as a mailbox.
- Details: [08 Shared mailboxes and lists](docs/08-stalwart-integration.md#shared-mailboxes-and-lists), [09 Shared mailboxes](docs/09-provisioning-workflow.md#shared-mailboxes).

## Second domains and mail to unknown names

- A second domain with the same addresses as the main one, for example `.in` beside `.com`. New addresses are made in the main domain only.
- It needs its own proof and DNS records, and counts as a domain of the plan.
- Mail to names that nobody has can go to one mailbox of the domain. This is off at first; such mail is then refused.
- Details: [09 Second domains](docs/09-provisioning-workflow.md#second-domains), [Mail to unknown names](docs/09-provisioning-workflow.md#mail-to-unknown-names).

## Mail rules of a company

- One page for everybody's mail, in webmail, on phones and in mail programs: a footer, refused kinds of attachments, a warning about strangers who use the name of somebody in the company, and how strict the spam filter is.
- Blocked and allowed senders, 500 of each, single ones or a whole domain.
- For a single mailbox: only mail inside the company, and copies to up to three colleagues. The owner is always told who gets copies and sees it at any time.
- Only the company itself sets its rules. Whoever is above it can read them and switch a part off, and the company then gets an email.
- Details: [14 Mail rules](docs/14-portals.md#mail-rules).

## Bringing old mail along

- Prepared for Google Workspace and Gmail, Microsoft 365, Zoho, GoDaddy, Titan, Hostinger, Rediffmail, Yahoo, iCloud, Yandex, Fastmail, AOL, Mail.com, GMX and web hosting with cPanel.
- Any other provider with IMAP or POP3. With POP3 only the inbox comes along.
- Up to 200 mailboxes at once, also from a CSV file, and 500 in one import.
- Folders, times, and what was read or unread stay. Junk and trash come only if chosen.
- Nothing is changed or deleted at the old provider.
- Mail of the last 7 days waits until the MX record leads here. "Bring everything now" does not wait.
- After the switch it looks for late mail for 14 more days, then it ends.
- It goes on after every interruption. Folders and messages that could not come are named. Messages above 75 MB do not come.
- It pauses when the new mailbox is 90% full.
- Old passwords are encrypted, never shown again, and deleted at the end of the import, after 60 days at the latest.
- If a reseller or the platform starts an import, the customer's administrators get an email.
- Contacts and calendars do not come along.
- Details: [09 Old mail from another provider](docs/09-provisioning-workflow.md#old-mail-from-another-provider), [14 Bring old mail](docs/14-portals.md#bring-old-mail).

## Webmail and mail programs

- Webmail (Bulwark 1.25.1, unchanged) at one address for the customers of all mail servers, and at an address of its own for each brand.
- Owners set there: automatic replies, filters and forwarding.
- **Security of my mailbox,** a page under the brand, without an account in the portal, linked in the webmail, also under its sign-in: two-step sign-in with an app and 10 recovery codes, app passwords for phones and mail programs, a new password. Every change is told in the mailbox and at the private address. A stolen password alone, or a stolen app password, sets up nothing there while the company asks for two-step sign-in. Strangers who guess passwords do not shut the owner out.
- **Calendar and contacts** in other programs and on phones, by CalDAV and CardDAV. The programs find them with the address and password alone. An administrator can switch it off for a mailbox.
- **iPhone:** a QR code that sets up mail, calendar and contacts. It works for 10 minutes and has no password in it. The iPhone calls the profile "Not Signed".
- **ActiveSync** for mail, calendar and contacts on phones, if the operator, the company and the mailbox allow it. Also with two-step sign-in: the owner makes an app password for each phone on "Security of my mailbox". Making folders and switching on the automatic reply do not work from the phone. The owner sees the phones and can remove one.
- Replace a forgotten password without an administrator, with a code to a confirmed private address. The link is on the sign-in page of the webmail. The administrators get one email a day about it. Not for mailboxes that also open a portal.
- Set or change that address with a link that is sent into the mailbox. A changed one works after 7 days, and until then the old one can take the change back.
- Nobody sees when somebody else is busy, not even colleagues, unless that person shares the calendar.
- The webmail also gives access to contacts, calendars and files of the mailbox. Our tests cover mail, automatic replies and sign-in, not these three.
- An attachment of 20 MB is tested.
- Mail programs: IMAP on port 993, POP3 on 995, sending on 465 and 587, filters on 4190. All encrypted.
- Mail from outside goes through the spam filter of the mail server.
- Details: [08 Webmail](docs/08-stalwart-integration.md#webmail), [10 Webmail](docs/10-docker-deployment.md#webmail).

## Plans, prices and subscriptions

- A plan includes: number of mailboxes, size of each, domains, forwarding addresses for each domain, aliases for each mailbox, shared mailboxes, and access for programs (API).
- What a plan includes never changes. For another offer, make a new plan and retire the old one.
- Every seller sets its own prices for all buyers or for a single one, by month or year, without GST, with an own name for the plan.
- The price covers the included mailboxes, and there is a price for each further one.
- The exact amount with tax is shown before the order.
- More takes effect at once and is charged by day. Less takes effect at the next renewal.
- One order charges every level above the customer, each at its own price. If one wallet is too low, nobody is charged.
- Unpaid: everything works for 7 days, then sign-in and sending stop. Mail is still stored. Payment opens everything again.
- Emails 7 days and 1 day before the end, on the last day, and at the block.
- Cancelling ends the subscription with the paid period, without a refund.
- Details: [13 Plans and prices](docs/13-billing.md#plans-and-prices), [Subscriptions](docs/13-billing.md#subscriptions).

### Another portal that sells

- The platform can leave selling to another portal (`BILLING_ELSEWHERE=on`). Then it takes no orders, sets no prices, warns and blocks nobody, and customers see where to buy instead.
- With one API key that portal creates customers and resellers under its own numbers, gives, changes and ends their plans, says who has not paid, invites the first administrator, and closes who leaves. Every call can be repeated if an answer gets lost.
- A plan can limit the storage of the whole company. It never becomes smaller than what is in use, and ending it deletes no mail.
- The key works only from the servers that were named for it.
- Details: [13 When another portal sells](docs/13-billing.md#when-another-portal-sells), [05 Plans from another portal](docs/05-api-specification.md#plans-from-another-portal).

## Wallets, payments and GST invoices

- Each reseller has a prepaid wallet with a statement and, if wanted, a credit limit. Whoever is right above it keeps the wallet.
- Resellers directly under the platform can top up online. Bank transfers are entered by hand, and can be taken back.
- Customers directly under the platform pay each period through a payment link.
- Customers of a reseller pay the reseller outside of the platform.
- A payment counts only after Razorpay has confirmed it to the platform. One that comes twice or too late is refunded.
- The platform can pay back the unused part of a top-up.
- Tax documents of the platform: invoices, credit notes, receipt vouchers and refund vouchers, as PDF files.
- CGST and SGST, or IGST, by the states of seller and buyer. A GSTIN is checked for form and state.
- Document numbers start again on 1 April. After a restore of the platform from a backup, some numbers are left out on purpose.
- The books of all wallets are compared regularly. A difference raises an urgent alarm.
- Details: [13 Wallet](docs/13-billing.md#wallet), [Online payment](docs/13-billing.md#online-payment-razorpay), [Tax documents](docs/13-billing.md#tax-documents).

## Brands

- Each reseller chooses name, logo, colour and an address below the domain of the platform for its customers' portal and webmail.
- Logo: PNG, JPEG or WebP, at most 200 KB and 1024 pixels on a side.
- The colour is made lighter or darker where needed, so that it can always be seen.
- Emails to customers have the name of the brand. The address of the sender stays that of the platform.
- Earlier addresses go on working. At most 5 for each reseller, and no address is ever given to anybody else.
- Without an own brand, customers see that of the master reseller, otherwise that of the platform.
- The platform can switch a brand off. Names that imitate the platform or another brand are refused.
- Details: [07 Brands](docs/07-authorization.md#brands), [10 Addresses of the portals](docs/10-docker-deployment.md#addresses-of-the-portals).

## Reports, mail search and files

| Report | What it shows | Limits |
|---|---|---|
| Find an email | What became of each message: arrived, delayed, refused | Kept for 30 days; 7 to 180 can be set. Never subject or content. Without an address, 7 days at a time |
| Sign-ins | Last sign-in of a mailbox, and sign-ins by day, way, address and country; also those refused because of the network. From which countries within a year | As long as the mail log. The country is a guess of DB-IP |
| Nearly full | Mailboxes that are 80% full or more | |
| Unused mailboxes | Mailboxes that nobody has opened since a chosen day | Only as far back as sign-ins are known |
| Unknown addresses | Mail that was refused because nobody has the address | 200 addresses |
| Usage | Domains, mailboxes and storage by day or month | For resellers and the platform. At most 400 days at a time |

- Warnings by email: a mailbox is opened from a country that is new for it, or a program keeps trying from a network that the company does not allow. To the owner, also at the private address, and to the administrators; at most one a day. Not in the first 14 days of a mailbox. A company can switch those about countries off. Nothing is blocked.
- Before a company limits the networks of its mailboxes, a preview says who would be kept out, or is already. Administrators who would shut out themselves have to confirm it.
- Too many refused sign-ins from one address make the mail server block it for an hour, with everybody there. Administrators get an email at half of that, which names the mailboxes and what to do.
- Every search for emails and sign-ins is noted in the customer's audit log.
- Where the mail log has a gap, the report says so.
- As CSV files: mailboxes, customers, audit log and usage, at most 100,000 lines each. There is no file of the mail log.
- Details: [07 Mail log](docs/07-authorization.md#mail-log), [08 Mail log](docs/08-stalwart-integration.md#mail-log), [14 Reports](docs/14-portals.md#reports).

## Protection against abuse

- A mailbox can write to 100 recipients an hour and 500 a day. All mailboxes of a domain together: 1,000 an hour. These limits are the same in every plan.
- People can write only with addresses that belong to their mailbox.
- A mailbox that looks stolen is stopped from sending by itself. Signs: the hourly limit reached in 2 hours of a day, many refused recipients, or many sign-ins from different networks. Its owner can still read mail.
- It can send again after a new password and a decision by the reseller. For the third block in 30 days the platform decides.
- A whole customer is stopped if several of its mailboxes are blocked within 24 hours: 10%, but at least 3 and at most 20.
- Cases with history and notes for the platform and resellers. The customer's administrators get an email.
- Spam complaints and DMARC reports of other providers are read and shown.
- The addresses of the mail servers are looked up on three blocklists every hour.
- 100 wrong passwords in an hour ban an address for an hour. So do 100 tries at addresses that do not exist.
- Details: [08 Sending limits](docs/08-stalwart-integration.md#sending-limits), [Abuse](docs/08-stalwart-integration.md#abuse), [Bans](docs/08-stalwart-integration.md#addresses-of-clients-and-bans).

## Mail servers and moves

- One mail server or several, each with its own database. A new domain goes to one that has room, or to one that the administrator chose.
- For each server: health, load, limits, and states for new, in use, maintenance and being emptied.
- Move a domain with all mailboxes, mail, filters, contacts, calendars and passwords to another server.
- A date is set at least 24 hours before, unless the customer agrees to less. The customer gets emails.
- While the domain is switched over, its people cannot sign in. Mail that arrives is kept. If this takes more than 60 minutes and mail has not been redirected yet, the move cancels itself.
- Everything is compared before the new server opens. The old copy stays for 7 days.
- Empty a whole server: plans the moves of its domains, some each day.
- Mail queue: see waiting messages without subject and content, try again now, or remove one.
- Entries in the platform's own DNS zone for the permanent names, written at Cloudflare or by hand.
- The process that moves mail is normally off, because it can open every mailbox. A person starts it for a move with a command.
- Details: [09 Moving a domain](docs/09-provisioning-workflow.md#moving-a-domain-to-another-server), [08 Several mail servers](docs/08-stalwart-integration.md#several-mail-servers).

## Monitoring and alarms

- Alarms for mail servers, databases, programs, disk, certificates, backups, payments, moves, imports and abuse. Each says what to do first.
- Urgent ones go to email and Telegram, important ones to email. A second message says when it is over.
- An outside service can be called every minute, so that somebody notices if the whole machine is gone.
- Charts in the admin portal for 24 hours, 7 or 30 days, and more in Grafana on the server.
- A status page, and the history of alarms for a year.
- Details: [15 Alarms](docs/15-monitoring-and-recovery.md#alarms).

## Backups and recovery

- Encrypted backups to a storage elsewhere. Changes every day, and the log of the databases every minute.
- Kept: platform 35 days, mail 14 days, settings 16 days.
- A database can go back to any moment within that time. This takes a command on the server; the portal shows only the state of the backups.
- Every week each backup is restored as a test. A failure raises an urgent alarm.
- After a restore everything waits until platform and mail servers have been compared. Customers who were erased are erased again.
- Lost mail of a single mailbox can be brought back into a folder "Restored", without touching anything else. This is a command too. It does not bring back contacts, calendars and files.
- Details: [15 Backup](docs/15-monitoring-and-recovery.md#backup), [Recovery](docs/15-monitoring-and-recovery.md#recovery), [One mailbox](docs/15-monitoring-and-recovery.md#one-mailbox).

## Installation and operation

- `scripts/deploy.sh` installs the whole system on one server, and asks for what it needs.
- It also upgrades, with a backup before, and goes back by itself if the new version does not work. `rollback` goes one version back.
- Certificates are ordered and renewed by themselves.
- `scripts/deploy.sh status` says what does not work. `scripts/doctor.sh` checks whether a server is ready, also from outside.
- `scripts/firewall.sh` lets in only web, mail and SSH.
- `scripts/add-node.sh` sets up a further mail server.
- Secrets are files, and each program gets only its own. There are instructions for replacing each of them.
- Server: at least 4 cores, 16 GB of memory and 100 GB of disk, plus all mailboxes twice.
- Old records are deleted by themselves after fixed times.
- Details: [10 Production](docs/10-docker-deployment.md#production), [16 Runbook](docs/16-production-runbook.md), [18 Load](docs/18-load.md), [11 How long records are kept](docs/11-security-assessment.md#how-long-records-are-kept).

## API for programs

- With an API key, programs can create and change resellers, customers, domains and mailboxes, and read subscriptions, wallets, invoices and imports.
- A key has chosen permissions and never more than its owner. It ends after a year at most and can be limited to networks. At most 20 for each person. Its owner gets an email 30 and 7 days before it ends, and sees before a change of the password how many keys end with it.
- **Another portal that sells is told what happens here:** customers blocked or closed, domains proven, mailboxes created or deleted, what resellers give away. Signed messages by HTTPS with IDs only. They are repeated for three days, and can be sent again by hand.
- [19 Connecting a portal that sells](docs/19-selling-portal.md) describes every step, with an example program.
- Keys can never manage users, move or close customers and resellers, move money, search the mail log or see the mail queue.
- Details: [06 API keys](docs/06-authentication.md#api-keys), all routes in [API.md](API.md).

## Not included yet

**Works only after the operator has entered an account**

| Account | Without it |
|---|---|
| App at Microsoft | No import from Microsoft 365 ([setup](docs/10-docker-deployment.md#the-app-at-microsoft)) |
| Razorpay | No online payment; bank transfers can be entered ([setup](docs/13-billing.md#setting-it-up)) |
| Cloudflare | No certificates for portals and mail servers, so the installation asks for it. The permanent names can also be entered by hand |
| Telegram | Urgent alarms come by email only |

**Built, but not yet proven with the real service**

- Importing old mail has never been tried with a real provider. The tests use mail servers of our own, and a simulation of Microsoft 365.
- Mail from and to the internet, a real domain with real DNS, and real Let's Encrypt certificates.
- Razorpay, Cloudflare, Telegram and the backup storage were only simulated.
- Restores and moves with large mailboxes, real phones, and browsers other than Chromium.

An accountant has to confirm the tax documents, and a lawyer the licences and how long the mail log is kept. The whole list: [launch checklist](docs/16-production-runbook.md#launch-checklist).

**Missing**

- **Everyday work:** administrators cannot set forwarding inside a mailbox.
- **Sign-in:** no sign-in with a company account (SAML, Active Directory).
- **Phones:** no app of our own. Nobody can erase a phone from here.
- **Rules for a whole company:** no copies of all its mail in one place, and no virus scanner.
- **Address book:** no list of all colleagues.
- **Keeping mail:** no archive with a fixed period, no search through all mail of a company, no export of a mailbox and no recovery of deleted mail in the portal.
- **Selling:** no trials, coupons, extra storage, bills from a reseller to its customers, automatic debit, currencies other than the rupee, or e-invoices. No sending limits by plan. The portal of a reseller cannot have a domain of the reseller's own.
- **Reports:** DMARC reports hardly arrive, because the proposed DNS record names no address for them.
- **Mail server on a machine of its own:** `deploy.sh` puts everything on one server. A further mail server is set up by hand.
- **Forwarding addresses** do not rewrite the sender, so strict providers may refuse forwarded mail.

Plans and the full comparison: [12 Development plan](docs/12-development-plan.md), [17 Gap audit](docs/17-gap-audit-zoho-mail.md).
