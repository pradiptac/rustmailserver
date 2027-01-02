//! The second line of defence, without the application's own filters.

use std::collections::BTreeSet;

use resellermail_rbac::{Permission, Role, TenantKind};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::matrix::{active_domain, groups_in, mail_in};
use crate::world::{Home, User, World};

pub async fn scoped(w: &World, scope: &str) -> Transaction<'static, Postgres> {
    let mut tx = w.app.begin().await.unwrap();
    sqlx::query("SELECT set_config('app.scope', $1, true)")
        .bind(scope)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

/// Tables without tenant data.
const SHARED: [&str; 6] = [
    "identity.roles",
    "identity.role_tenants",
    "identity.permissions",
    "identity.role_permissions",
    "identity.grantable_permissions",
    "reseller.reseller_hierarchy", // IDs only
];

#[tokio::test]
#[ignore = "needs services"]
async fn every_table_with_tenant_data_is_protected_and_empty_without_a_scope() {
    let w = World::new().await;
    let tree = w.tree().await;
    w.sign_in(&tree.master_admin).await;
    w.sign_in(&tree.customer_admin).await;
    let node = w.check_node().await;
    let domain = active_domain(&w, tree.customer, node).await;
    let mail = mail_in(&w, tree.customer, domain).await;
    groups_in(&w, tree.customer, domain, mail.mailbox).await;
    let tables: Vec<(String, bool)> = sqlx::query_as(
        "SELECT format('%s.%s', n.nspname, c.relname), c.relrowsecurity
         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE c.relkind IN ('r', 'p') AND n.nspname NOT IN ('pg_catalog', 'information_schema')
           AND c.relname <> '_sqlx_migrations'",
    )
    .fetch_all(&w.root)
    .await
    .unwrap();
    assert!(tables.len() > 15, "{tables:?}");
    for (table, protected) in tables {
        if SHARED.contains(&table.as_str()) {
            continue;
        }
        assert!(protected, "{table} has no row-level security");
        for scope in ["", "nonsense"] {
            let mut tx = scoped(&w, scope).await;
            let sql = format!("SELECT count(*) FROM {table}");
            let rows: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            assert_eq!(rows, 0, "{table} with scope `{scope}`");
        }
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn policies_alone_separate_tenants() {
    let w = World::new().await;
    let (a, b) = (w.tree().await, w.tree().await);
    for user in a.users().into_iter().chain(b.users()) {
        w.sign_in(user).await;
    }
    let set = |users: Vec<Uuid>| users.into_iter().collect::<BTreeSet<_>>();
    let cases = [
        (
            format!("reseller:{}", a.reseller),
            set(vec![
                a.reseller_admin.id,
                a.reseller_staff.id,
                a.customer_admin.id,
                a.customer_staff.id,
            ]),
        ),
        (
            format!("reseller:{}", a.master),
            a.users().iter().map(|user| user.id).collect(),
        ),
        (
            format!("customer:{}", a.customer),
            set(vec![a.customer_admin.id, a.customer_staff.id]),
        ),
        // A reseller's ID does not work as a customer's, or the reverse.
        (format!("customer:{}", a.reseller), BTreeSet::new()),
        (format!("reseller:{}", a.customer), BTreeSet::new()),
    ];
    for (scope, expected) in &cases {
        for sql in [
            "SELECT id FROM identity.users",
            "SELECT user_id FROM identity.user_roles",
            "SELECT user_id FROM identity.user_sessions",
            "SELECT user_id FROM identity.login_history",
            "SELECT resource_id FROM audit.audit_logs",
            "SELECT s.user_id FROM identity.refresh_tokens t
             JOIN identity.user_sessions s ON s.id = t.session_id",
        ] {
            let mut tx = scoped(&w, scope).await;
            let seen: Vec<Uuid> = sqlx::query_scalar(sql).fetch_all(&mut *tx).await.unwrap();
            assert_eq!(
                &seen.into_iter().collect::<BTreeSet<_>>(),
                expected,
                "{scope}: {sql}"
            );
        }
        // Writing without a filter does not reach further than reading.
        let mut tx = scoped(&w, scope).await;
        let changed = sqlx::query("UPDATE identity.users SET display_name = 'x'")
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(changed.rows_affected(), expected.len() as u64, "{scope}");
        tx.rollback().await.unwrap();
    }

    // Moving a user into another tenant, or creating one there, is refused.
    let scope = format!("reseller:{}", a.reseller);
    let mut tx = scoped(&w, &scope).await;
    let moved = sqlx::query("UPDATE identity.users SET reseller_id = $1 WHERE id = $2")
        .bind(b.reseller)
        .bind(a.reseller_staff.id)
        .execute(&mut *tx)
        .await;
    assert!(moved.is_err());
    let mut tx = scoped(&w, &scope).await;
    let created = sqlx::query(
        "INSERT INTO identity.users (id, tenant_kind, reseller_id, email, display_name, status)
         VALUES ($1, 'reseller', $2, 'x@example.com', 'x', 'invited')",
    )
    .bind(Uuid::now_v7())
    .bind(b.reseller)
    .execute(&mut *tx)
    .await;
    assert!(
        created
            .unwrap_err()
            .to_string()
            .contains("row-level security")
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn policies_alone_separate_mail() {
    let w = World::new().await;
    let (a, b) = (w.tree().await, w.tree().await);
    let node = w.check_node().await;
    let mut domains = Vec::new();
    for customer in [a.customer, b.customer] {
        let domain = active_domain(&w, customer, node).await;
        let mail = mail_in(&w, customer, domain).await;
        groups_in(&w, customer, domain, mail.mailbox).await;
        sqlx::query(
            "INSERT INTO mail.handovers
                 (mailbox_id, shared_id, domain_id, customer_id, folder, old_mail)
             SELECT p.id, s.id, p.domain_id, p.customer_id, 'Anna', 'none'
             FROM mail.mailboxes p JOIN mail.mailboxes s ON s.domain_id = p.domain_id
             WHERE p.domain_id = $1 AND p.kind = 'person' AND s.kind = 'shared'",
        )
        .bind(domain)
        .execute(&w.root)
        .await
        .unwrap();
        for sql in [
            "INSERT INTO mail.rules (customer_id, footer) VALUES ($1, 'x')",
            "INSERT INTO mail.rule_senders (id, customer_id, sender, kind)
             VALUES (gen_random_uuid(), $1, '@other.test', 'blocked')",
            "INSERT INTO mail.rule_names VALUES ($1, 1, 'Anna Rao', '{a@other.test}')",
            "INSERT INTO mail.rule_copies (mailbox_id, to_mailbox_id, customer_id, incoming, outgoing)
             SELECT p.id, s.id, $1, true, true FROM mail.mailboxes p
             JOIN mail.mailboxes s USING (domain_id)
             WHERE p.customer_id = $1 AND p.kind = 'person' AND s.kind = 'shared'",
            // One line for each of them, see the triggers in 0064.
            "DELETE FROM mail.rules_due WHERE customer_id = $1 AND id <>
                 (SELECT max(id) FROM mail.rules_due WHERE customer_id = $1)",
        ] {
            sqlx::query(sql).bind(customer).execute(&w.root).await.unwrap();
        }
        domains.push(domain);
    }
    let tables = [
        ("mail.rules", 1),
        ("mail.rule_senders", 1),
        ("mail.rule_names", 1),
        ("mail.rule_copies", 1),
        ("mail.rules_due", 1),
        ("mail.domains", 1),
        ("mail.mailboxes", 2),
        ("mail.mail_forwarders", 2),
        ("mail.addresses", 4),
        ("mail.mailbox_members", 1),
        ("mail.mailbox_absences", 1),
        ("mail.list_members", 1),
        ("mail.mailbox_imports", 1),
        ("mail.handovers", 1),
        ("mail.mailbox_usage_snapshots", 1),
        ("mail.mailbox_details", 2),
    ];
    for (scope, sees) in [
        (format!("customer:{}", a.customer), true),
        (format!("reseller:{}", a.reseller), true),
        (format!("reseller:{}", a.master), true),
        (format!("reseller:{}", a.sibling), false),
        (format!("customer:{}", a.reseller), false),
    ] {
        for (table, rows) in tables {
            let mut tx = scoped(&w, &scope).await;
            let sql = format!("SELECT customer_id FROM {table}");
            let seen: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .fetch_all(&mut *tx)
                .await
                .unwrap();
            let expected = if sees { vec![a.customer; rows] } else { vec![] };
            assert_eq!(seen, expected, "{scope}: {table}");
        }
    }

    // Nothing can be created for, or moved to, someone else.
    let scope = format!("customer:{}", a.customer);
    for sql in [
        "INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes)
         VALUES (gen_random_uuid(), $1, $2, 'eve', 1)",
        "INSERT INTO mail.mail_forwarders (id, customer_id, domain_id, local_part, destinations)
         VALUES (gen_random_uuid(), $1, $2, 'eve', '{eve@example.org}')",
        "UPDATE mail.mailboxes SET customer_id = $1, domain_id = $2",
    ] {
        let mut tx = scoped(&w, &scope).await;
        let result = sqlx::query(sql)
            .bind(b.customer)
            .bind(domains[1])
            .execute(&mut *tx)
            .await;
        let error = result.unwrap_err().to_string();
        assert!(error.contains("row-level security"), "{sql}: {error}");
    }
    // Nor in the domain of someone else, even by the platform itself.
    let mut tx = scoped(&w, "system").await;
    let mixed = sqlx::query(
        "INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes)
         VALUES (gen_random_uuid(), $1, $2, 'eve', 1)",
    )
    .bind(a.customer)
    .bind(domains[1])
    .execute(&mut *tx)
    .await;
    assert!(mixed.unwrap_err().to_string().contains("foreign key"));
}

#[tokio::test]
#[ignore = "needs services"]
async fn history_cannot_be_rewritten() {
    let w = World::new().await;
    let tree = w.tree().await;
    w.sign_in(&tree.customer_admin).await;
    for sql in [
        "UPDATE audit.audit_logs SET action = 'x'",
        "DELETE FROM audit.audit_logs",
        "TRUNCATE audit.audit_logs",
        "UPDATE identity.login_history SET outcome = 'success'",
        "DELETE FROM identity.login_history",
        "INSERT INTO identity.role_permissions VALUES ('CUSTOMER_STAFF', 'users:manage')",
        "INSERT INTO identity.grantable_permissions
             VALUES ('CUSTOMER_STAFF', 'customer', 'users:manage')",
        "UPDATE identity.grantable_permissions SET permission = 'resellers:manage'",
        "DELETE FROM identity.grantable_permissions",
        "DELETE FROM reseller.resellers",
        "DELETE FROM infrastructure.mail_nodes",
        "UPDATE monitoring.mail_node_checks SET reachable = true",
        "DELETE FROM customer.customers",
        "DELETE FROM mail.domains",
        "DELETE FROM mail.mailboxes",
        "DELETE FROM mail.mail_forwarders",
        "DELETE FROM mail.mailbox_imports",
        "UPDATE identity.roles SET mfa_required = false",
        "INSERT INTO reseller.reseller_hierarchy
             SELECT a.id, b.id, 1 FROM reseller.resellers a, reseller.resellers b",
        "ALTER TABLE identity.users DISABLE ROW LEVEL SECURITY",
    ] {
        let mut tx = scoped(&w, "system").await;
        let error = sqlx::query(sql)
            .execute(&mut *tx)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("permission denied") || error.contains("must be owner"),
            "{sql}: {error}"
        );
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn rust_and_database_agree_on_roles() {
    let w = World::new().await;
    let roles: Vec<(String, i16, bool)> =
        sqlx::query_as("SELECT code, rank, mfa_required FROM identity.roles")
            .fetch_all(&w.root)
            .await
            .unwrap();
    assert_eq!(roles.len(), Role::ALL.len());
    for (code, rank, mfa) in roles {
        let role = Role::parse(&code).unwrap();
        assert_eq!((role.rank(), role.mfa_required()), (rank, mfa), "{code}");
    }
    let fits: Vec<(String, String)> =
        sqlx::query_as("SELECT role, tenant_kind FROM identity.role_tenants")
            .fetch_all(&w.root)
            .await
            .unwrap();
    for role in Role::ALL {
        for kind in TenantKind::ALL {
            let stored = fits.contains(&(role.as_str().into(), kind.as_str().into()));
            assert_eq!(role.fits(*kind), stored, "{role:?} {kind:?}");
        }
    }
    let permissions: BTreeSet<String> = sqlx::query_scalar("SELECT code FROM identity.permissions")
        .fetch_all(&w.root)
        .await
        .unwrap()
        .into_iter()
        .collect();
    let known = Permission::ALL
        .iter()
        .map(|p| p.as_str().to_owned())
        .collect();
    assert_eq!(permissions, known);

    let grantable: BTreeSet<(String, String, String)> =
        sqlx::query_as("SELECT role, tenant_kind, permission FROM identity.grantable_permissions")
            .fetch_all(&w.root)
            .await
            .unwrap()
            .into_iter()
            .collect();
    let mut known = BTreeSet::new();
    for role in Role::ALL {
        for kind in TenantKind::ALL {
            for permission in Permission::ALL {
                if permission.grantable(*role, *kind) {
                    let text = (role.as_str(), kind.as_str(), permission.as_str());
                    known.insert((text.0.into(), text.1.into(), text.2.into()));
                }
            }
        }
    }
    assert!(!known.is_empty());
    assert_eq!(grantable, known);
}

/// Gives a staff member a permission, as superuser.
async fn grant(w: &World, user: &User, permission: &str) {
    sqlx::query(
        "INSERT INTO identity.user_permissions (user_id, role, tenant_kind, permission, granted_by)
         SELECT user_id, role, tenant_kind, $2, user_id FROM identity.user_roles
         WHERE user_id = $1",
    )
    .bind(user.id)
    .bind(permission)
    .execute(&w.root)
    .await
    .unwrap();
}

#[track_caller]
fn assert_refused_by_policy<T: std::fmt::Debug>(result: Result<T, sqlx::Error>, what: &str) {
    let error = result.expect_err(what).to_string();
    assert!(error.contains("row-level security"), "{what}: {error}");
}

#[track_caller]
fn assert_foreign_key<T: std::fmt::Debug>(result: Result<T, sqlx::Error>, what: &str) {
    let error = result.expect_err(what);
    let code = error.as_database_error().and_then(|e| e.code());
    assert_eq!(code.as_deref(), Some("23503"), "{what}: {error}");
}

#[tokio::test]
#[ignore = "needs services"]
async fn policies_alone_protect_personal_permissions() {
    let w = World::new().await;
    let (a, b) = (w.tree().await, w.tree().await);
    let master_staff = w.user(Home::Master(a.master), "RESELLER_STAFF").await;
    let sibling_staff = w.user(Home::Reseller(a.sibling), "RESELLER_STAFF").await;
    let own = &a.reseller_staff;
    for user in [own, &master_staff, &sibling_staff, &b.reseller_staff] {
        grant(&w, user, "customers:manage").await;
    }
    for (scope, expected) in [
        (format!("reseller:{}", a.reseller), vec![own.id]),
        (
            format!("reseller:{}", a.master),
            vec![own.id, master_staff.id, sibling_staff.id],
        ),
        (format!("customer:{}", a.customer), vec![]),
        (format!("customer:{}", a.reseller), vec![]),
    ] {
        let mut tx = scoped(&w, &scope).await;
        let seen: Vec<Uuid> = sqlx::query_scalar("SELECT user_id FROM identity.user_permissions")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
        assert_eq!(
            seen.into_iter().collect::<BTreeSet<_>>(),
            expected.iter().copied().collect(),
            "{scope}"
        );
        for sql in [
            "UPDATE identity.user_permissions SET granted_at = now()",
            "DELETE FROM identity.user_permissions",
        ] {
            let changed = sqlx::query(sql).execute(&mut *tx).await.unwrap();
            assert_eq!(changed.rows_affected(), expected.len() as u64, "{scope}");
        }
    }

    let scope = format!("reseller:{}", a.reseller);
    for foreign in [&master_staff, &sibling_staff, &b.reseller_staff] {
        let mut tx = scoped(&w, &scope).await;
        let kind = if foreign.id == master_staff.id {
            "master"
        } else {
            "reseller"
        };
        let given = sqlx::query(
            "INSERT INTO identity.user_permissions
                 (user_id, role, tenant_kind, permission, granted_by)
             VALUES ($1, 'RESELLER_STAFF', $2, 'users:manage', $3)",
        )
        .bind(foreign.id)
        .bind(kind)
        .bind(own.id)
        .execute(&mut *tx)
        .await;
        assert_refused_by_policy(given, "grant to a foreign user");
        let mut tx = scoped(&w, &scope).await;
        let moved = sqlx::query("UPDATE identity.user_permissions SET user_id = $1")
            .bind(foreign.id)
            .execute(&mut *tx)
            .await;
        assert_refused_by_policy(moved, "permission moved to a foreign user");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn policies_alone_protect_resellers_and_customers() {
    let w = World::new().await;
    let (a, b) = (w.tree().await, w.tree().await);
    w.customer(None).await;
    for (scope, resellers, customers) in [
        (format!("reseller:{}", a.reseller), vec![a.reseller], 1),
        (
            format!("reseller:{}", a.master),
            vec![a.master, a.reseller, a.sibling],
            3,
        ),
        (format!("customer:{}", a.customer), vec![], 1),
    ] {
        let mut tx = scoped(&w, &scope).await;
        let seen: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM reseller.resellers")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
        assert_eq!(
            seen.into_iter().collect::<BTreeSet<_>>(),
            resellers.iter().copied().collect(),
            "{scope}"
        );
        let seen: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM customer.customers")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
        assert_eq!(seen.len(), customers, "{scope}");
        assert!(seen.contains(&a.customer), "{scope}");
        // Everything below the caller can be written, and nothing else.
        let own = resellers.first().copied();
        let changed = sqlx::query(
            "UPDATE reseller.resellers SET contact_phone = '12345' WHERE id IS DISTINCT FROM $1",
        )
        .bind(own)
        .execute(&mut *tx)
        .await
        .unwrap();
        let below = resellers.len().saturating_sub(1) as u64;
        assert_eq!(changed.rows_affected(), below, "{scope}");
        // Nobody suspends or restores their own reseller.
        if let Some(own) = own {
            let changed =
                sqlx::query("UPDATE reseller.resellers SET status = 'active' WHERE id = $1")
                    .bind(own)
                    .execute(&mut *tx)
                    .await;
            assert_refused_by_policy(changed, "own reseller changed");
        }
    }

    // A reseller cannot give a customer to anyone else, nor to the platform.
    let scope = format!("reseller:{}", a.reseller);
    for target in [Some(b.reseller), Some(a.sibling), Some(a.master), None] {
        let mut tx = scoped(&w, &scope).await;
        let moved = sqlx::query("UPDATE customer.customers SET reseller_id = $1")
            .bind(target)
            .execute(&mut *tx)
            .await;
        assert_refused_by_policy(moved, "customer moved away");
        let mut tx = scoped(&w, &scope).await;
        let created = sqlx::query(
            "INSERT INTO customer.customers (id, reseller_id, name) VALUES ($1, $2, 'x')",
        )
        .bind(Uuid::now_v7())
        .bind(target)
        .execute(&mut *tx)
        .await;
        assert_refused_by_policy(created, "customer created elsewhere");
    }
    // Nor take one: a foreign customer is not found.
    let mut tx = scoped(&w, &scope).await;
    let taken = sqlx::query("UPDATE customer.customers SET reseller_id = $1 WHERE id = $2")
        .bind(a.reseller)
        .bind(b.customer)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(taken.rows_affected(), 0);
    // A master moves customers inside its tree.
    let mut tx = scoped(&w, &format!("reseller:{}", a.master)).await;
    let moved = sqlx::query("UPDATE customer.customers SET reseller_id = $1 WHERE id = $2")
        .bind(a.sibling)
        .bind(a.customer)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(moved.rows_affected(), 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn policies_alone_keep_a_customer_from_changing_its_reseller() {
    let w = World::new().await;
    let (a, b) = (w.tree().await, w.tree().await);
    for target in [Some(b.reseller), Some(a.sibling), None] {
        let mut tx = scoped(&w, &format!("customer:{}", a.customer)).await;
        // Refused or without effect, but never moved.
        let _ = sqlx::query("UPDATE customer.customers SET reseller_id = $1")
            .bind(target)
            .execute(&mut *tx)
            .await
            .map(|moved| assert_eq!(moved.rows_affected(), 0, "moved to {target:?}"));
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn policies_alone_create_resellers_only_inside_the_scope() {
    let w = World::new().await;
    let (a, b) = (w.tree().await, w.tree().await);
    let create = async |scope: Uuid, kind: &str, parent: Option<Uuid>| {
        let mut tx = scoped(&w, &format!("reseller:{scope}")).await;
        sqlx::query(
            "INSERT INTO reseller.resellers (id, kind, parent_id, name) VALUES ($1, $2, $3, 'x')",
        )
        .bind(Uuid::now_v7())
        .bind(kind)
        .bind(parent)
        .execute(&mut *tx)
        .await
    };
    for (scope, kind, parent) in [
        (a.master, "reseller", Some(b.master)),
        (a.master, "reseller", None),
        (a.master, "master", None),
        (a.reseller, "reseller", Some(a.master)),
    ] {
        assert_refused_by_policy(create(scope, kind, parent).await, "reseller outside");
    }
    create(a.master, "reseller", Some(a.master))
        .await
        .expect("a master creates resellers below itself");
}

#[tokio::test]
#[ignore = "needs services"]
async fn only_users_without_a_password_can_be_deleted() {
    let w = World::new().await;
    let (a, b) = (w.tree().await, w.tree().await);
    let mut invited = Vec::new();
    for customer in [a.customer, b.customer] {
        let user = w.user(Home::Customer(customer), "CUSTOMER_STAFF").await;
        sqlx::query(
            "UPDATE identity.users SET status = 'invited', password_hash = NULL WHERE id = $1",
        )
        .bind(user.id)
        .execute(&w.root)
        .await
        .unwrap();
        invited.push(user.id);
    }
    // Without any condition, so only the policies decide.
    for (scope, expected) in [
        (format!("reseller:{}", a.reseller), &invited[..1]),
        (format!("customer:{}", b.customer), &invited[1..]),
        ("platform".into(), &invited[..]),
        ("system".into(), &invited[..]),
    ] {
        let mut tx = scoped(&w, &scope).await;
        let deleted: Vec<Uuid> = sqlx::query_scalar("DELETE FROM identity.users RETURNING id")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
        assert_eq!(
            deleted.into_iter().collect::<BTreeSet<_>>(),
            expected.iter().copied().collect(),
            "{scope}"
        );
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn foreign_keys_refuse_permissions_that_do_not_fit() {
    let w = World::new().await;
    let a = w.tree().await;
    let (staff, admin) = (&a.reseller_staff, &a.reseller_admin);
    for (user, role, kind, permission) in [
        // Not grantable, or only in a master.
        (staff, "RESELLER_STAFF", "reseller", "users:read"),
        (staff, "RESELLER_STAFF", "reseller", "resellers:manage"),
        (staff, "RESELLER_STAFF", "reseller", "mail-nodes:read"),
        (staff, "RESELLER_STAFF", "reseller", "mail-queue:manage"),
        // Administrators and customers get none.
        (admin, "RESELLER_ADMIN", "reseller", "users:manage"),
        (
            &a.customer_staff,
            "CUSTOMER_STAFF",
            "customer",
            "users:manage",
        ),
        // A role or kind of tenant that the user does not have.
        (staff, "RESELLER_STAFF", "master", "resellers:manage"),
        (admin, "RESELLER_STAFF", "reseller", "users:manage"),
    ] {
        let mut tx = scoped(&w, "system").await;
        let given = sqlx::query(
            "INSERT INTO identity.user_permissions
                 (user_id, role, tenant_kind, permission, granted_by)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(user.id)
        .bind(role)
        .bind(kind)
        .bind(permission)
        .bind(admin.id)
        .execute(&mut *tx)
        .await;
        assert_foreign_key(given, &format!("{} {role} {kind} {permission}", user.role));
    }

    // The role stays as long as there are permissions that belong to it.
    grant(&w, staff, "users:manage").await;
    let promote = "UPDATE identity.user_roles SET role = 'RESELLER_ADMIN' WHERE user_id = $1";
    let mut tx = scoped(&w, "system").await;
    let changed = sqlx::query(promote).bind(staff.id).execute(&mut *tx).await;
    assert_foreign_key(changed, "role changed");
    let mut tx = scoped(&w, "system").await;
    sqlx::query("DELETE FROM identity.user_permissions WHERE user_id = $1")
        .bind(staff.id)
        .execute(&mut *tx)
        .await
        .unwrap();
    let changed = sqlx::query(promote).bind(staff.id).execute(&mut *tx).await;
    assert_eq!(changed.unwrap().rows_affected(), 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn policies_alone_separate_domains() {
    let w = World::new().await;
    let (a, b) = (w.tree().await, w.tree().await);
    let node = w.check_node().await;
    let ours = active_domain(&w, a.customer, node).await;
    let foreign = active_domain(&w, b.customer, node).await;
    for (scope, sees) in [
        (format!("customer:{}", a.customer), true),
        (format!("reseller:{}", a.reseller), true),
        (format!("reseller:{}", a.master), true),
        (format!("reseller:{}", a.sibling), false),
        // The ID of one kind of tenant is none of the other.
        (format!("customer:{}", a.reseller), false),
        (format!("reseller:{}", a.customer), false),
    ] {
        let expected = Vec::from_iter(sees.then_some(ours));
        let mut tx = scoped(&w, &scope).await;
        for sql in [
            "SELECT id FROM mail.domains",
            "SELECT domain_id FROM mail.domain_dns_records",
            "UPDATE mail.domains SET next_run_at = now() RETURNING id",
            "UPDATE mail.domain_dns_records SET checked_at = now() RETURNING domain_id",
        ] {
            let seen: Vec<Uuid> = sqlx::query_scalar(sql).fetch_all(&mut *tx).await.unwrap();
            assert_eq!(seen, expected, "{scope}: {sql}");
        }
        drop(tx);

        for customer in [b.customer, a.customer] {
            if sees && customer == a.customer {
                continue;
            }
            let mut tx = scoped(&w, &scope).await;
            let added = sqlx::query(
                "INSERT INTO mail.domains (id, customer_id, name) VALUES ($1, $2, 'x.example')",
            )
            .bind(Uuid::now_v7())
            .bind(customer)
            .execute(&mut *tx)
            .await;
            assert_refused_by_policy(added, "domain for a foreign customer");
        }
        if !sees {
            continue;
        }
        let mut tx = scoped(&w, &scope).await;
        let given = sqlx::query("UPDATE mail.domains SET customer_id = $1")
            .bind(b.customer)
            .execute(&mut *tx)
            .await;
        assert!(given.is_err(), "domain given away");
        // A record of a foreign domain under the caller's own customer.
        let mut tx = scoped(&w, &scope).await;
        let added = sqlx::query(
            "INSERT INTO mail.domain_dns_records (domain_id, customer_id, purpose, name, value)
             VALUES ($1, $2, 'spf', 'x.example', 'v')",
        )
        .bind(foreign)
        .bind(a.customer)
        .execute(&mut *tx)
        .await;
        assert_foreign_key(added, "record of a foreign domain");
        let mut tx = scoped(&w, &scope).await;
        let gone = sqlx::query("DELETE FROM mail.domains")
            .execute(&mut *tx)
            .await;
        let error = gone.unwrap_err().to_string();
        assert!(error.contains("permission denied"), "{error}");
    }
}
