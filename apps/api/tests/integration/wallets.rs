//! Wallets through the API: who sees them, who changes them, and that nothing
//! is booked twice.

use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    charging::{balance, books_are_right, futures_join, subscription},
    world::{Home, Reply, Tree, World},
};

/// Tax settings of the platform and an address of the reseller, without which
/// nothing is paid.
pub async fn can_be_invoiced(w: &World, reseller: Uuid) {
    platform_can_sell(w).await;
    sqlx::query(
        "INSERT INTO billing.profiles (id, reseller_id, legal_name, address, state_code)
         VALUES (gen_random_uuid(), $1, 'R', 'Street 1', '27')",
    )
    .bind(reseller)
    .execute(&w.root)
    .await
    .unwrap();
}

pub async fn platform_can_sell(w: &World) {
    let someone: Option<Uuid> = sqlx::query_scalar("SELECT id FROM identity.users LIMIT 1")
        .fetch_optional(&w.root)
        .await
        .unwrap();
    let someone = match someone {
        Some(id) => id,
        None => w.user(Home::Platform, "SUPER_ADMIN").await.id,
    };
    sqlx::query(
        "INSERT INTO billing.tax_settings (id, valid_from, legal_name, address, state_code, gstin,
             sac, rate_bp, created_by)
         SELECT gen_random_uuid(), '2020-01-01', 'P', 'Street 2', '27', '27AAAAA0000A1Z5',
             '998315', 1800, $1
         WHERE NOT EXISTS (SELECT 1 FROM billing.tax_settings)",
    )
    .bind(someone)
    .execute(&w.root)
    .await
    .unwrap();
}

async fn adjust(w: &World, token: &str, id: Uuid, key: &str, body: Value) -> Reply {
    w.post(&format!("/api/v1/wallets/{id}/adjustments"), body)
        .header("idempotency-key", key)
        .token(token)
        .send()
        .await
}

fn credit(amount: i64, reference: &str) -> Value {
    json!({"kind": "correction", "direction": "credit", "amount_minor": amount, "reference": reference})
}

fn debit(amount: i64, reference: &str) -> Value {
    json!({"kind": "correction", "direction": "debit", "amount_minor": amount, "reference": reference})
}

async fn set_limit(w: &World, token: &str, id: Uuid, limit: i64) -> Reply {
    w.call("PUT", &format!("/api/v1/wallets/{id}/credit-limit"))
        .json(json!({"credit_limit_minor": limit}))
        .token(token)
        .send()
        .await
}

async fn top_up(w: &World, token: &str, id: Uuid, key: &str, amount: i64) -> Reply {
    w.post(
        &format!("/api/v1/wallets/{id}/top-ups"),
        json!({"amount_minor": amount}),
    )
    .header("idempotency-key", key)
    .token(token)
    .send()
    .await
}

async fn read(w: &World, token: &str, path: &str) -> Reply {
    w.get(&format!("/api/v1/wallets/{path}"))
        .token(token)
        .send()
        .await
}

struct People {
    t: Tree,
    platform: String,
    master: String,
    reseller: String,
}

