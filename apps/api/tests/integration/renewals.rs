//! Subscriptions as time passes: renewed, unpaid, blocked, paid late, and what
//! closing and moving does to them. Time is moved by changing the period.

use std::time::Duration;

use resellermail_api_common::health::HealthCheck;
use resellermail_billing::subscriptions;
use resellermail_billing_worker::BooksCheck;
use resellermail_notifications::Message;
use resellermail_rbac::Db;
use serde_json::{Value, json};
use sqlx::Connection;
use time::Date;
use uuid::Uuid;

use crate::{
    charging::{balance, books_are_right, futures_join},
    matrix::{active_domain, mail_in},
    payments::dies_after,
    wallets::{can_be_invoiced, platform_can_sell},
    world::{Home, Reply, Tree, User, World},
};

/// What the reseller pays the master for a month, and the master the platform,
/// with 18 % tax.
const RESELLER_PAYS: i64 = 30_000;
const MASTER_PAYS: i64 = 23_600;

/// A customer with a subscription, two levels below the platform.
struct Shop {
    w: World,
    t: Tree,
    plan: Uuid,
    boss: User,
}

async fn plan(w: &World, mailboxes: i32) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO billing.plans (id, name, mailboxes, storage_bytes, domains, forwarders,
             aliases, api_access) VALUES ($1, $1::text, $2, 10737418240, 5, 5, 5, false)",
    )
    .bind(id)
    .bind(mailboxes)
    .execute(&w.root)
    .await
    .unwrap();
    id
}

async fn price(w: &World, plan: Uuid, seller: Option<Uuid>, interval: &str, base: i64) {
    sqlx::query(
        "INSERT INTO billing.prices (id, plan_id, interval, seller_id, base_minor,
             extra_mailbox_minor, created_by)
         SELECT gen_random_uuid(), $1, $2, $3, $4, 1000, id FROM identity.users LIMIT 1",
    )
    .bind(plan)
    .bind(interval)
    .bind(seller)
    .bind(base)
    .execute(&w.root)
    .await
    .unwrap();
}

/// A paid month that ends in `days` days.
async fn subscribe(w: &World, customer: Uuid, plan: Uuid, days: i32) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO billing.subscriptions (id, customer_id, plan_id, interval, status,
             period_start, period_end, anchor_day)
         SELECT $1, $2, $3, 'month', 'active', d - 30, d, extract(day FROM d)::smallint
         FROM (SELECT billing.today() + $4 AS d)",
    )
    .bind(id)
    .bind(customer)
    .bind(plan)
    .bind(days)
    .execute(&w.root)
    .await
    .unwrap();
    sqlx::query("UPDATE customer.customers SET billing_exempt = false WHERE id = $1")
        .bind(customer)
        .execute(&w.root)
        .await
        .unwrap();
    id
}

async fn shop() -> Shop {
    let w = World::new().await;
    let t = w.tree().await;
    let boss = w.user(Home::Platform, "SUPER_ADMIN").await;
    can_be_invoiced(&w, t.master).await;
    let plan = plan(&w, 5).await;
    price(&w, plan, None, "month", 20_000).await;
    price(&w, plan, Some(t.master), "month", RESELLER_PAYS).await;
    Shop { w, t, plan, boss }
}

/// Days until the end of the period; negative afterwards. The day of a message
/// moves along, as if this much time had passed.
async fn ends_in(w: &World, subscription: Uuid, days: i32) {
    sqlx::query(
        "UPDATE billing.subscriptions
         SET period_start = billing.today() + $2 - 30, period_end = billing.today() + $2,
             anchor_day = extract(day FROM billing.today() + $2),
             next_run_at = now(), leased_until = NULL,
             notices = ARRAY(
                 SELECT CASE WHEN n LIKE '%:%' THEN split_part(n, ':', 1) || ':' ||
                     (split_part(n, ':', 2)::date + (billing.today() + $2 - period_end))
                     ELSE n END
                 FROM unnest(notices) n)
         WHERE id = $1",
    )
    .bind(subscription)
    .bind(days)
    .execute(&w.root)
    .await
    .unwrap();
}

/// Everything that is due now, and the messages about it, as if there was a day
/// between two calls.
async fn run(w: &World) {
    renew(w).await;
    later(w, "1 day").await;
    summarize(w).await;
}

async fn renew(w: &World) {
    let worker = w.billing_worker();
    for _ in 0..200 {
        if !worker.renew_once().await.unwrap() {
            return;
        }
    }
    panic!("the worker finds no end");
}

/// Lets time pass for what resellers are told.
async fn later(w: &World, time: &str) {
    let mut tx = w.root.begin().await.unwrap();
    // Like the worker, which writes one summary at a time. Without it, both change the same
    // rows in a different order: that was the deadlock seen here now and then.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('billing.summaries', 0))")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE billing.summary_entries SET created_at = created_at - $1::text::interval,
             sent_at = sent_at - $1::text::interval",
    )
    .bind(time)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

async fn summarize(w: &World) {
    let worker = w.billing_worker();
    while worker.summary_once().await.unwrap() {}
}

async fn fill(w: &World, reseller: Uuid, amount: i64) {
    let mut tx = Db::new(w.app.clone()).begin_system().await.unwrap();
    let entry = resellermail_billing::wallet::Entry {
        kind: resellermail_billing::wallet::EntryKind::TopUp,
        amount,
        reference: &Uuid::now_v7().to_string(),
        description: "Test",
        actor: None,
    };
    resellermail_billing::wallet::post(tx.conn(), reseller, &entry)
        .await
        .unwrap();
    resellermail_billing::renew::wake(tx.conn(), reseller)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

#[derive(Debug, PartialEq, Eq, sqlx::FromRow)]
struct State {
    status: String,
    period_start: Date,
    period_end: Date,
    plan_id: Uuid,
    blocked: bool,
    owed: i16,
    last_error: Option<String>,
}

async fn state(w: &World, subscription: Uuid) -> State {
    sqlx::query_as(
        "SELECT s.status, period_start, period_end, plan_id, last_error,
                billing_blocked_at IS NOT NULL AS blocked, billing_owed_days AS owed
         FROM billing.subscriptions s JOIN customer.customers c ON c.id = customer_id
         WHERE s.id = $1",
    )
    .bind(subscription)
    .fetch_one(&w.root)
    .await
    .unwrap()
}

async fn today(w: &World) -> Date {
    sqlx::query_scalar("SELECT billing.today()")
        .fetch_one(&w.root)
        .await
        .unwrap()
}

/// `kind buyer net` of every charge, in order.
async fn charges(w: &World, subscription: Uuid) -> Vec<(String, Option<Uuid>, i64)> {
    sqlx::query_as(
        "SELECT kind, buyer_reseller_id, net_minor FROM billing.charges
         WHERE subscription_id = $1 ORDER BY id",
    )
    .bind(subscription)
    .fetch_all(&w.root)
    .await
    .unwrap()
}

fn subjects(messages: &[Message]) -> Vec<(&str, &str)> {
    let mut list: Vec<_> = messages
        .iter()
        .map(|message| (message.to.as_str(), message.subject.as_str()))
        .collect();
    list.sort_unstable();
    list
}

const SOON: &str = "A mail subscription is renewed soon";
const FAILED: &str = "A mail subscription could not be renewed";
const LAST_DAY: &str = "Mailboxes are blocked tomorrow";
const BLOCKED: &str = "Mailboxes were blocked";
const RENEWED: &str = "A mail subscription was renewed";
const NO_CHANGE: &str = "A change of plan was not possible";

async fn post(w: &World, token: &str, path: &str, body: Value) -> Reply {
    w.post(&format!("/api/v1/{path}"), body)
        .header("idempotency-key", &Uuid::now_v7().to_string())
        .token(token)
        .send()
        .await
}

// Renewing ---------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn a_renewal_charges_every_level_once() {
    let Shop { w, t, plan, .. } = shop().await;
    fill(&w, t.reseller, 100_000).await;
    fill(&w, t.master, 100_000).await;
    let id = subscribe(&w, t.customer, plan, 0).await;
    let before = state(&w, id).await;
    // Several workers at once, twice, and once more with a lease that ended.
    for _ in 0..2 {
        futures_join((0..4).map(|_| run(&w))).await;
        w.sql("UPDATE billing.subscriptions SET next_run_at = now(), leased_until = NULL")
            .await;
    }
    run(&w).await;
    let after = state(&w, id).await;
    assert_eq!(after.status, "active");
    assert_eq!(after.period_start, before.period_end);
    let days = (after.period_end - after.period_start).whole_days();
    assert!((28..=31).contains(&days), "{after:?}");
    assert_eq!(balance(&w, t.reseller).await, 100_000 - RESELLER_PAYS);
    assert_eq!(balance(&w, t.master).await, 100_000 - MASTER_PAYS);
    assert_eq!(
        charges(&w, id).await,
        [
            ("renewal".into(), Some(t.reseller), RESELLER_PAYS),
            ("renewal".into(), Some(t.master), 20_000),
        ]
    );
    books_are_right(&w).await;
    assert!(w.audited("subscription.renewed", id).await);
    // The entry moves along with the customer.
    let detail: String = sqlx::query_scalar(
        "SELECT detail::text FROM audit.audit_logs WHERE action = 'subscription.renewed'",
    )
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert!(!detail.contains("minor") && !detail.contains(&t.reseller.to_string()));
    // Nothing happened that needs a message.
    assert!(w.deliver().await.is_empty());
}

