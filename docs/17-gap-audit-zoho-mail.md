# Gap audit against the Zoho Mail admin console

Read on 25 December 2026: all 93 pages below https://www.zoho.com/mail/help/adminconsole/. Every sub-feature is a line in [17-gap-audit-zoho-mail.csv](17-gap-audit-zoho-mail.csv), with status, evidence in our code, a way to close it, size and importance. **Nothing here is approved.** It is a source for the plans after phase 10. Since then, version 0.12.0 closed packages 1, 2, 3 and 5, version 0.13.0 package 4, and version 0.14.0 packages 6 and 7; the table still shows the state of the day it was made.

| Status | Sub-features |
|---|---|
| We have it | 147 |
| Solved differently | 48 |
| Partly | 233 |
| Missing | 798 |
| Not applicable (Zoho's own products, help) | 48 |

Of the 1,031 gaps (partly or missing), 13 are a must, 175 should be closed, 373 could be, and 470 are not worth it for a reseller to small and medium companies in India. Zoho describes some functions twice; they are then in the table twice.

**How far to trust it:** what we have was checked in the code. What Stalwart could do was read in the pinned source and not tried. Each package starts with a proof on the running server.

## Suggested packages, in order

| Package | Content | Size | Importance |
|---|---|---|---|
| 1. Bring old mail along | IMAP import from any provider: folders, states, no duplicates, repeated after the MX change, progress, failures. Google with app passwords, later Microsoft 365. A worker of its own: the move worker's keys open every mailbox. Internal source addresses are refused | large | must |
| 2. Groups and shared mailboxes | More than 5 members (`MAX_DESTINATIONS`), all users, only the organisation may write; `GroupAccount`, and sending as the group in our sender rule | medium | must for larger lists |
| 3. Delivery search and sign-ins | Own log from `queue.*`, `delivery.*` and `message-ingest.*`; last sign-in, sign-in history, history of a mailbox, lists as CSV | medium | must for the search |
| 4. Everyday work with users | Invitation, forgotten password, new password at next sign-in, several users at once, out-of-office and forwarding by the administrator, warning before a mailbox is full, new name | medium | should |
| 5. Second domains and catch-all | `Domain.aliases`, `Domain.catchAllAddress`, `Domain.allowRelaying` with a relay route | medium | should |
| 6. Stricter sign-in | Two-step sign-in for everybody, `allowedIps`, warning about a new country | medium | should |
| 7. Phones | ActiveSync: in our build, off, never tried | medium | should |
| 8. Rules for mail | Disclaimer, copies, blocked senders and attachments, only inside the company, names of directors: by the scripts of the mail server, not by a receiver behind `x:MtaHook` as proposed here first. The hook passes the message as UTF-8 and damages everything that is not, the sender waits for it, and it sees no Sent folder. That also rules it out for an archive. Virus scanner: open | large | should |
| 9. Selling | Extra storage, trial, automatic debit, bank transfer, mixed plans, the reseller's own domain | medium to large | should |
| 10. Keep and recover | Deleted mail and export of a mailbox in the portal, archive with a period | large | should |

Later or never: SAML and Active Directory, quarantine for administrators, eDiscovery cases, AI, selling domains.

## Limits found in the source of the mail server

- **Never switch on `allowDirectoryQueries`.** The filter by tenant is Enterprise code. Without it every customer could list the names of all others. So there is no company address book this way.
- Enterprise only: undelete, stored delivery traces, a directory per domain (SAML, LDAP), tenants.
- The spam score belongs to a message, not to a recipient.
- Out-of-office, forwarding and export for somebody else need `impersonate`, which [08](08-stalwart-integration.md) refuses. Short-lived keys as for moves are the way to look at.

## Small repairs found on the way

- The webmail accepted passwords of 8 characters. Repaired: `minPasswordLength` is 12.
- Our proposed DMARC record has no `rua`, so hardly any reports arrive.
- The webmail imports PST files, but the limits of `x:Jmap` (`uploadQuota`, `maxUploadCount`) make big ones slow.
- Bulwark can mark mail from outside the organisation (`externalMail.senderLabel`); it is off.
- Senders hear of a delay after 24 hours (`x:MtaDeliverySchedule.notify`).
