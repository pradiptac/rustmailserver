//! Another portal sells and bills: what this platform then refuses, what it goes on with, and
//! what a program of that portal does with an API key.

use resellermail_billing::given::{self, By, Given};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    charging::{balance, deadlocks, futures_join, plan},
    matrix::active_domain,
    payments::notify,
    selling::limits,
    subscriptions::{Shop, period, send, send_with},
    world::{Home, PASSWORD, Reply, SHOP, User, World, code, link_token},
};

const KEY: &[&str] = &[
    "plans:assign",
    "customers:read",
    "customers:manage",
    "resellers:read",
    "resellers:manage",
];

fn id_of(reply: &Reply) -> Uuid {
    reply.data()["id"].as_str().unwrap().parse().unwrap()
}

/// The platform with another portal, and the key of its program.
async fn elsewhere() -> (World, String) {
    let mut w = World::new().await;
    w.sell_elsewhere(true);
    let key = key_with(&w, KEY).await;
    (w, key)
}

async fn key_with(w: &World, permissions: &[&str]) -> String {
    let boss = w.user(Home::Platform, "SUPER_ADMIN").await;
    w.sign_in(&boss).await; // sets up the second factor
    w.deliver().await; // mails about signing in
    w.api_key(boss.id, permissions).await
}

async fn number(w: &World, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(&w.root).await.unwrap()
}

async fn status(w: &World, subscription: Uuid) -> String {
    sqlx::query_scalar("SELECT status FROM billing.subscriptions WHERE id = $1")
        .bind(subscription)
        .fetch_one(&w.root)
        .await
        .unwrap()
}

// The switch --------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn nothing_is_sold_here_while_another_portal_sells() {
    let mut s = Shop::new().await;
    let id = s.subscribed().await;
    let price = send(&s.w, &s.boss, "GET", "/prices", Value::Null).await;
    let price = price.data()[0]["id"].as_str().unwrap().to_owned();
    s.w.sell_elsewhere(true);
    let before = number(&s.w, "SELECT count(*) FROM audit.audit_logs").await;
    let choice = s.choice(s.small, 0);
    let with_amount = |amount: i64| {
        let mut body = s.choice(s.small, 1);
        body["amount_minor"] = json!(amount);
        body
    };
    let new_price = json!({"plan": s.big, "interval": "month", "base_minor": 1,
                           "extra_mailbox_minor": 1});
    for (token, method, path, body) in [
        (
            &s.reseller,
            "POST",
            "/subscriptions/preview".to_owned(),
            choice.clone(),
        ),
        (
            &s.reseller,
            "POST",
            "/subscriptions".to_owned(),
            with_amount(1),
        ),
        (
            &s.reseller,
            "POST",
            format!("/subscriptions/{id}/preview"),
            choice,
        ),
        (
            &s.reseller,
            "POST",
            format!("/subscriptions/{id}/change"),
            with_amount(1),
        ),
        (
            &s.boss,
            "POST",
            format!("/subscriptions/{id}/cancel"),
            Value::Null,
        ),
        (
            &s.boss,
            "POST",
            format!("/subscriptions/{id}/resume"),
            Value::Null,
        ),
        (&s.boss, "POST", "/prices".to_owned(), new_price.clone()),
        (&s.master, "POST", "/prices".to_owned(), new_price),
        (&s.boss, "DELETE", format!("/prices/{price}"), Value::Null),
        (
            &s.master,
            "POST",
            format!("/wallets/{}/top-ups", s.t.master),
            json!({"amount_minor": 500}),
        ),
        (
            &s.boss,
            "PUT",
            format!("/wallets/{}/credit-limit", s.t.master),
            json!({"credit_limit_minor": 5}),
        ),
        (
            &s.boss,
            "POST",
            format!("/wallets/{}/adjustments", s.t.master),
            json!({"kind": "payment", "direction": "credit", "amount_minor": 5, "reference": "x"}),
        ),
    ] {
        let reply = send(&s.w, token, method, &path, body).await;
        assert_eq!(
            (reply.status.as_u16(), reply.code()),
            (409, "BILLING_ELSEWHERE"),
            "{method} {path}"
        );
    }
    // Who may not do it anyway hears that.
    let staff = s.w.sign_in(&s.t.reseller_staff).await;
    send(
        &s.w,
        &staff,
        "POST",
        "/prices",
        json!({"plan": s.big, "interval": "month", "base_minor": 1}),
    )
    .await
    .expect_error(403, "FORBIDDEN");
    let after = number(
        &s.w,
        "SELECT count(*) FROM audit.audit_logs
                              WHERE action NOT LIKE 'auth.%' AND action NOT LIKE '%login%'",
    )
    .await;
    assert!(after <= before + 1, "something was done");

    // What was is still there, and plans are as well.
    for path in [
        "/subscriptions",
        "/prices",
        "/plans",
        "/invoices",
        "/charges",
        "/payments",
        "/payment-requests",
        "/wallets",
    ] {
        send(&s.w, &s.boss, "GET", path, Value::Null)
            .await
            .expect(200);
    }
    let plan = json!({"name": "Later", "description": "", "mailboxes": 3, "storage_bytes": 1_073_741_824,
                      "domains": 1, "forwarders": 1, "aliases": 1, "api_access": false});
    send(&s.w, &s.boss, "POST", "/plans", plan)
        .await
        .expect(201);

    // And off again, as before.
    s.w.sell_elsewhere(false);
    s.quote(&s.reseller, id, s.choice(s.small, 1))
        .await
        .expect(200);
}

