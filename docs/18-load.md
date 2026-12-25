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

@@TABLES@@
