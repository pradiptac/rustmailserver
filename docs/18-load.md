# 18. How much one machine carries

Measured with `scripts/test-load.sh` on 25 December 2026, before and after the repairs of phase 10.

## What was measured

A whole platform of its own, with the limits of production for each container, filled with a month of mail and a good half year of usage:

| | |
|---|---:|
| Resellers, customers | 100, 5,000 |
| Domains, mailboxes | 10,000, 100,000 on two mail servers |
| Hours with sent mail, networks of sign-ins | 8.6 million, 2.9 million |
| Days of storage for each mailbox, days of usage for each customer | 3 million, 1 million |
| Entries of sign-ins, audit entries | 540,000, 620,000 |
| Entries in wallets, invoices and vouchers | 52,000, 3,800 |
| Size of the platform's database | 4 GB |

- **The machine:** 4 cores, 15 GB of memory, a virtual one. Other systems of the development ran on it and took part of the processors, so each table names the load average. 4 means that all cores had work.
- **The data is made by SQL.** All checks of the ledgers, documents and addresses hold for it. The mailboxes exist on the platform, but not on the mail server. Mail was measured with 200 real mailboxes.
- **Not measured:** 100,000 real mailboxes full of mail on one mail server, search in very large mailboxes, disks that are slower, and the internet between the platform and its users.

## Portals and API

People of all kinds read lists, further pages and single items: administrators, resellers, and customers with 1 to 500 mailboxes. "95 %" is the time within which 95 of 100 calls had their answer.

| | Target | Before, 95 % | Load average | After, 95 % | Load average |
|---|---:|---:|---:|---:|---:|
| Each of 241 calls alone | 0.2 s | 0.031 s | 4.7 | 0.019 s | 11.9 falling |
| Lists and single items, 50 a second | 0.2 s | 0.022 s | 3.4 | 0.016 s | 5.7 |
| Search, 5 a second | 0.5 s | 0.084 s | 3.0 | 0.086 s | 4.1 |
| First page of the portals, 5 a second | 1 s | 0.121 s | 2.4 | 0.138 s | 4.9 |
| Sign-in, 10 a second | 0.5 s | 0.057 s | 2.6 | 0.072 s | 4.8 |
| Export of the usage of two weeks, 70,000 lines | 5 s | not measured | | 0.46 s | 4.3 |
| Lists and single items, 200 a second | 0.2 s | 0.034 s | 3.0 | 0.044 s, in another run 0.060 s | 3.3, 3.9 |
| 300 a second | 0.2 s | not measured | | 0.047 s, **in another run 0.391 s** | 4.0, 5.8 |
| 400 a second | 0.2 s | **0.876 s** | 5.3 | 0.117 s | 7.1 |

- **The slowest call** is the usage of all resellers by month: 0.45 s, before 0.5 s. All others are below 0.1 s when the machine is not full.
- **What stops it is the processor.** At 400 a second the machine was 90 % busy, PostgreSQL alone used two of four cores. The API used a third of its one core.
- **Differences below 0.05 s mean nothing here.** They come from the other systems on the machine, as the two runs with 200 and 300 show.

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

**Warnings before a mailbox is full** (0.13, on the test database of 100,000 mailboxes without a mail server, on a busy machine with a load average of 32 to 41, so slower than the others):

| | Longest run, s |
|---|---:|
| Nothing due, as nearly always | 0.14 |
| 7,200 due at once: 20 are warned, the rest later | 1.93 |
| 7,200 due whose customers are all closed | 1.03 |
| Email to the administrators of 20 customers | 0.32 |
| Upgrade: noting what is full already (`0050_bulk_and_warnings.sql`) | 2.4, once |

9,068 of them were 75% full or more and are measured each hour. That makes about 3.6 visits a second instead of 1.2. How full a mailbox is was drawn by chance here, so a real platform can differ. What these visits cost a real mail server was not measured.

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

A mail server with real messages of 0.2 MB in 100 mailboxes went back with `scripts/restore.sh` and `scripts/after-restore.sh`. All messages were there again in the mailbox that the test looked into.

| | 595 MB | 1,718 MB |
|---|---:|---:|
| Full backup | 8 s | 18 s, 95 MB a second |
| `restore.sh`: copy | 8 s | 11 s |
| `restore.sh`: repeat the changes since the backup | 9 s | 12 s |
| `restore.sh`: new full backup | 9 s | 18 s |
| `after-restore.sh` | 55 s | 50 s |
| **Together, with stopping and starting** | **82 s** | **93 s** |
| Load average | 3 to 5 | 5 to 9 |

- **Not reached:** the plan asked for 10 to 20 GB, and the test machine had room for 1.7. Measure it [on the real server](16-production-runbook.md) before you promise a time.
- **What grows with the mail** is the copy and the new backup. `after-restore.sh` does not: it compares names of domains and mailboxes, so it grows with their number.
- **The storage was on the same machine.** With a real one the network decides. 100 GB at 100 MB a second take 17 minutes to copy and again 17 for the new backup, which runs before `after-restore.sh`. That is calculated, not measured.
- **Few changes had to be repeated.** After a day with much mail that step takes longer.
- **Disk:** the old data stays until you delete it, so a restore needs as much free space as the database is large, and up to 4.3 GB for the log that it repeats.

