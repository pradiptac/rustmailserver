//! Ordering, changing and cancelling, what each level pays, and limits by plan.

use resellermail_billing::{
    period::{Interval, Period},
    subscriptions::paid,
};
use resellermail_rbac::Db;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;
use time::{Date, Month};
use uuid::Uuid;

use crate::{
    charging::{balance, books_are_right, futures_join},
    matrix::active_domain,
    world::{Home, PASSWORD, Reply, Tree, User, World},
};

const GIB: i64 = 1024 * 1024 * 1024;

/// The platform sells three plans, a master sells them on, and its reseller
/// sells them to a customer. All amounts differ, so that a leak is found.
pub struct Shop {
    pub w: World,
    pub t: Tree,
    pub boss: String,
    pub master: String,
    pub reseller: String,
    pub small: Uuid,
    pub big: Uuid,
}

/// Net prices per month: (base, further mailbox) of the small and the big plan.
const PLATFORM: [(i64, i64); 2] = [(70_001, 7_003), (150_007, 7_003)];
const MASTER: [(i64, i64); 2] = [(100_100, 10_100), (210_100, 10_100)];
const RESELLER: [(i64, i64); 2] = [(140_300, 14_300), (290_300, 14_300)];

pub async fn send(w: &World, token: &str, method: &str, path: &str, body: Value) -> Reply {
    send_with(w, token, method, path, body, &Uuid::now_v7().to_string()).await
}

pub async fn send_with(
    w: &World,
    token: &str,
    method: &str,
    path: &str,
    body: Value,
    key: &str,
) -> Reply {
    let mut call = w
        .call(method, &format!("/api/v1{path}"))
        .token(token)
        .header("idempotency-key", key);
    if !body.is_null() {
        call = call.json(body);
    }
    let reply = call.send().await;
    assert_ne!(reply.status, 500, "{method} {path}");
    reply
}

pub async fn set_price(
    w: &World,
    token: &str,
    plan: Uuid,
    interval: &str,
    name: Option<&str>,
    (base, extra): (i64, i64),
) {
    let body = json!({"plan": plan, "interval": interval, "plan_name": name,
                      "base_minor": base, "extra_mailbox_minor": extra});
    send(w, token, "POST", "/prices", body).await.expect(201);
}

pub async fn tax_and_address(w: &World, by: Uuid) {
    sqlx::query(
        "INSERT INTO billing.tax_settings (id, valid_from, legal_name, address, state_code, gstin,
             sac, rate_bp, created_by)
         VALUES (gen_random_uuid(), '2020-01-01', 'Platform', 'Pune', '27', '27AAAAA0000A1Z5',
             '998315', 1800, $1)",
    )
    .bind(by)
    .execute(&w.root)
    .await
    .unwrap();
}

pub async fn address(w: &World, reseller: Option<Uuid>, customer: Option<Uuid>, state: &str) {
    sqlx::query(
        "INSERT INTO billing.profiles (id, reseller_id, customer_id, legal_name, address, state_code)
         VALUES (gen_random_uuid(), $1, $2, 'Buyer', 'Street 1', $3)",
    )
    .bind(reseller)
    .bind(customer)
    .bind(state)
    .execute(&w.root)
    .await
    .unwrap();
}

/// Money in a wallet, as if it had been paid.
pub async fn fund(w: &World, reseller: Uuid, amount: i64) {
    let mut tx = Db::new(w.app.clone()).begin_system().await.unwrap();
    sqlx::query(
        "SELECT reseller.post_wallet_entry(gen_random_uuid(), $1, 'manual_credit', $2,
             gen_random_uuid()::text, 'Paid', NULL)",
    )
    .bind(reseller)
    .bind(amount)
    .execute(tx.conn())
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

fn plan(name: &str, size: i64) -> Value {
    json!({"name": name, "description": format!("About {name}"), "mailboxes": 3 * size,
           "storage_bytes": size * GIB, "domains": 2 * size, "forwarders": 2 * size,
           "aliases": 2 * size, "api_access": size > 1})
}

fn id_of(reply: &Reply) -> Uuid {
    reply.data()["id"].as_str().unwrap().parse().unwrap()
}

impl Shop {
    pub async fn new() -> Self {
        let w = World::new().await;
        let t = w.tree().await;
        let admin = w.user(Home::Platform, "SUPER_ADMIN").await;
        tax_and_address(&w, admin.id).await;
        address(&w, Some(t.master), None, "27").await;
        let boss = w.sign_in(&admin).await;
        let master = w.sign_in(&t.master_admin).await;
        let reseller = w.sign_in(&t.reseller_admin).await;
        let small = send(&w, &boss, "POST", "/plans", plan("Core-S", 1)).await;
        let big = send(&w, &boss, "POST", "/plans", plan("Core-L", 2)).await;
        let (small, big) = (id_of(&small.expect(201)), id_of(&big.expect(201)));
        for (token, prefix, prices) in [
            (&boss, None, PLATFORM),
            (&master, Some("Gold"), MASTER),
            (&reseller, Some("Shop"), RESELLER),
        ] {
            for (plan, size, (base, extra)) in [(small, "S", prices[0]), (big, "L", prices[1])] {
                let name = prefix.map(|prefix| format!("{prefix}-{size}"));
                let name = name.as_deref();
                set_price(&w, token, plan, "month", name, (base, extra)).await;
                set_price(&w, token, plan, "year", name, (base * 10, extra * 10)).await;
            }
        }
        w.sql("UPDATE customer.customers SET billing_exempt = false")
            .await;
        fund(&w, t.reseller, 10_000_000).await;
        fund(&w, t.master, 10_000_000).await;
        Self {
            w,
            t,
            boss,
            master,
            reseller,
            small,
            big,
        }
    }

    pub fn choice(&self, plan: Uuid, extra: i32) -> Value {
        json!({"customer": self.t.customer, "plan": plan, "interval": "month",
               "extra_mailboxes": extra})
    }

    /// What the preview says, and then exactly that.
    pub async fn order(&self, token: &str, mut choice: Value) -> Reply {
        let path = "/subscriptions/preview";
        let quote = send(&self.w, token, "POST", path, choice.clone()).await;
        choice["amount_minor"] = quote.expect(200).data()["amount_minor"].clone();
        send(&self.w, token, "POST", "/subscriptions", choice).await
    }

    pub async fn quote(&self, token: &str, id: Uuid, choice: Value) -> Reply {
        let path = format!("/subscriptions/{id}/preview");
        send(&self.w, token, "POST", &path, choice).await
    }

    pub async fn change(&self, token: &str, id: Uuid, mut choice: Value) -> Reply {
        let quote = self.quote(token, id, choice.clone()).await.expect(200);
        choice["amount_minor"] = quote.data()["amount_minor"].clone();
        send(
            &self.w,
            token,
            "POST",
            &format!("/subscriptions/{id}/change"),
            choice,
        )
        .await
    }

    /// The small plan for the customer of the reseller.
    pub async fn subscribed(&self) -> Uuid {
        id_of(
            &self
                .order(&self.reseller, self.choice(self.small, 0))
                .await
                .expect(201),
        )
    }

    /// A customer directly under the platform, with an address in another state.
    pub async fn direct(&self) -> (Uuid, User, String) {
        let id = self.w.customer(None).await;
        self.w
            .sql("UPDATE customer.customers SET billing_exempt = false")
            .await;
        address(&self.w, None, Some(id), "29").await;
        let user = self.w.user(Home::Customer(id), "CUSTOMER_ADMIN").await;
        let token = self.w.sign_in(&user).await;
        (id, user, token)
    }

    async fn balances(&self) -> (i64, i64) {
        (
            balance(&self.w, self.t.reseller).await,
            balance(&self.w, self.t.master).await,
        )
    }

    async fn read(&self, token: &str, id: Uuid) -> Value {
        let path = format!("/subscriptions/{id}");
        let reply = send(&self.w, token, "GET", &path, Value::Null).await;
        reply.expect(200).data().clone()
    }
}

