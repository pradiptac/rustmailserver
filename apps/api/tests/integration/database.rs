//! The second line of defence, without the application's own filters.

use std::collections::BTreeSet;

use resellermail_rbac::{Permission, Role, TenantKind};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::world::World;

async fn scoped(w: &World, scope: &str) -> Transaction<'static, Postgres> {
    let mut tx = w.app.begin().await.unwrap();
    sqlx::query("SELECT set_config('app.scope', $1, true)")
        .bind(scope)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

/// Tables without tenant data.
const SHARED: [&str; 5] = [
    "identity.roles",
    "identity.role_tenants",
    "identity.permissions",
    "identity.role_permissions",
    "reseller.reseller_hierarchy", // IDs only
];

#[tokio::test]
#[ignore = "needs services"]
async fn every_table_with_tenant_data_is_protected_and_empty_without_a_scope() {
    let w = World::new().await;
    let tree = w.tree().await;
    w.sign_in(&tree.master_admin).await;
    w.sign_in(&tree.customer_admin).await;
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
}
