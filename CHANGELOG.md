# Changelog

The version is in `Cargo.toml`. The API, the workers and the portals show the same number. The middle number is the development phase; the last one is raised with every release within a phase.

## 0.7.0 (in development)

Portals for the platform, resellers and customers.

- One version number for everything, shown in the footer of every page.
- The API describes every operation with a unique name. `resellermail-api openapi` prints the description.
- Lists have a request limit of their own (300 a minute). Searching stays at 60.

## Before 0.7.0

Phases 0 to 6 had no version numbers of their own: foundation, sign-in and roles, resellers and customers, mail nodes, domains and DNS, mailboxes, billing.
