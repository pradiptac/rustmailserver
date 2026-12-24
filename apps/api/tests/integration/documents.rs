//! Tax settings, billing addresses, invoices, vouchers and credit notes.

use resellermail_billing::{BillingError, documents, money::Tax};
use resellermail_billing_worker::Files;
use resellermail_rbac::Db;
use serde_json::{Value, json};
use time::{Date, format_description::well_known::Iso8601};
use uuid::Uuid;

use crate::{
    charging::{balance, books_are_right, deadlocks, futures_join, nothing_below, subscription},
    world::{Home, Reply, User, World},
};

const GSTIN: &str = "27AAPFU0939F1ZV";

fn day(text: &str) -> Date {
    Date::parse(text, &Iso8601::DATE).unwrap()
}

fn db(w: &World) -> Db {
    Db::new(w.app.clone())
}

/// The platform sells from Maharashtra with 18 %.
async fn platform(w: &World) -> User {
    let admin = w.user(Home::Platform, "SUPER_ADMIN").await;
    settings(w, &admin, "2020-01-01", "27", Some(GSTIN), 1800).await;
    admin
}

async fn settings(
    w: &World,
    admin: &User,
    from: &str,
    state: &str,
    gstin: Option<&str>,
    rate: i32,
) {
    sqlx::query(
        "INSERT INTO billing.tax_settings (id, valid_from, legal_name, address, state_code, gstin,
             sac, rate_bp, created_by)
         VALUES ($1, $2, 'Platform from ' || $2::text, 'Street 1', $3, $4, '998315', $5, $6)",
    )
    .bind(Uuid::now_v7())
    .bind(day(from))
    .bind(state)
    .bind(gstin)
    .bind(rate)
    .bind(admin.id)
    .execute(&w.root)
    .await
    .unwrap();
}

/// Billing address of a reseller or a customer.
async fn profile(w: &World, tenant: Uuid, name: &str, state: &str) {
    let changed = sqlx::query(
        "UPDATE billing.profiles SET legal_name = $2, state_code = $3
         WHERE reseller_id = $1 OR customer_id = $1",
    )
    .bind(tenant)
    .bind(name)
    .bind(state)
    .execute(&w.root)
    .await
    .unwrap();
    if changed.rows_affected() == 0 {
        sqlx::query(
            "INSERT INTO billing.profiles (id, reseller_id, customer_id, legal_name, address,
                 state_code)
             VALUES ($1, (SELECT id FROM reseller.resellers WHERE id = $2),
                 (SELECT id FROM customer.customers WHERE id = $2), $3, 'Road 1', $4)",
        )
        .bind(Uuid::now_v7())
        .bind(tenant)
        .bind(name)
        .bind(state)
        .execute(&w.root)
        .await
        .unwrap();
    }
}

struct Sale<'a> {
    subscription: Uuid,
    seller: Option<Uuid>,
    buyer: Uuid,
    at: &'a str,
    net: i64,
    rate: i32,
    states: (&'a str, &'a str),
}

impl<'a> Sale<'a> {
    fn new(subscription: Uuid, buyer: Uuid, at: &'a str, net: i64) -> Self {
        Self {
            subscription,
            seller: None,
            buyer,
            at,
            net,
            rate: 1800,
            states: ("27", "27"),
        }
    }

    /// A charge as `charge::charge` leaves it, at any time.
    async fn store(&self, w: &World) -> Uuid {
        let id = Uuid::now_v7();
        let tax = if self.seller.is_none() {
            Tax::on(self.net, self.rate, self.states.0 == self.states.1).unwrap()
        } else {
            Tax::default()
        };
        let platform = self.seller.is_none();
        sqlx::query(
            "INSERT INTO billing.charges (id, created_at, subscription_id, seller_id,
                 buyer_reseller_id, buyer_customer_id, kind, reference, description, period_start,
                 period_end, net_minor, tax_rate_bp, cgst_minor, sgst_minor, igst_minor,
                 total_minor, sac, seller_state, buyer_state)
             VALUES ($1, $2::timestamptz, $3, $4, (SELECT id FROM reseller.resellers WHERE id = $5),
                 (SELECT id FROM customer.customers WHERE id = $5), 'renewal', $1::text, 'Plan',
                 '2027-01-01', '2027-02-01', $6, $7, $8, $9, $10, $11, $12, $13, $14)",
        )
        .bind(id)
        .bind(
            time::OffsetDateTime::parse(self.at, &time::format_description::well_known::Rfc3339)
                .unwrap(),
        )
        .bind(self.subscription)
        .bind(self.seller)
        .bind(self.buyer)
        .bind(self.net)
        .bind(tax.rate_bp)
        .bind(tax.cgst)
        .bind(tax.sgst)
        .bind(tax.igst)
        .bind(self.net + tax.total().unwrap())
        .bind(platform.then_some("998315"))
        .bind(platform.then_some(self.states.0))
        .bind(platform.then_some(self.states.1))
        .execute(&w.root)
        .await
        .unwrap();
        id
    }
}

/// A direct customer with a billing address and its subscription.
async fn direct(w: &World, state: &str) -> (Uuid, Uuid) {
    let customer = w.customer(None).await;
    profile(w, customer, "Direct", state).await;
    (customer, subscription(w, customer).await)
}

/// An applied payment of a direct customer for charges of these amounts.
async fn paid(w: &World, (customer, subscription): (Uuid, Uuid), nets: &[i64]) -> Uuid {
    let mut lines = Vec::new();
    let mut total = 0;
    for &net in nets {
        let sale = Sale::new(subscription, customer, "2026-12-01T00:00:00Z", net);
        let charge = sale.store(w).await;
        lines.push(json!({"reference": charge.to_string()}));
        total += net + Tax::on(net, 1800, true).unwrap().total().unwrap();
    }
    let (request, payment) = (Uuid::now_v7(), Uuid::now_v7());
    sqlx::query(
        "INSERT INTO billing.payment_requests (id, buyer_customer_id, purpose, subscription_id,
             subscription_version, plan_id, interval, extra_mailboxes, charges, description,
             amount_minor, status, paid_at, expires_at)
         SELECT $1, customer_id, 'start', id, 1, plan_id, 'month', 0, $3, 'x', $4, 'paid', now(),
             now() FROM billing.subscriptions WHERE id = $2",
    )
    .bind(request)
    .bind(subscription)
    .bind(Value::from(lines))
    .bind(total)
    .execute(&w.root)
    .await
    .unwrap();
    payment_for(w, payment, request, None, Some(customer), total).await;
    payment
}

async fn payment_for(
    w: &World,
    id: Uuid,
    request: Uuid,
    reseller: Option<Uuid>,
    customer: Option<Uuid>,
    amount: i64,
) {
    sqlx::query(
        "INSERT INTO billing.payments (id, provider, provider_payment_id, request_id,
             buyer_reseller_id, buyer_customer_id, amount_minor, currency, outcome)
         VALUES ($1, 'razorpay', $1::text, $2, $3, $4, $5, 'INR', 'applied')",
    )
    .bind(id)
    .bind(request)
    .bind(reseller)
    .bind(customer)
    .bind(amount)
    .execute(&w.root)
    .await
    .unwrap();
}