/// The lease of a worker that hangs ends while it still works.
#[tokio::test]
#[ignore = "needs services"]
async fn two_steps_on_the_same_renewal_charge_once() {
    let Shop { w, t, plan, .. } = shop().await;
    fill(&w, t.reseller, 100_000).await;
    fill(&w, t.master, 100_000).await;
    let id = subscribe(&w, t.customer, plan, 0).await;
    let mut other = sqlx::PgConnection::connect_with(&w.root.connect_options())
        .await
        .unwrap();
    let mut held = other.begin().await.unwrap();
    sqlx::query("SELECT FROM customer.customers WHERE id = $1 FOR UPDATE")
        .bind(t.customer)
        .execute(&mut *held)
        .await
        .unwrap();
    let (first, second) = (w.billing_worker(), w.billing_worker());
    let late = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        w.sql("UPDATE billing.subscriptions SET leased_until = NULL")
            .await;
        second.renew_once().await.unwrap()
    };
    let release = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        held.commit().await.unwrap();
    };
    let (first, second, ()) = tokio::join!(first.renew_once(), late, release);
    assert!(first.unwrap() && second, "both had a claim");
    run(&w).await;
    assert_eq!(charges(&w, id).await.len(), 2);
    assert_eq!(balance(&w, t.reseller).await, 100_000 - RESELLER_PAYS);
}

