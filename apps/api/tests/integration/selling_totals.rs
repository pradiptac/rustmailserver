//! Plans that were given, totals of resellers, shares of them, and the storage of a company.

use std::net::IpAddr;

use resellermail_billing::{
    BillingError,
    given::{self, By, Done, Given},
};
use resellermail_core::{Client, Refusal, RefusalKind};
use resellermail_rbac::SystemTx;
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::{
    charging::{futures_join, plan},
    mailboxes::call,
    matrix::active_domain,
    selling::limits,
    world::{Home, Reply, Tree, World},
};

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

// Through the API -------------------------------------------------------------------

/// A tree in which another portal sells. Everybody is signed in.
pub struct Sale {
    pub w: World,
    pub t: Tree,
    pub plan: Uuid,
    pub boss_id: Uuid,
    pub boss: String,
    pub master: String,
    pub reseller: String,
    pub sibling: String,
    pub customer: String,
}

impl Sale {
    pub async fn new() -> Self {
        let mut w = World::new().await;
        w.sell_elsewhere(true);
        let t = w.tree().await;
        let boss = w.user(Home::Platform, "SUPER_ADMIN").await;
        Self {
            plan: plan(&w).await,
            boss_id: boss.id,
            boss: w.sign_in(&boss).await,
            master: w.sign_in(&t.master_admin).await,
            reseller: w.sign_in(&t.reseller_admin).await,
            sibling: w.sign_in(&t.sibling_admin).await,
            customer: w.sign_in(&t.customer_admin).await,
            w,
            t,
        }
    }

    pub async fn total(&self, token: &str, reseller: Uuid, mailboxes: i64, gib: i64) -> Reply {
        let mut body = json!({"mailboxes": mailboxes, "storage_bytes": gib * GIB});
        if token == self.boss {
            body["plan"] = json!(self.plan);
        }
        let path = format!("/resellers/{reseller}/total");
        call(&self.w, token, "PUT", &path, body).await
    }

    pub async fn share(&self, token: &str, customer: Uuid, mailboxes: i64, gib: i64) -> Reply {
        let body = json!({"mailboxes": mailboxes, "storage_bytes": gib * GIB});
        let path = format!("/customers/{customer}/share");
        call(&self.w, token, "PUT", &path, body).await
    }

    async fn look(&self, token: &str, path: &str) -> Reply {
        call(&self.w, token, "GET", path, Value::Null).await
    }

    async fn end(&self, token: &str, path: &str) -> Reply {
        call(&self.w, token, "DELETE", path, Value::Null).await
    }

    async fn moves(&self, token: &str, customer: Uuid, to: Option<Uuid>) -> Reply {
        let path = format!("/customers/{customer}/move");
        call(&self.w, token, "POST", &path, json!({"reseller": to})).await
    }

    /// Plan, mailboxes, GB and whose share it is.
    async fn given(&self, customer: Uuid) -> Option<(Uuid, i64, i64, Option<Uuid>)> {
        sqlx::query_as(
            "SELECT plan_id, mailboxes, storage_bytes / 1073741824, reseller_id
             FROM billing.given_plans WHERE customer_id = $1",
        )
        .bind(customer)
        .fetch_optional(&self.w.root)
        .await
        .unwrap()
    }

    /// Nobody gave away more than there is, and no company has more than it was given.
    pub async fn nobody_has_too_much(&self) {
        let wrong: Vec<String> = sqlx::query_scalar(
            "SELECT format('total %s: %s of %s, %s of %s', t.reseller_id, g.mailboxes, t.mailboxes,
                           g.storage_bytes, t.storage_bytes)
             FROM billing.reseller_totals t CROSS JOIN LATERAL billing.given_away(t.reseller_id) g
             WHERE g.mailboxes > t.mailboxes OR g.storage_bytes > t.storage_bytes
             UNION ALL
             SELECT format('customer %s: %s of %s, %s of %s', p.customer_id, n.n, p.mailboxes,
                           n.bytes, p.storage_bytes)
             FROM billing.given_plans p CROSS JOIN LATERAL (
                 SELECT mail.counted_mailboxes(p.customer_id,
                            billing.shared_mailboxes(p.customer_id)) AS n,
                        (SELECT coalesce(sum(quota_bytes), 0) FROM mail.mailboxes
                         WHERE customer_id = p.customer_id AND status <> 'deleted') AS bytes) n
             WHERE n.n > p.mailboxes OR n.bytes > p.storage_bytes
             UNION ALL
             SELECT format('share of %s out of a foreign total', p.customer_id)
             FROM billing.given_plans p JOIN customer.customers c ON c.id = p.customer_id
             LEFT JOIN billing.reseller_totals t ON t.reseller_id = p.reseller_id
             WHERE p.reseller_id IS NOT NULL
               AND (p.reseller_id IS DISTINCT FROM c.reseller_id OR t.plan_id IS DISTINCT FROM p.plan_id)",
        )
        .fetch_all(&self.w.root)
        .await
        .unwrap();
        assert!(wrong.is_empty(), "{wrong:#?}");
    }
}

