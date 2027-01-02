//! Plans that were given, totals of resellers, shares of them, and the storage of a company.

use std::net::IpAddr;

use resellermail_billing::{
    BillingError,
    given::{self, By, Done, Given},
};
use resellermail_core::{Client, Refusal, RefusalKind};
use resellermail_rbac::SystemTx;
use sqlx::Row;
use uuid::Uuid;

use crate::{charging::plan, matrix::active_domain, selling::limits, world::World};

const GIB: i64 = 1024 * 1024 * 1024;

async fn system(w: &World) -> SystemTx {
    w.auth.db().begin_system().await.unwrap()
}

/// Mailboxes of 1 GB each that only the database knows, in a domain of their own.
async fn fill(w: &World, customer: Uuid, mailboxes: i32, kind: &str) {
    let node = w.check_node().await;
    let domain = active_domain(w, customer, node).await;
    sqlx::query(
        "INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes, kind)
         SELECT gen_random_uuid(), $1, $2, 'm' || n, 1073741824, $4
         FROM generate_series(1, $3) n",
    )
    .bind(customer)
    .bind(domain)
    .bind(mailboxes)
    .bind(kind)
    .execute(&w.root)
    .await
    .unwrap();
}

async fn total(w: &World, reseller: Uuid, plan: Uuid, mailboxes: i64, gib: i64) {
    sqlx::query(
        "INSERT INTO billing.reseller_totals (reseller_id, plan_id, mailboxes, storage_bytes)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(reseller)
    .bind(plan)
    .bind(mailboxes)
    .bind(gib * GIB)
    .execute(&w.root)
    .await
    .unwrap();
}

const fn from_platform(plan: Uuid, mailboxes: i64, gib: i64) -> Given {
    Given {
        plan,
        mailboxes,
        storage_bytes: Some(gib * GIB),
        reseller: None,
    }
}

fn client() -> Client {
    Client {
        ip: IpAddr::from([192, 0, 2, 1]),
        user_agent: "test".into(),
        request_id: None,
    }
}

/// As the platform does it, which `platform` says, or a reseller.
async fn give(
    w: &World,
    customer: Uuid,
    wanted: Given,
    platform: bool,
) -> Result<Done, BillingError> {
    let mut tx = system(w).await;
    let client = client();
    let by = By {
        user: None,
        client: Some(&client),
        platform,
    };
    let locked = given::lock(tx.conn(), customer, &[]).await?;
    let done = given::write(tx.conn(), &locked, &wanted, &by).await?;
    tx.commit().await.unwrap();
    Ok(done)
}

async fn take(w: &World, customer: Uuid) -> bool {
    let mut tx = system(w).await;
    let locked = given::lock(tx.conn(), customer, &[]).await.unwrap();
    let done = given::end(tx.conn(), &locked, &By::itself()).await.unwrap();
    tx.commit().await.unwrap();
    done
}

#[track_caller]
fn refusal(result: Result<Done, BillingError>) -> Refusal {
    match result {
        Err(BillingError::Limit(refusal)) => refusal,
        other => panic!("{other:?}"),
    }
}

/// Each limit with its sentence.
fn fields(refusal: &Refusal) -> Vec<&'static str> {
    refusal.fields.iter().map(|(limit, _)| *limit).collect()
}

async fn block(w: &World, customer: Uuid) {
    w.sql_with(format!(
        "UPDATE customer.customers SET billing_blocked_at = now() WHERE id = '{customer}'"
    ))
    .await;
}

async fn actions(w: &World, resource: Uuid) -> Vec<String> {
    sqlx::query_scalar("SELECT action FROM audit.audit_logs WHERE resource_id = $1 ORDER BY id")
        .bind(resource)
        .fetch_all(&w.root)
        .await
        .unwrap()
}

