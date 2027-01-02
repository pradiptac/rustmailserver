//! Plans and totals that another portal gives: the tables alone, without any route.

use sqlx::Row;
use uuid::Uuid;

use crate::{charging::plan, database::scoped, world::World};

const GIB: i64 = 1024 * 1024 * 1024;

pub async fn limits(w: &World, customer: Uuid) -> (String, i64, i64, bool) {
    let row = sqlx::query(
        "SELECT state, mailboxes, coalesce(billing.company_storage($1), -1), api_access
         FROM billing.limits($1)",
    )
    .bind(customer)
    .fetch_one(&w.root)
    .await
    .unwrap();
    (row.get(0), row.get(1), row.get(2), row.get(3))
}

async fn run(w: &World, sql: &'static str, id: Uuid, plan: Uuid) -> Result<u64, sqlx::Error> {
    let done = sqlx::query(sql).bind(id).bind(plan).execute(&w.root).await;
    done.map(|done| done.rows_affected())
}

const GIVE: &str =
    "INSERT INTO billing.given_plans (customer_id, plan_id, mailboxes, storage_bytes, reseller_id)
    SELECT id, $2, 7, 20 * 1073741824::bigint, reseller_id FROM customer.customers WHERE id = $1";
const TOTAL: &str =
    "INSERT INTO billing.reseller_totals (reseller_id, plan_id, mailboxes, storage_bytes)
    VALUES ($1, $2, 50, 100 * 1073741824::bigint)";

#[tokio::test]
#[ignore = "needs services"]
async fn a_given_plan_goes_before_a_subscription_and_only_a_block_makes_it_unpaid() {
    let w = World::new().await;
    let t = w.tree().await;
    let plan = plan(&w).await;
    w.sql_with(format!(
        "DELETE FROM billing.subscriptions WHERE customer_id = '{}'",
        t.customer
    ))
    .await;
    run(&w, GIVE, t.customer, plan).await.unwrap();
    assert_eq!(
        limits(&w, t.customer).await,
        ("paid".to_owned(), 7, 20 * GIB, false)
    );
    w.sql_with(format!(
        "UPDATE billing.plans SET api_access = true WHERE id = '{plan}'"
    ))
    .await;
    assert!(limits(&w, t.customer).await.3);
    w.sql_with(format!(
        "UPDATE customer.customers SET billing_blocked_at = now() WHERE id = '{}'",
        t.customer
    ))
    .await;
    assert_eq!(
        limits(&w, t.customer).await,
        ("unpaid".to_owned(), 7, 20 * GIB, false)
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn given_away_is_what_customers_and_resellers_right_below_have() {
    let w = World::new().await;
    let t = w.tree().await;
    let plan = plan(&w).await;
    for reseller in [t.master, t.reseller] {
        run(&w, TOTAL, reseller, plan).await.unwrap();
    }
    run(&w, GIVE, t.customer, plan).await.unwrap();
    let given = async |reseller: Uuid| -> (i64, i64) {
        sqlx::query_as("SELECT * FROM billing.given_away($1)")
            .bind(reseller)
            .fetch_one(&w.root)
            .await
            .unwrap()
    };
    assert_eq!(given(t.reseller).await, (7, 20 * GIB));
    assert_eq!(given(t.master).await, (50, 100 * GIB));
    assert_eq!(given(t.sibling).await, (0, 0));
}

#[tokio::test]
#[ignore = "needs services"]
async fn plans_and_totals_are_read_by_their_own_side_and_written_by_the_system_alone() {
    let w = World::new().await;
    let t = w.tree().await;
    let plan = plan(&w).await;
    run(&w, TOTAL, t.reseller, plan).await.unwrap();
    run(&w, GIVE, t.customer, plan).await.unwrap();
    for (scope, plans, totals) in [
        (format!("customer:{}", t.customer), 1, 0),
        (format!("reseller:{}", t.reseller), 1, 1),
        (format!("reseller:{}", t.master), 1, 1),
        (format!("reseller:{}", t.sibling), 0, 0),
        ("platform".to_owned(), 1, 1),
    ] {
        let mut tx = scoped(&w, &scope).await;
        for (table, expected) in [("given_plans", plans), ("reseller_totals", totals)] {
            let count = format!("SELECT count(*) FROM billing.{table}");
            let seen: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(count))
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            assert_eq!(seen, expected, "{scope} {table}");
        }
        if scope == "platform" {
            continue;
        }
        for sql in [
            "UPDATE billing.given_plans SET mailboxes = 999",
            "UPDATE billing.reseller_totals SET mailboxes = 999",
        ] {
            let done = sqlx::query(sql).execute(&mut *tx).await.unwrap();
            assert_eq!(done.rows_affected(), 0, "{scope}: {sql}");
        }
    }
}

/// Version 0.14 would sell a subscription besides, and knows no storage of a company.
#[tokio::test]
#[ignore = "needs services"]
async fn the_way_back_is_closed_while_there_are_given_plans() {
    let w = World::new().await;
    let t = w.tree().await;
    let waits = async || -> i64 {
        sqlx::query_scalar(
            "SELECT how_many FROM infrastructure.unknown_before() WHERE what LIKE '%another portal%'",
        )
        .fetch_optional(&w.root)
        .await
        .unwrap()
        .unwrap_or(0)
    };
    assert_eq!(waits().await, 0);
    let plan = plan(&w).await;
    run(&w, TOTAL, t.reseller, plan).await.unwrap();
    run(&w, GIVE, t.customer, plan).await.unwrap();
    assert_eq!(waits().await, 2);
}