/// Killed while it waits at each table that a renewal touches: nothing is left
/// behind, and the next worker does the work once.
#[tokio::test]
#[ignore = "needs services"]
async fn a_renewal_survives_a_killed_worker() {
    let Shop { w, t, plan, .. } = shop().await;
    let id = subscribe(&w, t.customer, plan, 0).await;
    // Fails first, so that the renewal also sends a message.
    run(&w).await;
    fill(&w, t.reseller, 100_000).await;
    fill(&w, t.master, 100_000).await;
    let before = state(&w, id).await;
    for table in [
        "customer.customers",
        "billing.subscriptions",
        "reseller.resellers",
        "reseller.reseller_wallets",
        "billing.charges",
        "reseller.wallet_ledger",
        "billing.subscription_prices",
        "audit.audit_logs",
        "billing.summary_entries",
    ] {
        w.sql("UPDATE billing.subscriptions SET next_run_at = now(), leased_until = NULL")
            .await;
        // Lets the claim through, but none of the following.
        let mut other = sqlx::PgConnection::connect_with(&w.root.connect_options())
            .await
            .unwrap();
        let mut held = other.begin().await.unwrap();
        let worker = w.billing_worker();
        if table == "billing.subscriptions" {
            // It cannot even claim.
            let lock = "LOCK TABLE billing.subscriptions IN EXCLUSIVE MODE";
            sqlx::query(lock).execute(&mut *held).await.unwrap();
        } else if table == "customer.customers" {
            // The claim reads this table as well, so only the row.
            let lock = "SELECT FROM customer.customers WHERE id = $1 FOR UPDATE";
            let query = sqlx::query(lock).bind(t.customer);
            query.execute(&mut *held).await.unwrap();
        } else {
            let lock = format!("LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE");
            sqlx::query(sqlx::AssertSqlSafe(lock))
                .execute(&mut *held)
                .await
                .unwrap();
        }
        let step = tokio::time::timeout(Duration::from_millis(400), worker.renew_once());
        assert!(step.await.is_err(), "{table}: the worker finished");
        held.rollback().await.unwrap();
        // The connection rolls back on its own time.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(state(&w, id).await, before, "{table}");
        assert_eq!(balance(&w, t.reseller).await, 100_000, "{table}");
        if table != "billing.subscriptions" {
            assert!(!w.billing_worker().renew_once().await.unwrap(), "{table}");
        }
    }
    w.sql("UPDATE billing.subscriptions SET leased_until = now()")
        .await;
    run(&w).await;
    assert_eq!(state(&w, id).await.status, "active");
    assert_eq!(charges(&w, id).await.len(), 2);
    assert_eq!(balance(&w, t.reseller).await, 100_000 - RESELLER_PAYS);
    books_are_right(&w).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn what_was_ordered_for_the_next_period_applies_if_it_fits() {
    let Shop { w, t, plan, .. } = shop().await;
    fill(&w, t.reseller, 1_000_000).await;
    fill(&w, t.master, 1_000_000).await;
    let small = crate::renewals::plan(&w, 1).await;
    let order = async |id: Uuid, plan: Uuid, interval: &str, extra: i32| {
        sqlx::query(
            "UPDATE billing.subscriptions SET next_plan_id = $2, next_interval = $3,
                 next_extra_mailboxes = $4 WHERE id = $1",
        )
        .bind(id)
        .bind(plan)
        .bind(interval)
        .bind(extra)
        .execute(&w.root)
        .await
        .unwrap();
    };
    let id = subscribe(&w, t.customer, plan, 0).await;
    let node = w.check_node().await;
    let domain = active_domain(&w, t.customer, node).await;
    mail_in(&w, t.customer, domain).await;
    let domain = active_domain(&w, t.customer, node).await;
    mail_in(&w, t.customer, domain).await;

    // Not for sale, then too small, then with a mailbox more.
    order(id, small, "month", 1).await;
    run(&w).await;
    assert_eq!(state(&w, id).await.plan_id, plan);
    assert_eq!(
        subjects(&w.deliver().await),
        [(t.reseller_admin.email.as_str(), NO_CHANGE)]
    );
    price(&w, small, None, "month", 1000).await;
    price(&w, small, Some(t.master), "month", 2000).await;
    ends_in(&w, id, 0).await;
    order(id, small, "month", 0).await;
    run(&w).await;
    assert_eq!(state(&w, id).await.plan_id, plan);
    assert_eq!(w.deliver().await.len(), 1);
    let before = balance(&w, t.reseller).await;
    ends_in(&w, id, -1).await;
    order(id, small, "month", 1).await;
    run(&w).await;
    assert_eq!(state(&w, id).await.plan_id, small);
    assert_eq!(balance(&w, t.reseller).await, before - 3000);
    assert!(w.deliver().await.is_empty());
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_cancelled_subscription_ends_with_its_period() {
    let Shop { w, t, plan, .. } = shop().await;
    fill(&w, t.reseller, 100_000).await;
    fill(&w, t.master, 100_000).await;
    let id = subscribe(&w, t.customer, plan, 1).await;
    w.sql("UPDATE billing.subscriptions SET cancel_at_period_end = true")
        .await;
    run(&w).await;
    assert_eq!(state(&w, id).await.status, "active");
    // The worker comes three days late. That is not the customer's debt.
    ends_in(&w, id, -3).await;
    run(&w).await;
    let after = state(&w, id).await;
    assert_eq!((after.status.as_str(), after.blocked), ("ended", true));
    assert_eq!(after.owed, 0);
    assert!(charges(&w, id).await.is_empty());
    assert_eq!(balance(&w, t.reseller).await, 100_000);
}

// Unpaid -----------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn unpaid_goes_on_for_seven_days_and_is_then_blocked() {
    let Shop { w, t, plan, .. } = shop().await;
    let admin = t.reseller_admin.email.clone();
    let id = subscribe(&w, t.customer, plan, 9).await;
    let node = w.check_node().await;
    let domain = active_domain(&w, t.customer, node).await;
    let mail = mail_in(&w, t.customer, domain).await;
    let access = async || -> String {
        sqlx::query_scalar("SELECT access FROM mail.mailbox_details WHERE id = $1")
            .bind(mail.mailbox)
            .fetch_one(&w.root)
            .await
            .unwrap()
    };
    let open = access().await;
    for left in (-9..=9).rev() {
        ends_in(&w, id, left).await;
        run(&w).await;
        run(&w).await;
        let now = state(&w, id).await;
        let expected = match left {
            1.. => "active",
            -6..=0 => "grace",
            _ => "blocked",
        };
        assert_eq!(now.status, expected, "{left}");
        assert_eq!(now.blocked, left <= -7, "{left}");
        assert_eq!(access().await == open, left > -7, "{left}");
        let sent = w.deliver().await;
        let subject = match left {
            7 | 1 => Some(SOON),
            0 => Some(FAILED),
            -6 => Some(LAST_DAY),
            -7 => Some(BLOCKED),
            _ => None,
        };
        let expected: Vec<_> = subject
            .into_iter()
            .map(|subject| (admin.as_str(), subject))
            .collect();
        assert_eq!(subjects(&sent), expected, "{left}");
    }
    for action in ["subscription.unpaid", "subscription.blocked"] {
        assert!(w.audited(action, id).await, "{action}");
    }
    assert!(charges(&w, id).await.is_empty());
}

/// The next visit is due when something happens, not before and not after.
#[tokio::test]
#[ignore = "needs services"]
async fn the_next_visit_is_due_at_midnight_in_india() {
    let Shop { w, t, plan, .. } = shop().await;
    let id = subscribe(&w, t.customer, plan, 20).await;
    let due_in = async || -> i32 {
        sqlx::query_scalar(
            "SELECT (next_run_at AT TIME ZONE 'Asia/Kolkata')::date - billing.today()
             FROM billing.subscriptions
             WHERE id = $1 AND (next_run_at AT TIME ZONE 'Asia/Kolkata')::time = '00:00'",
        )
        .bind(id)
        .fetch_one(&w.root)
        .await
        .unwrap()
    };
    for (left, next) in [(20, 13), (8, 1), (7, 6), (2, 1), (1, 1)] {
        ends_in(&w, id, left).await;
        run(&w).await;
        assert_eq!(due_in().await, next, "{left}");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn paid_within_seven_days_the_period_follows_without_a_gap() {
    let Shop { w, t, plan, .. } = shop().await;
    for late in [0, 1, 6] {
        let customer = w.customer(Some(t.reseller)).await;
        let id = subscribe(&w, customer, plan, -late).await;
        let start = balance(&w, t.reseller).await;
        run(&w).await;
        let unpaid = state(&w, id).await;
        assert_eq!((unpaid.status.as_str(), unpaid.blocked), ("grace", false));
        assert_eq!(unpaid.last_error.as_deref(), Some("balance"));
        w.deliver().await;
        // One of two wallets is not enough, and charges neither.
        fill(&w, t.reseller, RESELLER_PAYS).await;
        run(&w).await;
        assert_eq!(state(&w, id).await.status, "grace");
        assert_eq!(balance(&w, t.reseller).await, start + RESELLER_PAYS);
        fill(&w, t.master, MASTER_PAYS).await;
        run(&w).await;
        let paid = state(&w, id).await;
        assert_eq!(paid.status, "active", "{late}");
        assert_eq!(paid.period_start, unpaid.period_end);
        assert_eq!(charges(&w, id).await.len(), 2);
        assert_eq!(balance(&w, t.reseller).await, start);
        assert_eq!(
            subjects(&w.deliver().await),
            [(t.reseller_admin.email.as_str(), RENEWED)]
        );
    }
    books_are_right(&w).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn paid_after_the_block_the_seven_days_are_charged_as_well() {
    let Shop { w, t, plan, .. } = shop().await;
    let id = subscribe(&w, t.customer, plan, -6).await;
    run(&w).await;
    ends_in(&w, id, -7).await;
    run(&w).await;
    assert_eq!(state(&w, id).await.status, "blocked");
    // Blocked days cost nothing, however many there are.
    ends_in(&w, id, -20).await;
    let end = state(&w, id).await.period_end;
    let unpaid_month = sqlx::query_scalar::<_, i32>("SELECT ($1 + interval '1 month')::date - $1")
        .bind(end)
        .fetch_one(&w.root)
        .await
        .unwrap();
    fill(&w, t.master, 100_000).await;
    w.deliver().await;
    fill(&w, t.reseller, 100_000).await;
    run(&w).await;
    let paid = state(&w, id).await;
    assert_eq!((paid.status.as_str(), paid.blocked), ("active", false));
    assert_eq!(paid.period_start, today(&w).await);
    let week =
        |month: i64| (month * 7 * 2 + i64::from(unpaid_month)) / (2 * i64::from(unpaid_month));
    let mut booked = charges(&w, id).await;
    booked.sort();
    let mut expected = vec![
        ("grace".to_owned(), Some(t.reseller), week(RESELLER_PAYS)),
        ("grace".to_owned(), Some(t.master), week(20_000)),
        ("start".to_owned(), Some(t.reseller), RESELLER_PAYS),
        ("start".to_owned(), Some(t.master), 20_000),
    ];
    expected.sort();
    assert_eq!(booked, expected);
    assert_eq!(
        balance(&w, t.reseller).await,
        100_000 - RESELLER_PAYS - week(RESELLER_PAYS)
    );
    assert_eq!(w.deliver().await.len(), 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn payment_lifts_no_block_for_abuse() {
    let Shop { w, t, plan, .. } = shop().await;
    let id = subscribe(&w, t.customer, plan, -6).await;
    run(&w).await;
    ends_in(&w, id, -7).await;
    run(&w).await;
    w.sql(
        "UPDATE customer.customers SET status = 'suspended', suspension_reason = 'abuse',
             status_rank = 100 WHERE billing_blocked_at IS NOT NULL",
    )
    .await;
    fill(&w, t.master, 100_000).await;
    fill(&w, t.reseller, 100_000).await;
    run(&w).await;
    assert!(!state(&w, id).await.blocked);
    let kept: (String, Option<String>) =
        sqlx::query_as("SELECT status, suspension_reason FROM customer.customers WHERE id = $1")
            .bind(t.customer)
            .fetch_one(&w.root)
            .await
            .unwrap();
    assert_eq!(kept, ("suspended".into(), Some("abuse".into())));
}

#[tokio::test]
#[ignore = "needs services"]
async fn each_level_only_learns_what_it_can_solve() {
    let Shop { w, t, plan, .. } = shop().await;
    fill(&w, t.reseller, 100_000).await;
    let id = subscribe(&w, t.customer, plan, 0).await;
    run(&w).await;
    let sent = w.deliver().await;
    let mut expected = [
        (t.master_admin.email.as_str(), FAILED),
        (t.reseller_admin.email.as_str(), FAILED),
    ];
    expected.sort_unstable();
    assert_eq!(subjects(&sent), expected);
    let to = |user: &User| {
        sent.iter()
            .find(|m| m.to == user.email)
            .unwrap()
            .text
            .clone()
    };
    assert!(to(&t.master_admin).contains("balance of your wallet"));
    assert!(to(&t.reseller_admin).contains("ask your seller"));
    assert!(!to(&t.reseller_admin).contains("balance"));

    // The master has no price any more. A suspended reseller changes nothing.
    fill(&w, t.master, 100_000).await;
    w.sql(
        "UPDATE billing.prices SET ended_at = now() WHERE seller_id IS NOT NULL;
         UPDATE reseller.resellers SET status = 'suspended', suspension_reason = 'admin'
         WHERE kind = 'reseller'",
    )
    .await;
    run(&w).await;
    let unpaid = state(&w, id).await;
    assert_eq!(unpaid.status, "grace");
    assert_eq!(unpaid.last_error.as_deref(), Some("price"));
    price(&w, plan, Some(t.master), "month", 40_000).await;
    w.sql("UPDATE billing.subscriptions SET next_run_at = now()")
        .await;
    run(&w).await;
    assert_eq!(state(&w, id).await.status, "active");
    assert_eq!(balance(&w, t.reseller).await, 60_000);
}

// Downtime -----------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn after_months_without_a_worker_every_period_is_charged_once() {
    let Shop { w, t, plan, .. } = shop().await;
    fill(&w, t.reseller, 1_000_000).await;
    fill(&w, t.master, 1_000_000).await;
    let id = subscribe(&w, t.customer, plan, -70).await;
    let first = state(&w, id).await.period_end;
    futures_join((0..3).map(|_| run(&w))).await;
    let now = state(&w, id).await;
    assert_eq!(now.status, "active");
    assert!(now.period_start <= today(&w).await && today(&w).await < now.period_end);
    let periods: Vec<(Date, Date)> = sqlx::query_as(
        "SELECT period_start, period_end FROM billing.charges
         WHERE buyer_reseller_id = $1 ORDER BY id",
    )
    .bind(t.reseller)
    .fetch_all(&w.root)
    .await
    .unwrap();
    assert_eq!(periods.len(), 3);
    assert_eq!(periods[0].0, first);
    assert!(periods.windows(2).all(|pair| pair[0].1 == pair[1].0));
    assert_eq!(balance(&w, t.reseller).await, 1_000_000 - 3 * RESELLER_PAYS);
    books_are_right(&w).await;
}

/// The next visit is an hour after the message, still on the same day.
#[tokio::test]
#[ignore = "needs services"]
async fn after_a_downtime_nobody_is_blocked_on_the_day_of_the_warning() {
    let Shop { w, t, plan, .. } = shop().await;
    let id = subscribe(&w, t.customer, plan, -20).await;
    for _ in 0..3 {
        run(&w).await;
        let now = state(&w, id).await;
        assert_eq!((now.status.as_str(), now.blocked), ("grace", false));
        w.sql("UPDATE billing.subscriptions SET next_run_at = now()")
            .await;
    }
    assert_eq!(
        subjects(&w.deliver().await),
        [(t.reseller_admin.email.as_str(), LAST_DAY)]
    );
    ends_in(&w, id, -21).await;
    run(&w).await;
    let now = state(&w, id).await;
    assert_eq!((now.status.as_str(), now.blocked), ("blocked", true));
    assert_eq!(
        subjects(&w.deliver().await),
        [(t.reseller_admin.email.as_str(), BLOCKED)]
    );
}

/// Nobody is blocked without a message the day before.
#[tokio::test]
#[ignore = "needs services"]
async fn after_a_downtime_the_block_waits_for_a_warning() {
    let Shop { w, t, plan, .. } = shop().await;
    let id = subscribe(&w, t.customer, plan, -12).await;
    run(&w).await;
    assert_eq!(state(&w, id).await.status, "grace");
    assert_eq!(
        subjects(&w.deliver().await),
        [(t.reseller_admin.email.as_str(), LAST_DAY)]
    );
    ends_in(&w, id, -13).await;
    run(&w).await;
    assert_eq!(state(&w, id).await.status, "blocked");
    // More than the 7 days is never owed.
    let mut tx = Db::new(w.app.clone()).begin_system().await.unwrap();
    let day = today(&w).await;
    subscriptions::end(tx.conn(), id, day).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(state(&w, id).await.owed, 7);
}

// A wrong clock ------------------------------------------------------------------

/// What the billing worker does because of the time, except for the money of [`renew`].
async fn other_work(w: &World) {
    let worker = w.billing_worker();
    while worker.forget_once().await.unwrap() {}
    while worker.invoice_once().await.unwrap() {}
}

/// Everything off for two days, or a clock that is wrong by as much. Then the three days of
/// waiting, and then each thing happens once, and for the right days.
#[tokio::test]
#[ignore = "needs services"]
async fn nobody_pays_or_is_blocked_while_the_clock_may_be_wrong() {
    let s = shop().await;
    let Shop { w, t, plan, .. } = &s;
    fill(w, t.reseller, 100_000).await;
    fill(w, t.master, 100_000).await;
    let another = async || w.customer(Some(t.reseller)).await;
    let mut all = Vec::new();
    for days in [0, 0, 5, -7] {
        all.push(subscribe(w, another().await, *plan, days).await);
    }
    let [renewed, cancelled, warned, unpaid] = all[..] else {
        panic!("four of them");
    };
    // The last day was told yesterday, and there is no price that it could be paid with.
    let other_plan = self::plan(w, 5).await;
    sqlx::query(
        "UPDATE billing.subscriptions SET status = 'grace', plan_id = $2,
             notices = ARRAY['failed', 'last_day:' || billing.today() - 1] WHERE id = $1",
    )
    .bind(unpaid)
    .bind(other_plan)
    .execute(&w.root)
    .await
    .unwrap();
    sqlx::query("UPDATE billing.subscriptions SET cancel_at_period_end = true WHERE id = $1")
        .bind(cancelled)
        .execute(&w.root)
        .await
        .unwrap();
    let (order, _) = first_order(&s, 15, "expired").await;
    let first = state(w, renewed).await.period_end;
    let status = async |id| -> String {
        sqlx::query_scalar("SELECT status FROM billing.subscriptions WHERE id = $1")
            .bind(id)
            .fetch_one(&w.root)
            .await
            .unwrap()
    };

    w.clock_moves("2 days").await;
    for when in ["before the first look", "while it waits"] {
        run(w).await;
        other_work(w).await;
        for (id, before) in [
            (renewed, "active"),
            (cancelled, "active"),
            (warned, "active"),
            (unpaid, "grace"),
            (order, "pending"),
        ] {
            assert_eq!(status(id).await, before, "{when}");
        }
        assert_eq!(state(w, renewed).await.period_end, first, "{when}");
        assert_eq!(balance(w, t.reseller).await, 100_000, "{when}");
        assert!(w.deliver().await.is_empty(), "{when}");
        w.look_at_clock().await;
    }

    // Three days later.
    w.sql(
        "UPDATE billing.subscriptions SET period_start = period_start - 3,
             period_end = period_end - 3, next_run_at = next_run_at - interval '3 days',
             anchor_day = coalesce(extract(day FROM period_end - 3)::smallint, anchor_day)",
    )
    .await;
    let first = state(w, renewed).await.period_end;
    w.waiting_is_over().await;
    for _ in 0..2 {
        futures_join((0..3).map(|_| run(w))).await;
        other_work(w).await;
        w.sql("UPDATE billing.subscriptions SET next_run_at = now()")
            .await;
    }
    let now = state(w, renewed).await;
    assert_eq!((now.status.as_str(), now.period_start), ("active", first));
    // For the reseller and for the master, once each.
    assert_eq!(charges(w, renewed).await.len(), 2);
    assert_eq!(balance(w, t.reseller).await, 100_000 - RESELLER_PAYS);
    assert_eq!(balance(w, t.master).await, 100_000 - MASTER_PAYS);
    assert_eq!(status(cancelled).await, "ended");
    assert_eq!(state(w, unpaid).await.status, "blocked");
    assert_eq!(status(order).await, "ended");
    books_are_right(w).await;
}

/// The clock can jump between two transactions of a worker. Each of them has to ask.
#[tokio::test]
#[ignore = "needs services"]
async fn a_renewal_that_has_begun_stops_when_the_clock_jumps() {
    let Shop { w, t, plan, .. } = shop().await;
    fill(&w, t.reseller, 100_000).await;
    fill(&w, t.master, 100_000).await;
    let id = subscribe(&w, t.customer, plan, 0).await;
    // The worker has taken it and waits for the customer.
    let mut other = w.root.begin().await.unwrap();
    sqlx::query("SELECT id FROM customer.customers WHERE id = $1 FOR UPDATE")
        .bind(t.customer)
        .execute(&mut *other)
        .await
        .unwrap();
    let worker = w.billing_worker();
    let visit = tokio::spawn(async move { worker.renew_once().await.unwrap() });
    let taken =
        "SELECT count(*) FROM billing.subscriptions WHERE id = $1 AND leased_until IS NOT NULL";
    while w.count(taken, id).await == 0 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    w.clock_jumps().await;
    other.commit().await.unwrap();
    assert!(visit.await.unwrap());
    assert_eq!(balance(&w, t.reseller).await, 100_000);
    // It is free again, and still due.
    assert_eq!(w.count(taken, id).await, 0);
    w.look_at_clock().await;
    w.waiting_is_over().await;
    renew(&w).await;
    assert_eq!(balance(&w, t.reseller).await, 100_000 - RESELLER_PAYS);
}

#[tokio::test]
#[ignore = "needs services"]
async fn invoices_wait_for_the_clock() {
    let Shop { w, t, plan, .. } = shop().await;
    fill(&w, t.reseller, 100_000).await;
    fill(&w, t.master, 100_000).await;
    subscribe(&w, t.customer, plan, 0).await;
    renew(&w).await;
    w.sql("UPDATE billing.charges SET created_at = created_at - interval '40 days'")
        .await;
    let invoices = "SELECT count(*) FROM billing.documents WHERE buyer_reseller_id = $1";
    w.clock_jumps().await;
    other_work(&w).await;
    w.look_at_clock().await;
    other_work(&w).await;
    assert_eq!(w.count(invoices, t.master).await, 0);
    w.waiting_is_over().await;
    other_work(&w).await;
    assert_eq!(w.count(invoices, t.master).await, 1);
}

/// Money that somebody pays in counts at once, for what was unpaid before.
#[tokio::test]
#[ignore = "needs services"]
async fn what_a_person_pays_counts_while_the_clock_may_be_wrong() {
    let Shop { w, t, plan, .. } = shop().await;
    fill(&w, t.master, 1_000_000).await;
    let grace = subscribe(&w, t.customer, plan, -2).await;
    let other = w.customer(Some(t.reseller)).await;
    let blocked = subscribe(&w, other, plan, -20).await;
    run(&w).await;
    ends_in(&w, blocked, -21).await;
    run(&w).await;
    assert_eq!(state(&w, grace).await.status, "grace");
    assert_eq!(state(&w, blocked).await.status, "blocked");
    let first = state(&w, grace).await.period_end;

    w.clock_moves("2 days").await;
    w.look_at_clock().await;
    fill(&w, t.reseller, 200_000).await;
    renew(&w).await;
    let now = state(&w, grace).await;
    assert_eq!((now.status.as_str(), now.period_start), ("active", first));
    let now = state(&w, blocked).await;
    assert_eq!((now.status.as_str(), now.blocked), ("active", false));
    assert_eq!(now.period_start, today(&w).await);
    books_are_right(&w).await;
}

// Customers right below the platform ---------------------------------------------

async fn direct() -> (Shop, Uuid, User, Uuid) {
    let shop = shop().await;
    let w = &shop.w;
    let customer = w.customer(None).await;
    let admin = w.user(Home::Customer(customer), "CUSTOMER_ADMIN").await;
    sqlx::query(
        "INSERT INTO billing.profiles (id, customer_id, legal_name, address, state_code)
         VALUES (gen_random_uuid(), $1, 'C', 'Street 3', '29')",
    )
    .bind(customer)
    .execute(&w.root)
    .await
    .unwrap();
    let id = subscribe(w, customer, shop.plan, 8).await;
    (shop, customer, admin, id)
}

async fn requests(w: &World, subscription: Uuid) -> Vec<(Uuid, String, i64)> {
    sqlx::query_as(
        "SELECT id, status, amount_minor FROM billing.payment_requests
         WHERE subscription_id = $1 ORDER BY id",
    )
    .bind(subscription)
    .fetch_all(&w.root)
    .await
    .unwrap()
}

async fn pay(w: &World, request: Uuid) -> bool {
    let mut tx = Db::new(w.app.clone()).begin_system().await.unwrap();
    let applied = subscriptions::paid(tx.conn(), request).await.unwrap();
    tx.commit().await.unwrap();
    applied
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_direct_customer_is_asked_seven_days_before() {
    let (Shop { w, .. }, _, admin, id) = direct().await;
    run(&w).await;
    assert!(requests(&w, id).await.is_empty());
    for left in [7, 6, 1, 0, -1] {
        ends_in(&w, id, left).await;
        run(&w).await;
        let asked = requests(&w, id).await;
        assert_eq!(asked.len(), 1, "{left}");
        assert_eq!((asked[0].1.as_str(), asked[0].2), ("creating", 23_600));
    }
    let to = admin.email.as_str();
    let mut expected = [(to, SOON), (to, SOON), (to, FAILED)];
    expected.sort_unstable();
    assert_eq!(subjects(&w.deliver().await), expected);
    // One that ran out is replaced.
    w.sql("UPDATE billing.payment_requests SET status = 'expired'")
        .await;
    w.sql("UPDATE billing.subscriptions SET next_run_at = now()")
        .await;
    run(&w).await;
    let asked = requests(&w, id).await;
    assert_eq!(asked.len(), 2);
    let end = state(&w, id).await.period_end;
    assert!(pay(&w, asked[1].0).await);
    run(&w).await;
    let paid = state(&w, id).await;
    assert_eq!((paid.status.as_str(), paid.period_start), ("active", end));
    assert_eq!(charges(&w, id).await, [("renewal".into(), None, 20_000)]);
    assert_eq!(requests(&w, id).await.len(), 2);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_link_for_the_renewal_is_worth_nothing_after_the_block() {
    let (Shop { w, .. }, _, _, id) = direct().await;
    ends_in(&w, id, -6).await;
    run(&w).await;
    // One day more, because the payment may have been overlooked.
    for (left, status) in [(-7, "grace"), (-8, "blocked")] {
        ends_in(&w, id, left).await;
        run(&w).await;
        assert_eq!(state(&w, id).await.status, status);
    }
    let now = state(&w, id).await;
    assert!(now.blocked);
    let asked = requests(&w, id).await;
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].1, "cancelling");
    assert!(!pay(&w, asked[0].0).await);
    assert_eq!(state(&w, id).await, now);
    assert!(charges(&w, id).await.is_empty());
}

/// A direct customer with a link that can be paid, on the last day.
async fn last_day_with_link() -> (Shop, Uuid, Uuid) {
    let (shop, _, _, id) = direct().await;
    ends_in(&shop.w, id, -6).await;
    run(&shop.w).await;
    shop.w.work_on_payments().await;
    let asked = requests(&shop.w, id).await;
    assert_eq!((asked.len(), asked[0].1.as_str()), (1, "open"));
    (shop, id, asked[0].0)
}

async fn visit_again(w: &World) {
    w.sql("UPDATE billing.subscriptions SET next_run_at = now()")
        .await;
    run(w).await;
}

/// Neither blocked nor paid back, although nobody told us of the payment.
#[tokio::test]
#[ignore = "needs services"]
async fn paid_on_the_last_day_counts_even_if_the_notification_is_lost() {
    let (Shop { w, .. }, id, request) = last_day_with_link().await;
    w.razorpay.pay(request);
    ends_in(&w, id, -7).await;
    let end = state(&w, id).await.period_end;
    run(&w).await;
    assert_eq!(state(&w, id).await.status, "grace");
    // The question is due now, not only after its usual pause.
    w.work_on_payments().await;
    run(&w).await;
    let now = state(&w, id).await;
    assert_eq!((now.status.as_str(), now.blocked), ("active", false));
    assert_eq!(now.period_start, end);
    assert_eq!(requests(&w, id).await[0].1, "paid");
    let refunds: i64 = sqlx::query_scalar("SELECT count(*) FROM billing.refunds")
        .fetch_one(&w.root)
        .await
        .unwrap();
    assert_eq!(refunds, 0);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_link_that_expires_unpaid_ends_in_the_block() {
    let (Shop { w, .. }, id, _) = last_day_with_link().await;
    ends_in(&w, id, -7).await;
    w.sql("UPDATE billing.payment_requests SET expires_at = now() - interval '1 hour'")
        .await;
    run(&w).await;
    assert_eq!(state(&w, id).await.status, "grace");
    w.work_on_payments().await;
    visit_again(&w).await;
    let now = state(&w, id).await;
    assert_eq!((now.status.as_str(), now.blocked), ("blocked", true));
    // After the deadline nobody is asked again.
    let asked = requests(&w, id).await;
    assert_eq!((asked.len(), asked[0].1.as_str()), (1, "expired"));
}

/// Without an answer from the provider nobody goes on for free for ever.
#[tokio::test]
#[ignore = "needs services"]
async fn an_outage_of_the_provider_puts_the_block_off_by_one_day() {
    let (Shop { w, .. }, id, _) = last_day_with_link().await;
    ends_in(&w, id, -7).await;
    for _ in 0..3 {
        visit_again(&w).await;
        assert_eq!(state(&w, id).await.status, "grace");
    }
    assert_eq!(requests(&w, id).await.len(), 1);
    ends_in(&w, id, -8).await;
    run(&w).await;
    assert_eq!(state(&w, id).await.status, "blocked");
    assert_eq!(requests(&w, id).await[0].1, "cancelling");
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_open_question_about_more_is_not_replaced_too_early() {
    let (Shop { w, .. }, _, _, id) = direct().await;
    ends_in(&w, id, 7).await;
    run(&w).await;
    w.sql("UPDATE billing.payment_requests SET purpose = 'change'")
        .await;
    ends_in(&w, id, 3).await;
    run(&w).await;
    assert_eq!(requests(&w, id).await.len(), 1);
    ends_in(&w, id, 0).await;
    run(&w).await;
    let asked = requests(&w, id).await;
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0].1, "cancelling");
}

/// Paying early would start the new plan while the old one is still paid.
#[tokio::test]
#[ignore = "needs services"]
async fn another_plan_is_paid_for_once_the_period_is_over() {
    let (Shop { w, boss, .. }, customer, _, id) = direct().await;
    let token = w.sign_in(&boss).await;
    let present = state(&w, id).await.plan_id;
    let limits = async || -> (i64, i64) {
        sqlx::query_as("SELECT mailboxes, storage_bytes FROM billing.limits($1)")
            .bind(customer)
            .fetch_one(&w.root)
            .await
            .unwrap()
    };
    let before = limits().await;
    let order = async |plan: Uuid, interval: &str| {
        let body = json!({"plan": plan, "interval": interval, "extra_mailboxes": 0,
            "amount_minor": 0});
        post(&w, &token, &format!("subscriptions/{id}/change"), body)
            .await
            .expect(200);
    };
    let open = async || {
        let asked = requests(&w, id).await;
        asked.iter().filter(|r| r.1 == "creating").count()
    };
    ends_in(&w, id, 6).await;
    run(&w).await;
    assert_eq!(open().await, 1);
    for (mailboxes, interval) in [(2, "month"), (50, "year")] {
        let other = plan(&w, mailboxes).await;
        price(&w, other, None, interval, 90_000).await;
        // A wish that is only for later, whatever its size.
        sqlx::query(
            "UPDATE billing.subscriptions SET next_plan_id = $2, next_interval = $3,
                 next_extra_mailboxes = 0, version = version + 1, notices = '{}'
             WHERE id = $1",
        )
        .bind(id)
        .bind(other)
        .bind(interval)
        .execute(&w.root)
        .await
        .unwrap();
        w.sql("UPDATE billing.payment_requests SET status = 'cancelled'")
            .await;
        w.deliver().await;
        for left in [6, 1] {
            ends_in(&w, id, left).await;
            run(&w).await;
            assert_eq!(open().await, 0, "{mailboxes} {left}");
            // Nobody is asked to do what is not possible yet.
            let sent = w.deliver().await;
            assert_eq!(sent.len(), 1);
            for message in sent {
                assert!(
                    message.text.contains("from that day on"),
                    "{}",
                    message.text
                );
            }
        }
        assert_eq!(limits().await, before);
    }
    // Taking the wish back asks for the present plan, a new one withdraws that.
    order(present, "month").await;
    run(&w).await;
    assert_eq!(open().await, 1);
    let small = plan(&w, 1).await;
    price(&w, small, None, "month", 5_000).await;
    order(small, "month").await;
    run(&w).await;
    assert_eq!(open().await, 0);
    assert_eq!(limits().await, before);

    ends_in(&w, id, 0).await;
    run(&w).await;
    assert_eq!(open().await, 1);
    let asked = requests(&w, id).await;
    let last = asked.last().unwrap();
    assert_eq!(last.2, 5_900);
    assert!(pay(&w, last.0).await);
    assert_eq!(state(&w, id).await.plan_id, small);
}

/// Otherwise every visit would fail, and nobody would ever have to pay.
#[tokio::test]
#[ignore = "needs services"]
async fn an_amount_that_cannot_be_asked_for_is_unpaid() {
    for amount in [100_000_000_000_i64, 50] {
        let (Shop { w, .. }, _, _, id) = direct().await;
        sqlx::query("UPDATE billing.prices SET base_minor = $1")
            .bind(amount)
            .execute(&w.root)
            .await
            .unwrap();
        for (left, status) in [(3, "active"), (0, "grace"), (-6, "grace"), (-7, "blocked")] {
            ends_in(&w, id, left).await;
            run(&w).await;
            let now = state(&w, id).await;
            assert_eq!(now.status, status, "{amount} {left}");
            assert_eq!(now.last_error.as_deref(), Some("platform"));
        }
        assert!(requests(&w, id).await.is_empty());
    }
}

/// What costs nothing cannot be paid, so it is just renewed.
#[tokio::test]
#[ignore = "needs services"]
async fn a_free_plan_is_renewed_without_a_payment() {
    let (Shop { w, .. }, _, _, id) = direct().await;
    w.sql("UPDATE billing.prices SET base_minor = 0").await;
    ends_in(&w, id, 7).await;
    run(&w).await;
    ends_in(&w, id, 0).await;
    run(&w).await;
    assert_eq!(state(&w, id).await.status, "active");
    assert!(requests(&w, id).await.is_empty());
}

// Closing, restoring and moving ----------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn closing_ends_the_subscription_and_restoring_does_not_pay_it() {
    let Shop { w, t, plan, .. } = shop().await;
    let token = w.sign_in(&t.reseller_admin).await;
    let id = subscribe(&w, t.customer, plan, -3).await;
    run(&w).await;
    let path = format!("customers/{}", t.customer);
    post(&w, &token, &format!("{path}/close"), json!({}))
        .await
        .expect(200);
    let closed = state(&w, id).await;
    assert_eq!((closed.status.as_str(), closed.blocked), ("ended", true));
    assert_eq!(closed.owed, 3);
    assert!(w.audited("subscription.ended", id).await);
    post(&w, &token, &format!("{path}/restore"), json!({}))
        .await
        .expect(200);
    assert_eq!(state(&w, id).await, closed);
    // Money that arrives later wakes nothing up.
    fill(&w, t.reseller, 100_000).await;
    fill(&w, t.master, 100_000).await;
    run(&w).await;
    assert_eq!(state(&w, id).await, closed);

    // In the middle of a paid period nothing is owed.
    let other = w.customer(Some(t.reseller)).await;
    let id = subscribe(&w, other, plan, 12).await;
    post(&w, &token, &format!("customers/{other}/close"), json!({}))
        .await
        .expect(200);
    let closed = state(&w, id).await;
    assert_eq!((closed.blocked, closed.owed), (true, 0));
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_reseller_with_money_or_debts_stays_open() {
    let Shop { w, t, boss, .. } = shop().await;
    let master = w.sign_in(&t.master_admin).await;
    let empty = w.reseller(Some(t.master)).await;
    let wallet = format!("wallets/{empty}/adjustments");
    let close = format!("resellers/{empty}/close");
    let enter = |direction: &str, amount: i64, reference: &str| json!({"kind": "correction", "direction": direction, "amount_minor": amount, "reference": reference});
    post(&w, &master, &wallet, enter("credit", 500, "a"))
        .await
        .expect(201);
    post(&w, &master, &close, json!({}))
        .await
        .expect_error(409, "CONFLICT");
    w.sql("UPDATE reseller.reseller_wallets SET credit_limit_minor = 1000")
        .await;
    post(&w, &master, &wallet, enter("debit", 600, "b"))
        .await
        .expect(201);
    post(&w, &master, &close, json!({}))
        .await
        .expect_error(409, "CONFLICT");
    let status: String = sqlx::query_scalar("SELECT status FROM reseller.resellers WHERE id = $1")
        .bind(empty)
        .fetch_one(&w.root)
        .await
        .unwrap();
    assert_eq!(status, "active");
    post(&w, &master, &wallet, enter("credit", 100, "c"))
        .await
        .expect(201);
    post(&w, &master, &close, json!({})).await.expect(200);

    // An open top-up is taken back.
    let top = w.reseller(None).await;
    can_be_invoiced(&w, top).await;
    let platform = w.sign_in(&boss).await;
    post(
        &w,
        &platform,
        &format!("wallets/{top}/top-ups"),
        json!({"amount_minor": 5000}),
    )
    .await
    .expect(202);
    post(&w, &platform, &format!("resellers/{top}/close"), json!({}))
        .await
        .expect(200);
    let open = "SELECT count(*) FROM billing.payment_requests
                WHERE buyer_reseller_id = $1 AND status = 'cancelling'";
    assert_eq!(w.count(open, top).await, 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_moved_customer_keeps_its_period_and_the_new_chain_pays_the_next() {
    let Shop { w, t, plan, boss } = shop().await;
    let platform = w.sign_in(&boss).await;
    let id = subscribe(&w, t.customer, plan, 10).await;
    let target = crate::renewals::plan(&w, 9).await;
    price(&w, target, None, "month", 100).await;
    price(&w, target, Some(t.master), "month", 100).await;
    sqlx::query(
        "UPDATE billing.subscriptions SET next_plan_id = $2, next_interval = 'month',
             next_extra_mailboxes = 0, sale_base_minor = 77 WHERE id = $1",
    )
    .bind(id)
    .bind(target)
    .execute(&w.root)
    .await
    .unwrap();
    let elsewhere = w.reseller(None).await;
    let below = w.reseller(Some(elsewhere)).await;
    can_be_invoiced(&w, elsewhere).await;
    let before = state(&w, id).await;
    let path = format!("customers/{}/move", t.customer);
    let to = |id: Uuid| json!({"reseller": id});

    // The new master has no price yet.
    post(&w, &platform, &path, to(below))
        .await
        .expect_error(409, "CONFLICT");
    assert_eq!(state(&w, id).await, before);
    let owner = "SELECT count(*) FROM customer.customers WHERE reseller_id = $1";
    assert_eq!(w.count(owner, below).await, 0);

    price(&w, plan, Some(elsewhere), "month", 50_000).await;
    post(&w, &platform, &path, to(below)).await.expect(200);
    let after = state(&w, id).await;
    assert_eq!(
        (after.period_start, after.period_end, after.plan_id),
        (before.period_start, before.period_end, before.plan_id)
    );
    // Neither the other seller's price nor a plan that is not sold here.
    let left = "SELECT count(*) FROM billing.subscriptions WHERE id = $1
                AND (next_plan_id IS NOT NULL OR sale_base_minor IS NOT NULL)";
    assert_eq!(w.count(left, id).await, 0);
    for reseller in [t.reseller, t.master, elsewhere, below] {
        fill(&w, reseller, 100_000).await;
    }
    ends_in(&w, id, 0).await;
    run(&w).await;
    assert_eq!(state(&w, id).await.status, "active");
    assert_eq!(balance(&w, t.reseller).await, 100_000);
    assert_eq!(balance(&w, t.master).await, 100_000);
    assert_eq!(balance(&w, below).await, 50_000);
    assert_eq!(balance(&w, elsewhere).await, 100_000 - MASTER_PAYS);
}

/// The link of a direct customer dies when somebody else pays from now on.
#[tokio::test]
#[ignore = "needs services"]
async fn a_direct_customer_that_moves_takes_no_payment_along() {
    let (Shop { w, t, boss, .. }, customer, _, id) = direct().await;
    let platform = w.sign_in(&boss).await;
    ends_in(&w, id, 5).await;
    run(&w).await;
    let request = requests(&w, id).await[0].0;
    let path = format!("customers/{customer}/move");
    post(&w, &platform, &path, json!({"reseller": t.reseller}))
        .await
        .expect(200);
    assert_eq!(requests(&w, id).await[0].1, "cancelling");
    assert!(!pay(&w, request).await);
    run(&w).await;
    assert_eq!(requests(&w, id).await.len(), 1);
    // And back: the platform asks again.
    post(&w, &platform, &path, json!({"reseller": null}))
        .await
        .expect(200);
    run(&w).await;
    assert_eq!(requests(&w, id).await.len(), 2);

    // An order that was never paid goes.
    let other = w.customer(None).await;
    let pending = subscribe(&w, other, t_plan(&w, id).await, 5).await;
    w.sql(
        "UPDATE billing.subscriptions SET status = 'pending', period_start = NULL,
             period_end = NULL, anchor_day = NULL
         WHERE id = (SELECT id FROM billing.subscriptions ORDER BY id DESC LIMIT 1)",
    )
    .await;
    let path = format!("customers/{other}/move");
    post(&w, &platform, &path, json!({"reseller": t.reseller}))
        .await
        .expect(200);
    let gone = "SELECT count(*) FROM billing.subscriptions s
                JOIN customer.customers c ON c.id = s.customer_id
                WHERE s.id = $1 AND s.status = 'ended' AND billing_blocked_at IS NULL";
    assert_eq!(w.count(gone, pending).await, 1);
}

async fn t_plan(w: &World, subscription: Uuid) -> Uuid {
    state(w, subscription).await.plan_id
}

/// What the old reseller asked for is none of the new one's business.
#[tokio::test]
#[ignore = "needs services"]
async fn a_moved_customer_forgets_the_price_of_the_old_reseller() {
    let Shop { w, t, plan, boss } = shop().await;
    let platform = w.sign_in(&boss).await;
    for pending in [false, true] {
        let customer = w.customer(Some(t.reseller)).await;
        let id = subscribe(&w, customer, plan, 5).await;
        sqlx::query(
            "UPDATE billing.subscriptions SET sale_base_minor = 77,
                 sale_extra_mailbox_minor = 7, status = 'ended', ended_at = now() WHERE id = $1",
        )
        .bind(id)
        .execute(&w.root)
        .await
        .unwrap();
        if pending {
            let next = subscribe(&w, customer, plan, 5).await;
            sqlx::query(
                "UPDATE billing.subscriptions SET status = 'pending', period_start = NULL,
                     period_end = NULL, anchor_day = NULL, sale_base_minor = 77 WHERE id = $1",
            )
            .bind(next)
            .execute(&w.root)
            .await
            .unwrap();
        }
        let path = format!("customers/{customer}/move");
        post(&w, &platform, &path, json!({"reseller": t.sibling}))
            .await
            .expect(200);
        let known = "SELECT count(*) FROM billing.subscriptions WHERE customer_id = $1
                     AND num_nonnulls(sale_base_minor, sale_extra_mailbox_minor) > 0";
        assert_eq!(w.count(known, customer).await, 0, "{pending}");
    }
}

/// Moving on every day must not put the block off.
#[tokio::test]
#[ignore = "needs services"]
async fn moving_gives_no_further_days() {
    let Shop { w, t, plan, boss } = shop().await;
    let platform = w.sign_in(&boss).await;
    let id = subscribe(&w, t.customer, plan, -6).await;
    run(&w).await;
    let path = format!("customers/{}/move", t.customer);
    post(&w, &platform, &path, json!({"reseller": t.sibling}))
        .await
        .expect(200);
    w.deliver().await;
    run(&w).await;
    // The new payer hears of it as well.
    assert_eq!(
        subjects(&w.deliver().await),
        [(t.sibling_admin.email.as_str(), FAILED)]
    );
    ends_in(&w, id, -7).await;
    run(&w).await;
    assert_eq!(state(&w, id).await.status, "blocked");
}

// At the same time -------------------------------------------------------------------

/// Money that arrives while a renewal is failing is never overlooked.
#[tokio::test]
#[ignore = "needs services"]
async fn a_top_up_during_a_failing_renewal_wakes_it() {
    let Shop { w, t, plan, .. } = shop().await;
    fill(&w, t.master, 10_000_000).await;
    for round in 0..25 {
        let customer = w.customer(Some(t.reseller)).await;
        let id = subscribe(&w, customer, plan, 0).await;
        let money = async {
            tokio::time::sleep(Duration::from_millis(round)).await;
            fill(&w, t.reseller, RESELLER_PAYS).await;
        };
        tokio::join!(run(&w), money);
        // Nobody moves the time forward.
        run(&w).await;
        assert_eq!(state(&w, id).await.status, "active", "{round}");
    }
    assert_eq!(balance(&w, t.reseller).await, 0);
    books_are_right(&w).await;
}

/// Whoever enters money holds the wallet. Waiting for a renewal, which waits for
/// the wallet, would be a deadlock.
#[tokio::test]
#[ignore = "needs services"]
async fn money_never_waits_for_a_subscription() {
    let Shop { w, t, plan, .. } = shop().await;
    let id = subscribe(&w, t.customer, plan, 0).await;
    run(&w).await;
    let mut held = w.root.begin().await.unwrap();
    sqlx::query("SELECT FROM billing.subscriptions WHERE id = $1 FOR UPDATE")
        .bind(id)
        .execute(&mut *held)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), fill(&w, t.reseller, 100))
        .await
        .expect("the money waited");
    held.rollback().await.unwrap();
}

#[tokio::test]
#[ignore = "needs services"]
async fn money_renewals_closing_and_moving_never_block_each_other() {
    let Shop { w, t, plan, boss } = shop().await;
    let platform = w.sign_in(&boss).await;
    let master = w.sign_in(&t.master_admin).await;
    let mut customers = Vec::new();
    for n in 0..24 {
        let home = if n % 2 == 0 { t.reseller } else { t.sibling };
        let customer = w.customer(Some(home)).await;
        customers.push((customer, subscribe(&w, customer, plan, -(n % 5)).await));
    }
    fill(&w, t.master, 300_000).await;
    fill(&w, t.reseller, 100_000).await;
    let failures = std::sync::Mutex::new(Vec::new());
    let expect = |reply: Reply| {
        // A conflict is an answer; an internal error would be the deadlock.
        if reply.status.is_server_error() {
            failures.lock().unwrap().push(reply.body.to_string());
        }
    };
    let workers = futures_join((0..3).map(|_| run(&w)));
    let money = async {
        for n in 0..12 {
            let (token, id) = match n % 3 {
                0 => (&platform, t.master),
                1 => (&master, t.reseller),
                _ => (&master, t.sibling),
            };
            let body = json!({"kind": "payment", "direction": "credit", "amount_minor": 60_000,
                "reference": format!("r{n}")});
            expect(post(&w, token, &format!("wallets/{id}/adjustments"), body).await);
        }
    };
    let closing = async {
        for (customer, _) in customers.iter().take(8) {
            expect(
                post(
                    &w,
                    &master,
                    &format!("customers/{customer}/close"),
                    json!({}),
                )
                .await,
            );
        }
    };
    let moving = async {
        for (customer, _) in customers.iter().skip(8).take(8) {
            for to in [t.master, t.sibling, t.reseller] {
                let path = format!("customers/{customer}/move");
                expect(post(&w, &master, &path, json!({"reseller": to})).await);
            }
        }
    };
    tokio::join!(workers, money, closing, moving);
    assert_eq!(*failures.lock().unwrap(), Vec::<String>::new());
    let faults: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM billing.subscriptions WHERE failures > 0
             OR last_error IN ('database', 'timeout', 'internal')",
    )
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert_eq!(faults, 0, "a worker met a deadlock");
    let deadlocks: i64 = sqlx::query_scalar(
        "SELECT deadlocks FROM pg_stat_database WHERE datname = current_database()",
    )
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert_eq!(deadlocks, 0);
    run(&w).await;
    books_are_right(&w).await;
    // Nobody paid twice for the same period.
    let twice: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM (SELECT FROM billing.charges
             GROUP BY subscription_id, period_start, buyer_reseller_id HAVING count(*) > 1) t",
    )
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert_eq!(twice, 0);
}

// The worker itself --------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn a_wrong_balance_shows_in_the_readiness_check() {
    let Shop { w, t, .. } = shop().await;
    fill(&w, t.reseller, 100).await;
    let worker = w.billing_worker();
    let check = BooksCheck(worker.clone());
    assert!(worker.compare_books().await.unwrap());
    assert!(check.check().await.is_ok());
    w.sql("UPDATE reseller.reseller_wallets SET balance_minor = balance_minor + 1")
        .await;
    assert!(!worker.compare_books().await.unwrap());
    assert!(check.check().await.is_err());
    w.sql("UPDATE reseller.reseller_wallets SET balance_minor = balance_minor - 1")
        .await;
    assert!(worker.compare_books().await.unwrap());
    assert!(check.check().await.is_ok());
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_job_loops_renew_what_becomes_due() {
    let Shop { w, t, plan, .. } = shop().await;
    fill(&w, t.reseller, 100_000).await;
    fill(&w, t.master, 100_000).await;
    let idle = Duration::from_millis(50);
    let running = tokio::spawn(resellermail_billing_worker::work(w.billing_worker(), idle));
    let id = subscribe(&w, t.customer, plan, 0).await;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if charges(&w, id).await.len() == 2 {
            break;
        }
    }
    running.abort();
    assert_eq!(charges(&w, id).await.len(), 2);
}

/// One charge that cannot be on an invoice holds up neither the other invoices
/// nor the renewals.
#[tokio::test]
#[ignore = "needs services"]
async fn the_job_loops_write_the_invoices_of_last_month() {
    let Shop { w, t, plan, .. } = shop().await;
    fill(&w, t.reseller, 1_000_000).await;
    fill(&w, t.master, 1_000_000).await;
    let good = subscribe(&w, t.customer, plan, 0).await;
    let other = w.customer(Some(t.reseller)).await;
    let bad = subscribe(&w, other, plan, 0).await;
    run(&w).await;
    w.sql("UPDATE billing.charges SET created_at = created_at - interval '40 days'")
        .await;
    sqlx::query("UPDATE billing.charges SET sac = NULL WHERE subscription_id = $1")
        .bind(bad)
        .execute(&w.root)
        .await
        .unwrap();
    let idle = Duration::from_millis(50);
    let running = tokio::spawn(resellermail_billing_worker::work(w.billing_worker(), idle));
    let invoiced = "SELECT count(*) FROM billing.document_items i
                    JOIN billing.charges c ON c.id = i.charge_id WHERE c.subscription_id = $1";
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if w.count(invoiced, good).await == 1 {
            break;
        }
    }
    assert_eq!(w.count(invoiced, good).await, 1);
    assert_eq!(w.count(invoiced, bad).await, 0);
    let third = w.customer(Some(t.reseller)).await;
    let third = subscribe(&w, third, plan, 0).await;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if charges(&w, third).await.len() == 2 {
            break;
        }
    }
    assert!(!running.is_finished());
    running.abort();
    assert_eq!(charges(&w, third).await.len(), 2);
}