/// State, and whether a block is kept.
async fn blocked(w: &World, customer: Uuid) -> (bool, bool, bool) {
    let row = sqlx::query(
        "SELECT billing_blocked_at IS NOT NULL, billing_block_kept, billing_exempt
         FROM customer.customers WHERE id = $1",
    )
    .bind(customer)
    .fetch_one(&w.root)
    .await
    .unwrap();
    (row.get(0), row.get(1), row.get(2))
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_plan_begins_at_once_changes_without_freeing_and_ends_without_deleting() {
    let w = World::new().await;
    let customer = w.customer(None).await;
    let old = crate::charging::subscription(&w, customer).await;
    fill(&w, customer, 3, "person").await;
    block(&w, customer).await;
    let plan = plan(&w).await;
    let wanted = from_platform(plan, 7, 20);

    assert_eq!(give(&w, customer, wanted, true).await.unwrap(), Done::Given);
    assert_eq!(
        limits(&w, customer).await,
        ("paid".to_owned(), 7, 20 * GIB, false)
    );
    assert_eq!(blocked(&w, customer).await, (false, false, false));
    let status: (String, bool) = sqlx::query_as(
        "SELECT status, ended_at IS NOT NULL FROM billing.subscriptions WHERE id = $1",
    )
    .bind(old)
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert_eq!(status, ("ended".to_owned(), true));
    assert_eq!(actions(&w, old).await, ["subscription.ended"]);

    // Twice is once.
    assert_eq!(
        give(&w, customer, wanted, true).await.unwrap(),
        Done::Nothing
    );
    assert_eq!(actions(&w, customer).await, ["customer.plan_given"]);

    // A change leaves the block alone.
    block(&w, customer).await;
    let smaller = from_platform(plan, 3, 3);
    assert_eq!(
        give(&w, customer, smaller, true).await.unwrap(),
        Done::Changed
    );
    assert_eq!(limits(&w, customer).await.0, "unpaid");

    assert!(take(&w, customer).await);
    assert!(!take(&w, customer).await);
    assert_eq!(limits(&w, customer).await.0, "unpaid");
    assert_eq!(
        actions(&w, customer).await,
        [
            "customer.plan_given",
            "customer.plan_changed",
            "customer.plan_ended"
        ]
    );
    let kept: i64 = w
        .count(
            "SELECT count(*) FROM mail.mailboxes WHERE customer_id = $1 AND status <> 'deleted'",
            customer,
        )
        .await;
    assert_eq!(kept, 3);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_plan_that_is_too_small_says_each_limit_with_numbers_and_changes_nothing() {
    let w = World::new().await;
    let customer = w.customer(None).await;
    let plan = plan(&w).await;
    fill(&w, customer, 3, "person").await;
    fill(&w, customer, 7, "shared").await;
    fill(&w, customer, 0, "person").await;
    w.sql_with(format!(
        "UPDATE billing.plans SET storage_bytes = 500 * 1048576 WHERE id = '{plan}'"
    ))
    .await;

    // Three people, and two shared mailboxes more than the five that come with the plan.
    let refused = refusal(give(&w, customer, from_platform(plan, 4, 9), true).await);
    assert_eq!(refused.kind, RefusalKind::DoesNotFit);
    assert_eq!(
        fields(&refused),
        [
            "mailboxes",
            "shared_mailboxes",
            "mailbox_size",
            "storage",
            "domains"
        ]
    );
    assert_eq!(refused.fields[0].1, "Mailboxes in use: 5, allowed: 4.");
    assert_eq!(
        refused.fields[2].1,
        "The largest mailbox has 1 GB, allowed: 500 MB for each."
    );
    assert_eq!(
        refused.fields[3].1,
        "All mailboxes together have 10 GB, allowed: 9 GB."
    );
    assert_eq!(limits(&w, customer).await.0, "exempt");
    assert!(actions(&w, customer).await.is_empty());

    for (sql, limit) in [
        ("UPDATE billing.plans SET status = 'retired'", "retired"),
        ("DELETE FROM billing.plans", "no such plan"),
    ] {
        w.sql(sql).await;
        let error = give(&w, customer, from_platform(plan, 50, 50), true)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains(limit), "{error}");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_share_never_goes_beyond_the_total_and_begins_only_when_that_is_paid() {
    let w = World::new().await;
    let t = w.tree().await;
    let (plan, other) = (plan(&w).await, w.customer(Some(t.reseller)).await);
    let share = |mailboxes, gib| Given {
        reseller: Some(t.reseller),
        ..from_platform(plan, mailboxes, gib)
    };
    let without = refusal(give(&w, t.customer, share(1, 1), false).await);
    assert_eq!(without.kind, RefusalKind::NoPlan);

    total(&w, t.reseller, plan, 10, 10).await;
    give(&w, t.customer, share(6, 8), false).await.unwrap();
    let refused = refusal(give(&w, other, share(5, 3), false).await);
    assert_eq!(refused.kind, RefusalKind::LimitReached);
    assert_eq!(
        refused.fields,
        [
            (
                "mailboxes",
                "Mailboxes asked for: 5, possible here: 4. Total: 10, given away: 6.".to_owned()
            ),
            (
                "storage",
                "Storage asked for: 3 GB, possible here: 2 GB. Total: 10 GB, given away: 8 GB."
                    .to_owned()
            ),
        ]
    );
    give(&w, other, share(4, 2), false).await.unwrap();

    w.sql("UPDATE billing.reseller_totals SET blocked_at = now()")
        .await;
    give(&w, other, share(3, 2), false).await.unwrap();
    let grows = refusal(give(&w, other, share(4, 2), false).await);
    assert_eq!(grows.kind, RefusalKind::Unpaid);
    take(&w, other).await;
    let begins = refusal(give(&w, other, share(0, 0), false).await);
    assert_eq!(begins.kind, RefusalKind::Unpaid);
}

/// Otherwise ending the share, or closing and restoring, would free who did not pay.
#[tokio::test]
#[ignore = "needs services"]
async fn a_new_share_does_not_lift_a_block_that_the_platform_had_set() {
    let w = World::new().await;
    let t = w.tree().await;
    let plan = plan(&w).await;
    total(&w, t.reseller, plan, 10, 10).await;
    let share = Given {
        reseller: Some(t.reseller),
        ..from_platform(plan, 5, 5)
    };
    give(&w, t.customer, share, false).await.unwrap();
    // Ended and begun again by the reseller alone: free.
    take(&w, t.customer).await;
    assert_eq!(blocked(&w, t.customer).await, (true, false, false));
    give(&w, t.customer, share, false).await.unwrap();
    assert_eq!(blocked(&w, t.customer).await, (false, false, false));

    block(&w, t.customer).await;
    for _ in 0..2 {
        take(&w, t.customer).await;
        give(&w, t.customer, share, false).await.unwrap();
        assert!(blocked(&w, t.customer).await.0);
    }
    take(&w, t.customer).await;
    give(&w, t.customer, from_platform(plan, 5, 5), true)
        .await
        .unwrap();
    assert_eq!(blocked(&w, t.customer).await, (false, false, false));
}

/// The customer moves while somebody waits for the total of its old reseller.
#[tokio::test]
#[ignore = "needs services"]
async fn the_lock_follows_a_customer_that_moves_meanwhile() {
    let w = World::new().await;
    let t = w.tree().await;
    let mut mover = system(&w).await;
    given::lock(mover.conn(), t.customer, &[t.sibling])
        .await
        .unwrap();
    let waits = async {
        let mut tx = system(&w).await;
        let locked = given::lock(tx.conn(), t.customer, &[]).await.unwrap();
        (tx, locked)
    };
    let moves = async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        sqlx::query("UPDATE customer.customers SET reseller_id = $2 WHERE id = $1")
            .bind(t.customer)
            .bind(t.sibling)
            .execute(mover.conn())
            .await
            .unwrap();
        mover.commit().await.unwrap();
    };
    let ((tx, locked), ()) = tokio::join!(waits, moves);
    assert_eq!(locked.reseller, Some(t.sibling));
    // The total of the new reseller is locked, that of the old one is free again.
    for (reseller, free) in [(t.sibling, false), (t.reseller, true)] {
        let got: bool = sqlx::query_scalar(
            "SELECT pg_try_advisory_xact_lock(hashtextextended('billing.total:' || $1::text, 0))",
        )
        .bind(reseller)
        .fetch_one(&w.root)
        .await
        .unwrap();
        assert_eq!(got, free);
    }
    drop(tx);
}
