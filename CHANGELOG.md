# Changelog

The version is in `Cargo.toml`. The API, the workers and the portals show the same number. The middle number is the development phase; the last one is raised with every release within a phase.

## 0.7.0 (in development)

Portals for the platform, resellers and customers.

- Admin, reseller and customer portal on shared parts.
- Resellers show their customers their own name, logo, colour and address.
- Webmail (Bulwark), with the brand of the reseller.
- Switches for IMAP, POP3, filter access and sending; app passwords can be listed and revoked, and end with every password reset.
- Invoices and vouchers as PDF. A bank transfer can be taken back, with a refund voucher.
- One email a day for each reseller instead of one for every renewal.
- First orders that nobody pays end after 14 days.
- Everybody can change their name and email address, administrators their company data and support contact.
- Each mailbox shows what to enter in a mail program.
- A CSV import reports everything that is wrong with a file at once.
- Dashboards, search, list of wallets, and names instead of IDs in all lists.
- Billing screens say when a payment is awaited, has arrived, came too late or could not be made, and what is missing before an order.
- The portals can be used with a keyboard and a screen reader; a test checks every page against WCAG 2.2 AA.
- New resellers see their first steps on the dashboard.
- One version number for everything, shown in the footer of every page.
- The API describes every operation with a unique name. `resellermail-api openapi` prints the description.
- Lists have a request limit of their own (300 a minute). Searching stays at 60.

## Before 0.7.0

Phases 0 to 6 had no version numbers of their own: foundation, sign-in and roles, resellers and customers, mail nodes, domains and DNS, mailboxes, billing.