async fn top_up(w: &World, reseller: Uuid, amount: i64) -> Uuid {
    let (request, payment) = (Uuid::now_v7(), Uuid::now_v7());
    sqlx::query(
        "INSERT INTO billing.payment_requests (id, buyer_reseller_id, purpose, description,
             amount_minor, status, paid_at, expires_at)
         VALUES ($1, $2, 'top_up', 'x', $3, 'paid', now(), now())",
    )
    .bind(request)
    .bind(reseller)
    .bind(amount)
    .execute(&w.root)
    .await
    .unwrap();
    payment_for(w, payment, request, Some(reseller), None, amount).await;
    payment
}

async fn refund(w: &World, payment: Uuid, amount: i64, status: &str) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO billing.refunds (id, payment_id, amount_minor, reason, status,
             provider_refund_id, finished_at)
         VALUES ($1, $2, $3, 'request', $4, $1::text, CASE WHEN $4 = 'done' THEN now() END)",
    )
    .bind(id)
    .bind(payment)
    .bind(amount)
    .bind(status)
    .execute(&w.root)
    .await
    .unwrap();
    id
}

/// Runs one of the functions that others call, in its own transaction.
macro_rules! issue {
    ($w:expr, $function:ident, $id:expr) => {{
        let mut tx = db($w).begin_system().await.unwrap();
        let result = documents::$function(tx.conn(), $id).await;
        if result.is_ok() {
            tx.commit().await.unwrap();
        }
        result
    }};
}

/// Writes all missing invoices and returns how many there were.
async fn all_monthly(w: &World, today: &str) -> usize {
    let mut count = 0;
    while documents::monthly(&db(w), day(today)).await.unwrap() {
        count += 1;
        assert!(count < 50, "does not end");
    }
    count
}

/// All documents as text, oldest first.
async fn stored(w: &World) -> Vec<String> {
    sqlx::query_scalar("SELECT d::text FROM billing.documents d ORDER BY id")
        .fetch_all(&w.root)
        .await
        .unwrap()
}

async fn numbers(w: &World, kind: &str) -> Vec<String> {
    sqlx::query_scalar("SELECT number FROM billing.documents WHERE kind = $1 ORDER BY number")
        .bind(kind)
        .fetch_all(&w.root)
        .await
        .unwrap()
}

/// The document as the API shows it.
async fn show(w: &World, token: &str, id: Uuid) -> Value {
    let path = format!("/api/v1/invoices/{id}");
    w.get(&path)
        .token(token)
        .send()
        .await
        .expect(200)
        .data()
        .clone()
}

/// Every document is the sum of its items, and no charge is billed twice.
async fn documents_add_up(w: &World) {
    let wrong: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM billing.documents d WHERE NOT EXISTS (
             SELECT 1 FROM billing.document_items i WHERE i.document_id = d.id
             HAVING sum(i.net_minor) = d.net_minor AND sum(i.cgst_minor) = d.cgst_minor
                AND sum(i.sgst_minor) = d.sgst_minor AND sum(i.igst_minor) = d.igst_minor)",
    )
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert_eq!(wrong, 0, "a document differs from its items");
}

fn without_gaps(numbers: &[String], prefix: &str) {
    let expected: Vec<String> = (1..=numbers.len())
        .map(|count| format!("{prefix}/{count:06}"))
        .collect();
    assert_eq!(numbers, expected);
}