/// A fault keeps the subscription as it is and is tried again later.
#[tokio::test]
#[ignore = "needs services"]
async fn a_fault_is_no_unpaid_bill() {
    let Shop { w, t, plan, .. } = shop().await;
    platform_can_sell(&w).await;
    fill(&w, t.reseller, 100_000).await;
    fill(&w, t.master, 100_000).await;
    let id = subscribe(&w, t.customer, plan, 0).await;
    w.sql("ALTER TABLE billing.charges RENAME TO charges_gone")
        .await;
    run(&w).await;
    let after = state(&w, id).await;
    assert_eq!(after.status, "active");
    assert_eq!(after.last_error.as_deref(), Some("database"));
    let later = "SELECT count(*) FROM billing.subscriptions
                 WHERE id = $1 AND failures = 1 AND leased_until IS NULL AND next_run_at > now()";
    assert_eq!(w.count(later, id).await, 1);
    w.sql(
        "ALTER TABLE billing.charges_gone RENAME TO charges;
           UPDATE billing.subscriptions SET next_run_at = now()",
    )
    .await;
    run(&w).await;
    assert_eq!(charges(&w, id).await.len(), 2);
}

// Many customers -----------------------------------------------------------------

/// More customers of the same reseller, whose months end in `days` days.
async fn many(s: &Shop, count: usize, days: i32) -> Vec<Uuid> {
    let mut all = Vec::new();
    for _ in 0..count {
        let customer = s.w.customer(Some(s.t.reseller)).await;
        sqlx::query("UPDATE customer.customers SET name = 'Shop ' || id WHERE id = $1")
            .bind(customer)
            .execute(&s.w.root)
            .await
            .unwrap();
        all.push(subscribe(&s.w, customer, s.plan, days).await);
    }
    all
}

