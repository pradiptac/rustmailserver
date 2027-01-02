//! Money that arrives and leaves online, against a simulated Razorpay.

use std::{future::poll_fn, pin::pin, task::Poll};

use axum::http::StatusCode;
use resellermail_billing::{
    charge::{Buyer, ChargeKind, Line},
    money::Tax,
    period::Interval,
    requests::{ForSubscription, Purpose, ask, withdraw},
    wallet::{Entry, EntryKind, post},
};
use resellermail_payments::{Difference, Lane, Missing};
use resellermail_rbac::Db;
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::{
    charging::{balance, books_are_right, deadlocks, futures_join, nothing_below, subscription},
    razorpay::{Fault, OLD_WEBHOOK_SECRET, WEBHOOK_SECRET, sign},
    wallets::can_be_invoiced,
    world::{Home, Reply, Tree, World},
};

struct Shop {
    w: World,
    t: Tree,
    boss: Uuid,
    platform: String,
    master: String,
}

async fn shop() -> Shop {
    let w = World::new().await;
    let t = w.tree().await;
    let boss = w.user(Home::Platform, "SUPER_ADMIN").await;
    can_be_invoiced(&w, t.master).await;
    let (platform, master) = (w.sign_in(&boss).await, w.sign_in(&t.master_admin).await);
    // Mails about signing in.
    w.deliver().await;
    Shop {
        boss: boss.id,
        platform,
        master,
        t,
        w,
    }
}

impl Shop {
    /// Asks for a top-up, without a link yet.
    async fn ask(&self, amount: i64) -> Uuid {
        self.w.reset_limits(self.t.master_admin.id).await;
        let reply = self
            .w
            .post(
                &format!("/api/v1/wallets/{}/top-ups", self.t.master),
                json!({"amount_minor": amount}),
            )
            .header("idempotency-key", &Uuid::now_v7().to_string())
            .token(&self.master)
            .send()
            .await
            .expect(202);
        reply.data()["id"].as_str().unwrap().parse().unwrap()
    }

    /// Asks for a top-up that can be paid.
    async fn top_up(&self, amount: i64) -> Uuid {
        let request = self.ask(amount).await;
        self.w.work_on_payments().await;
        assert_eq!(self.request(request).await["status"], "open");
        request
    }

    /// A top-up that is paid and credited. Returns the ID of Razorpay and ours.
    async fn paid(&self, amount: i64) -> (String, Uuid) {
        let request = self.top_up(amount).await;
        let payment = self.w.razorpay.pay(request);
        let event = self.w.razorpay.link_paid(request, &payment);
        notify(&self.w, &event).await;
        self.w.work_on_payments().await;
        let row = self.payment(&payment).await;
        assert_eq!(row["outcome"], "applied");
        (payment, row["id"].as_str().unwrap().parse().unwrap())
    }

    async fn request(&self, id: Uuid) -> Value {
        let path = format!("/api/v1/payment-requests/{id}");
        let reply = self.w.get(&path).token(&self.platform).send().await;
        reply.expect(200).data().clone()
    }

    /// As the platform sees it. `Null` if it is not there.
    async fn payment(&self, id: &str) -> Value {
        let reply = self
            .w
            .get("/api/v1/payments?limit=100")
            .token(&self.platform)
            .send()
            .await
            .expect(200);
        let all = reply.body["data"].as_array().unwrap();
        let mut found = all.iter().filter(|p| p["provider_payment_id"] == id);
        let one = found.next().cloned().unwrap_or_default();
        assert!(found.next().is_none(), "credited twice");
        one
    }

    async fn refund(&self, payment: Uuid, key: &str, body: Value) -> Reply {
        self.w
            .post(&format!("/api/v1/payments/{payment}/refund"), body)
            .header("idempotency-key", key)
            .token(&self.platform)
            .send()
            .await
    }

    async fn balance(&self) -> i64 {
        balance(&self.w, self.t.master).await
    }

    /// Mails to the administrators of the platform.
    async fn told(&self) -> Vec<String> {
        self.w
            .deliver()
            .await
            .into_iter()
            .filter(|mail| mail.to.starts_with("super_admin@"))
            .map(|mail| mail.subject)
            .collect()
    }
}

async fn signed(w: &World, secret: &str, body: &Value) -> Reply {
    w.post("/api/v1/webhooks/razorpay", body.clone())
        .header("x-razorpay-signature", &sign(secret, &body.to_string()))
        .send()
        .await
}

pub async fn notify(w: &World, body: &Value) {
    signed(w, WEBHOOK_SECRET, body).await.expect(204);
}

/// The same content in other bytes.
fn in_another_order(body: &Value) -> String {
    let fields = body.as_object().unwrap().iter().rev();
    let fields: Vec<_> = fields.map(|(k, v)| format!("{}: {v}", json!(k))).collect();
    format!("{{{}}}", fields.join(", "))
}

async fn stored(w: &World) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM billing.payment_webhooks")
        .fetch_one(&w.root)
        .await
        .unwrap()
}

/// Drops the work after `polls` steps, as if the process had died. `true` if it
/// was done before.
pub async fn dies_after(polls: usize, work: impl Future) -> bool {
    let mut work = pin!(work);
    let mut left = polls;
    poll_fn(|context| {
        if left == 0 {
            return Poll::Ready(false);
        }
        left -= 1;
        match work.as_mut().poll(context) {
            Poll::Ready(_) => Poll::Ready(true),
            Poll::Pending if left == 0 => Poll::Ready(false),
            Poll::Pending => Poll::Pending,
        }
    })
    .await
}

// Links -------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn a_top_up_is_paid_and_credited_once() {
    let s = shop().await;
    let request = s.top_up(50_000).await;
    let link = s.request(request).await;
    assert!(link["url"].as_str().unwrap().starts_with("https://"));
    // Nothing about who pays, and no message to them.
    let sent = s.w.razorpay.books.lock().unwrap().bodies[0].clone();
    assert!(sent.get("customer").is_none());
    assert_eq!(sent["notify"], json!({"sms": false, "email": false}));
    assert_eq!(sent["reminder_enable"], false);

    let payment = s.w.razorpay.pay(request);
    let events = [
        s.w.razorpay.payment_event("payment.captured", &payment),
        s.w.razorpay.link_paid(request, &payment),
    ];
    // Each several times, at the same time.
    let calls = (0..10).map(|n| signed(&s.w, WEBHOOK_SECRET, &events[n % 2]));
    for reply in futures_join(calls).await {
        reply.expect(204);
    }
    assert_eq!(stored(&s.w).await, 2);
    let works = (0..4).map(|_| s.w.work_on_payments());
    futures_join(works).await;
    s.w.work_on_payments_later().await;
    assert_eq!(s.balance().await, 50_000);
    let row = s.payment(&payment).await;
    assert_eq!(row["outcome"], "applied");
    assert_eq!(row["purpose"], "top_up");
    assert_eq!(row["reseller"], s.t.master.to_string());
    let link = s.request(request).await;
    assert_eq!(
        (&link["status"], &link["url"]),
        (&json!("paid"), &Value::Null)
    );
    assert!(s.told().await.is_empty());
    books_are_right(&s.w).await;
}

/// The same signed text under another event ID, which nobody signed.
#[tokio::test]
#[ignore = "needs services"]
async fn a_replayed_notification_credits_nothing() {
    let s = shop().await;
    let request = s.top_up(1_000).await;
    let payment = s.w.razorpay.pay(request);
    let event = s.w.razorpay.link_paid(request, &payment);
    for id in ["evt_1", "evt_2", "evt_3"] {
        let signature = sign(WEBHOOK_SECRET, &event.to_string());
        s.w.post("/api/v1/webhooks/razorpay", event.clone())
            .header("x-razorpay-signature", &signature)
            .header("x-razorpay-event-id", id)
            .send()
            .await
            .expect(204);
        s.w.work_on_payments().await;
    }
    assert_eq!((stored(&s.w).await, s.balance().await), (1, 1_000));
}