async fn people(w: &World) -> People {
    let t = w.tree().await;
    let boss = w.user(Home::Platform, "SUPER_ADMIN").await;
    People {
        platform: w.sign_in(&boss).await,
        master: w.sign_in(&t.master_admin).await,
        reseller: w.sign_in(&t.reseller_admin).await,
        t,
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn each_seller_keeps_the_wallets_right_below_it() {
    let w = World::new().await;
    let p = people(&w).await;
    let t = &p.t;
    adjust(&w, &p.platform, t.master, "k1", credit(5000, "UTR1"))
        .await
        .expect(201);
    adjust(&w, &p.master, t.reseller, "k1", credit(3000, "UTR1"))
        .await
        .expect(201);
    set_limit(&w, &p.master, t.reseller, 700).await.expect(200);

    // Never its own, never two levels below.
    for (token, id) in [(&p.master, t.master), (&p.platform, t.reseller)] {
        adjust(&w, token, id, "k2", credit(1, "x"))
            .await
            .expect_error(403, "FORBIDDEN");
        set_limit(&w, token, id, 1)
            .await
            .expect_error(403, "FORBIDDEN");
    }
    adjust(&w, &p.reseller, t.reseller, "k2", credit(1, "x"))
        .await
        .expect_error(403, "FORBIDDEN");
    assert_eq!(balance(&w, t.master).await, 5000);
    assert_eq!(balance(&w, t.reseller).await, 3000);

    // Everyone sees its own, and a master those below.
    for (token, id, amount) in [
        (&p.reseller, t.reseller, 3000),
        (&p.master, t.reseller, 3000),
        (&p.master, t.master, 5000),
        (&p.platform, t.reseller, 3000),
    ] {
        let reply = read(&w, token, &id.to_string()).await.expect(200);
        assert_eq!(reply.data()["balance_minor"], amount);
        assert_eq!(reply.data()["currency"], "INR");
    }
    let own = read(&w, &p.reseller, &t.reseller.to_string()).await;
    assert_eq!(own.data()["credit_limit_minor"], 700);
    let customer = w.sign_in(&t.customer_admin).await;
    for (token, id) in [
        (&p.reseller, t.master),
        (&p.reseller, t.sibling),
        (&customer, t.reseller),
    ] {
        for path in [id.to_string(), format!("{id}/entries")] {
            read(&w, token, &path).await.expect_error(404, "NOT_FOUND");
        }
    }
    books_are_right(&w).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_entry_is_booked_once() {
    let w = World::new().await;
    let p = people(&w).await;
    let id = p.t.reseller;
    let same = (0..6).map(|_| adjust(&w, &p.master, id, "k", credit(500, "UTR 1")));
    let replies = futures_join(same).await;
    for reply in &replies {
        assert_eq!(reply.status, 201, "{}", reply.body);
        assert_eq!(reply.data()["id"], replies[0].data()["id"]);
    }
    assert_eq!(balance(&w, id).await, 500);
    // Same key for something else, or the same transfer once more.
    for (key, body) in [
        ("k", credit(501, "UTR 1")),
        ("k", credit(500, "UTR 2")),
        ("k", debit(500, "UTR 1")),
        ("other", credit(500, "UTR 1")),
        ("other", credit(400, "UTR 1")),
    ] {
        adjust(&w, &p.master, id, key, body)
            .await
            .expect_error(409, "CONFLICT");
    }
    // A debit has references of its own.
    adjust(&w, &p.master, id, "d", debit(100, "UTR 1"))
        .await
        .expect(201);
    assert_eq!(balance(&w, id).await, 400);
    books_are_right(&w).await;
    let written = w
        .count(
            "SELECT count(*) FROM audit.audit_logs
             WHERE action = 'wallet.adjusted' AND resource_id = $1 AND reseller_id = $1",
            id,
        )
        .await;
    assert_eq!(written, 2);
}

#[tokio::test]
#[ignore = "needs services"]
async fn wrong_entries_are_refused() {
    let w = World::new().await;
    let p = people(&w).await;
    let id = p.t.reseller;
    w.post(&format!("/api/v1/wallets/{id}/adjustments"), credit(1, "x"))
        .token(&p.master)
        .send()
        .await
        .expect_error(422, "VALIDATION_FAILED");
    let long = "x".repeat(101);
    for (key, body) in [
        ("", credit(1, "x")),
        (long.as_str(), credit(1, "x")),
        ("k", credit(0, "x")),
        ("k", credit(-5, "x")),
        ("k", debit(-5, "x")),
        ("k", credit(100_000_000_001, "x")),
        ("k", credit(1, " ")),
        ("k", credit(1, "a\u{0}b")),
        ("k", credit(1, &long)),
        (
            "k",
            json!({"kind": "correction", "direction": "credit", "amount_minor": 1.5, "reference": "x"}),
        ),
        (
            "k",
            json!({"kind": "correction", "direction": "credit", "amount_minor": 1}),
        ),
        (
            "k",
            json!({"kind": "correction", "direction": "top_up", "amount_minor": 1, "reference": "x"}),
        ),
        (
            "k",
            json!({"kind": "correction", "direction": "credit", "amount_minor": 1, "reference": "x", "description": ""}),
        ),
        // Whether money arrived is never guessed.
        (
            "k",
            json!({"direction": "credit", "amount_minor": 1, "reference": "x"}),
        ),
        (
            "k",
            json!({"kind": "payment", "direction": "debit", "amount_minor": 1, "reference": "x"}),
        ),
    ] {
        adjust(&w, &p.master, id, key, body)
            .await
            .expect_error(422, "VALIDATION_FAILED");
    }
    for limit in [-1, 100_000_000_001] {
        set_limit(&w, &p.master, id, limit)
            .await
            .expect_error(422, "VALIDATION_FAILED");
    }
    adjust(&w, &p.master, id, "k", debit(1, "x"))
        .await
        .expect_error(409, "CONFLICT");
    // Up to the credit limit, but not further.
    set_limit(&w, &p.master, id, 100).await.expect(200);
    adjust(&w, &p.master, id, "k", debit(101, "x"))
        .await
        .expect_error(409, "CONFLICT");
    adjust(&w, &p.master, id, "k", debit(100, "x"))
        .await
        .expect(201);
    assert_eq!(balance(&w, id).await, -100);
    // Less credit than what is used changes nothing that happened.
    set_limit(&w, &p.master, id, 0).await.expect(200);

    w.sql("UPDATE reseller.resellers SET status = 'closed' WHERE kind = 'reseller'")
        .await;
    adjust(&w, &p.master, id, "k3", credit(1, "y"))
        .await
        .expect_error(409, "CONFLICT");
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_ledger_comes_in_pages() {
    let w = World::new().await;
    let p = people(&w).await;
    let id = p.t.reseller;
    for n in 1..=5 {
        adjust(
            &w,
            &p.master,
            id,
            &format!("k{n}"),
            credit(n, &format!("r{n}")),
        )
        .await
        .expect(201);
    }
    let (mut seen, mut cursor) = (Vec::new(), String::new());
    loop {
        let page = read(&w, &p.reseller, &format!("{id}/entries?limit=2{cursor}"))
            .await
            .expect(200);
        for entry in page.data().as_array().unwrap() {
            assert!(entry.get("created_by").is_none());
            seen.push((
                entry["reference"].as_str().unwrap().to_owned(),
                entry["balance_after_minor"].as_i64().unwrap(),
            ));
        }
        match page.body["page"]["next_cursor"].as_str() {
            Some(next) => cursor = format!("&cursor={next}"),
            None => break,
        }
    }
    let expected = [("r5", 15), ("r4", 10), ("r3", 6), ("r2", 3), ("r1", 1)];
    assert_eq!(seen, expected.map(|(r, b)| (r.to_owned(), b)));
}

#[tokio::test]
#[ignore = "needs services"]
async fn who_pays_the_platform_can_top_up_online() {
    let w = World::new().await;
    let p = people(&w).await;
    let t = &p.t;
    top_up(&w, &p.reseller, t.reseller, "k", 5000)
        .await
        .expect_error(403, "FORBIDDEN");
    top_up(&w, &p.master, t.reseller, "k", 5000)
        .await
        .expect_error(403, "FORBIDDEN");
    // The state decides about the tax.
    platform_can_sell(&w).await;
    top_up(&w, &p.master, t.master, "k", 5000)
        .await
        .expect_error(409, "CONFLICT");
    can_be_invoiced(&w, t.master).await;
    for amount in [-1, 0, 99, 100_000_000_001] {
        top_up(&w, &p.master, t.master, "k", amount)
            .await
            .expect_error(422, "VALIDATION_FAILED");
    }
    top_up(&w, &p.master, t.master, "", 5000)
        .await
        .expect_error(422, "VALIDATION_FAILED");

    let same = (0..5).map(|_| top_up(&w, &p.master, t.master, "k", 5000));
    let replies = futures_join(same).await;
    for reply in &replies {
        assert_eq!(reply.status, 202, "{}", reply.body);
        assert_eq!(reply.data()["id"], replies[0].data()["id"]);
    }
    top_up(&w, &p.master, t.master, "k", 5001)
        .await
        .expect_error(409, "CONFLICT");
    let id = replies[0].data()["id"].as_str().unwrap().to_owned();
    let path = format!("top-ups/{id}");
    let state = read(&w, &p.master, &path).await.expect(200);
    assert_eq!(state.data()["status"], "creating");
    assert_eq!(state.data()["url"], Value::Null);
    w.sql(
        "UPDATE billing.payment_requests SET status = 'open', provider_ref = 'plink_1',
             url = 'https://pay.test/1'",
    )
    .await;
    let state = read(&w, &p.master, &path).await.expect(200);
    assert_eq!(state.data()["url"], "https://pay.test/1");
    read(&w, &p.reseller, &path)
        .await
        .expect_error(404, "NOT_FOUND");
    // Asking for money is not getting it.
    assert_eq!(balance(&w, t.master).await, 0);
}

/// Without row policies the query itself still keeps foreign wallets out.
#[tokio::test]
#[ignore = "needs services"]
async fn wallets_stay_hidden_without_row_policies() {
    let w = World::new().await;
    let p = people(&w).await;
    can_be_invoiced(&w, p.t.master).await;
    let reply = top_up(&w, &p.master, p.t.master, "k", 5000)
        .await
        .expect(202);
    let id = reply.data()["id"].as_str().unwrap().to_owned();
    w.sql(
        "ALTER TABLE reseller.reseller_wallets DISABLE ROW LEVEL SECURITY;
         ALTER TABLE reseller.wallet_ledger DISABLE ROW LEVEL SECURITY;
         ALTER TABLE reseller.resellers DISABLE ROW LEVEL SECURITY;
         ALTER TABLE billing.payment_requests DISABLE ROW LEVEL SECURITY",
    )
    .await;
    for path in [
        p.t.master.to_string(),
        format!("{}/entries", p.t.sibling),
        format!("top-ups/{id}"),
    ] {
        read(&w, &p.reseller, &path)
            .await
            .expect_error(404, "NOT_FOUND");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn money_that_arrived_differs_from_a_correction() {
    let w = World::new().await;
    let p = people(&w).await;
    let id = p.t.reseller;
    let payment =
        json!({"kind": "payment", "direction": "credit", "amount_minor": 70, "reference": "U"});
    for _ in 0..2 {
        let reply = adjust(&w, &p.master, id, "k", payment.clone())
            .await
            .expect(201);
        assert_eq!(reply.data()["kind"], "manual_payment");
    }
    // The same request cannot become something else, nor the transfer another one.
    adjust(&w, &p.master, id, "k", credit(70, "U"))
        .await
        .expect_error(409, "CONFLICT");
    adjust(&w, &p.master, id, "k2", payment)
        .await
        .expect_error(409, "CONFLICT");
    let reply = adjust(&w, &p.master, id, "k3", credit(5, "V"))
        .await
        .expect(201);
    assert_eq!(reply.data()["kind"], "manual_credit");
    assert_eq!(balance(&w, id).await, 75);
    books_are_right(&w).await;
}

/// Otherwise the receipt voucher would fail after the payment.
#[tokio::test]
#[ignore = "needs services"]
async fn no_top_up_before_the_platform_can_issue_a_voucher() {
    let w = World::new().await;
    let p = people(&w).await;
    can_be_invoiced(&w, p.t.master).await;
    w.sql("DELETE FROM billing.tax_settings").await;
    top_up(&w, &p.master, p.t.master, "k", 5000)
        .await
        .expect_error(409, "CONFLICT");
    let asked = "SELECT count(*) FROM billing.payment_requests WHERE buyer_reseller_id = $1";
    assert_eq!(w.count(asked, p.t.master).await, 0);
}

fn payment(amount: i64, reference: &str) -> Value {
    json!({"kind": "payment", "direction": "credit", "amount_minor": amount,
           "reference": reference})
}

/// Amount, half of the tax, and reference in the wallet of every voucher.
async fn vouchers(w: &World) -> Vec<(i64, i64, String)> {
    sqlx::query_as(
        "SELECT d.total_minor, d.cgst_minor, l.reference FROM billing.documents d
         JOIN reseller.wallet_ledger l ON l.id = d.ledger_entry_id
             AND l.reseller_id = d.buyer_reseller_id
         WHERE d.kind = 'receipt_voucher' ORDER BY d.id",
    )
    .fetch_all(&w.root)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_bank_transfer_to_the_platform_gets_a_voucher() {
    let w = World::new().await;
    let p = people(&w).await;
    can_be_invoiced(&w, p.t.master).await;
    can_be_invoiced(&w, p.t.reseller).await;
    let same = (0..4).map(|_| adjust(&w, &p.platform, p.t.master, "a", payment(1180, "A")));
    for reply in futures_join(same).await {
        assert_eq!(reply.status, 201, "{}", reply.body);
    }
    // No money came, or it came to the master and not to the platform.
    adjust(&w, &p.platform, p.t.master, "b", credit(1180, "B"))
        .await
        .expect(201);
    adjust(&w, &p.master, p.t.reseller, "c", payment(1180, "C"))
        .await
        .expect(201);
    let written = [(1180, 90, "A".to_owned())];
    assert_eq!(vouchers(&w).await, written);

    // While they are switched off, none is written, also not later.
    w.sql("UPDATE billing.tax_settings SET receipt_vouchers = false")
        .await;
    adjust(&w, &p.platform, p.t.master, "d", payment(1180, "D"))
        .await
        .expect(201);
    w.billing_worker().write_missing_vouchers().await.unwrap();
    assert_eq!(vouchers(&w).await, written);
    assert_eq!(balance(&w, p.t.master).await, 3540);
}

/// The money counts even if its voucher cannot be written yet.
#[tokio::test]
#[ignore = "needs services"]
async fn a_missing_voucher_is_written_later() {
    let w = World::new().await;
    let p = people(&w).await;
    platform_can_sell(&w).await;
    for reference in ["A", "B"] {
        adjust(
            &w,
            &p.platform,
            p.t.master,
            reference,
            payment(1180, reference),
        )
        .await
        .expect(201);
    }
    assert_eq!(balance(&w, p.t.master).await, 2360);
    let worker = w.billing_worker();
    worker.write_missing_vouchers().await.unwrap();
    assert_eq!(vouchers(&w).await, []);
    can_be_invoiced(&w, p.t.master).await;
    futures_join((0..3).map(|_| async {
        w.billing_worker().write_missing_vouchers().await.unwrap();
    }))
    .await;
    let written = ["A", "B"].map(|reference| (1180, 90, reference.to_owned()));
    assert_eq!(vouchers(&w).await, written);
    books_are_right(&w).await;
}

/// The tax belongs to the day on which the money came.
#[tokio::test]
#[ignore = "needs services"]
async fn a_late_voucher_has_the_tax_of_the_day_of_the_money() {
    let w = World::new().await;
    let p = people(&w).await;
    platform_can_sell(&w).await;
    adjust(&w, &p.platform, p.t.master, "k", payment(1180, "A"))
        .await
        .expect(201);
    assert_eq!(vouchers(&w).await, []);
    w.sql(
        "UPDATE reseller.wallet_ledger SET created_at = created_at - interval '3 days';
         INSERT INTO billing.tax_settings (id, valid_from, legal_name, address, state_code, gstin,
             sac, rate_bp, receipt_vouchers, created_by)
         SELECT gen_random_uuid(), billing.today() - 1, 'New', address, state_code, gstin, sac,
             500, false, created_by FROM billing.tax_settings",
    )
    .await;
    can_be_invoiced(&w, p.t.master).await;
    w.billing_worker().write_missing_vouchers().await.unwrap();
    assert_eq!(vouchers(&w).await, [(1180, 90, "A".to_owned())]);
    let today: bool = sqlx::query_scalar(
        "SELECT issued_on = billing.today() AND seller ->> 'legal_name' = 'P'
         FROM billing.documents",
    )
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert!(today);
}

// Payments that are taken back ---------------------------------------------------

fn reversal(amount: i64, reference: &str, payment: &Value) -> Value {
    let mut body = debit(amount, reference);
    body["reverses"] = payment.clone();
    body
}

/// Total, tax, and reference in the wallet of every refund voucher.
async fn refund_vouchers(w: &World) -> Vec<(i64, i64, String)> {
    sqlx::query_as(
        "SELECT d.total_minor, d.cgst_minor, l.reference FROM billing.documents d
         JOIN reseller.wallet_ledger l ON l.id = d.ledger_entry_id
         JOIN billing.payment_reversals r ON r.entry_id = l.id AND r.settled_at IS NOT NULL
         JOIN billing.documents v ON v.id = d.corrects_id AND v.kind = 'receipt_voucher'
             AND v.ledger_entry_id = r.payment_entry_id
         WHERE d.kind = 'refund_voucher' ORDER BY d.id",
    )
    .fetch_all(&w.root)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_payment_that_is_taken_back_gets_one_refund_voucher() {
    let w = World::new().await;
    let p = people(&w).await;
    can_be_invoiced(&w, p.t.master).await;
    let paid = adjust(&w, &p.platform, p.t.master, "a", payment(1180, "A"))
        .await
        .expect(201);
    let id = &paid.data()["id"];
    let same = (0..4).map(|_| adjust(&w, &p.platform, p.t.master, "b", reversal(1180, "B", id)));
    for reply in futures_join(same).await {
        let reply = reply.expect(201);
        assert_eq!(&reply.data()["reverses"], id);
    }
    assert_eq!(refund_vouchers(&w).await, [(1180, 90, "B".to_owned())]);
    assert_eq!(balance(&w, p.t.master).await, 0);
    // The list shows both sides.
    let list = read(&w, &p.platform, &format!("{}/entries", p.t.master)).await;
    let list = list.expect(200);
    let [back, paid] = [0, 1].map(|at| &list.data()[at]);
    assert_eq!(
        (&back["reverses"], &back["reversed_by"]),
        (id, &Value::Null)
    );
    assert_eq!(
        (&paid["reverses"], &paid["reversed_by"]),
        (&Value::Null, &back["id"])
    );
    // Only once, also with another key.
    adjust(&w, &p.platform, p.t.master, "c", credit(5000, "C"))
        .await
        .expect(201);
    adjust(&w, &p.platform, p.t.master, "d", reversal(1, "D", id))
        .await
        .expect_error(409, "CONFLICT");
    // The same key for something else.
    adjust(&w, &p.platform, p.t.master, "b", debit(1180, "B"))
        .await
        .expect_error(409, "CONFLICT");
    w.billing_worker().write_missing_vouchers().await.unwrap();
    assert_eq!(refund_vouchers(&w).await.len(), 1);
    books_are_right(&w).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn only_an_own_payment_can_be_taken_back() {
    let w = World::new().await;
    let p = people(&w).await;
    can_be_invoiced(&w, p.t.master).await;
    let paid = adjust(&w, &p.platform, p.t.master, "a", payment(1180, "A"))
        .await
        .expect(201);
    let id = &paid.data()["id"];
    let corrected = adjust(&w, &p.platform, p.t.master, "b", credit(9000, "B"))
        .await
        .expect(201);
    adjust(&w, &p.master, p.t.reseller, "c", credit(9000, "C"))
        .await
        .expect(201);
    let mut credited = credit(10, "X");
    credited["reverses"] = id.clone();
    let mut again = payment(10, "X");
    again["reverses"] = id.clone();
    for (key, body) in [
        ("d", credited),
        ("e", again),
        ("f", reversal(10, "X", &corrected.data()["id"])),
        ("g", reversal(10, "X", &json!(Uuid::now_v7()))),
    ] {
        adjust(&w, &p.platform, p.t.master, key, body)
            .await
            .expect_error(422, "VALIDATION_FAILED");
    }
    // The payment of another wallet is as unknown as one that does not exist.
    adjust(&w, &p.master, p.t.reseller, "h", reversal(10, "X", id))
        .await
        .expect_error(422, "VALIDATION_FAILED");
    adjust(&w, &p.platform, p.t.master, "i", reversal(1181, "X", id))
        .await
        .expect_error(409, "CONFLICT");
    // Money between resellers has no documents, but can be taken back as well.
    let between = adjust(&w, &p.master, p.t.reseller, "j", payment(500, "J"))
        .await
        .expect(201);
    let back = reversal(500, "K", &between.data()["id"]);
    adjust(&w, &p.master, p.t.reseller, "k", back)
        .await
        .expect(201);
    assert_eq!(refund_vouchers(&w).await, []);
    books_are_right(&w).await;
}

/// The money moves even if the voucher cannot be written yet.
#[tokio::test]
#[ignore = "needs services"]
async fn a_missing_refund_voucher_is_written_later() {
    let w = World::new().await;
    let p = people(&w).await;
    platform_can_sell(&w).await;
    let paid = adjust(&w, &p.platform, p.t.master, "a", payment(1180, "A"))
        .await
        .expect(201);
    let back = reversal(590, "B", &paid.data()["id"]);
    adjust(&w, &p.platform, p.t.master, "b", back)
        .await
        .expect(201);
    assert_eq!(balance(&w, p.t.master).await, 590);
    w.billing_worker().write_missing_vouchers().await.unwrap();
    assert_eq!(refund_vouchers(&w).await, []);
    can_be_invoiced(&w, p.t.master).await;
    futures_join((0..3).map(|_| async {
        w.billing_worker().write_missing_vouchers().await.unwrap();
    }))
    .await;
    assert_eq!(vouchers(&w).await, [(1180, 90, "A".to_owned())]);
    assert_eq!(refund_vouchers(&w).await, [(590, 45, "B".to_owned())]);
}

/// Invoices and the refund voucher take from the same advance at the same time.
/// Together they never take more than there was.
#[tokio::test]
#[ignore = "needs services"]
async fn an_advance_is_used_or_taken_back_but_never_both() {
    let w = World::new().await;
    let p = people(&w).await;
    can_be_invoiced(&w, p.t.master).await;
    let subscription = subscription(&w, p.t.customer).await;
    let mut orders = [false; 2];
    for round in 0..8 {
        let key = format!("a{round}");
        let paid = adjust(&w, &p.platform, p.t.master, &key, payment(1180, &key))
            .await
            .expect(201);
        // An invoice over 590 for a month of its own.
        sqlx::query(
            "INSERT INTO billing.charges (id, created_at, subscription_id, buyer_reseller_id, kind,
                 reference, description, period_start, period_end, net_minor, tax_rate_bp,
                 cgst_minor, sgst_minor, igst_minor, total_minor, sac, seller_state, buyer_state)
             VALUES ($1, '2025-01-10'::timestamptz + make_interval(months => $4), $2, $3,
                 'renewal', $1::text, 'Plan', '2025-01-01', '2025-02-01', 500, 1800, 45, 45, 0,
                 590, '998315', '27', '27')",
        )
        .bind(Uuid::now_v7())
        .bind(subscription)
        .bind(p.t.master)
        .bind(round)
        .execute(&w.root)
        .await
        .unwrap();
        let back = reversal(1180, &format!("b{round}"), &paid.data()["id"]);
        let key = format!("b{round}");
        let db = resellermail_rbac::Db::new(w.app.clone());
        let invoices = async {
            tokio::time::sleep(std::time::Duration::from_millis(if round % 2 == 0 {
                0
            } else {
                400
            }))
            .await;
            let mut tx = db.begin_system().await.unwrap();
            let today = sqlx::query_scalar("SELECT billing.today()")
                .fetch_one(tx.conn())
                .await
                .unwrap();
            drop(tx);
            while resellermail_billing::documents::monthly(&db, today)
                .await
                .unwrap()
            {}
        };
        let (reply, ()) = tokio::join!(adjust(&w, &p.platform, p.t.master, &key, back), invoices);
        reply.expect(201);
        let (used, refunded): (i64, i64) = sqlx::query_as(
            "SELECT (SELECT coalesce(sum(amount_minor), 0)::bigint FROM billing.document_advances),
                    (SELECT coalesce(sum(total_minor), 0)::bigint FROM billing.documents
                     WHERE kind = 'refund_voucher')",
        )
        .fetch_one(&w.root)
        .await
        .unwrap();
        assert_eq!(
            used + refunded,
            1180 * i64::from(round + 1),
            "round {round}"
        );
        orders[usize::from(used % 1180 != 0)] = true;
    }
    assert!(orders[1], "the invoice was never first");
    let open: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM billing.payment_reversals WHERE settled_at IS NULL",
    )
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert_eq!(open, 0);
    books_are_right(&w).await;
}
