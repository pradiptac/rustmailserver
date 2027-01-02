# 12. Development plan

| Phase | Content | Acceptance |
|---|---|---|
| 0 | Foundation, plus the provisioning proof from Phase 3 | Services healthy; live test passes |
| 1 | Authentication, RBAC, audit, account emails, sign-in screens | Route matrix: no cross-tenant access |
| 2 | Resellers, customers, moving customers, staff permissions, cancelling invitations. API only | Same matrix over the hierarchy |
| 3 | Rest of the mail engine: queue and node health, forwarding decision | Live tests |
| 4 | Domains, DNS, Cloudflare | A real domain verified |
| 5 | Mailboxes, aliases, forwarding addresses, CSV import, comparison with the mail server, sending limits. API only | Lifecycle through the API; worker killed mid-job |
| 6 | Billing, wallet, Razorpay, limits by plan, API keys | Concurrency and repeated webhooks |
| 7 | Portals, screens for all phases so far; autoresponder, filters and protocols of a mailbox | Every screen uses a real endpoint |
| 8 | Several nodes, migration | Domains on different nodes; migration without loss |
| 9 | Monitoring, backup, abuse | Documented recovery test |
| 10 | Hardening | No open critical issue |
| 11 | The new look of the portals | Every page has it, nothing that worked is lost |
| 12 | Moving in: packages 1, 2, 3 and 5 of the [gap audit](17-gap-audit-zoho-mail.md) | Old mail arrives without loss or duplicates; people find out what happened to a message |
| 13 | Everyday work with users: package 4. Invitations, forgotten passwords, many mailboxes at once, automatic replies by administrators, new names, hand-over | Nobody ever gets the mail of somebody else by it, also not after a restore |
| 14 | New look, stricter sign-in, phones: packages 6 and 7 | A company can ask for two-step sign-in and limit networks without locking itself out; phones get mail, calendar and contacts; ActiveSync opens nothing else |

Each phase starts with a plan and ends with a report of changes, test results and open issues.

**Status:** Phases 0 to 13 are approved. Phase 14 is built and waits for acceptance.

**The acceptance test of Phase 4 is still open:** no real domain has been verified yet, because that needs a Cloudflare token. Shown for real so far: lookups at both DNS services, and Cloudflare refusing an invalid token. Everything else at Cloudflare is tested against a simulated server only.

**Phase 5:** `python3 scripts/test-mailboxes.py` runs the lifecycle through the API with real SMTP and IMAP, also while the worker is killed. It writes the proof of ownership and the DNS results to the database, because its domains do not exist. **Still unproven:** delivery from and to the internet, which needs a server with port 25.

**Phase 6:** `python3 scripts/test-billing.py` shows on the running environment that an unpaid customer keeps its mail for 7 days, is then blocked, and after payment finds the mail of the time in between; that a payment lifts no suspension for abuse; and that a killed worker charges once. Money under parallel requests and repeated notifications are covered by the integration tests, with a simulated Razorpay. **Still unproven:** everything against the real Razorpay, which needs test keys.

**Phase 7:** the tests of the portals open every menu entry for every kind of person and walk through the main actions, see [14](14-portals.md). Online payment is shown in the browser with a simulated Razorpay only.

**Phase 8:** `python3 scripts/test-nodes.py` lets domains on two servers write to each other with valid SPF and DKIM. `scripts/test-moves.sh` moves domains between two servers with the real move worker, which it kills at every kind of call, and compares every message afterwards. **Still unproven:** the zone of the permanent names at the real Cloudflare, real certificates and addresses, large mailboxes, and how long a move takes over a real network.

**Phase 9:** `scripts/test-recovery.sh` destroys the databases of a system of its own, brings them back to different moments, and compares mail, money, invoice numbers, suspensions and signing keys. `scripts/test-monitoring.py` breaks the running system and waits for the messages; `scripts/test-abuse.py` lets a mailbox behave like a stolen one. **Still unproven:** real storage, Telegram and email provider; time and size of a restore with real mailboxes; answers of real blocklists; real spam complaints; the thresholds with real customers.

