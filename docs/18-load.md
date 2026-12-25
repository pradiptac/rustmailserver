# 18. How much one machine carries

Measured with `scripts/test-load.sh` on 25 December 2026, before and after the repairs of phase 10.

## What was measured

A whole platform of its own, with the limits of production for each container, filled with a month of work:

| | |
|---|---:|
| Resellers, customers | 100, 5,000 |
| Domains, mailboxes | 10,000, 100,000 on two mail servers |
| Hours with sent mail, networks of sign-ins | 8.6 million, 2.9 million |
| Days of usage, audit entries | 3 million, 620,000 |
| Entries in wallets, invoices and vouchers | 52,000, 3,800 |
| Size of the platform's database | 4 GB |

- **The machine:** 4 cores, 15 GB of memory, a virtual one. Other systems of the development ran on it and took part of the processors, so each table names the load average. 4 means that all cores had work.
- **The data is made by SQL.** All checks of the ledgers, documents and addresses hold for it. The mailboxes exist on the platform, but not on the mail server. Mail was measured with 200 real mailboxes.
- **Not measured:** 100,000 real mailboxes full of mail on one mail server, search in very large mailboxes, disks that are slower, and the internet between the platform and its users.

## Portals and API

@@API@@

## Regular jobs

Each job by itself, with a month of data and a day of work waiting. The target is 5 seconds for each run.

| Job | Before, s | After, s |
|---|---:|---:|
| Usage of each day, with the messages sent | **stopped at 5.2 to 5.7** | 1.19, with three days to fill in |
| Records of sent mail, longest of 20 runs | 0.31 | 0.11 |
| Search for stolen mailboxes | 0.29 | 0.25 |
| All alarm conditions together | 0.20 | 0.09 |
| Domains without a contact address | 0.21 | 0.28 |
| Invoices of the month, longest of 11 runs | 0.16 | 0.11 |
| Files of invoices, largest with 1,713 lines | not measured | 0.90, 228 MB of memory |
| Erasing a customer with 500 mailboxes, longest step | 0.83 | 0.09 |
| Deleting 200,000 old records | 0.42 | 0.39 |
| Deleting a day of counts and networks, 370,000 rows | 0.66 | 0.65 |
| All others | under 0.05 | under 0.05 |

Load average 6 to 7 before, 5 to 6 after. All jobs but the invoice files need less than 4 MB of memory for themselves. **What failed before:** the messages of a day were never filled in once a month of mail had come together. The new way gives the same numbers, compared for all 135,317 rows of 28 days.

**Suspension while others import:** a customer was blocked 0.8 s after the click (1.3 s before, target 10 s), while 500 mailboxes of another customer were being made. Those took 49 s, about 10 a second, load average 4.

## Mail

One mail server, 200 mailboxes, messages of 20 KB from outside, with all checks on.

| Messages a second | In the inbox, half under | 95 % under | Lost or refused | Processors busy | Load average |
|---:|---:|---:|---:|---:|---:|
| 20 | 0.08 s | 0.12 s | 0 | 41 % | 3.8 |
| 50 | 0.03 s | 0.08 s | 0 | 43 % | 2.5 |
| 100 | 0.03 s | 0.07 s | 0 | 57 % | 3.4 |
| 200 | 0.04 s | 0.12 s | 0 | 82 % | 8.2 |

| Open IMAP connections | 95 % signed in under | Failed | Memory of Stalwart | Load average |
|---:|---:|---:|---:|---:|
| 1,000 | 0.30 s | 0 | 73 MB | 4.8 |
| 2,000 | 0.35 s | 0 | 161 MB | 8.3 |
| 3,000 | 0.29 s | 0 | 202 MB | 9.1 |

- There is no table "before": the first measurement of messages was spoiled by slow DNS of the test machine, and nothing about mail was changed since. The test now answers DNS itself. **On a real server, slow DNS slows down incoming mail in the same way.**
- **Limits lifted for the test only:** messages an hour for each sender address, and 5 connections a second for each address of a server. In production they stop one sender long before the machine is busy.
- The program that sends ran on the same machine and took part of the processors.
- Stalwart allows 16 connections for each mailbox. About 90 people can sign in each second, because checking a password is slow on purpose.

## How long a mail server takes to come back

@@RESTORE@@

## What one machine carries

**With 4 cores and 16 GB:** the platform itself was fast with 5,000 customers and 100,000 mailboxes. That is not a promise for the mail in them:

@@CAPACITY@@

## Settings

- The sizes of memory for 16 and 32 GB are in [10](10-docker-deployment.md#settings-for-the-size-of-the-machine). The machine with 8 cores and 32 GB is calculated, not measured.
- **Connections:** the platform opens 82 at most, and PostgreSQL allows 150. In the test 54 were open and 15 worked at the same time. More would not help: the processors were busy first.
- **Each query is planned for its own values** (`plan_cache_mode`, in `crates/database`). Otherwise PostgreSQL keeps one plan for everybody after five runs, and that one read the usage of all customers to show the usage of one.

## Run it again

```bash
scripts/test-load.sh                 # about 20 minutes, 12 GB of disk
SMALL=1 scripts/test-load.sh         # a fifth of an hour less, small data, only shows that all works
scripts/test-load.sh restore 1500    # a mail server with 1,500 MB of mail goes back
```

It is a system of its own and removes itself. Nothing else should run at the same time. It ends with an error if a target is missed. GitHub runs the small one each week. **Run the large one** after changes to lists, to regular jobs or to PostgreSQL.