#[tokio::test]
#[ignore = "needs services"]
async fn only_what_razorpay_signed_is_taken() {
    let s = shop().await;
    let request = s.top_up(1_000).await;
    let payment = s.w.razorpay.pay(request);
    let event = s.w.razorpay.link_paid(request, &payment);
    let right = sign(WEBHOOK_SECRET, &event.to_string());
    let mut changed = event.clone();
    changed["payload"]["payment_link"]["entity"]["amount"] = json!(9_999_999);
    let foreign = sign("some-other-secret-of-somebody", &event.to_string());
    for (body, signature) in [
        (&event, None),
        (&event, Some("")),
        (&event, Some("zz")),
        (&event, Some(&right[..62])),
        (&event, Some(foreign.as_str())),
        (&changed, Some(right.as_str())),
    ] {
        let mut call = s.w.post("/api/v1/webhooks/razorpay", body.clone());
        if let Some(signature) = signature {
            call = call.header("x-razorpay-signature", signature);
        }
        call.send().await.expect_error(403, "FORBIDDEN");
    }
    assert_eq!(stored(&s.w).await, 0);
    let long = json!({"a": "x".repeat(300_000)});
    let reply = signed(&s.w, WEBHOOK_SECRET, &long).await;
    assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE);
    // After a rotation, repetitions still have the old signature.
    signed(&s.w, OLD_WEBHOOK_SECRET, &event).await.expect(204);
    s.w.work_on_payments().await;
    assert_eq!(s.balance().await, 1_000);
}

/// Whoever has the secret of the webhook still cannot make money.
#[tokio::test]
#[ignore = "needs services"]
async fn a_signed_lie_credits_nothing() {
    let s = shop().await;
    let request = s.top_up(1_000).await;
    let paid = s.w.razorpay.pay(request);
    let mut event = s.w.razorpay.link_paid(request, &paid);
    // Not paid in truth.
    {
        let mut books = s.w.razorpay.books.lock().unwrap();
        books.pages[0].payments.clear();
        books.pages[0].status = "created";
        books.payments.clear();
    }
    notify(&s.w, &event).await;
    event["payload"]["payment_link"]["entity"]["id"] = json!("plink_other");
    notify(&s.w, &event).await;
    s.w.work_on_payments().await;
    s.w.work_on_payments_later().await;
    assert_eq!(s.balance().await, 0);
    assert_eq!(s.request(request).await["status"], "open");
}