async fn names(w: &World, subscriptions: &[Uuid]) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT c.name FROM billing.subscriptions s JOIN customer.customers c ON c.id = customer_id
         WHERE s.id = ANY($1)",
    )
    .bind(subscriptions)
    .fetch_all(&w.root)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_reseller_with_many_customers_gets_one_email() {
    let s = shop().await;
    let Shop { w, t, .. } = &s;
    let to = t.reseller_admin.email.as_str();
    let all = many(&s, 5, 7).await;
    let tomorrow = many(&s, 2, 1).await;
    renew(w).await;
    // They wait for each other for some minutes.
    summarize(w).await;
    assert!(w.deliver().await.is_empty());
    later(w, "11 minutes").await;
    futures_join((0..4).map(|_| summarize(w))).await;
    let sent = w.deliver().await;
    assert_eq!(
        subjects(&sent),
        [
            (to, "2 mail subscriptions are renewed or end tomorrow"),
            (to, "5 mail subscriptions are renewed or end soon"),
        ]
    );
    let of = |start: &str| {
        let mail = sent.iter().find(|mail| mail.subject.starts_with(start));
        &mail.unwrap().text
    };
    for name in names(w, &all).await {
        assert_eq!(of("5").matches(&format!("- {name}: ")).count(), 1);
        assert!(!of("2").contains(&name));
    }
    for name in names(w, &tomorrow).await {
        assert!(of("2").contains(&name));
    }

    // One more on the same day waits for the next one.
    let day: bool = sqlx::query_scalar(
        "SELECT (now() - interval '3 hours') AT TIME ZONE 'Asia/Kolkata' >= billing.today()",
    )
    .fetch_one(&w.root)
    .await
    .unwrap();
    let another = many(&s, 1, 7).await;
    renew(w).await;
    if day {
        later(w, "2 hours").await;
        summarize(w).await;
        assert!(w.deliver().await.is_empty());
    }
    later(w, "1 day").await;
    summarize(w).await;
    let sent = w.deliver().await;
    assert_eq!(subjects(&sent), [(to, SOON)]);
    assert!(sent[0].text.contains(&names(w, &another).await[0]));
}