**Phase 10:** `scripts/test-deploy.sh` installs, upgrades and restores a whole production system behind a simulated internet. `scripts/test-delivery.py` meets difficult foreign servers, `scripts/test-load.sh` measures with 100,000 mailboxes ([18](18-load.md)), and `scripts/test-failover.sh` breaks every part while people work ([15](15-monitoring-and-recovery.md#what-users-notice-when-a-single-part-fails)). Three reviewers that built none of it tried to break in, to lose data, and to follow the instructions alone ([11](11-security-assessment.md)). **Still unproven:** everything that needs a real server, a real domain or a real payment, line by line in the [launch checklist](16-production-runbook.md#launch-checklist).

**Phase 11:** `behaviour.mjs` was written against the old portals and passes with the new ones; every page was compared with version 0.10.0. **Still unproven:** real phones and other browsers than Chromium.

**Phase 12:** `scripts/test-imports.sh` brings mail from a second mail server while the import worker is killed at every step, and compares every message. `scripts/test-mail-log.py` follows messages to a foreign server that delays and refuses. **Still unproven:** every real provider, Microsoft 365 above all, which is tested against a simulation only; an import that runs for weeks; mail programs other than those of the tests with shared mailboxes.

**Phase 13:** `python3 scripts/test-users.py` hands mailboxes over on a real mail server while the worker is killed, compares every message, and holds transfers open across the change of an address. `node scripts/portal-tests/users.mjs` walks through all screens. Two reviewers that built none of it looked for ways to somebody else's mailbox or mail; what they found is repaired ([11](11-security-assessment.md)). **Still unproven:** the platform's emails about passwords through a real email provider, and what employment law says about old mail and replies for employees.

**Phase 14:** `python3 scripts/test-sign-in.py` lets the date of a company pass, loses phones and changes networks on a real mail server, while worker and API are killed. `python3 scripts/test-phones.py` speaks CalDAV, CardDAV and ActiveSync like a phone, and tries every key of ours at every interface of Exchange. Three reviewers that built none of it looked for ways in, for ways to be locked out, and at how easy it is to use ([11](11-security-assessment.md)). **Still unproven:** every real phone, so ActiveSync is not finished before somebody has tried an iPhone, a Samsung and an Android phone with the Gmail app; whether ActiveSync needs a licence of Microsoft; and a block of an office by the mail server, which was read in its source and not tried.

## Checks on GitHub

They run only when the owner of the project has confirmed it, because they use minutes that cost money. Nothing starts by itself but for a pull request or a version tag. Whoever changes something runs the checks of `CLAUDE.md` on their own machine. On GitHub:

| Workflow | Runs |
|---|---|
| `ci.yml` | By hand after a confirmation, for pull requests, and before every release |
| `environment.yml` | By hand after a confirmation |

By hand: "Actions", choose the workflow, "Run workflow".

## Notes for later phases

| Phase | Note |
|---|---|
| 4 | **Open**, at the latest with the first real mail server: add a real domain, prove it, publish its records at Cloudflare, and see all of them `verified` |
| 4, 5 | First real mail server: prove that mail from other customers to a suspended domain comes back with 550, and send and receive mail through the published records |
| 5 | **Open:** deleting a mailbox does not cancel mail that waits for it in the queue, see [08](08-stalwart-integration.md#queue) |
| 6 | **Open:** pay, notify and refund for real in Razorpay's test mode. Also unknown until then: a payment on an expired link, and how long repeated requests are recognised |
| 6 | **Open:** an accountant confirms vouchers for wallet money, service code and rounding, before the first real invoice |
| 8 | **Open:** choose the neutral domain for the permanent names before the first customer. It can practically never be changed. Check how many DNS entries the plan at Cloudflare allows: one or two per domain |
| 8 | **Open:** the first real move with a mailbox of several GB: note its time, and look at the junk folder of the new server afterwards |
| 9 | **Open:** measure a restore with 10 GB and more on the real server before promising a time. Our tests had room for less, see [18](18-load.md#how-long-a-mail-server-takes-to-come-back). The weekly test restore writes down how long it took |
| 9 | **Open:** an accountant confirms that numbers of invoices may be left out after a disaster, with a written explanation |
| 10 | **Open:** wildcard certificate, Traefik and the addresses of the brands on a real server |
| 14 | **Open:** a lawyer on the licence for ActiveSync. Until then `ACTIVE_SYNC` stays off |
| 14 | **Open:** real phones: mail, calendar and contacts both ways, the iPhone profile, and a phone removed from the list |

## Differences from the blueprint

| Blueprint | Here | Why |
|---|---|---|
| Stalwart in Phase 3 | Core operations proven in Phase 0 | Approved: riskiest assumption first |
| shadcn/ui with Radix | shadcn/ui and ReUI with Base UI, copied by hand; daisyUI until version 0.10.0 | Product decision |
| One `stalwart_mail` database | One per node | Independent nodes cannot share one |
| `MailEngine::verify_domain` | Crate `dns` | Not a mail-server operation |
| All crates at once | With their phase | No empty crates |
| Prices, credit limits and GST data with resellers | Phase 6 | They need the wallet |
| Official Stalwart image | Own AGPL-only build | Approved |
| A user can hold several roles | One home tenant, one role | One answer to "who owns this user" |
| Notifications in Phase 9 | Account emails in Phase 1 | Invitations and resets need them |
| API keys in Phase 1 | Phase 6 | Nothing to automate before mailboxes |
| Management screens with resellers and customers | Phase 7 | Phase 2 is API only |
| Changing one's email address | Phase 7 (**proposal**) | Accepting the invitation proves the address |
| Abuse limits in Phase 9 | Basic limits in Phase 5 | Protects the IP address before launch |
| Table of provisioning jobs | `revision` and `applied_revision` on each row | Only the latest state counts; nothing can run in the wrong order |

## Differences from the approved plan of Phase 5

| Plan | Here | Why |
|---|---|---|
| Table `mail.mail_aliases` | Aliases are rows in `mail.addresses` | That table has every address already and makes it unique |
| Import of up to 500 rows | 200 | A customer can have at most 200 mailboxes until Phase 6 |
| Comparison finds unknown forwarding addresses | Only unknown mailboxes | `x:MailingList/query` cannot filter by domain |

## Differences from the approved plan of Phase 6

| Plan | Here | Why |
|---|---|---|
| Tables `invoices`, `credit_notes` | One table `documents` | Vouchers, invoices and credit notes have the same content and rules |
| Table `subscription_changes` | Columns `next_*` of the subscription | Only one change can wait |
| | `profile_versions`, `document_advances` | Invoices about earlier months need the earlier address; invoices name the advances they use |
| Changing plans | Only name, description and status | Nobody loses what they paid for |
| One kind of manual entry | `payment` and `correction` | Only money that arrived gets a voucher |
