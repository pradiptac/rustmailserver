# 13. Billing

Plans, prices, subscriptions, wallets, online payment and tax documents (Phase 6). Tables are in [04](04-database-schema.md#billing-phase-6), endpoints in [05](05-api-specification.md#billing).

Money is in whole paise. A day is a day in India. Prices exclude GST.

## Who pays whom

| Buyer | Pays | How | Document of the platform |
|---|---|---|---|
| Master, or reseller directly under the platform | the platform | Wallet, topped up online or entered by the platform after a bank transfer | Invoice each month |
| Reseller under a master | the master | Wallet kept by the master, who enters payments | None. The master is the seller and invoices itself |
| Customer directly under the platform | the platform | Payment link per period | Invoice per payment |
| Customer of a reseller | the reseller | Outside the platform; its price is only shown | None |

One subscription is charged at every level above the customer in one transaction, each at the price of its own seller. If one wallet is too low, nobody is charged. Nobody learns the prices, names or balances of the levels above: the message then is only that the provider cannot deliver at the moment.

The reseller orders for its customers. They cannot do it themselves, because that would spend its wallet.

## Plans and prices

- What a plan includes never changes after creation. Another offer is a new plan; the old one is retired and keeps running for whoever has it.
- A seller sets a price for all its buyers or for a single one, which wins, and may give the plan a name of its own. Without a price at every level, a plan is not for sale.
- A price is never changed, only ended and replaced. A running period keeps the price it was sold at, also for what is added to it.

### What counts

A plan includes a number of shared mailboxes for the whole customer (`shared_mailboxes`, 5 unless chosen otherwise). **Each further one counts as a mailbox.** Lists count as forwarding addresses of their domain.

| Figure | Counts |
|---|---|
| Limit for new mailboxes and imports, and whether another plan fits | People, and shared mailboxes beyond those that the plan in question includes. Deleted ones until they are destroyed |
| `usage.mailboxes` in the summary, usage history and its files | The same (`mail.counted_mailboxes`). `usage.shared_mailboxes` shows all shared ones |
| Storage: used, allotted, booked | Every mailbox, also shared ones; each may be as large as the plan says |
| Mailboxes of a domain, of a reseller or of the platform in the summary | Every mailbox |
| Mailboxes of a mail server | Every account that it has |

Nothing is charged by itself: extra mailboxes are ordered as before. A customer whose plan includes fewer shared ones after a change needs room for the rest among its mailboxes.

## Subscriptions

```mermaid
stateDiagram-v2
  [*] --> pending: ordered, to be paid online
  [*] --> active: ordered, wallet charged
  pending --> active: paid
  active --> active: renewed
  active --> grace: period over, not paid
  grace --> active: paid within 7 days
  grace --> blocked: not paid
  blocked --> active: paid
  active --> ended: cancelled, closed
  grace --> ended: cancelled, closed
  blocked --> ended: cancelled, closed
```

| Situation | Rule |
|---|---|
| More: same interval, no limit falls, nor what the lowest buyer pays or its customer is asked | At once, charged by day until the period ends; online, once paid. A higher level whose price falls pays nothing more; the answer must not reveal that |
| Every other change | At the next renewal, if the use fits by then. Otherwise the old plan is renewed and a message is sent. Online it can only be paid once the old period is over, because paying starts it |
| Change while unpaid | Refused, because a cheaper plan would also make the used days cheaper. Pay first, or cancel and order again |
| Paid within 7 days | The new period follows the old one |
| Paid after the block | The new period starts on the day of payment, and the 7 days are charged too. Paying late never saves money |
| Unpaid, blocked | What exists stays; nothing can be added |
| Cancelled | Ends with the period, without a refund. Used unpaid days stay owed and are charged with the next order |
| Customer moves | The paid period stays valid; the new chain pays the next one and must sell the plan. Old charges stay with the old seller |
| First order that nobody pays | Ends 14 days after its last payment request, once Razorpay has confirmed that the link ended unpaid. Money that comes even later gives nothing and is refunded |
| No subscription | Up to 10 domains can be prepared; no mailboxes or forwarding addresses |
| Customer from before Phase 6 | Keeps the old limits until its first subscription (`billing_exempt`) |

**The billing block is not a suspension.** It has a column of its own on the customer, and the strictest of both decides about the mail. Payment lifts only the billing block, and restoring a customer never lifts it. Mail of a blocked customer keeps arriving and is stored, forwarding addresses keep working, and its users can still sign in to pay. Nothing is ever deleted because of an unpaid bill.

**Messages** go out 7 days and 1 day before the end, after a failed renewal, on the last day before the block, at the block and after a late payment. A direct customer gets each of them at once. **A reseller gets one email per kind and day** with all customers in it. What cannot wait (ends tomorrow, last day, blocked) is only collected for 2 to 10 minutes and can come again on the same day. A warning about something that was paid meanwhile is left out. Notes and emails are written in transactions, so nothing is lost or sent twice when a worker dies. Nobody is blocked without a message on an earlier day, not even if the worker was down for weeks. If a payment link is still open when the block is due, Razorpay is asked first, for one day at most.

**A wrong clock:** for three days after the clock jumped by more than a day, nothing of this happens because of the time. What somebody pays counts at once. See [15](15-monitoring-and-recovery.md#a-wrong-clock).

## When another portal sells

With [`BILLING_ELSEWHERE=on`](10-docker-deployment.md#another-portal-that-sells) this platform asks nobody for money. Another portal says with an API key who has which plan; the calls are in [05](05-api-specification.md#plans-from-another-portal).

| Situation | Rule |
|---|---|
| A plan is given | It counts at once, has no price and no end, and goes before a subscription. An open subscription of ours ends without a block and without owed days |
| First plan of a blocked customer | The block for not paying ends. So does `billing_exempt` |
| Another plan, more or fewer mailboxes | At once, in both directions, but never less than what is in use (`DOES_NOT_FIT`). It does not end a block |
| Not paid | The other portal sets the billing block, and takes it away. It is the same block as above: mail still arrives, nobody can send |
| The plan ends | The customer is blocked as unpaid. Its mail stays |
| The customer is suspended for abuse | It can get a plan, and stays suspended |
| Closed | The plan ends. Restoring does not bring it back |
| Subscriptions from before | Go on without an end until a plan is given. The worker leaves them alone, also those that were unpaid already |
| An order from before is paid late | It is completed, as it was sold. If the customer has a plan by then, its order has ended and the money is paid back |

Refused with `BILLING_ELSEWHERE`: orders and their previews, changes, prices, top-ups, credit limits, and entries in wallets. An entry that brings a balance closer to zero is possible, because a reseller with money in its wallet cannot be closed. Refunds, credit notes, invoices, payments that arrive and the comparison of the books go on. Notes that wait for an email about unpaid customers are thrown away.

Turned off again, given plans stay and nobody can change them; such a customer cannot order here. Subscriptions whose period is over are due at once: who cannot pay is warned first, and blocked from the next day on.

## Totals and shares

Only if another portal sells. It gives a reseller a **total**: a plan, a number of mailboxes and an amount of storage. The reseller divides both among its customers as **shares**, a master also among its resellers as totals of their own.

| Question | Rule |
|---|---|
| What counts as given away | The numbers of all shares and of the totals right below, whether they are used or not |
| What the plan of the total does | It is the plan of every share: largest mailbox, domains, aliases and so on. Its own number of mailboxes does not count |
| Another plan for the total | Goes to every share at once, in the tree of a master also to totals with the same old plan. If one customer does not fit into it, nothing changes, and the answer names it |
| Less for a total or a share | At once, but never less than is given away or in use |
| A total below a master that has one | Counts there, also if the platform gives it. Below a master without a total it counts nowhere |
| Total not paid | Customers go on. No share and no total out of it begins or grows; less is possible |
| First share of a customer | Ends an open subscription without blocking, and lifts a block for not paying. A block that the platform set stays until the platform lifts it |
| Share ended | Nobody can send. Mail arrives and is kept. The total has it back |
| Customer or reseller closed | Share or total ends. Restoring does not bring it back |
| Customer moves | See [07](07-authorization.md#moving-a-customer). Resellers do not move |

**Storage of the whole company** (`billing.company_storage`) is what all mailboxes may have together, by their size and not by what is in them. Deleted ones count until they are destroyed, so they can always come back. Every way to a mailbox checks it while the customer is locked: creating, a file with many, enlarging alone or together, and the shared mailbox of a hand-over. Without a given size a mailbox gets 1 GB, or what is left; in a file, what the others leave is divided. **A restore never refuses mail:** it keeps everything and says who has more than allowed.

## Wallet

- Only the database function `reseller.post_wallet_entry` changes a balance: it locks the wallet, checks the credit limit, writes the ledger and updates the balance. The application has no right to write either table.
- The ledger is append-only. A correction is a new entry, and the same reference is booked once per kind.
- Whoever is right above the reseller keeps its wallet: enters payments, corrections and the credit limit. Nobody changes their own.
- Only a lost dispute, or money that left at Razorpay directly, may push a balance below the credit limit: it is gone, whether we book it or not.
- The billing worker compares every balance with its ledger regularly. A difference makes its readiness check fail and is logged; nothing is corrected automatically.

**Lock order, everywhere:** customer, subscription, resellers from the bottom up, wallets from the bottom up, then payment request, refund or dispute, then the number series.

## Online payment (Razorpay)

```mermaid
sequenceDiagram
  participant B as Buyer
  participant A as API
  participant P as PostgreSQL
  participant W as Billing worker
  participant R as Razorpay
  B->>A: order or top-up (Idempotency-Key)
  A->>P: payment request
  W->>R: create payment link
  W->>P: address of the link
  B->>R: pays on Razorpay's page
  R->>A: notification, signed
  A->>P: stored as received
  W->>R: is that true?
  W->>P: payment, ledger or subscription, document
```

- **A notification is only a hint.** The worker asks Razorpay what happened. So order and repetition do not matter, a leaked webhook secret cannot credit money, and payments whose notification was lost are found as well. The exception are disputes, which Razorpay does not let us ask for in a confirmed way: a forged one could only take money from a wallet or return what a dispute took.
- **One credit per payment.** Reference, amount and currency must match our request; otherwise nothing is credited and the administrators get an email.
- **A payment that comes too late or twice** gives nothing and is refunded in full. Each request belongs to one version of the subscription.
- **Keys:** only the billing worker has the key that can move money. The API has only the webhook secret.
- **Refund of a top-up:** at most what is left of the payment and unused in the wallet. The wallet is debited first; the money returns to it only after Razorpay has certainly refused.
- **Card data** never reaches us; Razorpay hosts the payment page.
- Without keys, everything except online payment works.

### Setting it up

1. In the Razorpay dashboard, create an API key. **In live mode for production:** it refuses test keys (`rzp_test_...`). In test mode for development. Use an account for this platform only, and switch automatic capture of payments on.
2. Put `RAZORPAY_KEY_ID` and `RAZORPAY_KEY_SECRET` into `.env`.
3. Create a webhook in the same mode to `https://<your host>/api/v1/webhooks/razorpay`, in production with the name of the admin portal, for the events `payment_link.paid`, `payment_link.cancelled`, `payment_link.expired`, `payment.captured`, `refund.*` and `payment.dispute.*`. Put its secret into `RAZORPAY_WEBHOOK_SECRET`. When you change it, keep the old one in `RAZORPAY_PREVIOUS_WEBHOOK_SECRET` for a day.
4. `scripts/deploy.sh apply`, in development `scripts/dev-up.sh`. The first payment is described in [16](16-production-runbook.md#3-before-the-first-customer).

## Tax documents

- CGST and SGST if seller and buyer are in the same state, IGST otherwise. The tax is calculated and stored with each charge; an invoice only adds up.
- The state of a buyer is needed before its first payment. A GSTIN is checked for form, check digit and state.
- Company data, rate and service code (`sac`) are settings with a start date. Without a GSTIN of the platform no tax is charged.
- Numbers have no gaps, start again on 1 April, and have at most 16 characters.
- Each document holds seller, buyer and amounts as they were. Nothing changes it afterwards; corrections are credit notes.
- **Advances:** a payment into a wallet gets a receipt voucher, and invoices refer to the vouchers they use up. `receipt_vouchers` in the tax settings switches that off.
- **A bank transfer that is taken back:** enter a correction that is a debit and names the payment in `reverses`, once per payment. A refund voucher is written for the part of the receipt voucher that no invoice has used; what invoices have used needs a credit note. The correction itself needs a balance or a credit limit that covers it. A correction without `reverses` changes no document.
- Money counts whether or not its document can be written. A missing one is written later, within the hour.
- **PDF files:** the billing worker writes one for each document, also for those from before Phase 7, usually within seconds, and stores it for good. If that fails, it tries again after 2 minutes, then each time twice as long, up to a day; nothing else waits. `billing.document_file_work` shows what is open. Names and addresses can be in Latin letters and the nine Indian scripts for which there are fonts; other characters are shown as a box, with a warning in the log.
- One invoice has at most 3,000 items, so that its file needs less than 500 MB of memory; the rest of the month goes on further invoices.
- Files say neither "computer generated" nor "no signature needed": nobody has confirmed that we may.

**An accountant has to confirm** vouchers for wallet money, the code 998315, the rounding, and what the PDF files show (signature, reverse charge) before the first real invoice.

## Known limits

- A wrong Razorpay key shows only in the logs at first; the administrators get an email after 5 days.
- A payment made after its link ended is noticed only through a notification.

## Not included

Payouts, billing of end customers for resellers, automatic debits, coupons, trials, other currencies, e-invoicing, billing data as a file, sending limits by plan.