#[tokio::test]
#[ignore = "needs services"]
async fn lost_notifications_are_made_up_for() {
    let s = shop().await;
    let request = s.top_up(7_000).await;
    s.w.razorpay.pay(request);
    s.w.work_on_payments().await;
    assert_eq!(s.balance().await, 0);
    s.w.work_on_payments_later().await;
    assert_eq!(s.balance().await, 7_000);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_link_is_made_once_whatever_is_lost() {
    let s = shop().await;
    for (fault, creates) in [
        (Fault::LostAnswer, 1),
        (Fault::LostRequest, 2),
        (Fault::Status(StatusCode::TOO_MANY_REQUESTS), 2),
        (Fault::Status(StatusCode::BAD_GATEWAY), 2),
    ] {
        let before = s.w.razorpay.calls("POST /payment_links/");
        s.w.razorpay.next("POST /payment_links/", fault.clone());
        let request = s.ask(1_000).await;
        s.w.work_on_payments().await;
        assert_eq!(s.request(request).await["status"], "creating", "{fault:?}");
        s.w.work_on_payments_later().await;
        assert_eq!(s.request(request).await["status"], "open", "{fault:?}");
        s.w.razorpay.page(request);
        let calls = s.w.razorpay.calls("POST /payment_links/") - before;
        assert_eq!(calls, creates, "{fault:?}");
    }
    // Refused for good.
    let request = s.ask(1_000).await;
    for _ in 0..8 {
        s.w.razorpay
            .next("POST /payment_links/", Fault::Refuse("no"));
        s.w.work_on_payments_later().await;
    }
    assert_eq!(s.request(request).await["status"], "failed");
}

/// Only the reference tells links apart, also if a filter is ignored.
#[tokio::test]
#[ignore = "needs services"]
async fn a_foreign_link_is_never_taken_for_ours() {
    let s = shop().await;
    s.top_up(1_000).await;
    s.w.razorpay.books.lock().unwrap().ignores_filters = true;
    s.w.razorpay
        .next("POST /payment_links/", Fault::LostRequest);
    let request = s.ask(2_000).await;
    s.w.work_on_payments().await;
    s.w.work_on_payments_later().await;
    assert_eq!(s.request(request).await["status"], "open");
    assert_eq!(s.w.razorpay.page(request).amount, 2_000);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_worker_that_dies_anywhere_makes_one_link() {
    let s = shop().await;
    for polls in 1.. {
        assert!(polls < 300);
        let request = s.ask(1_000).await;
        let worker = s.w.payment_worker();
        let done = dies_after(polls, worker.run_once(Lane::Links)).await;
        s.w.work_on_payments_later().await;
        assert_eq!(s.request(request).await["status"], "open", "{polls}");
        s.w.razorpay.page(request);
        s.w.reset_limits(platform_user(&s).await).await;
        if done {
            break;
        }
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_worker_that_dies_anywhere_credits_once() {
    let s = shop().await;
    let mut expected = 0;
    for polls in 1.. {
        assert!(polls < 500);
        let request = s.top_up(1_000).await;
        let payment = s.w.razorpay.pay(request);
        notify(&s.w, &s.w.razorpay.link_paid(request, &payment)).await;
        let worker = s.w.payment_worker();
        let done = dies_after(polls, worker.run_once(Lane::Notifications)).await;
        s.w.work_on_payments_later().await;
        expected += 1_000;
        assert_eq!(s.balance().await, expected, "{polls}");
        assert_eq!(s.payment(&payment).await["outcome"], "applied");
        s.w.reset_limits(platform_user(&s).await).await;
        if done {
            break;
        }
    }
    books_are_right(&s.w).await;
}

// What does not fit -------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn another_amount_or_currency_is_for_a_person() {
    let s = shop().await;
    for (amount, currency) in [(999, "INR"), (1_001, "INR"), (1_000, "USD")] {
        let request = s.top_up(1_000).await;
        let payment = s.w.razorpay.pay_with(request, amount, currency);
        notify(&s.w, &s.w.razorpay.link_paid(request, &payment)).await;
        s.w.work_on_payments().await;
        s.w.work_on_payments_later().await;
        let row = s.payment(&payment).await;
        assert_eq!(row["outcome"], "unmatched");
        assert_eq!(row["request"], request.to_string());
        assert_eq!(row["refunds"], json!([]));
        assert_eq!(s.told().await, ["A payment could not be assigned"]);
        // Nobody waits any longer for the right payment.
        assert_eq!(s.request(request).await["status"], "failed");
    }
    assert_eq!(s.balance().await, 0);
    assert_eq!(s.w.razorpay.calls("POST /payments/:id/refund"), 0);
}

/// Anybody with access to the account can make a link with our reference.
#[tokio::test]
#[ignore = "needs services"]
async fn another_link_with_our_reference_is_for_a_person() {
    let s = shop().await;
    let request = s.top_up(1_000).await;
    let payment = s.w.razorpay.pay(request);
    let event = s.w.razorpay.payment_event("payment.captured", &payment);
    s.w.razorpay.books.lock().unwrap().pages[0].id = "plink_NotOurs0000000".into();
    notify(&s.w, &event).await;
    s.w.work_on_payments().await;
    assert_eq!(s.payment(&payment).await["outcome"], "unmatched");
    assert_eq!(s.told().await, ["A payment could not be assigned"]);
    assert_eq!(s.balance().await, 0);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_payment_for_something_unknown_is_for_a_person() {
    let s = shop().await;
    let request = s.top_up(1_000).await;
    let payment = s.w.razorpay.pay(request);
    let event = s.w.razorpay.payment_event("payment.captured", &payment);
    s.w.razorpay.books.lock().unwrap().pages[0].reference = "order-from-a-shop".into();
    notify(&s.w, &event).await;
    s.w.work_on_payments().await;
    let row = s.payment(&payment).await;
    assert_eq!(row["outcome"], "unmatched");
    assert_eq!(row["request"], Value::Null);
    assert_eq!(s.told().await, ["A payment could not be assigned"]);
    assert_eq!(s.balance().await, 0);
}

/// The provider may need a moment until it knows what a payment was for.
#[tokio::test]
#[ignore = "needs services"]
async fn a_payment_waits_for_its_link() {
    let s = shop().await;
    let request = s.top_up(1_000).await;
    let payment = s.w.razorpay.pay(request);
    s.w.razorpay.books.lock().unwrap().forgets_payments = true;
    notify(
        &s.w,
        &s.w.razorpay.payment_event("payment.captured", &payment),
    )
    .await;
    s.w.work_on_payments().await;
    assert_eq!(s.payment(&payment).await, Value::Null);
    s.w.razorpay.books.lock().unwrap().forgets_payments = false;
    s.w.work_on_payments_later().await;
    assert_eq!(s.payment(&payment).await["outcome"], "applied");
    assert_eq!(s.balance().await, 1_000);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_failed_attempt_changes_nothing() {
    let s = shop().await;
    let request = s.top_up(1_000).await;
    let payment = s.w.razorpay.pay(request);
    let set = |status: &'static str, page: &'static str| {
        let mut books = s.w.razorpay.books.lock().unwrap();
        books.payments.get_mut(&payment).unwrap().status = status;
        books.pages[0].status = page;
    };
    set("failed", "created");
    let failed = s.w.razorpay.payment_event("payment.failed", &payment);
    notify(&s.w, &failed).await;
    s.w.work_on_payments().await;
    assert_eq!(s.payment(&payment).await, Value::Null);
    // The bank changed its mind, which happens with UPI.
    set("captured", "paid");
    notify(&s.w, &s.w.razorpay.link_paid(request, &payment)).await;
    s.w.work_on_payments().await;
    assert_eq!(s.balance().await, 1_000);
    // And the old notification comes once more.
    let mut again = failed;
    again["created_at"] = json!(1);
    notify(&s.w, &again).await;
    s.w.work_on_payments().await;
    assert_eq!(s.balance().await, 1_000);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_second_payment_goes_back() {
    let s = shop().await;
    let request = s.top_up(1_000).await;
    let first = s.w.razorpay.pay(request);
    let second = s.w.razorpay.pay(request);
    let events = [&second, &first].map(|p| s.w.razorpay.payment_event("payment.captured", p));
    for event in &events {
        notify(&s.w, event).await;
    }
    let works = (0..3).map(|_| s.w.work_on_payments());
    futures_join(works).await;
    s.w.work_on_payments_later().await;
    assert_eq!(s.balance().await, 1_000);
    let (a, b) = (s.payment(&first).await, s.payment(&second).await);
    let (kept, back) = if a["outcome"] == "applied" {
        (a, b)
    } else {
        (b, a)
    };
    assert_eq!(
        (&kept["outcome"], &kept["refunds"]),
        (&json!("applied"), &json!([]))
    );
    assert_eq!(back["outcome"], "unapplied");
    assert_eq!(back["refunds"][0]["status"], "done");
    assert_eq!(back["refunds"][0]["amount_minor"], 1_000);
    assert_eq!(s.w.razorpay.books.lock().unwrap().refunds.len(), 1);
    books_are_right(&s.w).await;
}

/// Money after the end of the link is still what was asked for.
#[tokio::test]
#[ignore = "needs services"]
async fn a_top_up_counts_after_its_link_has_ended() {
    let s = shop().await;
    let request = s.top_up(1_000).await;
    s.w.razorpay.books.lock().unwrap().pages[0].status = "expired";
    s.w.work_on_payments_later().await;
    assert_eq!(s.request(request).await["status"], "expired");
    let payment = s.w.razorpay.pay(request);
    notify(&s.w, &s.w.razorpay.link_paid(request, &payment)).await;
    s.w.work_on_payments().await;
    assert_eq!(s.balance().await, 1_000);
    assert_eq!(s.request(request).await["status"], "paid");
}

// Subscriptions of direct customers ---------------------------------------

struct Order {
    customer: Uuid,
    subscription: Uuid,
    request: Uuid,
}

/// A direct customer who has ordered and can pay 1180.
async fn order(s: &Shop) -> Order {
    let w = &s.w;
    let customer = w.customer(None).await;
    sqlx::query(
        "INSERT INTO billing.profiles (id, customer_id, legal_name, address, state_code)
         VALUES (gen_random_uuid(), $1, 'C', 'Street 3', '29')",
    )
    .bind(customer)
    .execute(&w.root)
    .await
    .unwrap();
    let subscription = subscription(w, customer).await;
    let (plan, version): (Uuid, i64) = sqlx::query_as(
        "UPDATE billing.subscriptions SET status = 'pending', period_start = NULL,
             period_end = NULL, anchor_day = NULL WHERE id = $1 RETURNING plan_id, version",
    )
    .bind(subscription)
    .fetch_one(&w.root)
    .await
    .unwrap();
    let today = OffsetDateTime::now_utc().date();
    let line = Line {
        seller: None,
        buyer: Buyer::Customer(customer),
        kind: ChargeKind::Start,
        reference: "start:1".into(),
        description: "Plan".into(),
        period_start: today,
        period_end: today + Duration::days(30),
        net: 1_000,
        tax: Tax {
            rate_bp: 1800,
            igst: 180,
            ..Tax::default()
        },
        sac: Some("998315".into()),
        seller_state: Some("27".into()),
        buyer_state: Some("29".into()),
    };
    let wanted = ForSubscription {
        customer,
        subscription,
        version,
        purpose: Purpose::Start,
        plan,
        interval: Interval::Month,
        extra_mailboxes: 0,
        lines: &[line],
        description: "Plan",
        expires_at: OffsetDateTime::now_utc() + Duration::days(3),
        key: None,
        actor: None,
    };
    let mut tx = Db::new(w.app.clone()).begin_system().await.unwrap();
    let request = ask(tx.conn(), &wanted).await.unwrap();
    tx.commit().await.unwrap();
    w.work_on_payments().await;
    Order {
        customer,
        subscription,
        request,
    }
}

async fn status(s: &Shop, subscription: Uuid) -> String {
    sqlx::query_scalar("SELECT status FROM billing.subscriptions WHERE id = $1")
        .bind(subscription)
        .fetch_one(&s.w.root)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_order_starts_with_its_payment() {
    let s = shop().await;
    let o = order(&s).await;
    let payment = s.w.razorpay.pay(o.request);
    let events = [
        s.w.razorpay.link_paid(o.request, &payment),
        s.w.razorpay.payment_event("payment.captured", &payment),
    ];
    for event in &events {
        notify(&s.w, event).await;
    }
    futures_join((0..3).map(|_| s.w.work_on_payments())).await;
    s.w.work_on_payments_later().await;
    assert_eq!(status(&s, o.subscription).await, "active");
    let row = s.payment(&payment).await;
    assert_eq!(
        (&row["outcome"], &row["purpose"]),
        (&json!("applied"), &json!("start"))
    );
    let charged: i64 =
        sqlx::query_scalar("SELECT count(*) FROM billing.charges WHERE subscription_id = $1")
            .bind(o.subscription)
            .fetch_one(&s.w.root)
            .await
            .unwrap();
    assert_eq!(charged, 1);
    // A reseller that gets the customer later learns no amount.
    let details: Vec<Value> = sqlx::query_scalar(
        "SELECT detail FROM audit.audit_logs WHERE customer_id = $1 AND action = 'payment.received'",
    )
    .bind(o.customer)
    .fetch_all(&s.w.root)
    .await
    .unwrap();
    assert_eq!(
        details,
        [json!({"purpose": "start", "outcome": "applied", "name": "Plan"})]
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_worker_that_dies_anywhere_starts_an_order_once() {
    let s = shop().await;
    for polls in 1.. {
        assert!(polls < 500);
        let o = order(&s).await;
        let payment = s.w.razorpay.pay(o.request);
        notify(&s.w, &s.w.razorpay.link_paid(o.request, &payment)).await;
        let worker = s.w.payment_worker();
        let done = dies_after(polls, worker.run_once(Lane::Notifications)).await;
        s.w.work_on_payments_later().await;
        assert_eq!(status(&s, o.subscription).await, "active", "{polls}");
        assert_eq!(s.payment(&payment).await["outcome"], "applied", "{polls}");
        s.w.reset_limits(platform_user(&s).await).await;
        if done {
            break;
        }
    }
}

async fn change_of_mind(s: &Shop, o: &Order) {
    let mut tx = Db::new(s.w.app.clone()).begin_system().await.unwrap();
    withdraw(tx.conn(), o.subscription).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_withdrawn_request_is_cancelled_at_the_provider() {
    let s = shop().await;
    let o = order(&s).await;
    change_of_mind(&s, &o).await;
    s.w.work_on_payments().await;
    assert_eq!(s.request(o.request).await["status"], "cancelled");
    assert_eq!(s.w.razorpay.page(o.request).status, "cancelled");
}

#[tokio::test]
#[ignore = "needs services"]
async fn money_after_a_withdrawal_goes_back() {
    let s = shop().await;
    // Paid before the provider hears of the withdrawal, or while it does.
    for race in [false, true] {
        let o = order(&s).await;
        change_of_mind(&s, &o).await;
        if race {
            s.w.razorpay
                .next("GET /payment_links/:id", Fault::LostRequest);
            s.w.work_on_payments().await;
        }
        let payment = s.w.razorpay.pay(o.request);
        s.w.work_on_payments_later().await;
        s.w.work_on_payments_later().await;
        let row = s.payment(&payment).await;
        assert_eq!(row["outcome"], "unapplied");
        assert_eq!(row["refunds"][0]["status"], "done");
        assert_eq!(status(&s, o.subscription).await, "pending");
        assert_eq!(s.request(o.request).await["status"], "cancelled");
    }
}

/// Paid at the last moment, and heard of only after the order had ended.
#[tokio::test]
#[ignore = "needs services"]
async fn money_for_a_forgotten_order_goes_back() {
    let s = shop().await;
    let o = order(&s).await;
    s.w.sql(
        "UPDATE billing.subscriptions SET created_at = now() - interval '15 days';
         UPDATE billing.payment_requests SET created_at = now() - interval '15 days',
             status = 'expired'",
    )
    .await;
    assert!(s.w.billing_worker().forget_once().await.unwrap());
    assert_eq!(status(&s, o.subscription).await, "ended");
    let payment = s.w.razorpay.pay(o.request);
    notify(&s.w, &s.w.razorpay.link_paid(o.request, &payment)).await;
    s.w.work_on_payments().await;
    s.w.work_on_payments_later().await;
    let row = s.payment(&payment).await;
    assert_eq!(row["outcome"], "unapplied");
    assert_eq!(row["refunds"][0]["status"], "done");
    assert_eq!(status(&s, o.subscription).await, "ended");
}

/// The subscription changed, although nobody withdrew the request.
#[tokio::test]
#[ignore = "needs services"]
async fn money_for_an_old_version_goes_back() {
    let s = shop().await;
    let o = order(&s).await;
    sqlx::query("UPDATE billing.subscriptions SET version = version + 1 WHERE id = $1")
        .bind(o.subscription)
        .execute(&s.w.root)
        .await
        .unwrap();
    let payment = s.w.razorpay.pay(o.request);
    notify(&s.w, &s.w.razorpay.link_paid(o.request, &payment)).await;
    s.w.work_on_payments().await;
    let row = s.payment(&payment).await;
    assert_eq!(row["outcome"], "unapplied");
    assert_eq!(row["refunds"][0]["status"], "done");
    assert_eq!(status(&s, o.subscription).await, "pending");
    assert_eq!(s.request(o.request).await["status"], "cancelled");
}

/// Moving withdraws the request. Should one be left, it is worth nothing.
#[tokio::test]
#[ignore = "needs services"]
async fn a_customer_of_a_reseller_starts_nothing_by_paying() {
    let s = shop().await;
    let o = order(&s).await;
    sqlx::query("UPDATE customer.customers SET reseller_id = $2 WHERE id = $1")
        .bind(o.customer)
        .bind(s.t.master)
        .execute(&s.w.root)
        .await
        .unwrap();
    let payment = s.w.razorpay.pay(o.request);
    notify(&s.w, &s.w.razorpay.link_paid(o.request, &payment)).await;
    s.w.work_on_payments().await;
    s.w.work_on_payments_later().await;
    let row = s.payment(&payment).await;
    assert_eq!(row["outcome"], "unapplied");
    assert_eq!(row["refunds"][0]["status"], "done");
    assert_eq!(status(&s, o.subscription).await, "pending");
}

// Refunds -----------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn a_refund_takes_unused_money_once() {
    let s = shop().await;
    let (payment, id) = s.paid(10_000).await;
    let same = (0..5).map(|_| s.refund(id, "k", json!({"amount_minor": 4_000})));
    let replies = futures_join(same).await;
    for reply in &replies {
        assert_eq!(reply.status, 202, "{}", reply.body);
        assert_eq!(reply.data()["id"], replies[0].data()["id"]);
    }
    // Before the provider knows of it.
    assert_eq!(s.balance().await, 6_000);
    futures_join((0..3).map(|_| s.w.work_on_payments())).await;
    s.w.work_on_payments_later().await;
    let row = s.payment(&payment).await;
    assert_eq!(row["refunds"].as_array().unwrap().len(), 1);
    assert_eq!(row["refunds"][0]["status"], "done");
    assert_eq!(s.w.razorpay.books.lock().unwrap().refunds.len(), 1);

    for (key, body, status) in [
        ("k", json!({"amount_minor": 4_001}), 409),
        ("k2", json!({"amount_minor": 6_001}), 409),
        ("k2", json!({"amount_minor": 99}), 422),
        ("k2", json!({"amount_minor": -5}), 422),
        ("", json!({"amount_minor": 500}), 422),
    ] {
        let reply = s.refund(id, key, body).await;
        assert_eq!(reply.status, status, "{key}: {}", reply.body);
    }
    // The rest, without naming it.
    s.refund(id, "k3", json!({})).await.expect(202);
    s.w.work_on_payments().await;
    assert_eq!(s.balance().await, 0);
    s.refund(id, "k4", json!({}))
        .await
        .expect_error(409, "CONFLICT");
    // The provider tells us what we know.
    let refund = s.w.razorpay.books.lock().unwrap().refunds[0].id.clone();
    for event in ["refund.created", "refund.processed"] {
        notify(&s.w, &s.w.razorpay.refund_event(event, &refund)).await;
    }
    s.w.work_on_payments().await;
    assert_eq!(s.balance().await, 0);
    assert!(s.told().await.is_empty());
    books_are_right(&s.w).await;
}

/// The wallet holds enough, but it came from another payment.
#[tokio::test]
#[ignore = "needs services"]
async fn no_payment_is_refunded_beyond_its_amount() {
    let s = shop().await;
    let (_, id) = s.paid(1_000).await;
    s.paid(5_000).await;
    s.refund(id, "a", json!({"amount_minor": 1_001}))
        .await
        .expect_error(409, "CONFLICT");
    s.refund(id, "b", json!({"amount_minor": 600}))
        .await
        .expect(202);
    s.refund(id, "c", json!({"amount_minor": 401}))
        .await
        .expect_error(409, "CONFLICT");
    let rest = s.refund(id, "d", json!({})).await.expect(202);
    assert_eq!(rest.data()["amount_minor"], 400);
    assert_eq!(s.balance().await, 5_000);
}

#[tokio::test]
#[ignore = "needs services"]
async fn refunds_never_come_from_credit() {
    let s = shop().await;
    let (_, id) = s.paid(1_000).await;
    sqlx::query(
        "UPDATE reseller.reseller_wallets SET credit_limit_minor = 100000 WHERE reseller_id = $1",
    )
    .bind(s.t.master)
    .execute(&s.w.root)
    .await
    .unwrap();
    let mut tx = Db::new(s.w.app.clone()).begin_system().await.unwrap();
    let used = Entry {
        kind: EntryKind::ManualDebit,
        amount: 700,
        reference: "used",
        description: "Used",
        actor: None,
    };
    post(tx.conn(), s.t.master, &used).await.unwrap();
    tx.commit().await.unwrap();
    s.refund(id, "a", json!({"amount_minor": 301}))
        .await
        .expect_error(409, "CONFLICT");
    // Different ones at the same time.
    let calls = ["b", "c", "d"].map(|key| s.refund(id, key, json!({"amount_minor": 200})));
    let done = futures_join(calls.into_iter()).await;
    assert_eq!(done.iter().filter(|r| r.status == 202).count(), 1);
    assert_eq!(s.balance().await, 100);
    let reply = s.refund(id, "e", json!({})).await.expect(202);
    assert_eq!(reply.data()["amount_minor"], 100);
    assert_eq!(s.balance().await, 0);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_refused_refund_returns_to_the_wallet() {
    let s = shop().await;
    let (payment, id) = s.paid(1_000).await;
    s.w.razorpay.next(
        "POST /payments/:id/refund",
        Fault::Refuse("Your account does not have enough balance."),
    );
    s.refund(id, "a", json!({})).await.expect(202);
    assert_eq!(s.balance().await, 0);
    s.w.work_on_payments().await;
    s.w.work_on_payments_later().await;
    assert_eq!(s.balance().await, 1_000);
    assert_eq!(s.payment(&payment).await["refunds"][0]["status"], "refused");
    assert_eq!(s.told().await, ["A refund was refused"]);
    // Not tried again by itself.
    assert_eq!(s.w.razorpay.calls("POST /payments/:id/refund"), 1);
    books_are_right(&s.w).await;

    // Accepted first, then failed at the bank.
    s.w.razorpay.books.lock().unwrap().refunds_become = "pending";
    s.refund(id, "b", json!({})).await.expect(202);
    s.w.work_on_payments().await;
    let newest = &s.payment(&payment).await["refunds"][0];
    assert_eq!(
        (&newest["status"], s.balance().await),
        (&json!("pending"), 0)
    );
    let refund = s.w.razorpay.books.lock().unwrap().refunds[0].id.clone();
    s.w.razorpay.finish_refund(&refund, "failed");
    let event = s.w.razorpay.refund_event("refund.failed", &refund);
    notify(&s.w, &event).await;
    s.w.work_on_payments().await;
    s.w.work_on_payments_later().await;
    assert_eq!(s.balance().await, 1_000);
    assert_eq!(s.payment(&payment).await["refunds"][0]["status"], "refused");
    assert_eq!(s.told().await, ["A refund was refused"]);
    books_are_right(&s.w).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_unclear_refund_is_never_done_twice_nor_returned() {
    let s = shop().await;
    for (n, fault) in [
        Fault::LostAnswer,
        Fault::LostRequest,
        Fault::Status(StatusCode::TOO_MANY_REQUESTS),
        Fault::Status(StatusCode::INTERNAL_SERVER_ERROR),
        Fault::Status(StatusCode::CONFLICT),
        Fault::Status(StatusCode::UNAUTHORIZED),
    ]
    .into_iter()
    .enumerate()
    {
        let (payment, id) = s.paid(1_000).await;
        s.w.razorpay
            .next("POST /payments/:id/refund", fault.clone());
        s.refund(id, "a", json!({})).await.expect(202);
        s.w.work_on_payments().await;
        assert_eq!(s.balance().await, 0, "{fault:?}");
        let row = s.payment(&payment).await;
        assert_eq!(row["refunds"][0]["status"], "requested", "{fault:?}");
        let before = s.w.razorpay.calls("POST /payments/:id/refund");
        s.w.work_on_payments_later().await;
        // Looked up first, not only protected by the key of the call.
        let again = usize::from(!matches!(fault, Fault::LostAnswer));
        let calls = s.w.razorpay.calls("POST /payments/:id/refund");
        assert_eq!(calls, before + again, "{fault:?}");
        let row = s.payment(&payment).await;
        assert_eq!(row["refunds"][0]["status"], "done", "{fault:?}");
        assert_eq!(s.w.razorpay.books.lock().unwrap().refunds.len(), n + 1);
        assert_eq!(s.balance().await, 0);
    }
    assert!(s.told().await.is_empty());
    books_are_right(&s.w).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_worker_that_dies_anywhere_pays_back_once() {
    let s = shop().await;
    for polls in 1.. {
        assert!(polls < 500);
        let (payment, id) = s.paid(1_000).await;
        s.refund(id, "a", json!({})).await.expect(202);
        let worker = s.w.payment_worker();
        let done = dies_after(polls, worker.run_once(Lane::Refunds)).await;
        s.w.work_on_payments_later().await;
        let row = s.payment(&payment).await;
        assert_eq!(row["refunds"].as_array().unwrap().len(), 1, "{polls}");
        assert_eq!(row["refunds"][0]["status"], "done", "{polls}");
        let refunds = s.w.razorpay.books.lock().unwrap().refunds.clone();
        assert_eq!(refunds.iter().filter(|r| r.payment == payment).count(), 1);
        assert_eq!(s.balance().await, 0, "{polls}");
        s.w.reset_limits(platform_user(&s).await).await;
        if done {
            break;
        }
    }
    books_are_right(&s.w).await;
}

async fn platform_user(s: &Shop) -> Uuid {
    sqlx::query_scalar("SELECT user_id FROM identity.user_roles WHERE role = 'SUPER_ADMIN'")
        .fetch_one(&s.w.root)
        .await
        .unwrap()
}

/// If our account at the provider is empty, the promise is kept later.
#[tokio::test]
#[ignore = "needs services"]
async fn money_that_gave_nothing_is_offered_back_again() {
    let s = shop().await;
    let o = order(&s).await;
    change_of_mind(&s, &o).await;
    let payment = s.w.razorpay.pay(o.request);
    let refuse = || {
        s.w.razorpay.next(
            "POST /payments/:id/refund",
            Fault::Refuse("Your account does not have enough balance."),
        );
    };
    refuse();
    s.w.work_on_payments().await;
    let row = s.payment(&payment).await;
    assert_eq!(row["refunds"][0]["status"], "requested");
    s.w.work_on_payments_later().await;
    let row = s.payment(&payment).await;
    assert_eq!(row["refunds"][0]["status"], "done");

    // But not for ever.
    let o = order(&s).await;
    change_of_mind(&s, &o).await;
    let payment = s.w.razorpay.pay(o.request);
    for _ in 0..24 {
        refuse();
        s.w.work_on_payments_later().await;
    }
    let row = s.payment(&payment).await;
    assert_eq!(row["refunds"][0]["status"], "refused");
    assert_eq!(s.told().await, ["A refund was refused"]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_refund_made_at_the_provider_is_debited_once() {
    let s = shop().await;
    let (payment, _) = s.paid(1_000).await;
    let refund = s.w.razorpay.refund_by_hand(&payment, 300);
    for event in ["refund.processed", "refund.created"] {
        let event = s.w.razorpay.refund_event(event, &refund);
        notify(&s.w, &event).await;
    }
    futures_join((0..3).map(|_| s.w.work_on_payments())).await;
    s.w.work_on_payments_later().await;
    assert_eq!(s.balance().await, 700);
    let row = s.payment(&payment).await;
    assert_eq!(row["refunds"].as_array().unwrap().len(), 1);
    assert_eq!(row["refunds"][0]["reason"], "external");
    assert_eq!(row["refunds"][0]["status"], "done");
    assert_eq!(s.told().await, ["A payment was paid back at Razorpay"]);

    // Also if the money is used up: the balance becomes negative.
    let mut tx = Db::new(s.w.app.clone()).begin_system().await.unwrap();
    let used = Entry {
        kind: EntryKind::ManualDebit,
        amount: 700,
        reference: "used",
        description: "Used",
        actor: None,
    };
    post(tx.conn(), s.t.master, &used).await.unwrap();
    tx.commit().await.unwrap();
    let refund = s.w.razorpay.refund_by_hand(&payment, 700);
    let event = s.w.razorpay.refund_event("refund.processed", &refund);
    notify(&s.w, &event).await;
    s.w.work_on_payments().await;
    assert_eq!(s.balance().await, -700);
    books_are_right(&s.w).await;
}

/// Somebody was faster at the provider, and its notification got lost.
#[tokio::test]
#[ignore = "needs services"]
async fn a_refund_that_was_already_made_by_hand_is_noticed() {
    let s = shop().await;
    let (payment, id) = s.paid(1_000).await;
    s.w.razorpay.refund_by_hand(&payment, 1_000);
    s.refund(id, "a", json!({})).await.expect(202);
    s.w.work_on_payments().await;
    s.w.work_on_payments_later().await;
    let row = s.payment(&payment).await;
    let states: Vec<_> = row["refunds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["reason"].as_str().unwrap(), r["status"].as_str().unwrap()))
        .collect();
    assert_eq!(states, [("external", "done"), ("request", "refused")]);
    assert_eq!(s.balance().await, 0);
    books_are_right(&s.w).await;
}

/// Both need the reseller and its wallet.
#[tokio::test]
#[ignore = "needs services"]
async fn closing_a_reseller_and_moving_its_money_never_block_each_other() {
    let s = shop().await;
    let (payment, id) = s.paid(100_000).await;
    nothing_below(&s.w, s.t.master).await;
    let path = format!("/api/v1/resellers/{}/close", s.t.master);
    let close = async || {
        // Comes as far as the wallet, which is not empty.
        s.w.post(&path, json!({}))
            .token(&s.platform)
            .send()
            .await
            .expect_error(409, "CONFLICT");
    };
    for round in 0..40 {
        s.w.reset_limits(s.boss).await;
        let by_hand = s.w.razorpay.refund_by_hand(&payment, 100);
        let mut events = vec![s.w.razorpay.refund_event("refund.processed", &by_hand)];
        if round % 4 == 0 {
            let dispute = format!("disp_{round}");
            let lost = s.w.razorpay.dispute_event("lost", &dispute, &payment, 100);
            events.push(lost);
        }
        for event in &events {
            notify(&s.w, event).await;
        }
        let key = format!("r{round}");
        let refund = async {
            let body = json!({"amount_minor": 100});
            s.refund(id, &key, body).await.expect(202);
        };
        let closing = futures_join((0..4).map(|_| close()));
        tokio::join!(closing, refund, s.w.work_on_payments());
    }
    s.w.work_on_payments_later().await;
    assert_eq!(s.balance().await, 100_000 - 40 * 200 - 10 * 100);
    let failed: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM billing.payment_webhooks WHERE failures > 0)
              + (SELECT count(*) FROM billing.refunds WHERE failures > 0)",
    )
    .fetch_one(&s.w.root)
    .await
    .unwrap();
    assert_eq!((failed, deadlocks(&s.w).await), (0, 0));
    books_are_right(&s.w).await;
}

// Disputes ----------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn a_lost_dispute_takes_the_money_and_a_won_one_returns_it() {
    let s = shop().await;
    let (payment, id) = s.paid(1_000).await;
    let tell = async |state: &str| {
        let event = s.w.razorpay.dispute_event(state, "disp_1", &payment, 1_000);
        notify(&s.w, &event).await;
        s.w.work_on_payments().await;
    };
    tell("created").await;
    assert_eq!(s.balance().await, 1_000);
    // Or the money would leave twice.
    s.refund(id, "a", json!({}))
        .await
        .expect_error(409, "CONFLICT");
    tell("lost").await;
    assert_eq!(s.balance().await, 0);
    s.refund(id, "a", json!({}))
        .await
        .expect_error(409, "CONFLICT");
    // The provider may report the same loss as a refund.
    let refund = s.w.razorpay.refund_by_hand(&payment, 1_000);
    let event = s.w.razorpay.refund_event("refund.processed", &refund);
    notify(&s.w, &event).await;
    s.w.work_on_payments().await;
    assert_eq!(s.balance().await, 0);
    tell("won").await;
    assert_eq!(s.balance().await, 1_000);
    // Late and repeated ones.
    for state in ["created", "lost", "closed"] {
        let mut event = s.w.razorpay.dispute_event(state, "disp_1", &payment, 1_000);
        event["created_at"] = json!(5);
        notify(&s.w, &event).await;
        s.w.work_on_payments().await;
    }
    assert_eq!(s.balance().await, 1_000);
    let told = s.told().await;
    let disputed = told.iter().filter(|t| *t == "A payment is disputed");
    assert_eq!(disputed.count(), 3);
    books_are_right(&s.w).await;
}

/// The wallet holds enough, but it came from another payment.
#[tokio::test]
#[ignore = "needs services"]
async fn what_the_bank_took_is_not_refunded_as_well() {
    let s = shop().await;
    let (payment, id) = s.paid(1_000).await;
    s.paid(5_000).await;
    let event = s.w.razorpay.dispute_event("lost", "disp_1", &payment, 600);
    notify(&s.w, &event).await;
    s.w.work_on_payments().await;
    assert_eq!(s.balance().await, 5_400);
    s.refund(id, "a", json!({"amount_minor": 401}))
        .await
        .expect_error(409, "CONFLICT");
    let rest = s.refund(id, "b", json!({})).await.expect(202);
    assert_eq!(rest.data()["amount_minor"], 400);
    assert_eq!(s.balance().await, 5_000);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_dispute_can_make_a_balance_negative_and_come_first() {
    let s = shop().await;
    // Known to us only through the dispute.
    let request = s.top_up(1_000).await;
    let payment = s.w.razorpay.pay(request);
    let event =
        s.w.razorpay
            .dispute_event("lost", "disp_1", &payment, 1_000);
    notify(&s.w, &event).await;
    s.w.work_on_payments().await;
    assert_eq!(s.balance().await, 0);
    assert_eq!(s.payment(&payment).await["outcome"], "applied");

    let (payment, id) = s.paid(1_000).await;
    s.refund(id, "a", json!({"amount_minor": 400}))
        .await
        .expect(202);
    let mut tx = Db::new(s.w.app.clone()).begin_system().await.unwrap();
    let used = Entry {
        kind: EntryKind::ManualDebit,
        amount: 600,
        reference: "used",
        description: "Used",
        actor: None,
    };
    post(tx.conn(), s.t.master, &used).await.unwrap();
    tx.commit().await.unwrap();
    let event = s.w.razorpay.dispute_event("lost", "disp_2", &payment, 600);
    notify(&s.w, &event).await;
    s.w.work_on_payments().await;
    assert_eq!(s.balance().await, -600);
    books_are_right(&s.w).await;
}

// Documents ---------------------------------------------------------------

async fn papers(s: &Shop) -> Vec<String> {
    sqlx::query_scalar("SELECT kind FROM billing.documents ORDER BY created_at, id")
        .fetch_all(&s.w.root)
        .await
        .unwrap()
}

/// Money counts even if its document cannot be written yet.
#[tokio::test]
#[ignore = "needs services"]
async fn a_missing_address_never_loses_money() {
    let s = shop().await;
    let o = order(&s).await;
    let top_up = s.top_up(11_800).await;
    // Kept aside: this is what the buyers enter later.
    s.w.sql(
        "ALTER TABLE billing.profile_versions DROP CONSTRAINT profile_versions_profile_id_fkey;
         CREATE TABLE public.kept AS SELECT * FROM billing.profiles;
         CREATE TABLE public.kept_versions AS SELECT * FROM billing.profile_versions;
         DELETE FROM billing.profile_versions; DELETE FROM billing.profiles",
    )
    .await;
    let mut paid = Vec::new();
    for request in [top_up, o.request] {
        let payment = s.w.razorpay.pay(request);
        notify(&s.w, &s.w.razorpay.link_paid(request, &payment)).await;
        paid.push(payment);
    }
    s.w.work_on_payments().await;
    assert_eq!(s.balance().await, 11_800);
    assert_eq!(status(&s, o.subscription).await, "active");
    let id = s.payment(&paid[0]).await["id"].as_str().unwrap().to_owned();
    s.refund(id.parse().unwrap(), "a", json!({"amount_minor": 1_180}))
        .await
        .expect(202);
    s.w.work_on_payments().await;
    let row = s.payment(&paid[0]).await;
    assert_eq!(row["refunds"][0]["status"], "done");
    assert_eq!(s.balance().await, 10_620);
    assert_eq!(papers(&s).await, [""; 0]);
    let worker = s.w.payment_worker();
    worker.write_missing_documents().await.unwrap();
    assert_eq!(papers(&s).await, [""; 0]);

    s.w.sql("INSERT INTO billing.profiles SELECT * FROM public.kept")
        .await;
    for _ in 0..2 {
        worker.write_missing_documents().await.unwrap();
        assert_eq!(
            papers(&s).await,
            ["invoice", "receipt_voucher", "refund_voucher"]
        );
    }
    books_are_right(&s.w).await;
}

/// Without vouchers there is nothing to write later either.
#[tokio::test]
#[ignore = "needs services"]
async fn documents_are_written_with_the_money() {
    let s = shop().await;
    let (_, id) = s.paid(11_800).await;
    s.refund(id, "a", json!({"amount_minor": 1_180}))
        .await
        .expect(202);
    s.w.work_on_payments().await;
    let o = order(&s).await;
    let payment = s.w.razorpay.pay(o.request);
    notify(&s.w, &s.w.razorpay.link_paid(o.request, &payment)).await;
    s.w.work_on_payments().await;
    let written = ["receipt_voucher", "refund_voucher", "invoice"];
    assert_eq!(papers(&s).await, written);
    s.w.sql("UPDATE billing.tax_settings SET receipt_vouchers = false")
        .await;
    s.paid(1_000).await;
    s.w.payment_worker()
        .write_missing_documents()
        .await
        .unwrap();
    assert_eq!(papers(&s).await, written);
}

/// Somebody is told if a notification is never understood.
#[tokio::test]
#[ignore = "needs services"]
async fn a_notification_that_is_given_up_is_reported() {
    let s = shop().await;
    let request = s.top_up(1_000).await;
    let payment = s.w.razorpay.pay(request);
    let event = s.w.razorpay.payment_event("payment.captured", &payment);
    notify(&s.w, &event).await;
    s.w.sql("UPDATE billing.payment_webhooks SET failures = 11")
        .await;
    let down = || {
        let fault = Fault::Status(StatusCode::BAD_GATEWAY);
        s.w.razorpay.next("GET /payments/:id", fault);
    };
    // The provider being away is no failure of the notification,
    down();
    s.w.work_on_payments().await;
    assert!(s.told().await.is_empty());
    // but not for ever.
    s.w.sql("UPDATE billing.payment_webhooks SET received_at = now() - interval '6 days'")
        .await;
    down();
    s.w.work_on_payments_later().await;
    assert_eq!(s.told().await, ["A payment notification was given up"]);
    // The link still leads to the money.
    s.w.work_on_payments_later().await;
    assert_eq!(s.balance().await, 1_000);
}

/// With a wrong clock, no certificate of the provider counts, and everything looks old.
#[tokio::test]
#[ignore = "needs services"]
async fn no_payment_is_given_up_while_the_clock_may_be_wrong() {
    let s = shop().await;
    let request = s.top_up(1_000).await;
    let payment = s.w.razorpay.pay(request);
    let event = s.w.razorpay.payment_event("payment.captured", &payment);
    notify(&s.w, &event).await;
    let open = s.top_up(500).await;
    s.w.clock_jumps().await;
    s.w.sql(
        "UPDATE billing.payment_webhooks SET received_at = received_at - interval '1 year';
         UPDATE billing.payment_requests SET created_at = created_at - interval '1 year',
             expires_at = expires_at - interval '1 year'",
    )
    .await;
    for _ in 0..2 {
        let fault = Fault::Status(StatusCode::BAD_GATEWAY);
        s.w.razorpay.next("GET /payments/:id", fault);
        s.w.work_on_payments_later().await;
        assert!(s.told().await.is_empty());
        assert_eq!(s.request(open).await["status"], "open");
        s.w.look_at_clock().await;
    }
    s.w.work_on_payments_later().await;
    assert_eq!(s.balance().await, 1_000);
    s.w.waiting_is_over().await;
    s.w.work_on_payments_later().await;
    assert_eq!(s.request(open).await["status"], "expired");
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_answer_that_makes_no_sense_is_given_up() {
    let s = shop().await;
    let (payment, _) = s.paid(1_000).await;
    let mut event = s.w.razorpay.payment_event("payment.captured", &payment);
    event["payload"]["payment"]["entity"]["id"] = json!("pay_unknown");
    notify(&s.w, &event).await;
    for _ in 0..13 {
        s.w.work_on_payments_later().await;
    }
    assert_eq!(s.told().await, ["A payment notification was given up"]);
}

/// Neither a long outage nor giving up loses a refund for good.
#[tokio::test]
#[ignore = "needs services"]
async fn a_refund_survives_an_outage_and_can_be_sent_again() {
    let s = shop().await;
    let (payment, _) = s.paid(1_000).await;
    let away = [
        Fault::Status(StatusCode::SERVICE_UNAVAILABLE),
        Fault::Status(StatusCode::UNAUTHORIZED),
        Fault::Status(StatusCode::TOO_MANY_REQUESTS),
        Fault::LostRequest,
    ];
    let refund = s.w.razorpay.refund_by_hand(&payment, 300);
    let event = s.w.razorpay.refund_event("refund.processed", &refund);
    notify(&s.w, &event).await;
    for fault in away.iter().cycle().take(16) {
        s.w.razorpay.next("GET /payments/:id", fault.clone());
        s.w.work_on_payments_later().await;
    }
    assert_eq!(s.balance().await, 1_000);
    s.w.work_on_payments_later().await;
    assert_eq!(s.balance().await, 700);
    assert_eq!(s.told().await, ["A payment was paid back at Razorpay"]);

    // Given up, and later even erased.
    let refund = s.w.razorpay.refund_by_hand(&payment, 200);
    let event = s.w.razorpay.refund_event("refund.processed", &refund);
    notify(&s.w, &event).await;
    s.w.sql(
        "UPDATE billing.payment_webhooks SET received_at = now() - interval '6 days'
         WHERE processed_at IS NULL",
    )
    .await;
    s.w.razorpay.next("GET /payments/:id", away[0].clone());
    s.w.work_on_payments_later().await;
    assert_eq!(s.told().await, ["A payment notification was given up"]);
    s.w.sql("UPDATE billing.payment_webhooks SET received_at = now() - interval '91 days'")
        .await;
    let worker = s.w.payment_worker();
    worker.erase_old_notifications().await.unwrap();
    s.w.work_on_payments_later().await;
    assert_eq!(s.balance().await, 700);
    notify(&s.w, &event).await;
    worker.erase_old_notifications().await.unwrap();
    s.w.work_on_payments().await;
    assert_eq!(s.balance().await, 500);
    assert_eq!(s.told().await, ["A payment was paid back at Razorpay"]);

    // What was done stays done, whatever comes again and in which bytes.
    let calls = s.w.razorpay.calls("GET /payments/:id");
    notify(&s.w, &event).await;
    s.w.work_on_payments_later().await;
    assert_eq!(s.w.razorpay.calls("GET /payments/:id"), calls);
    let other = in_another_order(&event);
    let before = stored(&s.w).await;
    s.w.call("POST", "/api/v1/webhooks/razorpay")
        .header("x-razorpay-signature", &sign(WEBHOOK_SECRET, &other))
        .text(other)
        .send()
        .await
        .expect(204);
    s.w.work_on_payments().await;
    assert_eq!(stored(&s.w).await, before + 1);
    assert_eq!(s.w.razorpay.calls("GET /payments/:id"), calls + 1);
    assert_eq!(s.balance().await, 500);
    books_are_right(&s.w).await;
}

/// Never looked at within 90 days, for example because no worker ran.
#[tokio::test]
#[ignore = "needs services"]
async fn a_notification_that_was_never_processed_can_be_sent_again() {
    let s = shop().await;
    let (payment, _) = s.paid(1_000).await;
    let refund = s.w.razorpay.refund_by_hand(&payment, 300);
    let event = s.w.razorpay.refund_event("refund.processed", &refund);
    notify(&s.w, &event).await;
    s.w.sql("UPDATE billing.payment_webhooks SET received_at = now() - interval '91 days'")
        .await;
    let worker = s.w.payment_worker();
    worker.erase_old_notifications().await.unwrap();
    s.w.work_on_payments_later().await;
    assert_eq!(s.balance().await, 1_000);
    notify(&s.w, &event).await;
    s.w.work_on_payments().await;
    assert_eq!(s.balance().await, 700);
}

// Who sees and does what --------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn everybody_sees_the_payments_of_its_own_scope() {
    let s = shop().await;
    let (_, id) = s.paid(1_000).await;
    let o = order(&s).await;
    let paid = s.w.razorpay.pay(o.request);
    notify(&s.w, &s.w.razorpay.link_paid(o.request, &paid)).await;
    s.w.work_on_payments().await;
    let of_customer = s.payment(&paid).await["id"].as_str().unwrap().to_owned();
    let buyer = s.w.user(Home::Customer(o.customer), "CUSTOMER_ADMIN").await;
    let buyer = s.w.sign_in(&buyer).await;
    let reseller = s.w.sign_in(&s.t.reseller_admin).await;
    let of_reseller = id.to_string();
    for (token, sees) in [
        (&s.platform, vec![&of_customer, &of_reseller]),
        (&s.master, vec![&of_reseller]),
        (&buyer, vec![&of_customer]),
        (&reseller, vec![]),
    ] {
        let reply = s.w.get("/api/v1/payments").token(token).send().await;
        let listed: Vec<String> = reply.expect(200).body["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(listed.iter().collect::<Vec<_>>(), sees);
        for id in [&of_customer, &of_reseller] {
            let path = format!("/api/v1/payments/{id}");
            let reply = s.w.get(&path).token(token).send().await;
            let expected = if sees.contains(&id) { 200 } else { 404 };
            assert_eq!(reply.status, expected);
        }
    }
    // A reseller that takes the customer over does not see what it paid before.
    sqlx::query("UPDATE customer.customers SET reseller_id = $2 WHERE id = $1")
        .bind(o.customer)
        .bind(s.t.reseller)
        .execute(&s.w.root)
        .await
        .unwrap();
    for token in [&reseller, &s.master] {
        let path = format!("/api/v1/payments/{of_customer}");
        let reply = s.w.get(&path).token(token).send().await;
        reply.expect_error(404, "NOT_FOUND");
    }
    // Only the platform pays back.
    let path = format!("/api/v1/payments/{id}/refund");
    for token in [&s.master, &buyer, &reseller] {
        s.w.post(&path, json!({}))
            .header("idempotency-key", "k")
            .token(token)
            .send()
            .await
            .expect_error(403, "FORBIDDEN");
    }
    // And only top-ups.
    let of_customer = of_customer.parse().unwrap();
    s.refund(of_customer, "k", json!({}))
        .await
        .expect_error(409, "CONFLICT");
    s.refund(Uuid::now_v7(), "k", json!({}))
        .await
        .expect_error(404, "NOT_FOUND");
}

#[tokio::test]
#[ignore = "needs services"]
async fn without_razorpay_nothing_can_be_paid_online() {
    let mut s = shop().await;
    let event = json!({"event": "payment_link.paid"});
    s.w.switch_online_payment_off();
    signed(&s.w, WEBHOOK_SECRET, &event)
        .await
        .expect_error(404, "NOT_FOUND");
    signed(&s.w, "", &event)
        .await
        .expect_error(404, "NOT_FOUND");
    let reply =
        s.w.post(
            &format!("/api/v1/wallets/{}/top-ups", s.t.master),
            json!({"amount_minor": 1_000}),
        )
        .header("idempotency-key", "k")
        .token(&s.master)
        .send()
        .await
        .expect_error(409, "CONFLICT");
    assert!(reply.body.to_string().contains("not set up"));
    assert_eq!(stored(&s.w).await, 0);
}

#[tokio::test]
#[ignore = "needs services"]
async fn notifications_are_erased_after_90_days() {
    let s = shop().await;
    for n in 0..2 {
        notify(&s.w, &json!({"event": "x", "n": n})).await;
    }
    s.w.sql(
        "UPDATE billing.payment_webhooks SET received_at = now() - interval '91 days'
         WHERE body->>'n' = '0'",
    )
    .await;
    let worker = s.w.payment_worker();
    worker.erase_old_notifications().await.unwrap();
    let left: Vec<Option<Value>> =
        sqlx::query_scalar("SELECT body FROM billing.payment_webhooks ORDER BY received_at")
            .fetch_all(&s.w.root)
            .await
            .unwrap();
    assert_eq!(left, [None, Some(json!({"event": "x", "n": 1}))]);
}

// After a restore ------------------------------------------------------------------

/// The platform has forgotten a day, Razorpay has not.
#[tokio::test]
#[ignore = "needs services"]
async fn payments_that_were_forgotten_are_found_and_credited_once() {
    let s = shop().await;
    let razorpay = &s.w.razorpay;
    // Before: paid and known, and one of them is paid back later.
    let (known, _) = s.paid(100_000).await;
    let request = s.top_up(50_000).await;
    let withdrawn = s.top_up(70_00).await;
    let since = OffsetDateTime::now_utc();
    // Forgotten: a payment, one with the wrong amount, one for nothing we know, and a
    // refund. Many that failed are on the list too.
    let paid = razorpay.pay(request);
    let short = razorpay.pay_with(withdrawn, 1_00, "INR");
    let refund = razorpay.refund_by_hand(&known, 20_000);
    let foreign = "pay_somebodyelses1";
    {
        let mut books = razorpay.books.lock().unwrap();
        let mut other = books.payments[&paid].clone();
        other.order = "order_notours".into();
        books.payments.insert(foreign.into(), other.clone());
        other.status = "failed";
        for number in 0..230 {
            books
                .payments
                .insert(format!("pay_failed{number:08}"), other.clone());
        }
    }
    let before = s.balance().await;
    let worker = s.w.payment_worker();
    let looked = worker.compare(since, false).await.unwrap();
    assert_eq!(s.balance().await, before);
    assert_eq!(stored(&s.w).await, 1);
    let kinds = |found: &[Difference]| {
        let mut all: Vec<(String, Missing)> =
            found.iter().map(|d| (d.payment.clone(), d.what)).collect();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    };
    let mut expected = vec![
        (known.clone(), Missing::Refund),
        (paid.clone(), Missing::Payment),
        (short.clone(), Missing::Unknown),
        (foreign.to_owned(), Missing::Unknown),
    ];
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(kinds(&looked), expected, "{looked:#?}");

    // The provider wants fewer calls; that is no reason to give up.
    razorpay.next(
        "GET /payments",
        Fault::Status(StatusCode::TOO_MANY_REQUESTS),
    );
    let settled = worker.compare(since, true).await.unwrap();
    assert_eq!(kinds(&settled), expected, "{settled:#?}");
    s.w.work_on_payments().await;
    assert_eq!(s.balance().await, before + 50_000 - 20_000);
    assert_eq!(s.payment(&paid).await["outcome"], "applied");
    let known_refund: i64 =
        sqlx::query_scalar("SELECT count(*) FROM billing.refunds WHERE provider_refund_id = $1")
            .bind(&refund)
            .fetch_one(&s.w.root)
            .await
            .unwrap();
    assert_eq!(known_refund, 1);

    // Again, and with the notification that comes late.
    let event = razorpay.link_paid(request, &paid);
    notify(&s.w, &event).await;
    s.w.work_on_payments().await;
    assert_eq!(worker.compare(since, true).await.unwrap(), []);
    assert_eq!(s.balance().await, before + 50_000 - 20_000);
    books_are_right(&s.w).await;
}