/// Without this a reseller with money in its wallet could never be closed.
#[tokio::test]
#[ignore = "needs services"]
async fn what_is_left_in_a_wallet_can_be_paid_back() {
    let mut s = Shop::new().await;
    s.w.sell_elsewhere(true);
    let path = format!("/wallets/{}/adjustments", s.t.master);
    let entry = |direction: &str, amount: i64| json!({"kind": "correction", "direction": direction, "amount_minor": amount, "reference": "Paid back"});
    let left = balance(&s.w, s.t.master).await;
    for (direction, amount) in [("debit", left + 1), ("credit", 1)] {
        send(&s.w, &s.boss, "POST", &path, entry(direction, amount))
            .await
            .expect_error(409, "BILLING_ELSEWHERE");
    }
    // The same request once more, because its answer was lost, is not a second one.
    let key = Uuid::now_v7().to_string();
    for _ in 0..2 {
        let reply = send_with(&s.w, &s.boss, "POST", &path, entry("debit", left), &key).await;
        assert!(reply.status.is_success(), "{}", reply.body);
    }
    assert_eq!(balance(&s.w, s.t.master).await, 0);
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_worker_renews_warns_and_blocks_nobody() {
    let s = Shop::new().await;
    let id = s.subscribed().await;
    let (customer, ..) = s.direct().await;
    s.w.deliver().await;
    let money = balance(&s.w, s.t.reseller).await;
    period(&s.w, id, 60, -30).await;
    s.w.sql("UPDATE billing.subscriptions SET next_run_at = now(), failures = 9, notices = ARRAY['last_day:2020-01-01']")
        .await;
    // Somebody was about to be told of something that is no longer so.
    sqlx::query(
        "INSERT INTO billing.summary_entries
             (id, reseller_id, kind, subscription_id, customer_name, notice, created_at)
         VALUES (gen_random_uuid(), $1, 'last_day', $2, 'C', '{}', now() - interval '1 day')",
    )
    .bind(s.t.reseller)
    .bind(id)
    .execute(&s.w.root)
    .await
    .unwrap();
    let worker = s.w.billing_worker().sold_elsewhere();
    assert!(!worker.renew_once().await.unwrap());
    while worker.summary_once().await.unwrap() {}
    let waiting = "SELECT count(*) FROM billing.summary_entries";
    assert_eq!(number(&s.w, waiting).await, 0);
    assert_eq!(status(&s.w, id).await, "active");
    assert_eq!(balance(&s.w, s.t.reseller).await, money);
    // Otherwise there is an alarm about it for ever.
    let failing = "SELECT count(*) FROM billing.subscriptions WHERE failures > 0";
    assert_eq!(number(&s.w, failing).await, 0);
    assert!(s.w.deliver().await.is_empty(), "somebody was told");
    let blocked = "SELECT count(*) FROM customer.customers WHERE billing_blocked_at IS NOT NULL";
    assert_eq!(number(&s.w, blocked).await, 0);
    // It still works, without an end.
    let limits = limits(&s.w, s.t.customer).await;
    assert_eq!(limits.0, "paid");
    // What goes on: books, invoices, and orders that nobody paid.
    assert!(worker.compare_books().await.unwrap());
    worker.invoice_once().await.unwrap();
    worker.forget_once().await.unwrap();
    assert_ne!(customer, s.t.customer);

    // The other worker would have done something, so this test can fail.
    assert!(s.w.billing_worker().renew_once().await.unwrap());
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_order_from_before_is_completed_when_its_money_arrives() {
    let mut s = Shop::new().await;
    let (customer, _, token) = s.direct().await;
    let mut choice = s.choice(s.small, 0);
    choice["customer"] = json!(customer);
    let order = s.order(&token, choice).await.expect(201);
    let (id, request) = (
        id_of(&order),
        order.data()["payment"]["id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap(),
    );
    s.w.work_on_payments().await;
    s.w.sell_elsewhere(true);
    let payment = s.w.razorpay.pay(request);
    notify(&s.w, &s.w.razorpay.link_paid(request, &payment)).await;
    s.w.work_on_payments().await;
    assert_eq!(status(&s.w, id).await, "active");
    assert_eq!(limits(&s.w, customer).await.0, "paid");
}

#[tokio::test]
#[ignore = "needs services"]
async fn only_who_buys_from_the_platform_sees_where_to_buy() {
    let mut s = Shop::new().await;
    let (_, _, direct) = s.direct().await;
    let below = s.w.sign_in(&s.t.customer_admin).await;
    let me = async |w: &World, token: &str| {
        let reply = w.get("/api/v1/me").token(token).send().await.expect(200);
        (
            reply.data()["billing_elsewhere"].clone(),
            reply.data()["selling_portal_url"].clone(),
        )
    };
    assert_eq!(me(&s.w, &direct).await, (json!(false), Value::Null));
    s.w.sell_elsewhere(true);
    for token in [&direct, &s.boss, &s.master] {
        assert_eq!(me(&s.w, token).await, (json!(true), json!(SHOP)));
    }
    assert_eq!(me(&s.w, &below).await, (json!(true), Value::Null));
    assert_eq!(me(&s.w, &s.reseller).await, (json!(true), Value::Null));
}

// Numbers of the other portal ---------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn the_same_number_makes_one_customer_however_often_it_is_asked_for() {
    let (w, key) = elsewhere().await;
    for path in ["/customers", "/resellers"] {
        let body = |name: &str| {
            let mut body = json!({"name": name, "external_id": "K-4711/a"});
            if path == "/resellers" {
                body["kind"] = json!("reseller");
            }
            body
        };
        let replies = futures_join((0..8).map(|n| {
            let (w, key, body) = (&w, &key, body(&format!("N{n}")));
            async move { send(w, key, "POST", path, body).await }
        }))
        .await;
        let made: Vec<&Reply> = replies.iter().filter(|r| r.status == 201).collect();
        assert_eq!(made.len(), 1, "{path}");
        let id = made[0].data()["id"].clone();
        assert_eq!(made[0].data()["external_id"], "K-4711/a");
        for reply in replies.iter().filter(|r| r.status != 201) {
            assert_eq!((reply.status.as_u16(), reply.code()), (409, "CONFLICT"));
            assert_eq!(reply.body["error"]["fields"]["external_id"], id, "{path}");
        }
        let found = send(
            &w,
            &key,
            "GET",
            &format!("{path}?external_id=K-4711%2Fa"),
            Value::Null,
        )
        .await;
        let found = found.expect(200);
        let found = found.data().as_array().unwrap();
        assert_eq!((found.len(), &found[0]["id"]), (1, &id));
        let none = send(
            &w,
            &key,
            "GET",
            &format!("{path}?external_id=K-4711"),
            Value::Null,
        )
        .await;
        assert!(none.expect(200).data().as_array().unwrap().is_empty());
        for wrong in ["", "a b", "\u{e4}", &"x".repeat(101)] {
            let mut body = body("N");
            body["external_id"] = json!(wrong);
            let reply = send(&w, &key, "POST", path, body).await;
            let reply = reply.expect_error(422, "VALIDATION_FAILED");
            assert!(
                reply.body["error"]["fields"]["external_id"].is_string(),
                "{wrong}"
            );
        }
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_number_can_be_given_changed_and_taken_away_later() {
    let (w, key) = elsewhere().await;
    let t = w.tree().await;
    let (one, other) = (t.customer, w.customer(None).await);
    for (path, one, other) in [
        ("customers", one, other),
        ("resellers", t.reseller, t.sibling),
    ] {
        let change = async |id: Uuid, number: Value| {
            send(
                &w,
                &key,
                "PATCH",
                &format!("/{path}/{id}"),
                json!({"external_id": number}),
            )
            .await
        };
        assert_eq!(
            change(one, json!("A")).await.expect(200).data()["external_id"],
            "A"
        );
        assert_eq!(
            change(one, json!("A")).await.expect(200).data()["external_id"],
            "A"
        );
        let taken = change(other, json!("A"))
            .await
            .expect_error(409, "CONFLICT");
        assert_eq!(taken.body["error"]["fields"]["external_id"], json!(one));
        // Without the field it stays.
        let reply = send(
            &w,
            &key,
            "PATCH",
            &format!("/{path}/{one}"),
            json!({"name": "New"}),
        )
        .await;
        assert_eq!(reply.expect(200).data()["external_id"], "A");
        assert_eq!(
            change(one, Value::Null).await.expect(200).data()["external_id"],
            Value::Null
        );
        change(other, json!("A")).await.expect(200);
    }
    // The audit log is read by others as well.
    let shown = "SELECT count(*) FROM audit.audit_logs WHERE detail::text LIKE '%\"A\"%'";
    assert_eq!(number(&w, shown).await, 0);
    let told =
        "SELECT count(*) FROM audit.audit_logs WHERE detail->>'external_id_changed' = 'true'";
    assert_eq!(number(&w, told).await, 6);
}

#[tokio::test]
#[ignore = "needs services"]
async fn nobody_below_the_platform_learns_of_a_number() {
    let w = World::new().await;
    let t = w.tree().await;
    w.sql(
        "UPDATE customer.customers SET external_id = id::text;
           UPDATE reseller.resellers SET external_id = id::text",
    )
    .await;
    let (master, reseller) = (
        w.sign_in(&t.master_admin).await,
        w.sign_in(&t.reseller_admin).await,
    );
    for (token, path) in [
        (&master, "/customers".to_owned()),
        (&master, "/resellers".to_owned()),
        (&reseller, format!("/customers/{}", t.customer)),
        (&master, format!("/resellers/{}", t.reseller)),
    ] {
        let reply = send(&w, token, "GET", &path, Value::Null).await.expect(200);
        let all = reply
            .data()
            .as_array()
            .cloned()
            .unwrap_or_else(|| vec![reply.data().clone()]);
        assert!(!all.is_empty());
        for one in all {
            assert_eq!(one["external_id"], Value::Null, "{path}");
        }
    }
    // Neither which exist, by asking for them.
    for (token, method, path, body) in [
        (
            &reseller,
            "GET",
            format!("/customers?external_id={}", t.customer),
            Value::Null,
        ),
        (
            &master,
            "GET",
            format!("/resellers?external_id={}", t.reseller),
            Value::Null,
        ),
        (
            &reseller,
            "POST",
            "/customers".to_owned(),
            json!({"name": "N", "external_id": t.customer}),
        ),
        (
            &master,
            "POST",
            "/resellers".to_owned(),
            json!({"name": "N", "kind": "reseller", "external_id": t.customer}),
        ),
        (
            &reseller,
            "PATCH",
            format!("/customers/{}", t.customer),
            json!({"external_id": null}),
        ),
        (
            &master,
            "PATCH",
            format!("/resellers/{}", t.reseller),
            json!({"external_id": "x"}),
        ),
    ] {
        send(&w, token, method, &path, body)
            .await
            .expect_error(403, "FORBIDDEN");
    }
}

// The first administrator -------------------------------------------------

/// The link in the only invitation that was sent.
async fn invited(w: &World) -> String {
    let mail = w.deliver().await;
    let texts: Vec<_> = mail.iter().map(|one| &one.text).collect();
    assert_eq!(mail.len(), 1, "{texts:?}");
    assert!(texts[0].contains("/accept-invitation#token="), "{texts:?}");
    link_token(&mail[0], "accept-invitation")
}

fn accept(link: &str) -> Value {
    json!({"token": link, "password": PASSWORD})
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_program_invites_the_first_administrator_and_no_other() {
    let (w, key) = elsewhere().await;
    let customer = w.customer(None).await;
    let path = format!("/customers/{customer}/first-administrator");
    let invite = async |email: &str| send(&w, &key, "POST", &path, json!({"email": email})).await;
    let first = invite("Anna@Shop.example").await.expect(201);
    assert_eq!(first.data()["email"], "anna@shop.example");
    assert_eq!(first.data()["display_name"], "anna");
    assert_eq!(first.data()["role"], "CUSTOMER_ADMIN");
    assert_eq!(first.data()["status"], "invited");
    let old = invited(&w).await;
    assert!(!first.body.to_string().contains(&old));

    // The answer got lost, or the link.
    let again = invite("anna@shop.example").await.expect(200);
    assert_eq!(id_of(&again), id_of(&first));
    let new = invited(&w).await;
    let enter = async |link: &str| {
        w.post("/api/v1/auth/invitation/accept", accept(link))
            .send()
            .await
    };
    assert!(enter(&old).await.status.is_client_error());

    // It was the wrong person.
    let other = invite("bea@shop.example").await.expect(201);
    assert_ne!(id_of(&other), id_of(&first));
    assert!(enter(&new).await.status.is_client_error());
    let users = "SELECT count(*) FROM identity.users WHERE customer_id = $1";
    assert_eq!(w.count(users, customer).await, 1);

    let last = invited(&w).await;
    let reply = enter(&last).await;
    assert!(reply.status.is_success(), "{}", reply.body);
    for email in ["bea@shop.example", "eve@shop.example"] {
        invite(email).await.expect_error(409, "CONFLICT");
    }
    // Blocked by somebody: a program does not go around that.
    w.sql("UPDATE identity.users SET status = 'blocked' WHERE customer_id IS NOT NULL")
        .await;
    invite("eve@shop.example")
        .await
        .expect_error(409, "CONFLICT");
    assert_eq!(w.count(users, customer).await, 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn two_first_administrators_at_once_become_one() {
    let (w, key) = elsewhere().await;
    let customer = w.customer(None).await;
    let path = format!("/customers/{customer}/first-administrator");
    let replies = futures_join((0..6).map(|n| {
        let (w, key, path) = (&w, &key, &path);
        let body = json!({"email": format!("p{}@shop.example", n % 2)});
        async move { send(w, key, "POST", path, body).await }
    }))
    .await;
    assert!(replies.iter().all(|r| r.status.is_success()));
    let users = "SELECT count(*) FROM identity.users WHERE customer_id = $1";
    assert_eq!(w.count(users, customer).await, 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn masters_and_resellers_get_their_own_role_and_closed_ones_nobody() {
    let (w, key) = elsewhere().await;
    let master = w.reseller(None).await;
    w.sql_with(format!(
        "UPDATE reseller.resellers SET kind = 'master' WHERE id = '{master}'"
    ))
    .await;
    let reseller = w.reseller(Some(master)).await;
    for (id, role) in [(master, "MASTER_RESELLER"), (reseller, "RESELLER_ADMIN")] {
        let body = json!({"email": format!("a{id}@shop.example"), "display_name": "Anna"});
        let reply = send(
            &w,
            &key,
            "POST",
            &format!("/resellers/{id}/first-administrator"),
            body,
        )
        .await;
        let reply = reply.expect(201);
        assert_eq!(
            (&reply.data()["role"], &reply.data()["display_name"]),
            (&json!(role), &json!("Anna"))
        );
    }
    let closed = w.customer(None).await;
    w.sql_with(format!(
        "UPDATE customer.customers SET status = 'closed' WHERE id = '{closed}'"
    ))
    .await;
    let path = format!("/customers/{closed}/first-administrator");
    send(&w, &key, "POST", &path, json!({"email": "a@shop.example"}))
        .await
        .expect_error(409, "CONFLICT");
    // An address that somebody has already.
    let open = w.customer(None).await;
    let path = format!("/customers/{open}/first-administrator");
    let taken = json!({"email": format!("a{master}@shop.example")});
    send(&w, &key, "POST", &path, taken)
        .await
        .expect_error(409, "CONFLICT");
    let wrong = send(&w, &key, "POST", &path, json!({"email": "nobody"})).await;
    wrong.expect_error(422, "VALIDATION_FAILED");
}

/// A stolen session must not make itself an administrator somewhere.
#[tokio::test]
#[ignore = "needs services"]
async fn a_person_who_invites_the_first_administrator_confirms_it() {
    let w = World::new().await;
    let boss: User = w.user(Home::Platform, "SUPER_ADMIN").await;
    let token = w.sign_in(&boss).await;
    w.set_confirmed(&token, "now() - interval '1 hour'").await;
    let path = format!("/customers/{}/first-administrator", w.customer(None).await);
    let body = json!({"email": "a@shop.example"});
    w.deliver().await;
    let reply = send(&w, &token, "POST", &path, body.clone()).await;
    reply.expect_error(403, "CONFIRMATION_NEEDED");
    assert!(w.deliver().await.is_empty());
    w.set_confirmed(&token, "now()").await;
    send(&w, &token, "POST", &path, body).await.expect(201);
}

// Keys --------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn a_key_that_gives_plans_needs_the_addresses_of_its_servers() {
    let w = World::new().await;
    let boss = w.user(Home::Platform, "SUPER_ADMIN").await;
    let token = w.sign_in(&boss).await;
    w.sql("DELETE FROM identity.mfa_settings").await;
    let (token, secret) = w.enable_mfa(&token).await;
    let until = (time::OffsetDateTime::now_utc() + time::Duration::days(30))
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    let create = async |networks: Value, permissions: Value| {
        // One code for many keys.
        w.sql("UPDATE identity.mfa_settings SET last_used_step = 0")
            .await;
        let body = json!({"name": "Shop", "code": code(&secret, 0), "permissions": permissions, "expires_at": until,
                          "password": PASSWORD, "networks": networks});
        send(&w, &token, "POST", "/api-keys", body).await
    };
    for wrong in [
        json!([]),
        json!(["0.0.0.0/0"]),
        json!(["192.0.2.0/23"]),
        json!(["192.0.2.1", "2001:db8::/48"]),
    ] {
        let reply = create(wrong, json!(["plans:assign"]))
            .await
            .expect_error(422, "VALIDATION_FAILED");
        assert!(reply.body["error"]["fields"]["networks"].is_string());
    }
    create(
        json!(["192.0.2.0/24", "2001:db8::/64"]),
        json!(["plans:assign"]),
    )
    .await
    .expect(201);
    create(json!([]), json!(["customers:read"]))
        .await
        .expect(201);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_key_closes_only_if_another_portal_sells() {
    let mut w = World::new().await;
    let key = key_with(&w, KEY).await;
    let (customer, reseller) = (w.customer(None).await, w.reseller(None).await);
    let paths = [
        format!("/customers/{customer}/close"),
        format!("/resellers/{reseller}/close"),
    ];
    for path in &paths {
        let reply = send(&w, &key, "POST", path, Value::Null)
            .await
            .expect_error(403, "FORBIDDEN");
        assert!(
            reply.body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("API key")
        );
    }
    w.sell_elsewhere(true);
    for path in &paths {
        let reply = send(&w, &key, "POST", path, Value::Null).await.expect(200);
        assert_eq!(reply.data()["status"], "closed");
    }
}

// Plans -------------------------------------------------------------------

const GIB: i64 = 1024 * 1024 * 1024;

async fn give(w: &World, key: &str, customer: Uuid, body: Value) -> Reply {
    send(w, key, "PUT", &format!("/customers/{customer}/plan"), body).await
}

/// Mailboxes of 1 GB each in a domain of the customer.
async fn fill(w: &World, customer: Uuid, mailboxes: i32) -> Uuid {
    let node = w.check_node().await;
    let domain = active_domain(w, customer, node).await;
    sqlx::query(
        "INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes)
         SELECT gen_random_uuid(), $1, $2, 'm' || n, 1073741824 FROM generate_series(1, $3) n",
    )
    .bind(customer)
    .bind(domain)
    .bind(mailboxes)
    .execute(&w.root)
    .await
    .unwrap();
    domain
}

async fn state(w: &World, customer: Uuid) -> String {
    limits(w, customer).await.0
}

/// Actions about plans and payment in the audit log of the customer.
async fn told(w: &World, customer: Uuid) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT action FROM audit.audit_logs WHERE resource_id = $1
             AND (action LIKE '%.plan_%' OR action LIKE '%.billing_%') ORDER BY id",
    )
    .bind(customer)
    .fetch_all(&w.root)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_program_gives_changes_and_ends_a_plan() {
    let (w, key) = elsewhere().await;
    let t = w.tree().await;
    let (customer, small, big) = (t.customer, plan(&w).await, plan(&w).await);
    w.sql("UPDATE customer.customers SET billing_exempt = false")
        .await;
    fill(&w, customer, 2).await;
    let path = format!("/customers/{customer}/plan");
    send(&w, &key, "GET", &path, Value::Null)
        .await
        .expect_error(404, "NOT_FOUND");

    let body = json!({"plan": small, "extra_mailboxes": 2, "storage_bytes": 10 * GIB});
    let first = give(&w, &key, customer, body.clone()).await.expect(200);
    let data = first.data();
    assert_eq!(
        data["plan"],
        json!({"id": small, "name": small.to_string()})
    );
    assert_eq!(
        (&data["mailboxes"], &data["storage_bytes"]),
        (&json!(7), &json!(10 * GIB))
    );
    assert_eq!(
        (&data["from"], &data["reseller"], &data["blocked"]),
        (&json!("platform"), &Value::Null, &json!(false))
    );
    assert_eq!(
        data["use"],
        json!({"mailboxes": 2, "storage_bytes": 2 * GIB, "domains": 1})
    );
    assert_eq!(
        limits(&w, customer).await,
        ("paid".to_owned(), 7, 10 * GIB, false)
    );
    // The answer got lost.
    let again = give(&w, &key, customer, body).await.expect(200);
    assert_eq!(again.data(), data);
    assert_eq!(told(&w, customer).await, ["customer.plan_given"]);

    // Smaller and without a limit of the company, at once.
    let changed = give(&w, &key, customer, json!({"plan": big}))
        .await
        .expect(200);
    assert_eq!(
        (
            &changed.data()["mailboxes"],
            &changed.data()["storage_bytes"]
        ),
        (&json!(5), &Value::Null)
    );
    assert_eq!(changed.data()["since"], data["since"]);

    // Everybody above and the customer itself see it.
    let master = w.sign_in(&t.master_admin).await;
    let read = send(&w, &master, "GET", &path, Value::Null)
        .await
        .expect(200);
    assert_eq!(read.data()["mailboxes"], 5);
    let listed = send(
        &w,
        &master,
        "GET",
        &format!("/customers/{customer}"),
        Value::Null,
    )
    .await
    .expect(200);
    assert_eq!(
        (
            &listed.data()["plan_name"],
            &listed.data()["subscription_state"]
        ),
        (&json!(big.to_string()), &json!("active"))
    );
    let own = w.sign_in(&t.customer_admin).await;
    let summary = send(&w, &own, "GET", "/summary", Value::Null)
        .await
        .expect(200);
    assert_eq!(
        summary.data()["plan"],
        json!({"plan_name": big.to_string(), "from": "platform", "blocked": false})
    );
    assert_eq!(summary.data()["subscription"], Value::Null);
    assert_eq!(summary.data()["usage"]["mailboxes_included"], 5);
    assert_eq!(
        summary.data()["usage"]["storage_included_bytes"],
        Value::Null
    );
    let summary = send(&w, &master, "GET", "/summary", Value::Null)
        .await
        .expect(200);
    assert_eq!(summary.data()["subscriptions"]["active"], 1);

    for _ in 0..2 {
        send(&w, &key, "DELETE", &path, Value::Null)
            .await
            .expect(204);
    }
    assert_eq!(state(&w, customer).await, "unpaid");
    send(&w, &key, "GET", &path, Value::Null)
        .await
        .expect_error(404, "NOT_FOUND");
    assert_eq!(
        w.count(
            "SELECT count(*) FROM mail.mailboxes WHERE customer_id = $1 AND status <> 'deleted'",
            customer
        )
        .await,
        2
    );
    // And back again, which also frees it.
    give(&w, &key, customer, json!({"plan": small}))
        .await
        .expect(200);
    assert_eq!(state(&w, customer).await, "paid");
    assert_eq!(
        told(&w, customer).await,
        [
            "customer.plan_given",
            "customer.plan_changed",
            "customer.plan_ended",
            "customer.plan_given"
        ]
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_plan_that_is_too_small_says_of_what_and_changes_nothing() {
    let (w, key) = elsewhere().await;
    let customer = w.customer(None).await;
    let plan = plan(&w).await;
    fill(&w, customer, 6).await;
    let wanted = |extra: i64, gib: i64| json!({"plan": plan, "extra_mailboxes": extra, "storage_bytes": gib * GIB});
    let reply = give(&w, &key, customer, wanted(0, 5))
        .await
        .expect_error(409, "DOES_NOT_FIT");
    let fields = reply.body["error"]["fields"].as_object().unwrap();
    assert_eq!(fields.keys().collect::<Vec<_>>(), ["mailboxes", "storage"]);
    assert!(
        fields["mailboxes"].as_str().unwrap().contains('6'),
        "{}",
        reply.body
    );
    give(&w, &key, customer, wanted(1, 6)).await.expect(200);
    give(&w, &key, customer, wanted(0, 6))
        .await
        .expect_error(409, "DOES_NOT_FIT");
    assert_eq!(
        limits(&w, customer).await,
        ("paid".to_owned(), 6, 6 * GIB, false)
    );
    assert_eq!(told(&w, customer).await, ["customer.plan_given"]);

    for (body, field) in [
        (json!({"plan": Uuid::now_v7()}), "plan"),
        (wanted(-1, 6), "extra_mailboxes"),
        (wanted(10_001, 6), "extra_mailboxes"),
        (wanted(1, -1), "storage_bytes"),
    ] {
        let reply = give(&w, &key, customer, body)
            .await
            .expect_error(422, "VALIDATION_FAILED");
        assert!(
            reply.body["error"]["fields"][field].is_string(),
            "{}",
            reply.body
        );
    }
    // A retired plan stays with whoever has it.
    w.sql("UPDATE billing.plans SET status = 'retired'").await;
    give(&w, &key, customer, wanted(2, 6)).await.expect(200);
    let other = w.customer(None).await;
    give(&w, &key, other, wanted(0, 6))
        .await
        .expect_error(409, "CONFLICT");
}

#[tokio::test]
#[ignore = "needs services"]
async fn not_paid_and_paid_again() {
    let (w, _) = elsewhere().await;
    // A key that can do nothing else gets its answers all the same.
    let key = key_with(&w, &["plans:assign"]).await;
    let customer = w.customer(None).await;
    w.sql("UPDATE customer.customers SET billing_exempt = false")
        .await;
    let plan = plan(&w).await;
    let path = format!("/customers/{customer}/billing-block");
    // Nothing that could be paid: free and with nothing would help nobody.
    send(&w, &key, "PUT", &path, Value::Null).await.expect(200);
    send(&w, &key, "DELETE", &path, Value::Null)
        .await
        .expect_error(409, "NO_PLAN");
    give(&w, &key, customer, json!({"plan": plan}))
        .await
        .expect(200);
    for _ in 0..2 {
        let reply = send(&w, &key, "PUT", &path, Value::Null).await.expect(200);
        assert!(reply.data()["billing_blocked_at"].is_string());
        assert_eq!(reply.data()["subscription_state"], "blocked");
    }
    // Another plan is no payment.
    let changed = give(
        &w,
        &key,
        customer,
        json!({"plan": plan, "extra_mailboxes": 1}),
    )
    .await
    .expect(200);
    assert_eq!(changed.data()["blocked"], true);
    assert_eq!(state(&w, customer).await, "unpaid");
    for _ in 0..2 {
        let reply = send(&w, &key, "DELETE", &path, Value::Null)
            .await
            .expect(200);
        assert_eq!(reply.data()["billing_blocked_at"], Value::Null);
    }
    assert_eq!(state(&w, customer).await, "paid");
    assert_eq!(
        told(&w, customer).await,
        [
            "customer.billing_blocked",
            "customer.plan_given",
            "customer.billing_blocked",
            "customer.plan_changed",
            "customer.billing_freed"
        ]
    );
}

/// Otherwise a reseller could free with a share whom the platform had blocked.
#[tokio::test]
#[ignore = "needs services"]
async fn a_share_never_ends_a_block_of_the_platform() {
    let (w, key) = elsewhere().await;
    let t = w.tree().await;
    let plan = plan(&w).await;
    w.sql_with(format!(
        "INSERT INTO billing.reseller_totals (reseller_id, plan_id, mailboxes, storage_bytes)
         VALUES ('{}', '{plan}', 50, 1099511627776)",
        t.reseller
    ))
    .await;
    let share = async |customer: Uuid| {
        let mut tx = w.auth.db().begin_system().await.unwrap();
        let locked = given::lock(tx.conn(), customer, &[]).await.unwrap();
        let wanted = Given {
            plan,
            mailboxes: 3,
            storage_bytes: Some(GIB),
            reseller: Some(t.reseller),
        };
        given::write(tx.conn(), &locked, &wanted, &By::itself())
            .await
            .unwrap();
        tx.commit().await.unwrap();
    };
    for had_plan in [false, true] {
        let customer = w.customer(Some(t.reseller)).await;
        let path = format!("/customers/{customer}");
        if had_plan {
            give(&w, &key, customer, json!({"plan": plan}))
                .await
                .expect(200);
        }
        send(
            &w,
            &key,
            "PUT",
            &format!("{path}/billing-block"),
            Value::Null,
        )
        .await
        .expect(200);
        if had_plan {
            send(&w, &key, "DELETE", &format!("{path}/plan"), Value::Null)
                .await
                .expect(204);
        }
        share(customer).await;
        assert_eq!(state(&w, customer).await, "unpaid", "{had_plan}");
        // Paid at the platform, and then nothing of it is left.
        send(
            &w,
            &key,
            "DELETE",
            &format!("{path}/billing-block"),
            Value::Null,
        )
        .await
        .expect(200);
        assert_eq!(state(&w, customer).await, "paid");
        let kept = "SELECT count(*) FROM customer.customers WHERE id = $1 AND billing_block_kept";
        assert_eq!(w.count(kept, customer).await, 0);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn paying_never_ends_what_abuse_began_and_closed_ones_get_nothing() {
    let (w, key) = elsewhere().await;
    let customer = w.customer(None).await;
    let plan = plan(&w).await;
    w.sql_with(format!(
        "UPDATE customer.customers SET status = 'suspended', suspension_reason = 'abuse',
             status_rank = 100, sending_blocked_at = now() WHERE id = '{customer}'"
    ))
    .await;
    give(&w, &key, customer, json!({"plan": plan}))
        .await
        .expect(200);
    let block = format!("/customers/{customer}/billing-block");
    send(&w, &key, "PUT", &block, Value::Null).await.expect(200);
    let freed = send(&w, &key, "DELETE", &block, Value::Null)
        .await
        .expect(200);
    assert_eq!(
        (&freed.data()["status"], &freed.data()["suspension_reason"]),
        (&json!("suspended"), &json!("abuse"))
    );
    assert_eq!(w.count("SELECT count(*) FROM customer.customers WHERE id = $1 AND sending_blocked_at IS NOT NULL", customer).await, 1);

    let close = format!("/customers/{customer}/close");
    send(&w, &key, "POST", &close, Value::Null)
        .await
        .expect(200);
    give(&w, &key, customer, json!({"plan": plan}))
        .await
        .expect_error(409, "CONFLICT");
    send(
        &w,
        &key,
        "GET",
        &format!("/customers/{customer}/plan"),
        Value::Null,
    )
    .await
    .expect_error(404, "NOT_FOUND");
    // Ending the suspension that way is for people, who do it here.
    let restore = format!("/customers/{customer}/restore");
    send(&w, &key, "POST", &restore, Value::Null)
        .await
        .expect_error(403, "FORBIDDEN");
    let boss = w.user(Home::Platform, "SUPER_ADMIN").await;
    let boss = w.sign_in(&boss).await;
    send(&w, &boss, "POST", &restore, Value::Null)
        .await
        .expect(200);
    assert_ne!(state(&w, customer).await, "paid");
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_total_of_a_reseller_is_blocked_and_its_customers_go_on() {
    let (w, key) = elsewhere().await;
    let t = w.tree().await;
    let plan = plan(&w).await;
    let path = format!("/resellers/{}/billing-block", t.reseller);
    for method in ["PUT", "DELETE"] {
        send(&w, &key, method, &path, Value::Null)
            .await
            .expect_error(409, "NO_PLAN");
    }
    w.sql_with(format!(
        "INSERT INTO billing.reseller_totals (reseller_id, plan_id, mailboxes, storage_bytes)
         VALUES ('{}', '{plan}', 50, 1)",
        t.reseller
    ))
    .await;
    give(&w, &key, t.customer, json!({"plan": plan}))
        .await
        .expect(200);
    for _ in 0..2 {
        let reply = send(&w, &key, "PUT", &path, Value::Null).await.expect(200);
        assert!(reply.data()["billing_blocked_at"].is_string());
    }
    assert_eq!(state(&w, t.customer).await, "paid");
    for _ in 0..2 {
        let reply = send(&w, &key, "DELETE", &path, Value::Null)
            .await
            .expect(200);
        assert_eq!(reply.data()["billing_blocked_at"], Value::Null);
    }
    assert_eq!(
        told(&w, t.reseller).await,
        ["reseller.billing_blocked", "reseller.billing_freed"]
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn off_nobody_gives_plans_and_those_given_still_hold() {
    let mut s = Shop::new().await;
    let key = key_with(&s.w, KEY).await;
    let customer = s.t.customer;
    s.w.sell_elsewhere(true);
    give(&s.w, &key, customer, json!({"plan": s.small}))
        .await
        .expect(200);
    s.w.sell_elsewhere(false);
    for (method, path, body) in [
        ("PUT", "plan", json!({"plan": s.big})),
        ("DELETE", "plan", Value::Null),
        ("PUT", "billing-block", Value::Null),
        ("DELETE", "billing-block", Value::Null),
    ] {
        let path = format!("/customers/{customer}/{path}");
        let reply = send(&s.w, &key, method, &path, body)
            .await
            .expect_error(409, "CONFLICT");
        assert!(
            reply.body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("BILLING_ELSEWHERE=on")
        );
    }
    for method in ["PUT", "DELETE"] {
        let path = format!("/resellers/{}/billing-block", s.t.reseller);
        send(&s.w, &key, method, &path, Value::Null)
            .await
            .expect_error(409, "CONFLICT");
    }
    assert_eq!(limits(&s.w, customer).await.1, 3);
    // It would pay for something that does not count.
    let order = send(
        &s.w,
        &s.reseller,
        "POST",
        "/subscriptions/preview",
        s.choice(s.big, 0),
    )
    .await;
    order.expect_error(409, "CONFLICT");
    assert_eq!(
        number(&s.w, "SELECT count(*) FROM billing.charges").await,
        0
    );
}

// What was sold here before -----------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn a_given_plan_takes_the_place_of_a_subscription_without_a_block() {
    let mut s = Shop::new().await;
    let id = s.subscribed().await;
    period(&s.w, id, 60, -30).await;
    let key = key_with(&s.w, KEY).await;
    s.w.sell_elsewhere(true);
    give(&s.w, &key, s.t.customer, json!({"plan": s.small}))
        .await
        .expect(200);
    assert_eq!(status(&s.w, id).await, "ended");
    assert_eq!(state(&s.w, s.t.customer).await, "paid");
    let owed = "SELECT count(*) FROM customer.customers WHERE billing_blocked_at IS NOT NULL";
    assert_eq!(number(&s.w, owed).await, 0);
}

/// Ordered here, then sold elsewhere, then paid here after all.
#[tokio::test]
#[ignore = "needs services"]
async fn a_late_payment_makes_no_subscription_beside_a_given_plan() {
    let mut s = Shop::new().await;
    let (customer, _, token) = s.direct().await;
    let key = key_with(&s.w, KEY).await;
    let mut choice = s.choice(s.small, 0);
    choice["customer"] = json!(customer);
    let order = s.order(&token, choice).await.expect(201);
    let (id, request) = (
        id_of(&order),
        order.data()["payment"]["id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap(),
    );
    s.w.work_on_payments().await;
    s.w.sell_elsewhere(true);
    let payment = s.w.razorpay.pay(request);
    give(&s.w, &key, customer, json!({"plan": s.big}))
        .await
        .expect(200);
    notify(&s.w, &s.w.razorpay.link_paid(request, &payment)).await;
    for _ in 0..3 {
        s.w.work_on_payments_later().await;
    }
    assert_eq!(status(&s.w, id).await, "ended");
    assert_eq!(limits(&s.w, customer).await.1, 6);
    let outcome: String = sqlx::query_scalar("SELECT outcome FROM billing.payments")
        .fetch_one(&s.w.root)
        .await
        .unwrap();
    assert_eq!(outcome, "unapplied");
    assert_eq!(
        number(
            &s.w,
            "SELECT count(*) FROM billing.refunds WHERE status = 'done'"
        )
        .await,
        1
    );
}

/// A plan that our own billing had blocked is not paid because somebody says so.
#[tokio::test]
#[ignore = "needs services"]
async fn a_subscription_that_was_blocked_needs_a_plan_and_an_old_one_can_be_ended() {
    let mut s = Shop::new().await;
    let id = s.subscribed().await;
    let key = key_with(&s.w, KEY).await;
    s.w.sell_elsewhere(true);
    let customer = s.t.customer;
    let block = format!("/customers/{customer}/billing-block");
    // One that is paid is blocked and freed like a given plan.
    send(&s.w, &key, "PUT", &block, Value::Null)
        .await
        .expect(200);
    assert_eq!(state(&s.w, customer).await, "unpaid");
    send(&s.w, &key, "DELETE", &block, Value::Null)
        .await
        .expect(200);
    assert_eq!(state(&s.w, customer).await, "paid");
    s.w.sql(
        "UPDATE billing.subscriptions SET status = 'blocked';
             UPDATE customer.customers SET billing_blocked_at = now()",
    )
    .await;
    send(&s.w, &key, "DELETE", &block, Value::Null)
        .await
        .expect_error(409, "NO_PLAN");
    let plan = format!("/customers/{customer}/plan");
    for _ in 0..2 {
        send(&s.w, &key, "DELETE", &plan, Value::Null)
            .await
            .expect(204);
    }
    assert_eq!(status(&s.w, id).await, "ended");
    assert_eq!(state(&s.w, customer).await, "unpaid");
    give(&s.w, &key, customer, json!({"plan": s.small}))
        .await
        .expect(200);
    assert_eq!(state(&s.w, customer).await, "paid");
}

// At the same moment ------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn a_plan_that_shrinks_while_mailboxes_are_made_always_fits() {
    let (w, key) = elsewhere().await;
    let t = w.tree().await;
    let plan = plan(&w).await;
    let node = w.check_node().await;
    let token = w.sign_in(&t.customer_admin).await;
    for round in 0..6 {
        w.sql("DELETE FROM mail.addresses; DELETE FROM mail.mailboxes")
            .await;
        let domain = active_domain(&w, t.customer, node).await;
        let name: String = sqlx::query_scalar("SELECT name FROM mail.domains WHERE id = $1")
            .bind(domain)
            .fetch_one(&w.root)
            .await
            .unwrap();
        give(
            &w,
            &key,
            t.customer,
            json!({"plan": plan, "extra_mailboxes": 5}),
        )
        .await
        .expect(200);
        w.reset_limits(t.customer_admin.id).await;
        let work = (0..9).map(|n| {
            let (w, key, token, name) = (&w, &key, &token, &name);
            async move {
                if n == round {
                    give(w, key, t.customer, json!({"plan": plan})).await.status.as_u16()
                } else {
                    let body = json!({"address": format!("p{n}@{name}"), "password": PASSWORD, "quota_bytes": 104_857_600});
                    send(w, token, "POST", "/mailboxes", body).await.status.as_u16()
                }
            }
        });
        let replies = futures_join(work).await;
        assert!(
            replies
                .iter()
                .all(|status| [200, 202, 409].contains(status)),
            "{replies:?}"
        );
        let most = limits(&w, t.customer).await.1;
        let made = w
            .count(
                "SELECT count(*) FROM mail.mailboxes WHERE customer_id = $1",
                t.customer,
            )
            .await;
        assert!(made <= most, "{made} mailboxes with a plan for {most}");
        assert!(made >= 5, "{made}");
        w.sql("DELETE FROM mail.addresses; DELETE FROM mail.mailboxes; UPDATE mail.domains SET status = 'deleted', deleted_at = now()").await;
    }
}

/// As above, but with the moment held open: a mailbox that is not committed yet counts.
#[tokio::test]
#[ignore = "needs services"]
async fn a_smaller_plan_waits_for_a_mailbox_that_is_being_made() {
    let (w, key) = elsewhere().await;
    let customer = w.customer(None).await;
    let plan = plan(&w).await;
    let domain = fill(&w, customer, 5).await;
    let more = json!({"plan": plan, "extra_mailboxes": 1});
    give(&w, &key, customer, more).await.expect(200);
    let mut making = w.root.begin().await.unwrap();
    sqlx::query("SELECT id FROM customer.customers WHERE id = $1 FOR NO KEY UPDATE")
        .bind(customer)
        .execute(&mut *making)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes)
         VALUES (gen_random_uuid(), $1, $2, 'late', 1)",
    )
    .bind(customer)
    .bind(domain)
    .execute(&mut *making)
    .await
    .unwrap();
    let (reply, ()) = tokio::join!(give(&w, &key, customer, json!({"plan": plan})), async {
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        making.commit().await.unwrap();
    });
    reply.expect_error(409, "DOES_NOT_FIT");
    assert_eq!(limits(&w, customer).await.1, 6);
}

#[tokio::test]
#[ignore = "needs services"]
async fn everything_about_one_customer_at_once_never_blocks_each_other() {
    let (w, key) = elsewhere().await;
    let t = w.tree().await;
    let plan = plan(&w).await;
    let before = deadlocks(&w).await;
    for _ in 0..3 {
        let (customer, other) = (w.customer(Some(t.reseller)).await, t.sibling);
        let calls = [
            (
                "PUT",
                format!("/customers/{customer}/plan"),
                json!({"plan": plan}),
            ),
            (
                "PUT",
                format!("/customers/{customer}/plan"),
                json!({"plan": plan, "extra_mailboxes": 3}),
            ),
            (
                "PUT",
                format!("/customers/{customer}/billing-block"),
                Value::Null,
            ),
            (
                "DELETE",
                format!("/customers/{customer}/billing-block"),
                Value::Null,
            ),
            ("DELETE", format!("/customers/{customer}/plan"), Value::Null),
            ("POST", format!("/customers/{customer}/close"), Value::Null),
            (
                "POST",
                format!("/customers/{customer}/restore"),
                Value::Null,
            ),
            (
                "PATCH",
                format!("/customers/{customer}"),
                json!({"external_id": customer}),
            ),
            (
                "POST",
                format!("/customers/{customer}/first-administrator"),
                json!({"email": format!("{customer}@shop.example")}),
            ),
            (
                "PUT",
                format!("/customers/{customer}/plan"),
                json!({"plan": plan, "storage_bytes": GIB}),
            ),
        ];
        let boss = w.user(Home::Platform, "SUPER_ADMIN").await;
        let boss = w.sign_in(&boss).await;
        let path = format!("/customers/{customer}/move");
        let moving = send(&w, &boss, "POST", &path, json!({"reseller": other}));
        let calls = futures_join(
            calls
                .iter()
                .map(|(method, path, body)| send(&w, &key, method, path, body.clone())),
        );
        let (replies, moved) = tokio::join!(calls, moving);
        for reply in replies.iter().chain([&moved]) {
            assert!(
                reply.status.is_success() || reply.status == 409,
                "{} {}",
                reply.status,
                reply.body
            );
        }
    }
    assert_eq!(deadlocks(&w).await, before);
}
