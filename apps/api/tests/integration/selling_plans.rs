//! Another portal sells and bills: what this platform then refuses, what it goes on with, and
//! what a program of that portal does with an API key.

use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    charging::{balance, futures_join},
    payments::notify,
    subscriptions::{Shop, period, send, send_with},
    world::{Home, PASSWORD, Reply, SHOP, User, World, link_token},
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
    let limits = crate::selling::limits(&s.w, s.t.customer).await;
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
    assert_eq!(crate::selling::limits(&s.w, customer).await.0, "paid");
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
    let mail = w.deliver().await;
    assert_eq!(mail.len(), 1);
    let old = link_token(&mail[0], "invitation");
    assert!(!first.body.to_string().contains(&old));

    // The answer got lost, or the link.
    let again = invite("anna@shop.example").await.expect(200);
    assert_eq!(id_of(&again), id_of(&first));
    let mail = w.deliver().await;
    let new = link_token(&mail[0], "invitation");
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

    let mail = w.deliver().await;
    assert!(
        enter(&link_token(&mail[0], "invitation"))
            .await
            .status
            .is_success()
    );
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
    let until = (time::OffsetDateTime::now_utc() + time::Duration::days(30))
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    let create = async |networks: Value, permissions: Value| {
        let body = json!({"name": "Shop", "permissions": permissions, "expires_at": until,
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