/// What cannot wait comes after minutes, and again on the same day.
#[tokio::test]
#[ignore = "needs services"]
async fn blocked_mailboxes_are_told_at_once() {
    let s = shop().await;
    let Shop { w, t, .. } = &s;
    let to = t.reseller_admin.email.as_str();
    for _ in 0..2 {
        let all = many(&s, 3, -6).await;
        renew(w).await;
        later(w, "3 minutes").await;
        summarize(w).await;
        let last = "The mailboxes of 3 customers are blocked tomorrow";
        let sent = w.deliver().await;
        assert!(
            subjects(&sent).contains(&(to, last)),
            "{:?}",
            subjects(&sent)
        );
        for id in all {
            ends_in(w, id, -7).await;
        }
        renew(w).await;
        later(w, "3 minutes").await;
        summarize(w).await;
        let blocked = "The mailboxes of 3 customers were blocked";
        assert_eq!(subjects(&w.deliver().await), [(to, blocked)]);
    }
}

/// Paid before the warning left: then it would be wrong.
#[tokio::test]
#[ignore = "needs services"]
async fn an_outdated_warning_is_not_sent() {
    let s = shop().await;
    let Shop { w, t, .. } = &s;
    many(&s, 3, 0).await;
    renew(w).await;
    fill(w, t.reseller, 1_000_000).await;
    fill(w, t.master, 1_000_000).await;
    renew(w).await;
    later(w, "2 hours").await;
    summarize(w).await;
    let sent = w.deliver().await;
    let admin = t.reseller_admin.email.as_str();
    assert_eq!(
        subjects(&sent),
        [(admin, "3 mail subscriptions were renewed")]
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn what_was_told_is_not_forgotten_while_the_clock_may_be_wrong() {
    let s = shop().await;
    let w = &s.w;
    // What happened before the clock jumped is told after it.
    let told = async |jumps: bool, time: &str| {
        many(&s, 1, 7).await;
        renew(w).await;
        if jumps {
            w.clock_jumps().await;
        }
        later(w, "11 minutes").await;
        summarize(w).await;
        later(w, time).await;
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM billing.summary_entries")
            .fetch_one(&w.root)
            .await
            .unwrap();
        count
    };
    assert_eq!(told(false, "31 days").await, 1);
    assert_eq!(told(true, "1 day").await, 2);
    w.look_at_clock().await;
    w.waiting_is_over().await;
    assert_eq!(told(false, "1 day").await, 2, "the first one is gone");
}

/// Wherever a worker stops, each customer is named in exactly one email.
#[tokio::test]
#[ignore = "needs services"]
async fn a_summary_survives_a_killed_worker() {
    let s = shop().await;
    let Shop { w, .. } = &s;
    let mut polls = 1;
    loop {
        assert!(polls < 500);
        w.sql("DELETE FROM billing.summary_entries").await;
        let all = many(&s, 3, 7).await;
        renew(w).await;
        later(w, "11 minutes").await;
        let worker = w.billing_worker();
        let done = dies_after(polls, worker.summary_once()).await;
        // The connection rolls back on its own time.
        for _ in 0..50 {
            summarize(w).await;
            let left: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM billing.summary_entries WHERE sent_at IS NULL",
            )
            .fetch_one(&w.root)
            .await
            .unwrap();
            if left == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let sent = w.deliver().await;
        assert_eq!(sent.len(), 1, "{polls}");
        for name in names(w, &all).await {
            assert!(sent[0].text.contains(&name), "{polls}");
        }
        if done {
            break;
        }
        polls += 1;
    }
    assert!(polls > 5, "{polls}");
}

// First orders that nobody pays --------------------------------------------------

/// A first order from `days` days ago, whose request is in this state.
async fn first_order(s: &Shop, days: i32, request: &str) -> (Uuid, Uuid) {
    let w = &s.w;
    let customer = w.customer(None).await;
    let id = subscribe(w, customer, s.plan, 5).await;
    sqlx::query(
        "UPDATE billing.subscriptions SET status = 'pending', period_start = NULL,
             period_end = NULL, anchor_day = NULL, created_at = now() - make_interval(days => $2)
         WHERE id = $1",
    )
    .bind(id)
    .bind(days)
    .execute(&w.root)
    .await
    .unwrap();
    let asked = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO billing.payment_requests (id, buyer_customer_id, purpose, subscription_id,
             subscription_version, plan_id, interval, extra_mailboxes, charges, description,
             amount_minor, status, expires_at, created_at)
         SELECT $1, customer_id, 'start', id, version, plan_id, 'month', 0, '[]', 'x', 100, $3,
             now(), now() - make_interval(days => $4) FROM billing.subscriptions WHERE id = $2",
    )
    .bind(asked)
    .bind(id)
    .bind(request)
    .bind(days)
    .execute(&w.root)
    .await
    .unwrap();
    (id, asked)
}

async fn forget(w: &World) {
    let worker = w.billing_worker();
    while worker.forget_once().await.unwrap() {}
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_first_order_that_nobody_pays_ends_after_14_days() {
    let s = shop().await;
    let w = &s.w;
    let (old, request) = first_order(&s, 15, "expired").await;
    // Each of the two dates counts alone: the order is young, or its last request.
    let (young, never_sent) = first_order(&s, 13, "expired").await;
    let (asked_again, latest) = first_order(&s, 40, "expired").await;
    for (change, request) in [
        (
            "DELETE FROM billing.payment_requests WHERE id = $1",
            never_sent,
        ),
        (
            "UPDATE billing.payment_requests SET created_at = now() - interval '13 days' WHERE id = $1",
            latest,
        ),
    ] {
        let done = sqlx::query(change).bind(request).execute(&w.root).await;
        assert_eq!(done.unwrap().rows_affected(), 1);
    }
    // The provider has not said yet that nothing was paid.
    let (open, _) = first_order(&s, 40, "creating").await;
    let paying = subscribe(w, w.customer(None).await, s.plan, 20).await;
    w.sql(
        "UPDATE billing.subscriptions SET created_at = now() - interval '90 days'
           WHERE status = 'active'",
    )
    .await;
    futures_join((0..3).map(|_| forget(w))).await;
    for (id, status) in [
        (old, "ended"),
        (young, "pending"),
        (asked_again, "pending"),
        (open, "pending"),
        (paying, "active"),
    ] {
        let now: String =
            sqlx::query_scalar("SELECT status FROM billing.subscriptions WHERE id = $1")
                .bind(id)
                .fetch_one(&w.root)
                .await
                .unwrap();
        assert_eq!(now, status);
    }
    assert!(w.audited("subscription.ended", old).await);
    assert!(w.deliver().await.is_empty());
    // Money that comes now gives nothing, so it goes back.
    assert!(!pay(w, request).await);
}

/// Either the payment counts or the order ends, whoever is first.
#[tokio::test]
#[ignore = "needs services"]
async fn a_payment_and_the_end_of_an_order_exclude_each_other() {
    let s = shop().await;
    let w = &s.w;
    let mut seen = [0; 2];
    for round in 0..10 {
        let (id, request) = first_order(&s, 15, "expired").await;
        let (applied, ()) = tokio::join!(
            async {
                tokio::time::sleep(Duration::from_millis(round * 2)).await;
                pay(w, request).await
            },
            forget(w)
        );
        let now: String =
            sqlx::query_scalar("SELECT status FROM billing.subscriptions WHERE id = $1")
                .bind(id)
                .fetch_one(&w.root)
                .await
                .unwrap();
        assert_eq!(now, if applied { "active" } else { "ended" }, "{round}");
        seen[usize::from(applied)] += 1;
    }
    println!("ended {}, paid {}", seen[0], seen[1]);
}

/// Renewals, payments and suspensions meet at the same customers, resellers and wallets. All
/// of them take their locks in the same order, so nobody waits for the other in a circle.
#[tokio::test]
#[ignore = "needs services"]
async fn renewals_payments_and_suspensions_at_once_stop_nobody() {
    let Shop { w, t, plan, boss } = shop().await;
    let token = w.sign_in(&boss).await;
    let mut all = vec![subscribe(&w, t.customer, plan, 0).await];
    for reseller in [t.reseller, t.reseller, t.master, t.reseller, t.master] {
        let customer = w.customer(Some(reseller)).await;
        all.push(subscribe(&w, customer, plan, 0).await);
    }
    let renews = async {
        for round in 0..6 {
            futures_join((0..3).map(|_| renew(&w))).await;
            summarize(&w).await;
            for id in &all {
                ends_in(&w, *id, -round).await;
            }
        }
    };
    let pays = async {
        for _ in 0..12 {
            tokio::join!(fill(&w, t.reseller, 45_000), fill(&w, t.master, 35_000));
        }
    };
    let suspends = async {
        for path in [
            format!("customers/{}", t.customer),
            format!("resellers/{}", t.reseller),
            format!("resellers/{}", t.master),
        ]
        .iter()
        .cycle()
        .take(12)
        {
            post(
                &w,
                &token,
                &format!("{path}/suspend"),
                json!({"reason": "admin"}),
            )
            .await
            .expect(200);
            post(&w, &token, &format!("{path}/restore"), json!({}))
                .await
                .expect(200);
        }
    };
    tokio::join!(renews, pays, suspends);
    assert_eq!(crate::charging::deadlocks(&w).await, 0);
    books_are_right(&w).await;
    let charged: i64 = sqlx::query_scalar("SELECT count(*) FROM billing.charges")
        .fetch_one(&w.root)
        .await
        .unwrap();
    assert!(charged > 10, "{charged}: nothing met");
}
