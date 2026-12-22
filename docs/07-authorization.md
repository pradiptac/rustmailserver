# 07. Authorization

Two questions, both answered in Rust for every request:

1. **Role:** may this user perform this *kind* of action?
2. **Ownership:** does this *particular* resource lie inside the user's scope?

| Role | Scope | Reaches |
|---|---|---|
| `SUPER_ADMIN` | platform | Everything |
| `SUPPORT_AGENT` | platform | Read; limited support actions; no billing changes |
| `MASTER_RESELLER` | reseller subtree | Own resellers and all their customers |
| `RESELLER_ADMIN` | reseller | Own customers |
| `RESELLER_STAFF` | reseller | Own customers, with the permissions granted |
| `CUSTOMER_ADMIN`, `CUSTOMER_STAFF` | customer | Own domains and mailboxes |
| `MAILBOX_USER` | mailbox | Own mailbox settings |

## Making the check hard to forget

Repositories do not offer `find(id)`. They take a scope, and the scope becomes part of the SQL:

```rust
domains.find(&scope, domain_id).await?  // None when outside the scope
```

A `Scope` can only be built from an authenticated session, never from request data. Forgetting the check is then a type error rather than a security hole.

A reseller's scope resolves through the closure table:

```sql
WHERE c.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy WHERE ancestor_id = $scope)
```

## Rules

- IDs in paths, bodies and headers name a resource; they never grant access to it.
- Nobody grants a role or permission they do not hold.
- A suspended reseller blocks its whole subtree.
- Abuse suspensions can be lifted only by platform staff.
- Support access to a customer is explicit, time-limited and audited.

## Tests required in Phase 1 and later

A matrix test calls **every** route as a user of tenant A with IDs of tenant B and expects `404`. It reads the route list from the OpenAPI document, so a new endpoint without coverage fails the build.