/// The running period began `ago` days before today and has `left` days left.
/// A negative number: it is over since then.
pub async fn period(w: &World, id: Uuid, ago: i32, left: i32) {
    sqlx::query(
        "UPDATE billing.subscriptions
         SET period_start = billing.today() - $2, period_end = billing.today() + $3,
             anchor_day = extract(day FROM billing.today() - $2)
         WHERE id = $1",
    )
    .bind(id)
    .bind(ago)
    .bind(left)
    .execute(&w.root)
    .await
    .unwrap();
}

async fn run(w: &World, sql: &str, id: Uuid) {
    sqlx::query(AssertSqlSafe(sql.to_owned()))
        .bind(id)
        .execute(&w.root)
        .await
        .unwrap();
}

async fn text(w: &World, sql: &str, id: Uuid) -> String {
    sqlx::query_scalar(AssertSqlSafe(sql.to_owned()))
        .bind(id)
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

async fn limits(w: &World, customer: Uuid) -> (String, i64) {
    sqlx::query_as("SELECT state, mailboxes FROM billing.limits($1)")
        .bind(customer)
        .fetch_one(&w.root)
        .await
        .unwrap()
}

/// All charges of a subscription: kind, seller is the platform, net.
async fn charges(w: &World, id: Uuid) -> Vec<(String, bool, i64)> {
    sqlx::query_as(
        "SELECT kind, seller_id IS NULL, net_minor FROM billing.charges
         WHERE subscription_id = $1 ORDER BY id",
    )
    .bind(id)
    .fetch_all(&w.root)
    .await
    .unwrap()
}

/// The payment of the open request arrives.
async fn pay(w: &World, request: Uuid) -> bool {
    let mut tx = Db::new(w.app.clone()).begin_system().await.unwrap();
    let result = paid(tx.conn(), request).await.unwrap();
    tx.commit().await.unwrap();
    result
}

fn payment(reply: &Value) -> Uuid {
    reply["payment"]["id"].as_str().unwrap().parse().unwrap()
}

/// With 18 % tax in the same state: two equal halves.
fn taxed(net: i64) -> i64 {
    net + 2 * ((net * 9 * 2 + 100) / 200)
}

fn share(amount: i64, days: i64, of: i64) -> i64 {
    (amount * days * 2 + of) / (of * 2)
}

// Orders -----------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn an_order_charges_every_level_at_its_own_price() {
    let s = Shop::new().await;
    let choice = s.choice(s.small, 2);
    let path = "/subscriptions/preview";
    let quote = send(&s.w, &s.reseller, "POST", path, choice.clone())
        .await
        .expect(200);
    let quote = quote.data();
    assert_eq!(quote["amount_minor"], 120_300);
    assert_eq!(quote["effect"], "now");
    assert_eq!(quote["renewal_minor"], 120_300);
    assert_eq!(quote["cgst_minor"], 0);
    // A preview does nothing.
    assert_eq!(s.balances().await, (10_000_000, 10_000_000));

    let made = s.order(&s.reseller, choice).await.expect(201);
    let made = made.data();
    let id: Uuid = made["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(made["status"], "active");
    assert_eq!(made["plan"]["name"], "Gold-S");
    assert_eq!(made["price"]["base_minor"], 100_100);
    assert_eq!(made["sale_price"]["base_minor"], 140_300);
    let start = today(&s.w).await;
    assert_eq!(made["period_start"], start.to_string());
    let net = 70_001 + 2 * 7_003;
    assert_eq!(
        s.balances().await,
        (10_000_000 - 120_300, 10_000_000 - taxed(net))
    );
    assert_eq!(
        charges(&s.w, id).await,
        [
            ("start".to_owned(), false, 120_300),
            ("start".to_owned(), true, net)
        ]
    );
    assert_eq!(limits(&s.w, s.t.customer).await, ("paid".to_owned(), 5));
    assert!(s.w.audited("subscription.started", id).await);
    books_are_right(&s.w).await;
}

/// A reply without IDs and times: their digits can be those of a price by chance.
fn words(reply: &str) -> String {
    reply
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
        .filter(|word| {
            let fraction = word.strip_suffix('Z').unwrap_or_default();
            !word.is_empty()
                && Uuid::parse_str(word).is_err()
                && (fraction.is_empty() || fraction.contains(|c: char| !c.is_ascii_digit()))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn an_id_or_a_time_is_not_taken_for_a_price() {
    let id = "01a2b1e6-bcac-775e-aecb-fab7003c5297";
    let simple = id.replace('-', "");
    let reply =
        format!(r#"{{"id":"{id}","email":"a@{simple}.test","at":"2026-12-26T10:30:18.170037Z"}}"#);
    assert!(reply.contains("7003") && !words(&reply).contains("7003"));
    for shown in [
        r#"{"base_minor":7003}"#,
        r#"{"text":"INR 7003, Core-S"}"#,
        r#"{"tax_settings":-7003}"#,
    ] {
        assert!(words(shown).contains("7003"), "{shown}");
    }
    assert!(words(r#"["Core-S","tax_settings"]"#).contains("Core-S tax_settings"));
}

/// Neither replies nor errors nor the audit log tell a level what those above it
/// pay, nor how they call the plan.
#[tokio::test]
#[ignore = "needs services"]
async fn nobody_learns_what_a_higher_level_pays() {
    let s = Shop::new().await;
    let customer = s.w.sign_in(&s.t.customer_admin).await;
    let id = s.subscribed().await;
    period(&s.w, id, 10, 20).await;
    s.change(&s.reseller, id, s.choice(s.big, 1))
        .await
        .expect(200);
    let texts = async |token: &str| {
        let mut all = String::new();
        let path = format!("/subscriptions/{id}");
        for path in [
            "/subscriptions",
            &path,
            "/plans",
            "/audit-logs?limit=200",
            &format!("/plans/{}", s.small),
        ] {
            let reply = send(&s.w, token, "GET", path, Value::Null).await;
            all += &words(&reply.expect(200).body.to_string());
            all.push(' ');
        }
        all
    };
    let platform = [
        "Core-",
        "70001",
        "82601",
        "150007",
        "177008",
        "7003",
        "tax_settings",
    ];
    let master = ["Gold-", "100100", "210100", "10100", "balance"];
    let mut own = texts(&s.reseller).await;
    let path = format!("/subscriptions/{id}/preview");
    let quote = send(&s.w, &s.reseller, "POST", &path, s.choice(s.big, 2)).await;
    own += &words(&quote.expect(200).body.to_string());
    assert!(own.contains("Gold-L") && own.contains("210100"));
    for secret in platform {
        assert!(!own.contains(secret), "{secret}: {own}");
    }
    let lowest = texts(&customer).await;
    assert!(lowest.contains("Shop-L") && lowest.contains("290300"));
    for secret in platform.iter().chain(&master) {
        assert!(!lowest.contains(secret), "{secret}: {lowest}");
    }
    let raw: Vec<String> =
        sqlx::query_scalar("SELECT detail::text FROM audit.audit_logs WHERE customer_id = $1")
            .bind(s.t.customer)
            .fetch_all(&s.w.root)
            .await
            .unwrap();
    for entry in raw {
        assert!(
            !entry.contains("minor") && !entry.contains("Gold"),
            "{entry}"
        );
    }
    // The ledger of the reseller names the plan as its seller does.
    let entry = "SELECT string_agg(description, '|') FROM reseller.wallet_ledger
                 WHERE reseller_id = $1 AND kind = 'charge'";
    let own = text(&s.w, entry, s.t.reseller).await;
    assert!(
        own.contains("Gold-S for C") && !own.contains("Core"),
        "{own}"
    );
    // The master sees its own price, not that of its reseller towards the customer.
    let seen = s.read(&s.master, id).await;
    assert_eq!(seen["price"]["base_minor"], 150_007);
    assert_eq!(seen["sale_price"], Value::Null);
}

#[tokio::test]
#[ignore = "needs services"]
async fn one_wallet_that_is_too_low_charges_none() {
    let s = Shop::new().await;
    let choice = s.choice(s.small, 0);
    let spend = async |reseller: Uuid, rest: i64| {
        let mut tx = Db::new(s.w.app.clone()).begin_system().await.unwrap();
        let amount = rest - balance(&s.w, reseller).await;
        if amount < 0 {
            sqlx::query(
                "SELECT reseller.post_wallet_entry(gen_random_uuid(), $1, 'manual_debit', $2,
                     gen_random_uuid()::text, 'x', NULL)",
            )
            .bind(reseller)
            .bind(amount)
            .execute(tx.conn())
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
    };
    // The level above: not a word about money or whose.
    spend(s.t.master, taxed(70_001) - 1).await;
    let before = s.balances().await;
    let reply = s.order(&s.reseller, choice.clone()).await;
    let message = reply.expect_error(409, "CONFLICT").body.to_string();
    assert!(
        message.contains("Your provider cannot provide this"),
        "{message}"
    );
    assert!(!message.contains("balance"), "{message}");
    assert_eq!(s.balances().await, before);
    // The master itself is told.
    let reply = s.order(&s.master, choice.clone()).await;
    let message = reply.expect_error(409, "CONFLICT").body.to_string();
    assert!(message.contains("Your balance is too low"), "{message}");

    fund(&s.w, s.t.master, 1_000_000).await;
    spend(s.t.reseller, 100_099).await;
    let before = s.balances().await;
    let reply = s.order(&s.reseller, choice.clone()).await;
    let message = reply.expect_error(409, "CONFLICT").body.to_string();
    assert!(message.contains("Your balance is too low"), "{message}");
    assert_eq!(s.balances().await, before);
    let left: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM billing.subscriptions) + (SELECT count(*) FROM billing.charges)",
    )
    .fetch_one(&s.w.root)
    .await
    .unwrap();
    assert_eq!(left, 0);
    // Exactly enough is enough.
    fund(&s.w, s.t.reseller, 1).await;
    s.order(&s.reseller, choice).await.expect(201);
    assert_eq!(balance(&s.w, s.t.reseller).await, 0);
    books_are_right(&s.w).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn of_parallel_orders_exactly_one_wins() {
    let s = Shop::new().await;
    let mut body = s.choice(s.small, 0);
    body["amount_minor"] = json!(100_100);
    let orders = (0..8).map(|_| send(&s.w, &s.reseller, "POST", "/subscriptions", body.clone()));
    let replies = futures_join(orders).await;
    let won = replies.iter().filter(|r| r.status == 201).count();
    let lost = replies.iter().filter(|r| r.status == 409).count();
    assert_eq!((won, lost), (1, 7));
    assert_eq!(balance(&s.w, s.t.reseller).await, 10_000_000 - 100_100);
    books_are_right(&s.w).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_same_request_counts_once() {
    let s = Shop::new().await;
    let mut body = s.choice(s.small, 0);
    body["amount_minor"] = json!(100_100);
    let same = (0..6).map(|_| {
        send_with(
            &s.w,
            &s.reseller,
            "POST",
            "/subscriptions",
            body.clone(),
            "k-1",
        )
    });
    let ids: Vec<Uuid> = futures_join(same)
        .await
        .into_iter()
        .map(|reply| id_of(&reply.expect(201)))
        .collect();
    assert!(ids.iter().all(|id| *id == ids[0]));
    assert_eq!(balance(&s.w, s.t.reseller).await, 10_000_000 - 100_100);
    let mut other = body.clone();
    other["extra_mailboxes"] = json!(1);
    send_with(&s.w, &s.reseller, "POST", "/subscriptions", other, "k-1")
        .await
        .expect_error(409, "CONFLICT");

    // The same for a change.
    period(&s.w, ids[0], 10, 20).await;
    let path = format!("/subscriptions/{}/change", ids[0]);
    let mut more = s.choice(s.small, 3);
    let amount = share(30_300, 20, 30);
    more["amount_minor"] = json!(amount);
    let same = (0..6).map(|_| send_with(&s.w, &s.reseller, "POST", &path, more.clone(), "k-2"));
    for reply in futures_join(same).await {
        assert_eq!(reply.expect(200).data()["extra_mailboxes"], 3);
    }
    assert_eq!(
        balance(&s.w, s.t.reseller).await,
        10_000_000 - 100_100 - amount
    );
    more["extra_mailboxes"] = json!(4);
    send_with(&s.w, &s.reseller, "POST", &path, more, "k-2")
        .await
        .expect_error(409, "CONFLICT");
    books_are_right(&s.w).await;

    // Without a key nothing that costs money happens.
    for path in ["/api/v1/subscriptions".to_owned(), format!("/api/v1{path}")] {
        s.w.post(&path, body.clone())
            .token(&s.reseller)
            .send()
            .await
            .expect_error(422, "VALIDATION_FAILED");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_amount_that_changed_since_the_preview_is_refused() {
    let s = Shop::new().await;
    let mut body = s.choice(s.small, 0);
    let path = "/subscriptions/preview";
    let quote = send(&s.w, &s.reseller, "POST", path, body.clone()).await;
    body["amount_minor"] = quote.expect(200).data()["amount_minor"].clone();
    set_price(&s.w, &s.master, s.small, "month", None, (100_101, 1)).await;
    let reply = send(&s.w, &s.reseller, "POST", "/subscriptions", body.clone()).await;
    let message = reply.expect_error(409, "CONFLICT").body.to_string();
    assert!(message.contains("The amount has changed"), "{message}");
    // A price above says nothing about the caller's own amount.
    body["amount_minor"] = json!(100_101);
    set_price(&s.w, &s.boss, s.small, "month", None, (70_002, 1)).await;
    send(&s.w, &s.reseller, "POST", "/subscriptions", body)
        .await
        .expect(201);
    assert_eq!(balance(&s.w, s.t.master).await, 10_000_000 - taxed(70_002));
}

#[tokio::test]
#[ignore = "needs services"]
async fn only_those_who_pay_can_order() {
    let s = Shop::new().await;
    let customer = s.w.sign_in(&s.t.customer_admin).await;
    let sibling = s.w.sign_in(&s.t.sibling_admin).await;
    let agent = s.w.user(Home::Platform, "SUPPORT_AGENT").await;
    let support = s.w.sign_in(&agent).await;
    let mut body = s.choice(s.small, 0);
    body["amount_minor"] = json!(100_100);
    for (token, status, code) in [
        (&customer, 403, "FORBIDDEN"),
        (&support, 403, "FORBIDDEN"),
        (&sibling, 404, "NOT_FOUND"),
    ] {
        for path in ["/subscriptions/preview", "/subscriptions"] {
            send(&s.w, token, "POST", path, body.clone())
                .await
                .expect_error(status, code);
        }
    }
    let id = s.subscribed().await;
    for path in ["change", "preview", "cancel", "resume"] {
        let path = format!("/subscriptions/{id}/{path}");
        send(&s.w, &customer, "POST", &path, body.clone())
            .await
            .expect_error(403, "FORBIDDEN");
        send(&s.w, &sibling, "POST", &path, body.clone())
            .await
            .expect_error(404, "NOT_FOUND");
    }
    // It sees its subscription nevertheless.
    assert_eq!(s.read(&customer, id).await["plan"]["name"], "Shop-S");
}

/// The master orders for a customer of its reseller: both pay as usual.
#[tokio::test]
#[ignore = "needs services"]
async fn those_above_can_order_for_a_customer() {
    let s = Shop::new().await;
    let path = "/subscriptions/preview";
    let choice = s.choice(s.small, 0);
    for token in [&s.master, &s.boss] {
        let quote = send(&s.w, token, "POST", path, choice.clone()).await;
        let quote = quote.expect(200);
        assert_eq!(quote.data()["amount_minor"], taxed(70_001));
        assert_eq!(quote.data()["net_minor"], 70_001);
        assert_eq!(quote.data()["cgst_minor"], quote.data()["sgst_minor"]);
    }
    s.order(&s.master, choice).await.expect(201);
    assert_eq!(
        s.balances().await,
        (10_000_000 - 100_100, 10_000_000 - taxed(70_001))
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn what_is_not_offered_cannot_be_ordered() {
    let s = Shop::new().await;
    let preview = async |token: &str, plan: Uuid, extra: i32| {
        let path = "/subscriptions/preview";
        send(&s.w, token, "POST", path, s.choice(plan, extra)).await
    };
    let unknown = preview(&s.reseller, Uuid::now_v7(), 0).await;
    let unknown = unknown.expect_error(422, "VALIDATION_FAILED").body;
    // Without a price from the master.
    run(
        &s.w,
        "UPDATE billing.prices SET ended_at = now() WHERE seller_id = $1",
        s.t.master,
    )
    .await;
    let reply = preview(&s.reseller, s.small, 0).await;
    assert_eq!(reply.expect(422).body, unknown);
    set_price(&s.w, &s.master, s.small, "month", None, (1, 1)).await;
    preview(&s.reseller, s.small, 0).await.expect(200);
    // Without a price from the platform to the master.
    run(
        &s.w,
        "UPDATE billing.prices SET ended_at = now() WHERE seller_id IS NULL AND plan_id = $1",
        s.small,
    )
    .await;
    let message = preview(&s.reseller, s.small, 0)
        .await
        .expect(409)
        .body
        .to_string();
    assert!(message.contains("Your provider cannot"), "{message}");
    set_price(&s.w, &s.boss, s.small, "month", None, (1, 1)).await;
    // Without the address of the master.
    run(
        &s.w,
        "WITH old AS (DELETE FROM billing.profile_versions v USING billing.profiles p
                      WHERE v.profile_id = p.id AND p.reseller_id = $1)
         DELETE FROM billing.profiles WHERE reseller_id = $1",
        s.t.master,
    )
    .await;
    let message = preview(&s.reseller, s.small, 0)
        .await
        .expect(409)
        .body
        .to_string();
    assert!(message.contains("Your provider cannot"), "{message}");
    let message = preview(&s.master, s.small, 0)
        .await
        .expect(409)
        .body
        .to_string();
    assert!(
        message.contains("Your billing address is missing"),
        "{message}"
    );
    address(&s.w, Some(s.t.master), None, "27").await;
    // No further mailboxes for sale.
    let body = json!({"plan": s.small, "interval": "month", "base_minor": 1});
    send(&s.w, &s.master, "POST", "/prices", body)
        .await
        .expect(201);
    preview(&s.reseller, s.small, 1).await.expect(422);
    for extra in [-1, 10_001] {
        preview(&s.reseller, s.small, extra).await.expect(422);
    }
    // Retired: no new subscriptions, also not by a change.
    let id = s.subscribed().await;
    let path = format!("/plans/{}", s.big);
    send(&s.w, &s.boss, "PATCH", &path, json!({"status": "retired"}))
        .await
        .expect(200);
    s.quote(&s.reseller, id, s.choice(s.big, 0))
        .await
        .expect(422);
    // Nor for somebody who is suspended.
    run(
        &s.w,
        "UPDATE customer.customers SET status = 'suspended' WHERE id = $1",
        s.t.customer,
    )
    .await;
    preview(&s.reseller, s.small, 0).await.expect(409);
}

// Direct customers -------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn a_direct_customer_starts_once_it_has_paid() {
    let s = Shop::new().await;
    let (customer, _, token) = s.direct().await;
    let choice = json!({"plan": s.small, "interval": "month", "extra_mailboxes": 1});
    let net = 77_004;
    let tax = (net * 18 * 2 + 100) / 200;
    let first = s.order(&token, choice.clone()).await.expect(201);
    let first = first.data();
    let id: Uuid = first["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(first["status"], "pending");
    // Another state: all of the tax is IGST.
    assert_eq!(first["payment"]["amount_minor"], net + tax);
    assert_eq!(limits(&s.w, customer).await.0, "none");
    assert_eq!(charges(&s.w, id).await.len(), 0);

    // Another order replaces the first, whose payment is then worth nothing.
    let second = s
        .order(&token, json!({"plan": s.big, "interval": "month"}))
        .await
        .expect(201);
    assert_eq!(second.data()["id"], first["id"]);
    assert_eq!(second.data()["plan"]["name"], "Core-L");
    assert!(!pay(&s.w, payment(first)).await);
    let status = "SELECT status FROM billing.payment_requests WHERE id = $1";
    assert_eq!(text(&s.w, status, payment(first)).await, "cancelling");

    // Paid five days later: the period begins on that day. A new price does not
    // matter any more.
    set_price(&s.w, &s.boss, s.big, "month", None, (999_999, 9_999)).await;
    let request = payment(second.data());
    run(
        &s.w,
        "UPDATE billing.payment_requests SET charges = jsonb_set(jsonb_set(charges,
             '{0,period_start}', to_jsonb('2026-01-01'::text)), '{0,period_end}', to_jsonb('2026-02-01'::text)) WHERE id = $1",
        request,
    )
    .await;
    assert!(pay(&s.w, request).await);
    assert!(!pay(&s.w, request).await);
    let now = s.read(&token, id).await;
    assert_eq!(now["status"], "active");
    assert_eq!(now["period_start"], today(&s.w).await.to_string());
    assert_eq!(now["price"]["base_minor"], 150_007);
    assert_eq!(now["payment"], Value::Null);
    assert_eq!(
        charges(&s.w, id).await,
        [("start".to_owned(), true, 150_007)]
    );
    assert_eq!(limits(&s.w, customer).await, ("paid".to_owned(), 6));
    assert_eq!(text(&s.w, status, request).await, "paid");
    let start: Date = sqlx::query_scalar("SELECT period_start FROM billing.charges")
        .fetch_one(&s.w.root)
        .await
        .unwrap();
    assert_eq!(start, today(&s.w).await);

    // More: only once it is paid, at the price that was paid for.
    period(&s.w, id, 10, 20).await;
    let more = json!({"plan": s.big, "interval": "month", "extra_mailboxes": 3});
    let asked = s.change(&token, id, more).await.expect(200);
    assert_eq!(asked.data()["extra_mailboxes"], 0);
    let net = share(3 * 7_003, 20, 30);
    assert_eq!(
        asked.data()["payment"]["amount_minor"],
        net + (net * 18 * 2 + 100) / 200
    );
    assert!(pay(&s.w, payment(asked.data())).await);
    assert_eq!(s.read(&token, id).await["extra_mailboxes"], 3);
    assert_eq!(limits(&s.w, customer).await.1, 9);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_payment_counts_only_while_it_fits() {
    let s = Shop::new().await;
    let (customer, _, token) = s.direct().await;
    let choice = json!({"plan": s.small, "interval": "month"});
    let node = s.w.check_node().await;
    let ordered = s.order(&token, choice.clone()).await.expect(201);
    let id = id_of(&ordered);
    // Meanwhile more is in use than the plan has.
    for _ in 0..3 {
        active_domain(&s.w, customer, node).await;
    }
    assert!(!pay(&s.w, payment(ordered.data())).await);
    run(
        &s.w,
        "UPDATE mail.domains SET status = 'deleted', deleted_at = now() WHERE id =
        (SELECT id FROM mail.domains WHERE customer_id = $1 LIMIT 1)",
        customer,
    )
    .await;
    // Closed, or no longer directly under the platform.
    for (change, back) in [
        ("status = 'closed'", "status = 'active'"),
        (
            "reseller_id = (SELECT id FROM reseller.resellers LIMIT 1)",
            "reseller_id = NULL",
        ),
    ] {
        let sql = |set| format!("UPDATE customer.customers SET {set} WHERE id = $1");
        run(&s.w, &sql(change), customer).await;
        assert!(!pay(&s.w, payment(ordered.data())).await, "{change}");
        run(&s.w, &sql(back), customer).await;
    }
    assert!(pay(&s.w, payment(ordered.data())).await);
    // A change is asked for, and then the period ends.
    period(&s.w, id, 29, 1).await;
    let more = json!({"plan": s.small, "interval": "month", "extra_mailboxes": 9});
    let asked = s.change(&token, id, more).await.expect(200);
    period(&s.w, id, 30, 0).await;
    assert!(!pay(&s.w, payment(asked.data())).await);
    // Under one rupee nothing can be paid online.
    period(&s.w, id, 29, 1).await;
    set_price(&s.w, &s.boss, s.big, "month", None, (71_501, 7_003)).await;
    let bit = json!({"plan": s.big, "interval": "month"});
    s.change(&token, id, bit)
        .await
        .expect_error(409, "CONFLICT");
}

// Changes ----------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn more_begins_at_once_and_is_charged_by_day() {
    let s = Shop::new().await;
    let id = s.subscribed().await;
    period(&s.w, id, 11, 20).await; // 31 days
    let (reseller, master) = s.balances().await;
    // What is added in the period costs what it cost at its beginning.
    set_price(&s.w, &s.master, s.small, "month", None, (500_000, 50_000)).await;
    let quote = s
        .quote(&s.reseller, id, s.choice(s.small, 2))
        .await
        .expect(200);
    let net = share(2 * 10_100, 20, 31);
    assert_eq!(quote.data()["amount_minor"], net);
    assert_eq!(quote.data()["effect"], "now");
    assert_eq!(quote.data()["renewal_minor"], 600_000);
    s.change(&s.reseller, id, s.choice(s.small, 2))
        .await
        .expect(200);
    let above = share(2 * 7_003, 20, 31);
    assert_eq!(s.balances().await, (reseller - net, master - taxed(above)));
    assert_eq!(limits(&s.w, s.t.customer).await.1, 5);
    // A larger plan at the price of today, against what was paid.
    let changed = s
        .change(&s.reseller, id, s.choice(s.big, 2))
        .await
        .expect(200);
    assert_eq!(changed.data()["plan"]["name"], "Gold-L");
    assert_eq!(changed.data()["price"]["base_minor"], 210_100);
    assert_eq!(changed.data()["sale_price"]["base_minor"], 290_300);
    let next = share(210_100 - 100_100, 20, 31);
    assert_eq!(balance(&s.w, s.t.reseller).await, reseller - net - next);
    // On the last day one day is left.
    period(&s.w, id, 30, 1).await;
    let quote = s
        .quote(&s.reseller, id, s.choice(s.big, 3))
        .await
        .expect(200);
    assert_eq!(quote.data()["amount_minor"], share(10_100, 1, 31));
    books_are_right(&s.w).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn everything_else_waits_for_the_next_period() {
    let s = Shop::new().await;
    let id = s.subscribed().await;
    period(&s.w, id, 10, 20).await;
    s.change(&s.reseller, id, s.choice(s.big, 1))
        .await
        .expect(200);
    let before = s.balances().await;
    let mut yearly = s.choice(s.big, 5);
    yearly["interval"] = json!("year");
    for choice in [s.choice(s.big, 0), s.choice(s.small, 90), yearly] {
        let quote = s.quote(&s.reseller, id, choice.clone()).await.expect(200);
        assert_eq!(quote.data()["amount_minor"], 0, "{choice}");
        assert_eq!(quote.data()["effect"], "renewal", "{choice}");
        let changed = s.change(&s.reseller, id, choice.clone()).await.expect(200);
        let changed = changed.data();
        assert_eq!(changed["extra_mailboxes"], 1);
        assert_eq!(changed["next"]["plan"], choice["plan"]);
        assert_eq!(changed["next"]["interval"], choice["interval"]);
    }
    assert_eq!(s.balances().await, before);
    // What it is already takes the waiting change back.
    let same = s
        .change(&s.reseller, id, s.choice(s.big, 1))
        .await
        .expect(200);
    assert_eq!(same.data()["next"], Value::Null);
    // More during the period replaces it as well.
    s.change(&s.reseller, id, s.choice(s.small, 0))
        .await
        .expect(200);
    let more = s
        .change(&s.reseller, id, s.choice(s.big, 2))
        .await
        .expect(200);
    assert_eq!(more.data()["next"], Value::Null);
    // More limits, but the lowest price or the one shown to the customer falls:
    // not before the renewal, or somebody would have to pay back.
    s.change(&s.reseller, id, s.choice(s.big, 4))
        .await
        .expect(200);
    let big = json!({"name": "Core-XL", "mailboxes": 500, "storage_bytes": 9 * GIB, "domains": 9,
                     "forwarders": 9, "aliases": 9, "api_access": true});
    let huge = id_of(&send(&s.w, &s.boss, "POST", "/plans", big).await.expect(201));
    set_price(&s.w, &s.boss, huge, "month", None, (900_000, 5)).await;
    for (own, sale, effect) in [
        (5, 900_000, "renewal"),
        (900_000, 5, "renewal"),
        (900_000, 900_000, "now"),
    ] {
        set_price(&s.w, &s.master, huge, "month", None, (own, 5)).await;
        set_price(&s.w, &s.reseller, huge, "month", None, (sale, 5)).await;
        let quote = s.quote(&s.reseller, id, s.choice(huge, 0)).await;
        assert_eq!(quote.expect(200).data()["effect"], effect, "{own} {sale}");
    }
}

/// A renewal that was paid early begins in some days. What is added now works
/// from today on, longer than a period.
#[tokio::test]
#[ignore = "needs services"]
async fn days_before_an_early_renewal_are_charged_as_well() {
    let s = Shop::new().await;
    let id = s.subscribed().await;
    period(&s.w, id, -7, 37).await;
    let (reseller, master) = s.balances().await;
    let quote = s.quote(&s.reseller, id, s.choice(s.small, 1)).await;
    let quote = quote.expect(200);
    let net = share(10_100, 37, 30);
    assert_eq!(quote.data()["amount_minor"], net);
    assert_eq!(quote.data()["period_start"], today(&s.w).await.to_string());
    s.change(&s.reseller, id, s.choice(s.small, 1))
        .await
        .expect(200);
    assert_eq!(
        s.balances().await,
        (reseller - net, master - taxed(share(7_003, 37, 30)))
    );
    books_are_right(&s.w).await;
}

/// Whether a change begins at once must not tell what a higher level pays.
#[tokio::test]
#[ignore = "needs services"]
async fn a_price_above_does_not_show_in_the_effect() {
    let s = Shop::new().await;
    let id = s.subscribed().await;
    period(&s.w, id, 10, 20).await;
    let before = s.quote(&s.reseller, id, s.choice(s.big, 0)).await;
    let before = before.expect(200).body;
    assert_eq!(before["data"]["effect"], "now");
    // Now the master buys the larger plan for less than the smaller one.
    set_price(&s.w, &s.boss, s.big, "month", None, (5, 7_003)).await;
    let after = s.quote(&s.reseller, id, s.choice(s.big, 0)).await;
    assert_eq!(after.expect(200).body, before);

    let (reseller, master) = s.balances().await;
    s.change(&s.reseller, id, s.choice(s.big, 0))
        .await
        .expect(200);
    let net = share(210_100 - 100_100, 20, 30);
    // Nothing to pay for the master, but nothing back either.
    assert_eq!(s.balances().await, (reseller - net, master));
    assert_eq!(
        charges(&s.w, id).await[2..],
        [
            ("change".to_owned(), false, net),
            ("change".to_owned(), true, 0)
        ]
    );
    // What is added next costs the new price at every level.
    s.change(&s.reseller, id, s.choice(s.big, 1))
        .await
        .expect(200);
    assert_eq!(s.balances().await.1, master - taxed(share(7_003, 20, 30)));
    books_are_right(&s.w).await;
}

/// Otherwise a cheaper plan would make the days cheaper that were used already.
#[tokio::test]
#[ignore = "needs services"]
async fn an_unpaid_subscription_is_not_changed() {
    let s = Shop::new().await;
    let id = s.subscribed().await;
    period(&s.w, id, 10, 20).await;
    s.change(&s.reseller, id, s.choice(s.big, 0))
        .await
        .expect(200);
    s.change(&s.reseller, id, s.choice(s.small, 0))
        .await
        .expect(200);
    let mut yearly = s.choice(s.big, 0);
    yearly["interval"] = json!("year");
    let path = format!("/subscriptions/{id}/change");
    period(&s.w, id, 34, -4).await;
    // Also before the worker has noticed that the period is over.
    for status in ["active", "grace"] {
        let sql = format!("UPDATE billing.subscriptions SET status = '{status}' WHERE id = $1");
        run(&s.w, &sql, id).await;
        for choice in [s.choice(s.small, 0), s.choice(s.big, 1), yearly.clone()] {
            let quote = s.quote(&s.reseller, id, choice.clone()).await;
            let quote = quote.expect_error(409, "CONFLICT").body;
            assert!(quote.to_string().contains("not paid"), "{quote}");
            let mut body = choice;
            body["amount_minor"] = json!(0);
            let reply = send(&s.w, &s.reseller, "POST", &path, body).await;
            assert_eq!(reply.expect_error(409, "CONFLICT").body, quote);
        }
    }
    // Taking a waiting change back makes nothing cheaper.
    assert!(s.read(&s.reseller, id).await["next"].is_object());
    let back = s.change(&s.reseller, id, s.choice(s.big, 0)).await;
    assert_eq!(back.expect(200).data()["next"], Value::Null);

    let path = format!("/subscriptions/{id}/cancel");
    send(&s.w, &s.reseller, "POST", &path, Value::Null)
        .await
        .expect(200);
    let before = balance(&s.w, s.t.reseller).await;
    let again = s.order(&s.reseller, s.choice(s.small, 0)).await;
    let again = id_of(&again.expect(201));
    let (end, anchor): (Date, i16) =
        sqlx::query_as("SELECT period_end, anchor_day FROM billing.subscriptions WHERE id = $1")
            .bind(id)
            .fetch_one(&s.w.root)
            .await
            .unwrap();
    let unpaid = Period::after(end, u8::try_from(anchor).unwrap(), Interval::Month).unwrap();
    let used = share(210_100, 4, unpaid.days());
    assert!(
        charges(&s.w, again)
            .await
            .contains(&("grace".to_owned(), false, used))
    );
    assert_eq!(balance(&s.w, s.t.reseller).await, before - 100_100 - used);
    books_are_right(&s.w).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn parallel_changes_are_all_paid() {
    let s = Shop::new().await;
    let id = s.subscribed().await;
    period(&s.w, id, 0, 30).await;
    let before = balance(&s.w, s.t.reseller).await;
    let path = format!("/subscriptions/{id}/change");
    // Everybody wants one more mailbox, calculated before the others were there.
    let changes = (0..6).map(|_| {
        let mut body = s.choice(s.small, 1);
        body["amount_minor"] = json!(10_100);
        send(&s.w, &s.reseller, "POST", &path, body)
    });
    let replies = futures_join(changes).await;
    assert_eq!(replies.iter().filter(|r| r.status == 200).count(), 1);
    assert_eq!(balance(&s.w, s.t.reseller).await, before - 10_100);
    books_are_right(&s.w).await;
}

// Endings ----------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn a_cancelled_subscription_runs_to_its_end() {
    let s = Shop::new().await;
    let id = s.subscribed().await;
    let post = async |action: &str| {
        let path = format!("/subscriptions/{id}/{action}");
        send(&s.w, &s.reseller, "POST", &path, Value::Null).await
    };
    let cancelled = post("cancel").await.expect(200);
    assert_eq!(cancelled.data()["cancel_at_period_end"], true);
    assert_eq!(cancelled.data()["status"], "active");
    assert_eq!(limits(&s.w, s.t.customer).await.0, "paid");
    // Something for a next period that will not come.
    s.quote(&s.reseller, id, {
        let mut yearly = s.choice(s.small, 0);
        yearly["interval"] = json!("year");
        yearly
    })
    .await
    .expect_error(409, "CONFLICT");
    // More for the rest of the time is possible.
    s.change(&s.reseller, id, s.choice(s.small, 1))
        .await
        .expect(200);
    let back = post("resume").await.expect(200);
    assert_eq!(back.data()["cancel_at_period_end"], false);
    post("cancel").await.expect(200);
    // Too late to take it back, although the worker has not come yet.
    period(&s.w, id, 30, 0).await;
    post("resume").await.expect_error(409, "CONFLICT");
}

/// Whoever stops paying keeps owing the days that it went on.
#[tokio::test]
#[ignore = "needs services"]
async fn days_after_the_end_stay_owed() {
    let s = Shop::new().await;
    let id = s.subscribed().await;
    let customer = s.t.customer;
    period(&s.w, id, 35, -4).await;
    run(
        &s.w,
        "UPDATE billing.subscriptions SET status = 'grace' WHERE id = $1",
        id,
    )
    .await;
    assert_eq!(limits(&s.w, customer).await.0, "unpaid");
    let path = "/subscriptions/preview";
    send(&s.w, &s.reseller, "POST", path, s.choice(s.small, 0))
        .await
        .expect_error(409, "CONFLICT");

    let path = format!("/subscriptions/{id}/cancel");
    let ended = send(&s.w, &s.reseller, "POST", &path, Value::Null)
        .await
        .expect(200);
    assert_eq!(ended.data()["status"], "ended");
    let state = "SELECT (billing_blocked_at IS NOT NULL)::text || billing_owed_days
                 FROM customer.customers WHERE id = $1";
    assert_eq!(text(&s.w, state, customer).await, "true4");
    assert_eq!(limits(&s.w, customer).await.0, "unpaid");
    send(&s.w, &s.reseller, "POST", &path, Value::Null)
        .await
        .expect_error(409, "CONFLICT");

    // At the old price, together with the new start.
    set_price(&s.w, &s.master, s.small, "month", None, (200_000, 1)).await;
    let (end, anchor): (Date, i16) =
        sqlx::query_as("SELECT period_end, anchor_day FROM billing.subscriptions WHERE id = $1")
            .bind(id)
            .fetch_one(&s.w.root)
            .await
            .unwrap();
    let unpaid = Period::after(end, u8::try_from(anchor).unwrap(), Interval::Month).unwrap();
    let path = "/subscriptions/preview";
    let quote = send(&s.w, &s.reseller, "POST", path, s.choice(s.small, 0))
        .await
        .expect(200);
    assert_eq!(quote.data()["owed_days"], 4);
    let owed = share(100_100, 4, unpaid.days());
    assert_eq!(quote.data()["amount_minor"], 200_000 + owed);
    let again = s.order(&s.reseller, s.choice(s.small, 0)).await.expect(201);
    let again = id_of(&again);
    assert_ne!(again, id);
    let kinds: Vec<String> = charges(&s.w, again)
        .await
        .into_iter()
        .map(|c| c.0)
        .collect();
    assert_eq!(kinds, ["grace", "start", "grace", "start"]);
    assert_eq!(text(&s.w, state, customer).await, "false0");
    assert_eq!(limits(&s.w, customer).await.0, "paid");
    books_are_right(&s.w).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn after_a_block_seven_days_are_paid_and_a_new_period_begins() {
    let s = Shop::new().await;
    let id = s.subscribed().await;
    let customer = s.t.customer;
    sqlx::query(
        "UPDATE billing.subscriptions SET status = 'blocked', period_start = '2026-01-31',
             period_end = '2026-02-28', anchor_day = 31 WHERE id = $1",
    )
    .bind(id)
    .execute(&s.w.root)
    .await
    .unwrap();
    // A block for abuse at the same time stays.
    run(
        &s.w,
        "UPDATE customer.customers SET billing_blocked_at = now() WHERE id = $1",
        customer,
    )
    .await;
    s.quote(&s.reseller, id, s.choice(s.small, 1))
        .await
        .expect_error(409, "CONFLICT");
    let path = "/subscriptions/preview";
    let quote = send(&s.w, &s.reseller, "POST", path, s.choice(s.small, 0))
        .await
        .expect(200);
    // From 28 February to 31 March.
    let grace = share(100_100, 7, 31);
    assert_eq!(quote.data()["amount_minor"], 100_100 + grace);
    assert_eq!(quote.data()["owed_days"], 7);
    let paid = s.order(&s.reseller, s.choice(s.small, 0)).await.expect(201);
    assert_eq!(id_of(&paid), id);
    assert_eq!(paid.data()["status"], "active");
    assert_eq!(paid.data()["period_start"], today(&s.w).await.to_string());
    assert_eq!(limits(&s.w, customer).await.0, "paid");
    let days: (Date, Date) = sqlx::query_as(
        "SELECT period_start, period_end FROM billing.charges WHERE kind = 'grace' LIMIT 1",
    )
    .fetch_one(&s.w.root)
    .await
    .unwrap();
    let day = |month, day| Date::from_calendar_date(2026, month, day).unwrap();
    assert_eq!(days, (day(Month::February, 28), day(Month::March, 7)));
    books_are_right(&s.w).await;
}

/// An order that nobody paid leaves nothing behind.
#[tokio::test]
#[ignore = "needs services"]
async fn an_unpaid_order_can_be_cancelled_without_a_block() {
    let s = Shop::new().await;
    let (customer, _, token) = s.direct().await;
    run(
        &s.w,
        "UPDATE customer.customers SET billing_exempt = true WHERE id = $1",
        customer,
    )
    .await;
    let ordered = s
        .order(&token, json!({"plan": s.small, "interval": "year"}))
        .await
        .expect(201);
    let id = id_of(&ordered);
    assert_eq!(limits(&s.w, customer).await, ("exempt".to_owned(), 200));
    let path = format!("/subscriptions/{id}/cancel");
    let ended = send(&s.w, &token, "POST", &path, Value::Null)
        .await
        .expect(200);
    assert_eq!(ended.data()["status"], "ended");
    assert_eq!(limits(&s.w, customer).await, ("exempt".to_owned(), 200));
    assert!(!pay(&s.w, payment(ordered.data())).await);
}

// Limits -----------------------------------------------------------------------

struct Mail {
    s: Shop,
    token: String,
    domain: Uuid,
    name: String,
}

impl Mail {
    async fn new() -> Self {
        let s = Shop::new().await;
        let token = s.w.sign_in(&s.t.customer_admin).await;
        let node = s.w.check_node().await;
        let domain = active_domain(&s.w, s.t.customer, node).await;
        let name = text(&s.w, "SELECT name FROM mail.domains WHERE id = $1", domain).await;
        Self {
            s,
            token,
            domain,
            name,
        }
    }
    async fn post(&self, path: &str, body: Value) -> Reply {
        send(&self.s.w, &self.token, "POST", path, body).await
    }
    async fn mailbox(&self, local: &str, more: Value) -> Reply {
        let mut body = json!({"address": format!("{local}@{}", self.name), "password": PASSWORD});
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        self.post("/mailboxes", body).await
    }
    async fn forwarder(&self, local: &str) -> Reply {
        let body = json!({"address": format!("{local}@{}", self.name),
                          "destinations": ["x@example.org"]});
        self.post("/forwarders", body).await
    }
    async fn import(&self, rows: &str) -> Reply {
        let rows = rows.replace('@', &format!("@{}", self.name));
        let csv = format!("address,quota_mb,aliases\n{rows}");
        self.post("/mailboxes/import", json!({"csv": csv})).await
    }
    async fn count(&self) -> i64 {
        let sql = "SELECT count(*) FROM mail.mailboxes WHERE domain_id = $1";
        self.s.w.count(sql, self.domain).await
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn without_a_subscription_only_domains_can_be_prepared() {
    let m = Mail::new().await;
    for reply in [
        m.mailbox("anna", json!({})).await,
        m.forwarder("team").await,
        m.import("anna@,,\n").await,
    ] {
        let message = reply.expect_error(409, "NO_PLAN").body.to_string();
        assert!(message.contains("no subscription yet"), "{message}");
    }
    // Ten in total, one of which exists.
    for n in 0..9 {
        m.post("/domains", json!({"name": format!("d{n}.example")}))
            .await
            .expect(201);
    }
    let reply = m.post("/domains", json!({"name": "d9.example"})).await;
    let message = reply.expect_error(409, "NO_PLAN").body.to_string();
    assert!(message.contains("Without a subscription"), "{message}");
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_plan_limits_everything() {
    let m = Mail::new().await;
    m.s.subscribed().await; // 3 mailboxes of 1 GiB, 2 domains, 2 forwarders, 2 aliases
    let id = id_of(
        &m.mailbox("anna", json!({"aliases": ["a", "b"]}))
            .await
            .expect(202),
    );
    m.mailbox("ben", json!({"aliases": ["c", "d", "e"]}))
        .await
        .expect(422);
    m.mailbox("ben", json!({"quota_bytes": GIB + 1}))
        .await
        .expect(422);
    // The import checks every row in the same way.
    let wrong = m.import("ben@,2048,\ncara@,,x y z\n").await.expect(422);
    let fields = wrong.body["error"]["fields"].as_object().unwrap();
    let cells: Vec<_> = fields.keys().map(String::as_str).collect();
    assert_eq!(cells, ["2.quota_mb", "3.aliases"]);
    m.import("ben@,,\ncara@,,\ndora@,,\n").await.expect(409);
    m.import("ben@,,\ncara@,1024,x y\n").await.expect(202);
    let full = m
        .mailbox("dora", json!({}))
        .await
        .expect_error(409, "LIMIT_REACHED");
    assert!(
        full.body
            .to_string()
            .contains("does not include that many mailboxes")
    );

    let path = format!("/mailboxes/{id}");
    let patch = async |body| send(&m.s.w, &m.token, "PATCH", &path, body).await;
    patch(json!({"quota_bytes": 2 * GIB})).await.expect(422);
    patch(json!({"quota_bytes": GIB / 2})).await.expect(200);
    patch(json!({"quota_bytes": GIB})).await.expect(200);
    let aliases = format!("/mailboxes/{id}/aliases");
    let put = async |names: &[&str]| {
        send(&m.s.w, &m.token, "PUT", &aliases, json!({"aliases": names})).await
    };
    put(&["a", "b", "f"]).await.expect(422);
    put(&["b", "f"]).await.expect(200);

    m.forwarder("team").await.expect(202);
    m.forwarder("info").await.expect(202);
    m.forwarder("jobs").await.expect_error(409, "LIMIT_REACHED");
    m.post("/domains", json!({"name": "second.example"}))
        .await
        .expect(201);
    m.post("/domains", json!({"name": "third.example"}))
        .await
        .expect_error(409, "LIMIT_REACHED");

    // Unpaid: what is there stays and can become less, but nothing is added.
    let customer = m.s.t.customer;
    let node = m.s.w.check_node().await;
    run(
        &m.s.w,
        "UPDATE billing.subscriptions SET status = 'grace' WHERE customer_id = $1",
        customer,
    )
    .await;
    active_domain(&m.s.w, customer, node).await;
    for table in [
        "mail.addresses WHERE mailbox_id IN (SELECT id FROM mail.mailboxes
             WHERE local_part = 'cara') AND",
        "mail.mailboxes WHERE local_part = 'cara' AND",
    ] {
        let sql = format!("DELETE FROM {table} customer_id = $1");
        run(&m.s.w, &sql, customer).await;
    }
    patch(json!({"quota_bytes": GIB / 2})).await.expect(200);
    put(&["b"]).await.expect(200);
    for reply in [
        m.mailbox("eva", json!({})).await,
        m.import("eva@,,\n").await,
        m.forwarder("jobs").await,
        m.post("/domains", json!({"name": "fourth.example"})).await,
        patch(json!({"quota_bytes": GIB})).await,
        put(&["b", "g"]).await,
    ] {
        let message = reply.expect_error(409, "UNPAID").body.to_string();
        assert!(message.contains("is not paid"), "{message}");
    }
}

/// A small plan also makes the usual size smaller.
#[tokio::test]
#[ignore = "needs services"]
async fn the_usual_size_fits_the_plan() {
    let m = Mail::new().await;
    m.s.subscribed().await;
    // Contents never change, except here.
    run(
        &m.s.w,
        "UPDATE billing.plans SET storage_bytes = 524288000 WHERE id = $1",
        m.s.small,
    )
    .await;
    let made = m.mailbox("anna", json!({})).await.expect(202);
    assert_eq!(made.data()["quota_bytes"], 524_288_000);
    m.import("ben@,,\n").await.expect(202);
}

#[tokio::test]
#[ignore = "needs services"]
async fn parallel_creation_never_exceeds_the_plan() {
    let m = Mail::new().await;
    m.s.subscribed().await;
    let one = (0..5).map(|n| {
        let m = &m;
        async move { m.mailbox(&format!("n{n}"), json!({})).await }
    });
    let made = futures_join(one).await;
    let made = made.iter().filter(|reply| reply.status == 202).count();
    assert_eq!((made, m.count().await), (3, 3));
    let forwarders = (0..5).map(|n| {
        let m = &m;
        async move { m.forwarder(&format!("f{n}")).await }
    });
    let made = futures_join(forwarders).await;
    assert_eq!(made.iter().filter(|reply| reply.status == 202).count(), 2);
    let domains = (0..5).map(|n| m.post("/domains", json!({"name": format!("p{n}.example")})));
    let made = futures_join(domains.collect::<Vec<_>>().into_iter()).await;
    assert_eq!(made.iter().filter(|reply| reply.status == 201).count(), 1);
}

/// A plan that is too small is refused at the start, and shown before a change.
#[tokio::test]
#[ignore = "needs services"]
async fn the_use_has_to_fit() {
    let m = Mail::new().await;
    let s = &m.s;
    s.order(&s.reseller, s.choice(s.big, 0)).await.expect(201);
    let id: Uuid = sqlx::query_scalar("SELECT id FROM billing.subscriptions")
        .fetch_one(&s.w.root)
        .await
        .unwrap();
    let too_much = async || {
        let quote = s
            .quote(&s.reseller, id, s.choice(s.small, 0))
            .await
            .expect(200);
        quote.data()["too_much"].as_str().map(str::to_owned)
    };
    assert_eq!(too_much().await, None);
    let anna = m
        .mailbox(
            "anna",
            json!({"quota_bytes": 2 * GIB, "aliases": ["a", "b", "c"]}),
        )
        .await
        .expect(202);
    let anna = id_of(&anna);
    assert!(too_much().await.unwrap().contains("larger than this plan"));
    let path = format!("/mailboxes/{anna}");
    send(&s.w, &m.token, "PATCH", &path, json!({"quota_bytes": GIB}))
        .await
        .expect(200);
    assert!(too_much().await.unwrap().contains("aliases"));
    let path = format!("/mailboxes/{anna}/aliases");
    send(&s.w, &m.token, "PUT", &path, json!({"aliases": []}))
        .await
        .expect(200);
    for n in 0..3 {
        m.forwarder(&format!("f{n}")).await.expect(202);
    }
    assert!(too_much().await.unwrap().contains("forwarding"));
    for n in 0..3 {
        m.mailbox(&format!("n{n}"), json!({})).await.expect(202);
    }
    assert!(too_much().await.unwrap().contains("more mailboxes"));
    // The change is possible nevertheless: it counts what is used then.
    s.change(&s.reseller, id, s.choice(s.small, 0))
        .await
        .expect(200);

    // A customer from before subscriptions has to fit from the beginning.
    run(
        &s.w,
        "DELETE FROM billing.charges WHERE subscription_id = $1",
        id,
    )
    .await;
    run(
        &s.w,
        "DELETE FROM billing.subscription_prices WHERE subscription_id = $1",
        id,
    )
    .await;
    run(&s.w, "DELETE FROM billing.subscriptions WHERE id = $1", id).await;
    s.w.sql("UPDATE customer.customers SET billing_exempt = true")
        .await;
    s.order(&s.reseller, s.choice(s.small, 1))
        .await
        .expect_error(409, "DOES_NOT_FIT");
    assert_eq!(limits(&s.w, s.t.customer).await.0, "exempt");
    s.order(&s.reseller, s.choice(s.big, 0)).await.expect(201);
    assert_eq!(limits(&s.w, s.t.customer).await, ("paid".to_owned(), 6));
}

/// Five shared mailboxes are in the plan, and each further one needs the room of a mailbox.
#[tokio::test]
#[ignore = "needs services"]
async fn shared_mailboxes_have_to_fit_as_well() {
    let m = Mail::new().await;
    let s = &m.s;
    s.order(&s.reseller, s.choice(s.big, 0)).await.expect(201);
    let id: Uuid = sqlx::query_scalar("SELECT id FROM billing.subscriptions")
        .fetch_one(&s.w.root)
        .await
        .unwrap();
    let too_much = async || {
        let quote = s.quote(&s.reseller, id, s.choice(s.small, 0)).await;
        let quote = quote.expect(200);
        quote.data()["too_much"].as_str().map(str::to_owned)
    };
    let small = json!({"quota_bytes": 10 * 1024 * 1024});
    for n in 0..3 {
        let made = m.mailbox(&format!("n{n}"), small.clone()).await;
        made.expect(202);
    }
    for n in 0..6 {
        assert_eq!(too_much().await, None, "{n}");
        let body = json!({"address": format!("s{n}@{}", m.name), "kind": "shared",
                          "members": [], "quota_bytes": 10 * 1024 * 1024});
        m.post("/mailboxes", body).await.expect(202);
    }
    assert!(too_much().await.unwrap().contains("more mailboxes"));
}

/// Without the row policies, which would otherwise hide a missing condition.
#[tokio::test]
#[ignore = "needs services"]
async fn queries_name_the_scope_themselves() {
    let s = Shop::new().await;
    let id = s.subscribed().await;
    let sibling = s.w.sign_in(&s.t.sibling_admin).await;
    let customer = s.w.sign_in(&s.t.sibling_customer_admin).await;
    s.w.sql(
        "DO $$ DECLARE t text; BEGIN
             FOREACH t IN ARRAY ARRAY['billing.plans', 'billing.prices', 'billing.subscriptions',
                 'billing.subscription_prices', 'billing.payment_requests', 'customer.customers',
                 'reseller.resellers'] LOOP
                 EXECUTE format('ALTER TABLE %s DISABLE ROW LEVEL SECURITY', t);
             END LOOP; END $$",
    )
    .await;
    for token in [&sibling, &customer] {
        let list = send(&s.w, token, "GET", "/subscriptions", Value::Null).await;
        assert_eq!(list.expect(200).data(), &json!([]));
        let path = format!("/subscriptions/{id}");
        send(&s.w, token, "GET", &path, Value::Null)
            .await
            .expect(404);
        let path = format!("/subscriptions?customer={}", s.t.customer);
        send(&s.w, token, "GET", &path, Value::Null)
            .await
            .expect(404);
        let path = format!("/subscriptions/{id}/cancel");
        send(&s.w, token, "POST", &path, Value::Null)
            .await
            .expect(404);
    }
    // The prices of the first reseller are not those of its sibling.
    let list = send(&s.w, &sibling, "GET", "/prices", Value::Null).await;
    assert_eq!(list.expect(200).data(), &json!([]));
    let plans = send(&s.w, &customer, "GET", "/plans", Value::Null).await;
    assert_eq!(plans.expect(200).data(), &json!([]));
    let plans = send(&s.w, &sibling, "GET", "/plans", Value::Null).await;
    assert!(!plans.expect(200).body.to_string().contains("Core-"));
}