## What one machine carries

**With 4 cores and 16 GB:** the platform itself was fast with 5,000 customers and 100,000 mailboxes. That is not a promise for the mail in them:

| What | One machine carries | How we know |
|---|---|---|
| People in the portals | 200 calls a second. A page needs 2 to 5 calls, so 40 to 100 opened pages each second | Measured |
| Incoming mail | 200 small messages a second. With 50 messages a day for each mailbox and a rush hour four times the average, that is about 85,000 mailboxes | Measured, then calculated |
| Mail programs | 3,000 open connections. A person has 2 to 5, so 600 to 1,500 people at the same time. The memory would allow many more | Measured up to there |
| Mail on the disk | **This ends first.** 1 TB, of which half has to stay free for a restore, holds 500 mailboxes of 1 GB, or 5,000 of 100 MB | Calculated |

**What breaks first,** in this order:

1. **The disk,** and with it the time of a restore. Count both before you sell large mailboxes.
2. **The processors,** when much mail comes in while many people use the portals. Both share four cores.
3. Memory only much later: PostgreSQL used 2.8 of its 4 GB, most of it only to keep what it read, and Stalwart 0.2 of 4.

**Buy a second machine** for mail when one of these is true:

- Half of the disk is full of mail.
- A restore of the mail server takes longer than you promised.
- The processors are busier than 70 % in the rush hour, for several days.
- More than 3,000 mail programs are connected at the same time, because nobody has measured more.

New domains then go to the mail server with the least load by themselves, see [10](10-docker-deployment.md#a-further-mail-server). **More cores** for the first machine help when only the portals are slow.

## Settings

- The sizes of memory for 16 and 32 GB are in [10](10-docker-deployment.md#settings-for-the-size-of-the-machine). The machine with 8 cores and 32 GB is calculated, not measured.
- **Connections:** the platform opens 82 at most, and PostgreSQL allows 150. In the test 54 were open and 15 worked at the same time. More would not help: the processors were busy first.
- **The new settings of PostgreSQL alone made the API not measurably faster:** at 200 and 300 calls a second old and new are the same, at 400 it was 0.117 s with the new and 0.374 s with the old ones, one run each. They are there for more data than this test has, and for large imports.
- **One plan for everybody:** after five runs PostgreSQL keeps one plan for a query, whatever the values. For the usage of one customer that plan read the days of all customers, 133 ms instead of 1 ms. This query is now planned anew each time (`plan_cache_mode` in `crates/tenants/src/usage.rs`). For all queries together that was worse: half of the calls took twice as long.

## Mail log

10,000 mailboxes with 45 messages a day, 30 days: 13.5 million rows, 5.7 GB with indexes. One customer has 1,000 of the mailboxes. The database had 2 cores and 2 GB. Measured on 2 January 2027 with version 0.14.0.

| What | Target, s | Longest of 5, s |
|---|---:|---:|
| One mailbox, 30 days | 1 | 0.09 |
| The same, a text that does not occur | 1 | 0.04 |
| 1,000 mailboxes, 7 days | 5 | 0.05 |
| The same, a text that does not occur: 350,000 rows are read | 5 | 0.7 |
| 800 reports taken in, longest of 60 times | 1 | 0.11, on average 0.04 |

- **After 5 seconds the database ends a search,** and people are asked for one address or fewer days. With 1,000 mailboxes and much more mail than here this can happen for a text that hardly occurs.
- **What the test found:** to look up the messages of a batch, PostgreSQL read all 30 days, 1.4 s for 200 messages. Now it looks for one after the other, about a thousandth of a second.
- **Found with 0.14, there since 0.13:** one batch of 200 messages took 11 s and was ended after 5, so nothing was taken in any more. The look at who had an address before stood in the condition of a join, and was made for each pair of a name and a mailbox. **A function of ours belongs into a part of the query that is done first** (`WITH ... AS MATERIALIZED`), because row security keeps the index away from it otherwise.
- **The rare text, with nothing in memory,** took 6.7 s in the order of the index and 1 s in the order of the disk. So a search for a text in a whole company reads in the order of the disk.

## Run it again

```bash
scripts/test-load.sh                 # about 25 minutes, 10 GB of disk
SMALL=1 scripts/test-load.sh         # 5 minutes, little data: shows that all works, not how fast
scripts/test-mail-log-load.sh        # the mail log: 45 messages a day, 12 GB of disk, five minutes; LOAD_MESSAGES=200000 as above
scripts/test-load.sh restore 1500    # a mail server with 1,500 MB of mail goes back
```

It is a system of its own and removes itself. Nothing else should run at the same time. It ends with an error if a target is missed. GitHub runs the small one with `environment.yml`. **Run the large one** after changes to lists, to regular jobs or to PostgreSQL. **Run the one of the mail log** after every change to the mail log or to who has an address: in 0.13 nobody did.