#[tokio::test]
#[ignore = "needs services"]
async fn numbers_have_no_gaps_and_no_duplicates() {
    let w = World::new().await;
    platform(&w).await;
    let mut payments = Vec::new();
    for _ in 0..12 {
        payments.push(paid(&w, direct(&w, "27").await, &[1000]).await);
    }
    // Each one twice, and between them transactions that fail after the number
    // was taken.
    let all = payments
        .iter()
        .chain(&payments)
        .enumerate()
        .map(|(index, &payment)| {
            let w = &w;
            async move {
                let mut tx = db(w).begin_system().await.unwrap();
                let id = documents::for_payment(tx.conn(), payment)
                    .await
                    .unwrap()
                    .unwrap();
                if index % 3 == 0 {
                    drop(tx);
                    return None;
                }
                tx.commit().await.unwrap();
                Some((payment, id))
            }
        });
    let mut issued: Vec<_> = futures_join(all).await.into_iter().flatten().collect();
    for &payment in &payments {
        issued.push((payment, issue!(&w, for_payment, payment).unwrap().unwrap()));
    }
    issued.sort();
    issued.dedup();
    assert_eq!(issued.len(), 12, "a payment has two invoices");
    let numbers = numbers(&w, "invoice").await;
    assert_eq!(numbers.len(), 12);
    let year = numbers[0].rsplit_once('/').unwrap().0;
    without_gaps(&numbers, year);
    documents_add_up(&w).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_direct_customer_gets_an_invoice_for_its_payment() {
    let w = World::new().await;
    let admin = platform(&w).await;
    let customer = direct(&w, "27").await;
    // A part that costs nothing is on no invoice.
    let payment = paid(&w, customer, &[10_050, 333, 0]).await;
    // Bought at another time.
    Sale::new(customer.1, customer.0, "2026-12-01T00:00:00Z", 7)
        .store(&w)
        .await;
    let id = issue!(&w, for_payment, payment).unwrap().unwrap();
    assert_eq!(issue!(&w, for_payment, payment).unwrap(), Some(id));

    let user = w.user(Home::Customer(customer.0), "CUSTOMER_ADMIN").await;
    let document = show(&w, &w.sign_in(&user).await, id).await;
    assert_eq!(document["kind"], "invoice");
    assert_eq!(document["seller"]["gstin"], GSTIN);
    assert_eq!(document["buyer"]["legal_name"], "Direct");
    assert_eq!(document["place_of_supply_name"], "Maharashtra");
    assert_eq!(document["payment"], payment.to_string());
    assert_eq!(document["net_minor"], 10_383);
    // Added up from both charges: 905 and 30, not 9 % of the sum.
    assert_eq!(document["cgst_minor"], 935);
    assert_eq!(document["igst_minor"], 0);
    assert_eq!(document["total_minor"], 12_253);
    assert_eq!(document["items"].as_array().unwrap().len(), 2);
    assert_eq!(document["items"][0]["period_start"], "2027-01-01");
    documents_add_up(&w).await;

    // Nothing for payments that gave nothing, and nothing for a wrong amount.
    let other = paid(&w, direct(&w, "27").await, &[1000]).await;
    w.sql(
        "UPDATE billing.payments SET amount_minor = amount_minor + 1
           WHERE id NOT IN (SELECT payment_id FROM billing.documents)",
    )
    .await;
    assert!(matches!(
        issue!(&w, for_payment, other),
        Err(BillingError::Data(_))
    ));
    w.sql(
        "UPDATE billing.payments SET outcome = 'unapplied'
           WHERE id NOT IN (SELECT payment_id FROM billing.documents)",
    )
    .await;
    assert_eq!(issue!(&w, for_payment, other).unwrap(), None);
    assert_eq!(numbers(&w, "invoice").await.len(), 1);
    drop(admin);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_month_becomes_one_invoice() {
    let w = World::new().await;
    platform(&w).await;
    let t = w.tree().await;
    let other = w.reseller(None).await;
    profile(&w, t.master, "Master", "27").await;
    profile(&w, other, "Other", "27").await;
    let subscription = subscription(&w, t.customer).await;
    let mut january = 0;
    for (at, net) in [
        ("2026-12-31T18:30:00Z", 10_050), // midnight in India
        ("2027-01-15T10:00:00Z", 10_050),
        ("2027-01-15T10:00:00Z", 0),
        ("2027-01-31T18:29:59Z", 333),
    ] {
        Sale::new(subscription, t.master, at, net).store(&w).await;
        january += net;
    }
    Sale::new(subscription, t.master, "2027-01-31T18:30:00Z", 5)
        .store(&w)
        .await;
    Sale::new(subscription, t.master, "2027-02-28T18:30:00Z", 6)
        .store(&w)
        .await; // March
    Sale::new(subscription, other, "2027-01-02T00:00:00Z", 1000)
        .store(&w)
        .await;
    // What the master sells is not the platform's.
    let sale = Sale {
        seller: Some(t.master),
        ..Sale::new(subscription, t.reseller, "2027-01-02T00:00:00Z", 2000)
    };
    sale.store(&w).await;

    // While the month runs, nothing.
    assert_eq!(all_monthly(&w, "2026-12-31").await, 0);
    assert_eq!(all_monthly(&w, "2027-01-31").await, 0);
    // Several workers at once.
    let runs = (0..4).map(|_| all_monthly(&w, "2027-03-31"));
    futures_join(runs).await;
    assert_eq!(all_monthly(&w, "2027-03-31").await, 0);
    let invoices: Vec<(Uuid, Date, i64, i64, i64)> = sqlx::query_as(
        "SELECT buyer_reseller_id, month, net_minor, cgst_minor, total_minor
         FROM billing.documents ORDER BY month, net_minor DESC",
    )
    .fetch_all(&w.root)
    .await
    .unwrap();
    assert_eq!(
        invoices,
        [
            (t.master, day("2027-01-01"), january, 905 + 905 + 30, 24_113),
            (other, day("2027-01-01"), 1000, 90, 1180),
            (t.master, day("2027-02-01"), 5, 0, 5),
        ]
    );
    // March is over in the next financial year, which starts again at 1.
    assert_eq!(all_monthly(&w, "2027-04-01").await, 1);
    assert_eq!(
        numbers(&w, "invoice").await,
        [
            "INV/26-27/000001",
            "INV/26-27/000002",
            "INV/26-27/000003",
            "INV/27-28/000001"
        ]
    );
    documents_add_up(&w).await;
    let (charged, invoiced): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT sum(total_minor)::bigint FROM billing.charges WHERE seller_id IS NULL),
                (SELECT sum(total_minor)::bigint FROM billing.documents)",
    )
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert_eq!(charged, invoiced);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_change_within_the_month_splits_the_invoice() {
    let w = World::new().await;
    let admin = platform(&w).await;
    let t = w.tree().await;
    let subscription = subscription(&w, t.customer).await;
    let sale = |at, net, rate, states| Sale {
        rate,
        states,
        ..Sale::new(subscription, t.master, at, net)
    };
    profile(&w, t.master, "First name", "27").await;
    sale("2027-01-02T00:00:00Z", 100, 1800, ("27", "27"))
        .store(&w)
        .await;
    profile(&w, t.master, "Corrected name", "27").await;
    // The buyer moves, and later the rate and then the platform's number change.
    profile(&w, t.master, "Moved", "29").await;
    sale("2027-01-05T00:00:00Z", 200, 1800, ("27", "29"))
        .store(&w)
        .await;
    settings(&w, &admin, "2027-01-10", "27", Some(GSTIN), 2800).await;
    sale("2027-01-12T00:00:00Z", 300, 2800, ("27", "29"))
        .store(&w)
        .await;
    settings(
        &w,
        &admin,
        "2027-01-20",
        "27",
        Some("27AAPFU0939F2ZU"),
        2800,
    )
    .await;
    sale("2027-01-22T00:00:00Z", 400, 2800, ("27", "29"))
        .store(&w)
        .await;

    assert_eq!(all_monthly(&w, "2027-02-01").await, 4);
    let invoices: Vec<(i64, i64, i64, String, String, String, String)> = sqlx::query_as(
        "SELECT net_minor, cgst_minor, igst_minor, place_of_supply, buyer ->> 'legal_name',
                seller ->> 'legal_name', seller ->> 'gstin'
         FROM billing.documents ORDER BY id",
    )
    .fetch_all(&w.root)
    .await
    .unwrap();
    let row = |net, cgst, igst, place: &str, buyer: &str, from: &str, gstin: &str| {
        let seller = format!("Platform from {from}");
        (
            net,
            cgst,
            igst,
            place.into(),
            buyer.into(),
            seller,
            gstin.into(),
        )
    };
    assert_eq!(
        invoices,
        [
            row(100, 9, 0, "27", "Corrected name", "2020-01-01", GSTIN),
            row(200, 0, 36, "29", "Moved", "2020-01-01", GSTIN),
            row(300, 0, 84, "29", "Moved", "2027-01-10", GSTIN),
            row(400, 0, 112, "29", "Moved", "2027-01-20", "27AAPFU0939F2ZU"),
        ]
    );
    // Later changes don't reach what was issued.
    let before = stored(&w).await;
    profile(&w, t.master, "New", "07").await;
    settings(&w, &admin, "2027-01-25", "07", None, 0).await;
    assert_eq!(all_monthly(&w, "2027-06-01").await, 0);
    assert_eq!(stored(&w).await, before);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_charge_without_tax_details_does_not_go_unnoticed() {
    let w = World::new().await;
    platform(&w).await;
    let t = w.tree().await;
    profile(&w, t.master, "Master", "27").await;
    let subscription = subscription(&w, t.customer).await;
    let sale = Sale::new(subscription, t.master, "2027-01-02T00:00:00Z", 100);
    let bad = sale.store(&w).await;
    sale.store(&w).await;
    sqlx::query("UPDATE billing.charges SET buyer_state = NULL WHERE id = $1")
        .bind(bad)
        .execute(&w.root)
        .await
        .unwrap();
    let db = db(&w);
    assert!(documents::monthly(&db, day("2027-02-01")).await.unwrap());
    assert!(documents::monthly(&db, day("2027-02-01")).await.is_err());
    assert_eq!(numbers(&w, "invoice").await.len(), 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn advances_get_vouchers_that_invoices_use_up() {
    let w = World::new().await;
    let admin = platform(&w).await;
    let t = w.tree().await;
    let first = top_up(&w, t.master, 1180).await;
    // Without an address the tax is unknown.
    assert!(matches!(
        issue!(&w, for_top_up, first),
        Err(BillingError::NoProfile(_))
    ));
    profile(&w, t.master, "Master", "29").await;
    let voucher = issue!(&w, for_top_up, first).unwrap().unwrap();
    assert_eq!(issue!(&w, for_top_up, first).unwrap(), Some(voucher));
    let second = top_up(&w, t.master, 1000).await;
    let same =
        futures_join((0..4).map(|_| async { issue!(&w, for_top_up, second).unwrap() })).await;
    assert!(same.iter().all(|id| id.is_some() && *id == same[0]));

    let token = w.sign_in(&admin).await;
    let shown = show(&w, &token, voucher).await;
    assert_eq!(shown["kind"], "receipt_voucher");
    assert_eq!(shown["place_of_supply"], "29");
    let amounts = ["net_minor", "cgst_minor", "igst_minor", "total_minor"].map(|key| &shown[key]);
    assert_eq!(amounts, [1000, 0, 180, 1180]);
    assert_eq!(shown["items"][0]["tax_rate_bp"], 1800);

    let subscription = subscription(&w, t.customer).await;
    let sale = |at| Sale {
        states: ("27", "29"),
        ..Sale::new(subscription, t.master, at, 1100)
    };
    sale("2027-01-02T00:00:00Z").store(&w).await;
    assert_eq!(all_monthly(&w, "2027-02-01").await, 1);
    let invoice: Uuid =
        sqlx::query_scalar("SELECT id FROM billing.documents WHERE kind = 'invoice'")
            .fetch_one(&w.root)
            .await
            .unwrap();
    let shown = show(&w, &token, invoice).await;
    assert_eq!(shown["total_minor"], 1298);
    let used: Vec<_> = shown["advances"].as_array().unwrap().iter().collect();
    assert_eq!(used.len(), 2);
    assert_eq!(used[0]["voucher"], voucher.to_string());
    assert_eq!(
        (&used[0]["amount_minor"], &used[1]["amount_minor"]),
        (&json!(1180), &json!(118))
    );

    // 882 are left. A refund takes from them, also if it is of the first payment.
    let open = refund(&w, first, 500, "pending").await;
    assert!(issue!(&w, for_refund, open).is_err());
    let done = refund(&w, first, 500, "done").await;
    let back = issue!(&w, for_refund, done).unwrap().unwrap();
    assert_eq!(issue!(&w, for_refund, done).unwrap(), Some(back));
    let shown = show(&w, &token, back).await;
    assert_eq!(shown["kind"], "refund_voucher");
    assert_eq!(shown["corrects"], voucher.to_string());
    assert_eq!(
        (&shown["total_minor"], &shown["igst_minor"]),
        (&json!(500), &json!(76))
    );
    sale("2027-02-02T00:00:00Z").store(&w).await;
    assert_eq!(all_monthly(&w, "2027-03-01").await, 1);
    let used: Vec<i64> =
        sqlx::query_scalar("SELECT amount_minor FROM billing.document_advances ORDER BY 1")
            .fetch_all(&w.root)
            .await
            .unwrap();
    assert_eq!(used, [118, 382, 1180]);
    documents_add_up(&w).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn vouchers_can_be_switched_off() {
    let w = World::new().await;
    let t = w.tree().await;
    profile(&w, t.master, "Master", "27").await;
    let payment = top_up(&w, t.master, 1180).await;
    // Not even set up yet.
    assert_eq!(issue!(&w, for_top_up, payment).unwrap(), None);
    let admin = platform(&w).await;
    w.sql("UPDATE billing.tax_settings SET receipt_vouchers = false")
        .await;
    assert_eq!(issue!(&w, for_top_up, payment).unwrap(), None);
    // Without a registration there is no tax to show.
    w.sql("UPDATE billing.tax_settings SET receipt_vouchers = true, gstin = NULL, rate_bp = 0")
        .await;
    assert_eq!(issue!(&w, for_top_up, payment).unwrap(), None);
    let done = refund(&w, payment, 1180, "done").await;
    assert_eq!(issue!(&w, for_refund, done).unwrap(), None);
    // Nor does a customer get one.
    settings(&w, &admin, "2020-01-01", "27", Some(GSTIN), 1800).await;
    let customer = paid(&w, direct(&w, "27").await, &[1000]).await;
    assert_eq!(issue!(&w, for_top_up, customer).unwrap(), None);
    assert!(stored(&w).await.is_empty());
}

/// Also if the rate has changed and vouchers were switched off since.
#[tokio::test]
#[ignore = "needs services"]
async fn a_late_voucher_of_a_top_up_has_the_tax_of_its_day() {
    let w = World::new().await;
    platform(&w).await;
    let t = w.tree().await;
    let payment = top_up(&w, t.master, 1180).await;
    assert!(issue!(&w, for_top_up, payment).is_err());
    w.sql(
        "UPDATE billing.payments SET created_at = created_at - interval '3 days';
         INSERT INTO billing.tax_settings (id, valid_from, legal_name, address, state_code, gstin,
             sac, rate_bp, receipt_vouchers, created_by)
         SELECT gen_random_uuid(), billing.today() - 1, 'New', address, state_code, gstin, sac,
             500, false, created_by FROM billing.tax_settings",
    )
    .await;
    profile(&w, t.master, "Master", "29").await;
    let voucher = issue!(&w, for_top_up, payment).unwrap();
    assert!(voucher.is_some());
    let written: (i64, bool) = sqlx::query_as(
        "SELECT igst_minor, issued_on = billing.today() FROM billing.documents WHERE id = $1",
    )
    .bind(voucher)
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert_eq!(written, (180, true));
}

async fn credit(w: &World, token: &str, key: &str, body: Value) -> Reply {
    w.post("/api/v1/credit-notes", body)
        .token(token)
        .header("idempotency-key", key)
        .send()
        .await
}

#[tokio::test]
#[ignore = "needs services"]
async fn credit_notes_never_exceed_the_item() {
    let w = World::new().await;
    let admin = platform(&w).await;
    let t = w.tree().await;
    profile(&w, t.master, "Master", "27").await;
    let subscription = subscription(&w, t.customer).await;
    Sale::new(subscription, t.master, "2027-01-02T00:00:00Z", 5)
        .store(&w)
        .await;
    Sale::new(subscription, t.master, "2027-01-03T00:00:00Z", 1003)
        .store(&w)
        .await;
    all_monthly(&w, "2027-02-01").await;
    let invoice: Uuid = sqlx::query_scalar("SELECT id FROM billing.documents")
        .fetch_one(&w.root)
        .await
        .unwrap();
    let before = stored(&w).await;
    let token = w.sign_in(&admin).await;
    let body =
        |net: i64| json!({"invoice": invoice, "item": 2, "net_minor": net, "reason": "Outage"});

    w.sql(
        "UPDATE billing.subscriptions SET status = 'grace', next_run_at = now() + interval '1 hour'",
    )
    .await;
    let note = credit(&w, &token, "a", body(500)).await.expect(201);
    // Money in the wallet, so what waits for some is tried again.
    let waiting: i64 =
        sqlx::query_scalar("SELECT count(*) FROM billing.subscriptions WHERE next_run_at > now()")
            .fetch_one(&w.root)
            .await
            .unwrap();
    assert_eq!(waiting, 0);
    let data = note.data();
    assert_eq!(data["kind"], "credit_note");
    assert_eq!(data["corrects"], invoice.to_string());
    assert_eq!(data["reason"], "Outage");
    assert_eq!(data["items"][0]["position"], 2);
    let amounts = ["net_minor", "cgst_minor", "sgst_minor", "total_minor"].map(|key| &data[key]);
    assert_eq!(amounts, [500, 45, 45, 590]);
    assert_eq!(balance(&w, t.master).await, 590);

    // Again, then with the same key for something else.
    let again = credit(&w, &token, "a", body(500)).await.expect(201);
    assert_eq!(again.data(), data);
    credit(&w, &token, "a", body(501))
        .await
        .expect_error(409, "CONFLICT");
    credit(&w, &token, "b", body(504))
        .await
        .expect_error(409, "CONFLICT");
    for bad in [
        body(0),
        body(-1),
        json!({"invoice": invoice, "item": 3, "net_minor": 1, "reason": "x"}),
        json!({"invoice": invoice, "item": 2, "net_minor": 1, "reason": " "}),
    ] {
        credit(&w, &token, "c", bad)
            .await
            .expect_error(422, "VALIDATION_FAILED");
    }
    let missing = w
        .post("/api/v1/credit-notes", body(1))
        .token(&token)
        .send()
        .await;
    missing.expect_error(422, "VALIDATION_FAILED");
    // Only invoices can be corrected.
    let mut of_note = body(1);
    of_note["invoice"] = data["id"].clone();
    credit(&w, &token, "d", of_note)
        .await
        .expect_error(404, "NOT_FOUND");

    // 503 are left: five of these ten fit.
    let keys: Vec<String> = (0..10).map(|n| format!("p{n}")).collect();
    let replies = futures_join(keys.iter().map(|key| credit(&w, &token, key, body(100)))).await;
    let done = replies.iter().filter(|reply| reply.status == 201).count();
    assert_eq!(done, 5);
    credit(&w, &token, "rest", body(3)).await.expect(201);
    credit(&w, &token, "more", body(1))
        .await
        .expect_error(409, "CONFLICT");
    // Together exactly the item, tax included: 1003 + 2 * 90.
    assert_eq!(balance(&w, t.master).await, 1183);
    without_gaps(&numbers(&w, "credit_note").await, {
        let number = data["number"].as_str().unwrap();
        number.rsplit_once('/').unwrap().0
    });
    documents_add_up(&w).await;
    books_are_right(&w).await;
    assert_eq!(stored(&w).await[0], before[0]);
    assert!(w.audited("credit_note.issued", t.master).await);

    // The buyer sees them, but cannot write its own.
    let master = w.sign_in(&t.master_admin).await;
    credit(&w, &master, "z", body(1))
        .await
        .expect_error(403, "FORBIDDEN");
    let list = w
        .get("/api/v1/invoices?kind=credit_note")
        .token(&master)
        .send()
        .await
        .expect(200);
    assert_eq!(list.data().as_array().unwrap().len(), 7);
    w.get("/api/v1/invoices?kind=nonsense")
        .token(&master)
        .send()
        .await
        .expect_error(422, "VALIDATION_FAILED");
}

#[tokio::test]
#[ignore = "needs services"]
async fn closing_a_reseller_and_a_credit_note_never_block_each_other() {
    let w = World::new().await;
    let admin = platform(&w).await;
    let t = w.tree().await;
    profile(&w, t.master, "Master", "27").await;
    let subscription = subscription(&w, t.customer).await;
    Sale::new(subscription, t.master, "2027-01-02T00:00:00Z", 100_000)
        .store(&w)
        .await;
    all_monthly(&w, "2027-02-01").await;
    nothing_below(&w, t.master).await;
    let invoice: Uuid = sqlx::query_scalar("SELECT id FROM billing.documents")
        .fetch_one(&w.root)
        .await
        .unwrap();
    let token = w.sign_in(&admin).await;
    let body = json!({"invoice": invoice, "item": 1, "net_minor": 100, "reason": "Outage"});
    // Or the first closing would succeed.
    credit(&w, &token, "first", body.clone()).await.expect(201);
    let path = format!("/api/v1/resellers/{}/close", t.master);
    for round in 0..40 {
        w.reset_limits(admin.id).await;
        let key = format!("r{round}");
        let closing = futures_join((0..4).map(|_| w.post(&path, json!({})).token(&token).send()));
        let (closed, note) = tokio::join!(closing, credit(&w, &token, &key, body.clone()));
        note.expect(201);
        for reply in closed {
            reply.expect_error(409, "CONFLICT");
        }
    }
    assert_eq!(balance(&w, t.master).await, 41 * 118);
    assert_eq!(deadlocks(&w).await, 0);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_direct_customer_has_no_wallet_to_credit() {
    let w = World::new().await;
    let admin = platform(&w).await;
    let customer = direct(&w, "27").await;
    let payment = paid(&w, customer, &[1000]).await;
    let invoice = issue!(&w, for_payment, payment).unwrap().unwrap();
    let token = w.sign_in(&admin).await;
    let body = json!({"invoice": invoice, "item": 1, "net_minor": 1000, "reason": "Outage"});
    let note = credit(&w, &token, "a", body).await.expect(201);
    assert_eq!(note.data()["total_minor"], 1180);
    let entries: i64 = sqlx::query_scalar("SELECT count(*) FROM reseller.wallet_ledger")
        .fetch_one(&w.root)
        .await
        .unwrap();
    assert_eq!(entries, 0);
    // The history moves along with the customer, so it names no amounts.
    let detail: Value = sqlx::query_scalar(
        "SELECT detail FROM audit.audit_logs WHERE action = 'credit_note.issued'",
    )
    .fetch_one(&w.root)
    .await
    .unwrap();
    let keys: Vec<_> = detail.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["invoice", "name", "number"]);
    assert_eq!(detail["name"], "C");
}

#[tokio::test]
#[ignore = "needs services"]
async fn tax_settings_belong_to_the_platform() {
    let w = World::new().await;
    let t = w.tree().await;
    let admin = w.user(Home::Platform, "SUPER_ADMIN").await;
    let support = w.user(Home::Platform, "SUPPORT_AGENT").await;
    let (token, reader) = (w.sign_in(&admin).await, w.sign_in(&support).await);
    let dates: (Date, Date, Date) =
        sqlx::query_as("SELECT billing.today() - 1, billing.today(), billing.today() + 30")
            .fetch_one(&w.root)
            .await
            .unwrap();
    let body = |from: Date, changes: Value| {
        let mut body = json!({"valid_from": from.to_string(), "legal_name": "Platform", "address": "Street 1",
            "state_code": "27", "gstin": GSTIN, "sac": "998315", "rate_bp": 1800,
            "receipt_vouchers": true});
        for (key, value) in changes.as_object().unwrap() {
            body[key] = value.clone();
        }
        body
    };
    let add = async |token: &str, body: Value| {
        w.post("/api/v1/tax-settings", body)
            .token(token)
            .send()
            .await
    };
    for (from, changes) in [
        (dates.0, json!({})),
        (dates.1, json!({"state_code": "29"})),
        (
            dates.1,
            json!({"state_code": "28", "gstin": null, "rate_bp": 0}),
        ),
        (dates.1, json!({"gstin": "27AAPFU0939F1ZX"})),
        (dates.1, json!({"gstin": null})),
        (dates.1, json!({"rate_bp": 1801})),
        (dates.1, json!({"rate_bp": 10_002})),
        (dates.1, json!({"sac": "99A"})),
        (dates.1, json!({"legal_name": " "})),
        (dates.1, json!({"valid_from": "soon"})),
    ] {
        add(&token, body(from, changes))
            .await
            .expect_error(422, "VALIDATION_FAILED");
    }
    add(&token, body(dates.1, json!({"gstin": null, "rate_bp": 0})))
        .await
        .expect(201);
    let later = add(&token, body(dates.2, json!({"rate_bp": 2800})))
        .await
        .expect(201);
    assert_eq!(later.data()["current"], false);
    // A mistake can be corrected on the same day.
    let now = add(&token, body(dates.1, json!({}))).await.expect(201);
    assert_eq!(now.data()["current"], true);
    assert_eq!(now.data()["valid_from"], dates.1.to_string());
    // Support staff see nothing of the platform's own bills.
    w.get("/api/v1/tax-settings")
        .token(&reader)
        .send()
        .await
        .expect_error(403, "FORBIDDEN");
    let list = w
        .get("/api/v1/tax-settings")
        .token(&token)
        .send()
        .await
        .expect(200);
    let list = list.data().as_array().unwrap();
    assert_eq!(list.len(), 3);
    assert_eq!(
        (&list[0]["id"], &list[1]["id"]),
        (&later.data()["id"], &now.data()["id"])
    );
    assert!(
        w.audited(
            "tax_settings.added",
            now.data()["id"].as_str().unwrap().parse().unwrap()
        )
        .await
    );

    for user in [&t.master_admin, &t.reseller_admin] {
        let token = w.sign_in(user).await;
        add(&token, body(dates.1, json!({})))
            .await
            .expect_error(403, "FORBIDDEN");
        w.get("/api/v1/tax-settings")
            .token(&token)
            .send()
            .await
            .expect_error(403, "FORBIDDEN");
    }
    add(&reader, body(dates.1, json!({})))
        .await
        .expect_error(403, "FORBIDDEN");
}

#[tokio::test]
#[ignore = "needs services"]
async fn billing_addresses_are_kept_by_who_sees_the_tenant() {
    let w = World::new().await;
    let t = w.tree().await;
    let path = format!("/api/v1/billing-profiles/{}", t.customer);
    let good =
        json!({"legal_name": "Acme", "address": "Road 1", "state_code": "27", "gstin": GSTIN});
    let put = async |token: &str, path: &str, body: &Value| {
        w.call("PUT", path)
            .token(token)
            .json(body.clone())
            .send()
            .await
    };
    let own = w.sign_in(&t.customer_admin).await;
    let empty = w.get(&path).token(&own).send().await.expect(200);
    assert_eq!(empty.data(), &Value::Null);
    let saved = put(&own, &path, &good).await.expect(200);
    assert_eq!(saved.data(), &good);
    let mut changed = good.clone();
    changed["legal_name"] = json!("Acme Ltd");
    for user in [&t.reseller_admin, &t.master_admin] {
        put(&w.sign_in(user).await, &path, &changed)
            .await
            .expect(200);
    }
    assert_eq!(
        w.get(&path).token(&own).send().await.expect(200).data(),
        &changed
    );
    for (field, value) in [
        ("state_code", "29"),
        ("gstin", "27AAPFU0939F1ZX"),
        ("address", ""),
    ] {
        let mut bad = good.clone();
        bad[field] = json!(value);
        put(&own, &path, &bad)
            .await
            .expect_error(422, "VALIDATION_FAILED");
    }
    // Neither of the reseller above nor of a neighbour.
    let sibling = w.sign_in(&t.sibling_admin).await;
    put(&sibling, &path, &good)
        .await
        .expect_error(404, "NOT_FOUND");
    let above = format!("/api/v1/billing-profiles/{}", t.reseller);
    put(&own, &above, &good)
        .await
        .expect_error(404, "NOT_FOUND");
    let reseller = w.sign_in(&t.reseller_admin).await;
    put(&reseller, &above, &good).await.expect(200);
    let support = w.user(Home::Platform, "SUPPORT_AGENT").await;
    let support = w.sign_in(&support).await;
    let opened = w.opened(&support, t.customer).await;
    w.get(&path).token(&opened).send().await.expect(200);
    for token in [&support, &opened] {
        put(token, &path, &good)
            .await
            .expect_error(403, "FORBIDDEN");
    }
    w.get(&path)
        .token(&support)
        .send()
        .await
        .expect_error(403, "FORBIDDEN");
    assert!(w.audited("billing_profile.changed", t.customer).await);

    // Two at once for a new one.
    let fresh = w.customer(Some(t.reseller)).await;
    let path = format!("/api/v1/billing-profiles/{fresh}");
    let replies = futures_join((0..4).map(|_| put(&reseller, &path, &good))).await;
    assert!(replies.iter().all(|reply| reply.status == 200));
}

#[tokio::test]
#[ignore = "needs services"]
async fn documents_cannot_be_changed() {
    let w = World::new().await;
    platform(&w).await;
    let payment = paid(&w, direct(&w, "27").await, &[1000]).await;
    issue!(&w, for_payment, payment).unwrap();
    for sql in [
        "UPDATE billing.documents SET total_minor = 0",
        "DELETE FROM billing.documents",
        "UPDATE billing.document_items SET net_minor = 0",
        "DELETE FROM billing.document_items",
        "UPDATE billing.document_advances SET amount_minor = 1",
        "DELETE FROM billing.document_advances",
        "UPDATE billing.document_files SET bytes = 'x'",
        "DELETE FROM billing.document_files",
        "UPDATE billing.profile_versions SET address = 'x'",
        "DELETE FROM billing.profile_versions",
        "INSERT INTO billing.profile_versions (profile_id, legal_name, address, state_code)
             SELECT id, 'x', 'x', '27' FROM billing.profiles",
        "DELETE FROM billing.number_series",
        "DELETE FROM billing.tax_settings",
    ] {
        let mut tx = db(&w).begin_system().await.unwrap();
        let error = sqlx::query(sql).execute(tx.conn()).await.unwrap_err();
        assert!(
            error.to_string().contains("permission denied"),
            "{sql}: {error}"
        );
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_customer_that_moves_shows_nothing_of_the_past() {
    let w = World::new().await;
    platform(&w).await;
    let t = w.tree().await;
    let customer = direct(&w, "27").await;
    let payment = paid(&w, customer, &[1000]).await;
    let invoice = issue!(&w, for_payment, payment).unwrap().unwrap();
    let user = w.user(Home::Customer(customer.0), "CUSTOMER_ADMIN").await;
    sqlx::query("UPDATE customer.customers SET reseller_id = $1 WHERE id = $2")
        .bind(t.reseller)
        .bind(customer.0)
        .execute(&w.root)
        .await
        .unwrap();
    let path = format!("/api/v1/invoices/{invoice}");
    for new in [&t.reseller_admin, &t.master_admin] {
        let token = w.sign_in(new).await;
        w.get(&path)
            .token(&token)
            .send()
            .await
            .expect_error(404, "NOT_FOUND");
        for list in ["/api/v1/invoices", "/api/v1/charges"] {
            let list = w.get(list).token(&token).send().await.expect(200);
            assert_eq!(list.data(), &json!([]));
        }
    }
    let token = w.sign_in(&user).await;
    show(&w, &token, invoice).await;
    let list = w
        .get("/api/v1/charges")
        .token(&token)
        .send()
        .await
        .expect(200);
    assert_eq!(list.data()[0]["invoice"], invoice.to_string());
    assert_eq!(list.data()[0]["side"], "purchase");

    // The row policies alone say the same.
    for (scope, rows) in [
        (format!("reseller:{}", t.reseller), 0),
        (format!("reseller:{}", t.master), 0),
        (format!("customer:{}", customer.0), 1),
        (format!("customer:{}", t.customer), 0),
    ] {
        for table in ["documents", "document_items", "charges"] {
            let mut tx = w.app.begin().await.unwrap();
            sqlx::query("SELECT set_config('app.scope', $1, true)")
                .bind(&scope)
                .execute(&mut *tx)
                .await
                .unwrap();
            let sql = format!("SELECT count(*) FROM billing.{table}");
            let seen: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            assert_eq!(seen, rows, "{scope}: {table}");
        }
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn everyone_sees_the_charges_of_its_own_level() {
    let w = World::new().await;
    let admin = platform(&w).await;
    let t = w.tree().await;
    let subscription = subscription(&w, t.customer).await;
    let at = "2027-01-15T00:00:00Z";
    let bought = Sale::new(subscription, t.master, at, 500).store(&w).await;
    let resale = |buyer, at| Sale {
        seller: Some(t.master),
        ..Sale::new(subscription, buyer, at, 1000)
    };
    let sold = resale(t.reseller, at).store(&w).await;
    let neighbour = resale(t.sibling, "2027-02-15T00:00:00Z").store(&w).await;
    let seen = async |token: &str, query: &str| {
        let reply = w
            .get(&format!("/api/v1/charges{query}"))
            .token(token)
            .send()
            .await
            .expect(200);
        let rows = reply.data().as_array().unwrap().clone();
        rows.iter()
            .map(|row| {
                (
                    row["id"].as_str().unwrap().parse::<Uuid>().unwrap(),
                    row["side"].as_str().unwrap().to_owned(),
                )
            })
            .collect::<Vec<_>>()
    };
    let (sale, purchase) = ("sale".to_owned(), "purchase".to_owned());
    let mut tokens = Vec::new();
    for user in [
        &t.master_admin,
        &t.reseller_admin,
        &admin,
        &t.customer_admin,
    ] {
        tokens.push(w.sign_in(user).await);
    }
    // The second time with the filters of the queries alone.
    for _ in 0..2 {
        assert_eq!(
            seen(&tokens[0], "").await,
            [
                (neighbour, sale.clone()),
                (sold, sale.clone()),
                (bought, purchase.clone())
            ]
        );
        let query = format!("?month=2027-01&reseller={}", t.reseller);
        assert_eq!(seen(&tokens[0], &query).await, [(sold, sale.clone())]);
        // A reseller does not learn what its master pays, nor the platform what
        // the master asks for.
        assert_eq!(seen(&tokens[1], "").await, [(sold, purchase.clone())]);
        assert_eq!(seen(&tokens[2], "").await, [(bought, sale.clone())]);
        assert_eq!(seen(&tokens[3], "").await, []);
        without_policies(&w).await;
    }
    w.get("/api/v1/charges?month=2027-13")
        .token(&tokens[0])
        .send()
        .await
        .expect_error(422, "VALIDATION_FAILED");
}

/// From now on only the filters of the queries separate tenants.
async fn without_policies(w: &World) {
    w.sql(
        "DO $$ DECLARE t regclass; BEGIN
           FOR t IN SELECT c.oid FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
                    WHERE n.nspname IN ('billing', 'customer', 'reseller') AND c.relkind = 'r' LOOP
             EXECUTE format('ALTER TABLE %s DISABLE ROW LEVEL SECURITY', t);
           END LOOP; END $$",
    )
    .await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn queries_alone_separate_documents_and_addresses() {
    let w = World::new().await;
    platform(&w).await;
    let t = w.tree().await;
    let customer = direct(&w, "27").await;
    let payment = paid(&w, customer, &[1000]).await;
    let invoice = issue!(&w, for_payment, payment).unwrap().unwrap();
    let owner = w.user(Home::Customer(customer.0), "CUSTOMER_ADMIN").await;
    write_files(&w).await;
    sqlx::query("UPDATE customer.customers SET reseller_id = $1 WHERE id = $2")
        .bind(t.reseller)
        .bind(customer.0)
        .execute(&w.root)
        .await
        .unwrap();
    without_policies(&w).await;
    let address = format!("/api/v1/billing-profiles/{}", customer.0);
    let body = json!({"legal_name": "N", "address": "A", "state_code": "27"});
    for (user, below) in [
        (&t.reseller_admin, true),
        (&t.master_admin, true),
        (&t.sibling_admin, false),
        (&t.customer_admin, false),
    ] {
        let token = w.sign_in(user).await;
        w.get(&format!("/api/v1/invoices/{invoice}"))
            .token(&token)
            .send()
            .await
            .expect_error(404, "NOT_FOUND");
        pdf(&w, &token, invoice)
            .await
            .expect_error(404, "NOT_FOUND");
        let list = w.get("/api/v1/invoices").token(&token).send().await;
        assert_eq!(list.expect(200).data(), &json!([]));
        let status = if below { 200 } else { 404 };
        w.get(&address).token(&token).send().await.expect(status);
        w.call("PUT", &address)
            .token(&token)
            .json(body.clone())
            .send()
            .await
            .expect(status);
    }
    show(&w, &w.sign_in(&owner).await, invoice).await;
}

// PDF files ----------------------------------------------------------------------

async fn pdf(w: &World, token: &str, id: Uuid) -> Reply {
    let path = format!("/api/v1/invoices/{id}/pdf");
    w.get(&path).token(token).send().await
}

/// Every file that is due now.
async fn write_files(w: &World) {
    let files = Files::new(w.billing_worker());
    for _ in 0..100 {
        if !files.write_once().await.unwrap() {
            return;
        }
    }
    panic!("the worker finds no end");
}

/// As a person reads it: ₹ and groups of digits as in India.
fn rupees(paise: &Value) -> String {
    let paise = paise.as_i64().unwrap();
    let (rest, last) = (paise / 100_000, paise / 100 % 1000);
    let mut text = format!("{last:03}.{:02}", paise % 100);
    let mut rest = rest;
    while rest > 0 {
        text = format!("{:02},{text}", rest % 100);
        rest /= 100;
    }
    let text = text.trim_start_matches(['0', ',']);
    if text.starts_with('.') {
        format!("0{text}")
    } else {
        text.to_owned()
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn every_kind_of_document_gets_one_file_with_its_figures() {
    let w = World::new().await;
    let admin = platform(&w).await;
    let token = w.sign_in(&admin).await;
    let t = w.tree().await;
    profile(&w, t.master, "हिमालय Master", "29").await;
    let first = top_up(&w, t.master, 12_345_678).await;
    issue!(&w, for_top_up, first).unwrap();
    let back = refund(&w, first, 50_000, "done").await;
    issue!(&w, for_refund, back).unwrap();
    let customer = direct(&w, "27").await;
    let owner = w.user(Home::Customer(customer.0), "CUSTOMER_ADMIN").await;
    let payment = paid(&w, customer, &[1000, 98_765_432]).await;
    let invoice = issue!(&w, for_payment, payment).unwrap().unwrap();
    credit(
        &w,
        &token,
        "k",
        json!({"invoice": invoice, "item": 2, "net_minor": 777, "reason": "Too much"}),
    )
    .await
    .expect(201);

    // Not yet: the API says when to ask again.
    let owner = w.sign_in(&owner).await;
    assert_eq!(show(&w, &owner, invoice).await["pdf_ready"], false);
    let early = pdf(&w, &owner, invoice)
        .await
        .expect_error(503, "SERVICE_UNAVAILABLE");
    assert_eq!(early.headers["retry-after"], "30");

    futures_join((0..3).map(|_| write_files(&w))).await;
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM billing.documents")
        .fetch_all(&w.root)
        .await
        .unwrap();
    assert_eq!(ids.len(), 4);
    let mut kinds = Vec::new();
    for id in ids {
        let shown = show(&w, &token, id).await;
        assert_eq!(shown["pdf_ready"], true);
        let file = pdf(&w, &token, id).await.expect(200);
        let number = shown["number"].as_str().unwrap();
        for (name, value) in [
            ("content-type", "application/pdf".to_owned()),
            (
                "content-disposition",
                format!("attachment; filename=\"{}.pdf\"", number.replace('/', "-")),
            ),
            ("x-content-type-options", "nosniff".to_owned()),
            ("cache-control", "no-store".to_owned()),
        ] {
            assert_eq!(file.headers[name], value.as_str(), "{name}");
        }
        let text = pdf_extract::extract_text_from_mem(&file.bytes).unwrap();
        let items = shown["items"].as_array().unwrap();
        let taxes = if shown["igst_minor"] == 0 {
            vec!["cgst_minor", "sgst_minor"]
        } else {
            vec!["igst_minor"]
        };
        for part in [&shown].into_iter().chain(items) {
            for key in taxes.iter().chain(&["net_minor"]) {
                let figure = rupees(&part[*key]);
                assert!(text.contains(&figure), "{key} {figure} in {text}");
            }
        }
        assert!(text.contains(&rupees(&shown["total_minor"])), "{text}");
        assert!(text.contains(number), "{text}");
        kinds.push(shown["kind"].as_str().unwrap().to_owned());
    }
    kinds.sort_unstable();
    assert_eq!(
        kinds,
        [
            "credit_note",
            "invoice",
            "receipt_voucher",
            "refund_voucher"
        ]
    );
    // The owner sees only its own.
    pdf(&w, &owner, invoice).await.expect(200);
    let stranger = w.sign_in(&t.master_admin).await;
    pdf(&w, &stranger, invoice)
        .await
        .expect_error(404, "NOT_FOUND");
}

/// Attempts that end anywhere are repeated, each time later, and nobody waits
/// for them.
#[tokio::test]
#[ignore = "needs services"]
async fn a_file_that_fails_is_tried_again() {
    let w = World::new().await;
    platform(&w).await;
    let customer = direct(&w, "27").await;
    let payment = paid(&w, customer, &[1000]).await;
    let bad = issue!(&w, for_payment, payment).unwrap().unwrap();
    let worker = w.billing_worker();
    let mut waits = Vec::new();
    for attempt in 1..=12 {
        // As if the process had died now, or as if writing had failed.
        assert_eq!(worker.next_file().await.unwrap().unwrap().document.id, bad);
        if attempt % 2 == 0 {
            worker.file_failed(bad, "layout").await.unwrap();
        }
        assert!(worker.next_file().await.unwrap().is_none(), "{attempt}");
        let (wait, failures): (f64, i16) = sqlx::query_as(
            "SELECT extract(epoch FROM next_run_at - now())::float8, failures
             FROM billing.document_file_work",
        )
        .fetch_one(&w.root)
        .await
        .unwrap();
        assert_eq!(failures, attempt);
        waits.push(wait);
        w.sql("UPDATE billing.document_file_work SET next_run_at = now()")
            .await;
    }
    assert!((100.0..=120.0).contains(&waits[0]), "{waits:?}");
    assert!(
        waits
            .windows(2)
            .all(|pair| pair[1] > 1.5 * pair[0] || pair[1] > 80_000.0)
    );
    assert!(waits.iter().all(|wait| *wait <= 86_400.0), "{waits:?}");

    // The next document does not wait for the first.
    w.sql("UPDATE billing.document_file_work SET next_run_at = now() + interval '1 day'")
        .await;
    let payment = paid(&w, customer, &[2000]).await;
    let good = issue!(&w, for_payment, payment).unwrap().unwrap();
    write_files(&w).await;
    let written = "SELECT count(*) FROM billing.document_files WHERE document_id = $1";
    assert_eq!(
        (w.count(written, good).await, w.count(written, bad).await),
        (1, 0)
    );
    // Two workers that wrote the same file keep the first.
    worker.store_file(good, b"other").await.unwrap();
    let same = "SELECT count(*) FROM billing.document_files WHERE document_id = $1
                AND bytes <> 'other' AND sha256 = sha256(bytes)";
    assert_eq!(w.count(same, good).await, 1);
    w.sql("UPDATE billing.document_file_work SET next_run_at = now()")
        .await;
    write_files(&w).await;
    assert_eq!(w.count(written, bad).await, 1);
}

/// A document is issued even if nothing about files works.
#[tokio::test]
#[ignore = "needs services"]
async fn a_document_never_waits_for_its_file() {
    let w = World::new().await;
    platform(&w).await;
    let payment = paid(&w, direct(&w, "27").await, &[1000]).await;
    let mut held = w.root.begin().await.unwrap();
    sqlx::query("LOCK TABLE billing.document_files IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *held)
        .await
        .unwrap();
    issue!(&w, for_payment, payment).unwrap().unwrap();
}

/// So that no file needs too much memory.
#[tokio::test]
#[ignore = "needs services"]
async fn a_month_with_very_many_charges_becomes_several_invoices() {
    let w = World::new().await;
    platform(&w).await;
    let t = w.tree().await;
    profile(&w, t.master, "Master", "27").await;
    let subscription = subscription(&w, t.customer).await;
    let sale = Sale::new(subscription, t.master, "2027-01-02T00:00:00Z", 1000);
    sale.store(&w).await;
    w.sql(
        "INSERT INTO billing.charges
         SELECT (c).* FROM (
             SELECT jsonb_populate_record(c, jsonb_build_object('id', g, 'reference', g)) AS c
             FROM billing.charges c, (SELECT gen_random_uuid() AS g
                                      FROM generate_series(1, 3099)) x) y",
    )
    .await;
    assert_eq!(all_monthly(&w, "2027-02-01").await, 2);
    let items: Vec<i64> = sqlx::query_scalar(
        "SELECT count(DISTINCT charge_id) FROM billing.document_items GROUP BY document_id
         ORDER BY 1",
    )
    .fetch_all(&w.root)
    .await
    .unwrap();
    assert_eq!(items, [100, 3000]);
    documents_add_up(&w).await;
}