fn limits_in(reply: &Reply) -> Vec<&str> {
    let fields = reply.body["error"]["fields"].as_object();
    fields.map_or_else(Vec::new, |all| all.keys().map(String::as_str).collect())
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_reseller_divides_what_the_platform_gave_it() {
    let s = Sale::new().await;
    let (reseller, customer) = (s.t.reseller, s.t.customer);
    let total = format!("/resellers/{reseller}/total");
    let share = format!("/customers/{customer}/share");
    s.look(&s.reseller, &total)
        .await
        .expect_error(404, "NOT_FOUND");
    s.share(&s.reseller, customer, 1, 1)
        .await
        .expect_error(409, "NO_PLAN");
    for _ in 0..2 {
        let reply = s.total(&s.boss, reseller, 50, 100).await.expect(200);
        assert_eq!(reply.data()["plan"]["id"], json!(s.plan));
        assert_eq!(reply.data()["given"]["mailboxes"], 0);
    }
    // What it gives and not what is used counts.
    let reply = s.share(&s.reseller, customer, 20, 30).await.expect(200);
    let data = reply.data();
    assert_eq!(
        (&data["mailboxes"], &data["from"], &data["reseller"]),
        (&json!(20), &json!("reseller"), &json!(reseller))
    );
    assert_eq!(data["use"]["mailboxes"], 0);
    assert!(data["plan"]["name"].is_string());
    let seen = s.look(&s.reseller, &total).await.expect(200);
    assert_eq!(
        seen.data()["given"],
        json!({"mailboxes": 20, "storage_bytes": 30 * GIB})
    );
    let shares = s
        .look(&s.reseller, &format!("/resellers/{reseller}/shares"))
        .await
        .expect(200);
    let shares = shares.data().as_array().unwrap();
    assert_eq!(shares.len(), 1);
    assert_eq!(
        (&shares[0]["id"], &shares[0]["kind"]),
        (&json!(customer), &json!("customer"))
    );

    // Not below what was given away.
    let less = s
        .total(&s.boss, reseller, 19, 29)
        .await
        .expect_error(409, "DOES_NOT_FIT");
    assert_eq!(limits_in(&less), ["mailboxes", "storage"]);
    s.total(&s.boss, reseller, 20, 30).await.expect(200);
    let more = s
        .share(&s.reseller, customer, 21, 31)
        .await
        .expect_error(409, "LIMIT_REACHED");
    assert_eq!(limits_in(&more), ["mailboxes", "storage"]);
    s.end(&s.boss, &total).await.expect_error(409, "CONFLICT");

    for _ in 0..2 {
        s.end(&s.reseller, &share).await.expect(204);
        assert!(s.given(customer).await.is_none());
        assert!(blocked(&s.w, customer).await.0);
    }
    for _ in 0..2 {
        s.end(&s.boss, &total).await.expect(204);
    }
    assert_eq!(
        actions(&s.w, reseller).await,
        [
            "reseller.total_given",
            "reseller.total_changed",
            "reseller.total_ended"
        ]
    );
    assert_eq!(
        actions(&s.w, customer).await,
        ["customer.share_given", "customer.share_ended"]
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_master_gives_resellers_a_part_of_its_own_total_and_nobody_goes_beyond() {
    let s = Sale::new().await;
    let (master, reseller) = (s.t.master, s.t.reseller);
    s.total(&s.master, reseller, 1, 1)
        .await
        .expect_error(409, "NO_PLAN");
    // Without a total above, the platform can give any. Once there is one, all below count in it.
    s.total(&s.boss, s.t.sibling, 4, 4).await.expect(200);
    s.total(&s.boss, master, 3, 10)
        .await
        .expect_error(409, "DOES_NOT_FIT");
    s.total(&s.boss, master, 10, 10).await.expect(200);
    s.total(&s.master, reseller, 6, 6).await.expect(200);
    // Whoever gives it: it counts there.
    for token in [&s.master, &s.boss] {
        let reply = s
            .total(token, s.t.sibling, 5, 5)
            .await
            .expect_error(409, "LIMIT_REACHED");
        assert_eq!(limits_in(&reply), ["mailboxes", "storage"]);
    }
    s.total(&s.master, s.t.sibling, 4, 4).await.expect(200);
    s.total(&s.boss, master, 9, 10)
        .await
        .expect_error(409, "DOES_NOT_FIT");
    let shares = s
        .look(&s.master, &format!("/resellers/{master}/shares?limit=1"))
        .await
        .expect(200);
    assert_eq!(shares.data()[0]["kind"], "reseller");
    assert!(shares.body["page"]["next_cursor"].is_string());

    // Nobody helps themselves, and a master gives only the plan that it has.
    for (token, own) in [(&s.master, master), (&s.reseller, reseller)] {
        s.total(token, own, 100, 100)
            .await
            .expect_error(403, "FORBIDDEN");
        let path = format!("/resellers/{own}/total");
        s.end(token, &path).await.expect_error(403, "FORBIDDEN");
    }
    let other = plan(&s.w).await;
    let body = json!({"plan": other, "mailboxes": 1, "storage_bytes": GIB});
    let path = format!("/resellers/{reseller}/total");
    let reply = call(&s.w, &s.master, "PUT", &path, body)
        .await
        .expect_error(422, "VALIDATION_FAILED");
    assert_eq!(limits_in(&reply), ["plan"]);

    // Not paid above: nothing grows there, also if the platform asks. Less is fine.
    s.w.sql_with(format!(
        "UPDATE billing.reseller_totals SET blocked_at = now() WHERE reseller_id = '{master}'"
    ))
    .await;
    s.total(&s.master, reseller, 5, 6).await.expect(200);
    for token in [&s.master, &s.boss] {
        s.total(token, reseller, 6, 6)
            .await
            .expect_error(409, "UNPAID");
    }
    // The own total of the reseller is paid.
    s.share(&s.reseller, s.t.customer, 5, 6).await.expect(200);
    s.nobody_has_too_much().await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn nobody_changes_what_is_not_theirs_to_give() {
    let s = Sale::new().await;
    let t = &s.t;
    s.total(&s.boss, t.master, 20, 20).await.expect(200);
    s.total(&s.master, t.reseller, 10, 10).await.expect(200);
    s.share(&s.reseller, t.customer, 2, 2).await.expect(200);
    let share = format!("/customers/{}/share", t.customer);
    // Of a sibling it does not exist.
    for path in [
        format!("/resellers/{}/total", t.reseller),
        format!("/resellers/{}/shares", t.reseller),
    ] {
        s.look(&s.sibling, &path)
            .await
            .expect_error(404, "NOT_FOUND");
    }
    s.total(&s.sibling, t.reseller, 1, 1)
        .await
        .expect_error(403, "FORBIDDEN");
    let stranger = s.w.reseller(None).await;
    let stranger = s.w.user(Home::Master(stranger), "MASTER_RESELLER").await;
    let stranger = s.w.sign_in(&stranger).await;
    s.total(&stranger, t.reseller, 1, 1)
        .await
        .expect_error(404, "NOT_FOUND");
    s.share(&s.sibling, t.customer, 3, 3)
        .await
        .expect_error(404, "NOT_FOUND");
    s.end(&s.sibling, &share)
        .await
        .expect_error(404, "NOT_FOUND");
    // A customer gives itself nothing, and does not see what its reseller has.
    s.share(&s.customer, t.customer, 9, 9)
        .await
        .expect_error(403, "FORBIDDEN");
    s.end(&s.customer, &share)
        .await
        .expect_error(403, "FORBIDDEN");
    s.look(&s.customer, &format!("/resellers/{}/total", t.reseller))
        .await
        .expect_error(403, "FORBIDDEN");
    // Those above can.
    for token in [&s.master, &s.boss] {
        s.share(token, t.customer, 4, 4).await.expect(200);
        s.share(token, t.customer, 2, 2).await.expect(200);
    }

    // A program of the reseller can as well, with this permission and only below it.
    let key =
        s.w.api_key(t.reseller_admin.id, &["customers:manage"])
            .await;
    s.share(&key, t.customer, 2, 2).await.expect(200);
    let foreign = s.w.customer(Some(t.sibling)).await;
    s.share(&key, foreign, 2, 2)
        .await
        .expect_error(404, "NOT_FOUND");
    let key = s.w.api_key(t.reseller_admin.id, &["customers:read"]).await;
    s.share(&key, t.customer, 2, 2)
        .await
        .expect_error(403, "FORBIDDEN");

    // What the platform gave directly, only the platform changes.
    let direct = s.w.customer(Some(t.reseller)).await;
    give(&s.w, direct, from_platform(s.plan, 3, 3), true)
        .await
        .unwrap();
    s.share(&s.reseller, direct, 1, 1)
        .await
        .expect_error(409, "CONFLICT");
    for token in [&s.reseller, &s.boss] {
        s.end(token, &format!("/customers/{direct}/share"))
            .await
            .expect_error(409, "CONFLICT");
    }
    s.share(&s.boss, direct, 1, 1).await.expect(200);
    assert_eq!(s.given(direct).await.unwrap().3, Some(t.reseller));
    // Without a reseller there is no total.
    let alone = s.w.customer(None).await;
    s.share(&s.boss, alone, 1, 1)
        .await
        .expect_error(409, "CONFLICT");
}

#[tokio::test]
#[ignore = "needs services"]
async fn while_we_sell_ourselves_nothing_is_given_and_old_limits_hold() {
    let mut s = Sale::new().await;
    s.total(&s.boss, s.t.reseller, 10, 10).await.expect(200);
    s.share(&s.reseller, s.t.customer, 2, 2).await.expect(200);
    s.w.sell_elsewhere(false);
    let (reseller, customer) = (s.t.reseller, s.t.customer);
    s.total(&s.boss, reseller, 9, 9)
        .await
        .expect_error(409, "CONFLICT");
    let reply = s.share(&s.reseller, customer, 1, 1).await;
    let reply = reply.expect_error(409, "CONFLICT");
    assert!(reply.body.to_string().contains("BILLING_ELSEWHERE=on"));
    for (token, path) in [
        (&s.boss, format!("/resellers/{reseller}/total")),
        (&s.reseller, format!("/customers/{customer}/share")),
    ] {
        s.end(token, &path).await.expect_error(409, "CONFLICT");
    }
    // Others hear nothing of that.
    s.share(&s.sibling, customer, 1, 1)
        .await
        .expect_error(404, "NOT_FOUND");
    s.look(&s.reseller, &format!("/resellers/{reseller}/total"))
        .await
        .expect(200);
    assert_eq!(limits(&s.w, customer).await.1, 2);
}

#[tokio::test]
#[ignore = "needs services"]
async fn another_plan_goes_to_all_below_or_to_nobody() {
    let s = Sale::new().await;
    let t = &s.t;
    s.total(&s.boss, t.master, 30, 30).await.expect(200);
    s.total(&s.master, t.reseller, 10, 10).await.expect(200);
    s.share(&s.reseller, t.customer, 3, 3).await.expect(200);
    let own = s.w.customer(Some(t.master)).await;
    s.share(&s.master, own, 2, 2).await.expect(200);
    fill(&s.w, t.customer, 2, "person").await;
    // The sibling got another plan from the platform, and keeps it.
    let (small, large, other) = (plan(&s.w).await, plan(&s.w).await, plan(&s.w).await);
    s.w.sql_with(format!(
        "UPDATE billing.plans SET storage_bytes = 100 * 1048576 WHERE id = '{small}'"
    ))
    .await;
    total(&s.w, t.sibling, other, 5, 5).await;

    let with = async |plan: Uuid| {
        let body = json!({"plan": plan, "mailboxes": 30, "storage_bytes": 30 * GIB});
        let path = format!("/resellers/{}/total", t.master);
        call(&s.w, &s.boss, "PUT", &path, body).await
    };
    let refused = with(small).await.expect_error(409, "DOES_NOT_FIT");
    assert_eq!(limits_in(&refused), ["mailbox_size"]);
    assert_eq!(s.given(own).await.unwrap().0, s.plan);
    with(large).await.expect(200);
    for customer in [own, t.customer] {
        assert_eq!(s.given(customer).await.unwrap().0, large);
        assert_eq!(
            actions(&s.w, customer).await,
            ["customer.share_given", "customer.share_changed"]
        );
    }
    let plans: Vec<(Uuid, Uuid)> =
        sqlx::query_as("SELECT reseller_id, plan_id FROM billing.reseller_totals ORDER BY 1")
            .fetch_all(&s.w.root)
            .await
            .unwrap();
    for (reseller, plan) in plans {
        assert_eq!(plan, if reseller == t.sibling { other } else { large });
    }
    s.nobody_has_too_much().await;
    // A retired plan stays where it is, and begins nowhere.
    s.w.sql_with(format!(
        "UPDATE billing.plans SET status = 'retired' WHERE id IN ('{large}', '{small}')"
    ))
    .await;
    with(large).await.expect(200);
    with(small).await.expect_error(409, "CONFLICT");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_share_moves_with_its_customer_into_the_other_total_or_nothing_happens() {
    let s = Sale::new().await;
    let t = &s.t;
    let customer = t.customer;
    s.total(&s.boss, t.reseller, 10, 10).await.expect(200);
    s.share(&s.reseller, customer, 5, 5).await.expect(200);
    let before = s.given(customer).await;
    let log = actions(&s.w, customer).await;
    let stays = async |code: &str| {
        s.moves(&s.master, customer, Some(t.sibling))
            .await
            .expect_error(409, code);
        assert_eq!(s.given(customer).await, before);
        assert_eq!(actions(&s.w, customer).await, log);
        let home: Option<Uuid> =
            sqlx::query_scalar("SELECT reseller_id FROM customer.customers WHERE id = $1")
                .bind(customer)
                .fetch_one(&s.w.root)
                .await
                .unwrap();
        assert_eq!(home, Some(t.reseller));
    };
    stays("NO_PLAN").await;
    s.total(&s.boss, t.sibling, 4, 10).await.expect(200);
    stays("LIMIT_REACHED").await;
    s.total(&s.boss, t.sibling, 5, 5).await.expect(200);
    s.w.sql("UPDATE billing.reseller_totals SET blocked_at = now()")
        .await;
    stays("UNPAID").await;
    s.w.sql("UPDATE billing.reseller_totals SET blocked_at = NULL")
        .await;
    // Another plan there, which then is the plan of the share.
    let other = plan(&s.w).await;
    s.w.sql_with(format!(
        "UPDATE billing.reseller_totals SET plan_id = '{other}' WHERE reseller_id = '{}'",
        t.sibling
    ))
    .await;
    s.moves(&s.master, customer, Some(t.sibling))
        .await
        .expect(200);
    assert_eq!(
        s.given(customer).await,
        Some((other, 5, 5, Some(t.sibling)))
    );
    s.nobody_has_too_much().await;
    // The old reseller has its part back.
    let fresh = s.w.customer(Some(t.reseller)).await;
    s.share(&s.reseller, fresh, 10, 10).await.expect(200);

    s.moves(&s.boss, customer, None).await.expect(200);
    assert_eq!(s.given(customer).await, Some((other, 5, 5, None)));
    // And such a plan goes anywhere, unchanged, also where nothing is left.
    s.moves(&s.boss, customer, Some(t.reseller))
        .await
        .expect(200);
    assert_eq!(s.given(customer).await, Some((other, 5, 5, None)));
    assert!(!blocked(&s.w, customer).await.0);
}

#[tokio::test]
#[ignore = "needs services"]
async fn closing_gives_the_share_and_the_total_back() {
    let s = Sale::new().await;
    let t = &s.t;
    s.total(&s.boss, t.master, 10, 10).await.expect(200);
    s.total(&s.master, t.reseller, 10, 10).await.expect(200);
    s.share(&s.reseller, t.customer, 10, 10).await.expect(200);
    let close = async |path: String| {
        call(&s.w, &s.master, "POST", &path, Value::Null).await;
    };
    close(format!("/customers/{}/close", t.customer)).await;
    assert!(s.given(t.customer).await.is_none());
    s.share(&s.reseller, t.customer, 1, 1)
        .await
        .expect_error(409, "CONFLICT");
    close(format!("/resellers/{}/close", t.reseller)).await;
    s.total(&s.master, t.sibling, 10, 10).await.expect(200);
    let path = format!("/resellers/{}/total", t.reseller);
    s.look(&s.master, &path)
        .await
        .expect_error(404, "NOT_FOUND");
    s.end(&s.master, &path).await.expect(204);
    s.total(&s.boss, t.sibling, 5, 5).await.expect(200);
    s.total(&s.master, t.reseller, 1, 1)
        .await
        .expect_error(409, "CONFLICT");
    assert!(
        actions(&s.w, t.reseller)
            .await
            .contains(&"reseller.total_ended".to_owned())
    );
}

// All at once -----------------------------------------------------------------------

fn count(replies: &[Reply], status: u16) -> usize {
    replies.iter().filter(|r| r.status == status).count()
}

/// Shares from the reseller and totals from the master, all out of totals that are too small.
#[tokio::test]
#[ignore = "needs services"]
async fn shares_and_totals_at_the_same_moment_never_go_beyond() {
    let s = Sale::new().await;
    let t = &s.t;
    s.total(&s.boss, t.master, 30, 30).await.expect(200);
    let mut own = Vec::new();
    for _ in 0..40 {
        own.push(s.w.customer(Some(t.master)).await);
    }
    let mut below = Vec::new();
    for _ in 0..10 {
        below.push(s.w.reseller(Some(t.master)).await);
    }
    let shares = futures_join(own.iter().map(|id| s.share(&s.master, *id, 1, 1)));
    let totals = futures_join(below.iter().map(|id| s.total(&s.master, *id, 3, 3)));
    let (shares, totals) = tokio::join!(shares, totals);
    let (shares, totals) = (
        (count(&shares, 200), count(&shares, 409)),
        (count(&totals, 200), count(&totals, 409)),
    );
    assert_eq!((shares.0 + shares.1, totals.0 + totals.1), (40, 10));
    // Up to two can be left that were too few for the last of the resellers.
    let used = shares.0 + 3 * totals.0;
    assert!((28..=30).contains(&used), "{used}");
    s.nobody_has_too_much().await;
}

/// Everything that locks a total, a customer or a reseller, in random order. A deadlock would be
/// an answer with 500, which `call` does not accept.
#[tokio::test]
#[ignore = "needs services"]
async fn nothing_waits_for_each_other_forever() {
    let s = Sale::new().await;
    let t = &s.t;
    s.total(&s.boss, t.master, 60, 60).await.expect(200);
    for reseller in [t.reseller, t.sibling] {
        s.total(&s.master, reseller, 20, 20).await.expect(200);
    }
    let node = s.w.check_node().await;
    let mut customers = Vec::new();
    for home in [t.reseller, t.sibling, t.master, t.reseller, t.sibling] {
        let customer = s.w.customer(Some(home)).await;
        let domain = active_domain(&s.w, customer, node).await;
        let name: String = sqlx::query_scalar("SELECT name FROM mail.domains WHERE id = $1")
            .bind(domain)
            .fetch_one(&s.w.root)
            .await
            .unwrap();
        s.share(&s.master, customer, 4, 4).await.expect(200);
        customers.push((customer, name));
    }
    let other = plan(&s.w).await;
    let homes = [Some(t.reseller), Some(t.sibling), Some(t.master)];
    let replies = futures_join((0..240_usize).map(|n| {
        let random = Uuid::new_v4().as_u128();
        let (s, t) = (&s, &s.t);
        let (customer, domain) = &customers[random as usize % customers.len()];
        let home = homes[(random >> 20) as usize % homes.len()];
        let size = (random >> 40) as i64 % 7;
        async move {
            match n % 8 {
                0 => s.moves(&s.master, *customer, home).await,
                1 | 2 => s.share(&s.master, *customer, size, size).await,
                3 => {
                    let to = [t.reseller, t.sibling][n % 2];
                    s.total(&s.master, to, 15 + size, 15 + size).await
                }
                4 => {
                    let plan = if size > 3 { s.plan } else { other };
                    let body = json!({"plan": plan, "mailboxes": 60, "storage_bytes": 60 * GIB});
                    let path = format!("/resellers/{}/total", t.master);
                    call(&s.w, &s.boss, "PUT", &path, body).await
                }
                5 if size == 0 => {
                    s.end(&s.master, &format!("/customers/{customer}/share"))
                        .await
                }
                5 => {
                    let path = format!("/customers/{customer}/close");
                    let what = if size < 2 {
                        path
                    } else {
                        path.replace("close", "restore")
                    };
                    call(&s.w, &s.master, "POST", &what, Value::Null).await
                }
                _ => {
                    let address = format!("m{n}@{domain}");
                    let body = json!({"address": address, "kind": "shared", "members": []});
                    call(&s.w, &s.boss, "POST", "/mailboxes", body).await
                }
            }
        }
    }))
    .await;
    let odd: Vec<_> = replies
        .iter()
        .filter(|r| !matches!(r.status.as_u16(), 200 | 202 | 204 | 404 | 409 | 422))
        .map(|r| (r.status, r.body.clone()))
        .collect();
    assert!(odd.is_empty(), "{odd:#?}");
    assert!(count(&replies, 200) > 40, "{}", count(&replies, 200));
    s.nobody_has_too_much().await;
}
