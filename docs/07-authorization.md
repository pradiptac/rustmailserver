# 07. Authorization

A user has one home tenant and one role in it. Someone who works for two tenants needs two addresses. Two questions, both answered in Rust for every request:

1. **Role:** may this user perform this *kind* of action?
2. **Ownership:** does this *particular* resource lie inside the user's scope?

| Role | Scope | Reaches |
|---|---|---|
| `SUPER_ADMIN` | platform | Everything |
| `SUPPORT_AGENT` | platform | Read users and audit; reset MFA and end sessions of lower roles; no billing changes |
| `MASTER_RESELLER` | reseller subtree | Own resellers and all their customers |
| `RESELLER_ADMIN` | reseller | Own customers |
| `RESELLER_STAFF` | reseller | Reads users for now; permissions per person in Phase 2 |
| `CUSTOMER_ADMIN`, `CUSTOMER_STAFF` | customer | Own users (admin); domains and mailboxes later |
| `MAILBOX_USER` | mailbox | Own mailbox settings |

## Making the check hard to forget

A tenant query needs a transaction, a transaction needs a `Scope`, and a `Scope` comes only from an `Identity` that was loaded from a valid session:

```rust
let mut tx = db.begin(identity.scope()).await?;  // also sets the scope for row-level security
```

Queries filter by the scope explicitly, and [row-level security](04-database-schema.md#row-level-security) repeats the check in the database. Each was tested with the other switched off.

A reseller's scope resolves through the closure table:

```sql
WHERE c.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy WHERE ancestor_id = $scope)
```

## Rules

- IDs in paths, bodies and headers name a resource; they never grant access to it.
- Nobody grants a role above their own, acts on someone above them, or changes their own role or status.
- A block can be lifted only by someone of at least the rank of whoever set it.
- One active super administrator always remains, also when two block each other at the same moment.
- A suspended reseller blocks its whole subtree.
- Abuse suspensions can be lifted only by platform staff.
- Support access to a customer is explicit, time-limited and audited.

## Tests

`scripts/test-integration.sh`. A matrix test (`apps/api/tests/integration/matrix.rs`) calls **every** route as a user of tenant A with IDs of tenant B and expects `404`. It reads the route list from the OpenAPI document, so a new endpoint without coverage fails the build.
