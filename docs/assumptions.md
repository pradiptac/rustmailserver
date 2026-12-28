# Assumptions and open questions

## Confirmed

| Assumption | Result |
|---|---|
| Domains and accounts can be managed through a supported API | Yes, JMAP |
| Quota, aliases, password reset, suspension and usage work in Community | Yes, live test |
| Sending limits per mailbox work in Community | Yes, live test, with `x:MtaInboundThrottle`. It counts recipients, and aliases share the limit of their mailbox |
| The mail server accepts a hashed password | Yes, Argon2id, live test |
| A restricted key is enough | Yes; it cannot create administrators |
| Stored mail survives a suspension | Yes, live test |
| Forwarding works without the `impersonate` permission | Yes for forwarding addresses, live test. Rules inside a mailbox need it; decided: only the owner sets them |
| The queue can be watched, retried and cancelled | Yes, live test. A key that may read entries can also read the messages, so it is separate |
| A single domain can be switched off without losing mail | Yes, on the running server. Mail from other customers of the same server to it still has to be proven on the real one |
| DKIM keys stay valid once published | Yes: the source replaces them only with automatic DNS, which we do not use |
| Depth of the hierarchy | Decided: platform → master → reseller → customer |

## To be verified

| Assumption | How | Phase |
|---|---|---|
| Mail from and to the internet is delivered | First real mail server with port 25 open | before the first external customer |
| Razorpay behaves as documented | Test mode with real test keys | before the first online payment |
| Cloudflare accepts our own entries as documented: 200 changes in one request, comments, a TTL of 60 seconds | A real zone with a real key. So far only against our copy of its interface | before the zone is used |
| PostgreSQL as mail store is fast enough | Load test with realistic mailboxes; compare RocksDB | before 8 |

## Decided

| Question | Answer |
|---|---|
| Cloudflare token of a customer | Used for one request, never stored. Records are replaced only after a preview and consent; earlier values of ours need no consent |
| Deleted mailbox | Kept for 30 days and restorable, then destroyed, so that a mistake can be undone. Only a person's request deletes, never a status |
| Sending limits | In Phase 5: 100 recipients an hour and 500 a day per mailbox, 1,000 an hour per domain, to protect the IP address |
| Customer suspended for billing or by an administrator | No sign-in and no sending; mail is stored, so a late payment costs nobody mail. No second stage that refuses it |
| Suspended for abuse | Incoming mail is refused too, and forwarding addresses are removed until the customer is restored |
| Suspended reseller | Mail of its customers keeps working |
| When may a domain send? | Once SPF and all DKIM keys were right. Later DNS faults do not stop it |
| Who pays whom | Resellers prepay a wallet and collect from their customers themselves; customers directly under the platform pay online |
| Unit of price | A package with included mailboxes, and a price for each further one |
| Unpaid renewal | 7 days in which everything works, then blocked for billing; mail is still stored |
| Mailbox missing on the mail server | Reported, never created anew: an empty one would hide the loss |
| Forgotten password of a mailbox | The owner gets help at a confirmed address outside. On at first, a company can turn it off. Not where the mailbox opens a portal |
| New password from an administrator | The address outside goes, unless the administrator says that the person is the same |
| Somebody leaves | The administrator chooses each time whether colleagues get the old mail too, and says why |
| Address that is given away | Free for others after about 15 minutes. An ordinary alias at once |

## Decisions needed from the business

| Question | Needed by |
|---|---|
| Company name, address and GSTIN; an accountant's word on vouchers for wallet money, code 998315 and rounding | before the first real invoice |
| Domain and hosting provider for the first real mail server, port 25 open | the open tests of Phases 4 and 5 |
| Service that sends the platform's own emails | before the first external user |
| Legal review of AGPL obligations | before launch |
| A lawyer's word on handing over old mail and on replies in the name of employees | before the first customer uses it |
