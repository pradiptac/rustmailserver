//! The catalogue of the platform and the prices of sellers.

use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    charging::futures_join,
    subscriptions::{Shop, send, set_price},
};

async fn plan(s: &Shop, token: &str, id: Uuid) -> Value {
    let path = format!("/plans/{id}");
    let reply = send(&s.w, token, "GET", &path, Value::Null).await;
    reply.expect(200).data().clone()
}

#[tokio::test]
#[ignore = "needs services"]
async fn only_the_platform_makes_plans() {
    let s = Shop::new().await;
    let body = json!({"name": "New", "mailboxes": 1, "storage_bytes": 10_485_760, "domains": 1,
                      "forwarders": 0, "aliases": 0, "api_access": false});
    let path = format!("/plans/{}", s.small);
    let retire = json!({"status": "retired"});
    for token in [&s.master, &s.reseller] {
        send(&s.w, token, "POST", "/plans", body.clone())
            .await
            .expect_error(403, "FORBIDDEN");
        send(&s.w, token, "PATCH", &path, retire.clone())
            .await
            .expect_error(403, "FORBIDDEN");
    }
    for (field, value) in [
        ("name", json!(" ")),
        ("mailboxes", json!(0)),
        ("mailboxes", json!(10_001)),
        ("storage_bytes", json!(1)),
        ("domains", json!(0)),
        ("forwarders", json!(-1)),
        ("aliases", json!(101)),
    ] {
        let mut wrong = body.clone();
        wrong[field] = value;
        let reply = send(&s.w, &s.boss, "POST", "/plans", wrong).await;
        let reply = reply.expect_error(422, "VALIDATION_FAILED");
        assert!(reply.body["error"]["fields"][field].is_string(), "{field}");
    }
    let made = send(&s.w, &s.boss, "POST", "/plans", body.clone())
        .await
        .expect(201);
    let id: Uuid = made.data()["id"].as_str().unwrap().parse().unwrap();
    assert!(s.w.audited("plan.created", id).await);
    let mut same = body.clone();
    same["name"] = json!("NEW");
    send(&s.w, &s.boss, "POST", "/plans", same)
        .await
        .expect_error(409, "CONFLICT");

    // Contents are fixed; the rest can change.
    let path = format!("/plans/{id}");
    let change = json!({"name": "Newer", "description": "Text", "mailboxes": 99});
    let changed = send(&s.w, &s.boss, "PATCH", &path, change)
        .await
        .expect(200);
    assert_eq!(changed.data()["name"], "Newer");
    assert_eq!(changed.data()["mailboxes"], 1);
    let change = json!({"name": "core-s"});
    send(&s.w, &s.boss, "PATCH", &path, change)
        .await
        .expect_error(409, "CONFLICT");
    send(&s.w, &s.boss, "PATCH", &path, retire)
        .await
        .expect(200);
    send(&s.w, &s.boss, "POST", "/plans", body)
        .await
        .expect(201);
    assert_eq!(plan(&s, &s.boss, id).await["status"], "retired");
}

#[tokio::test]
#[ignore = "needs services"]
async fn everybody_sees_plans_as_their_seller_offers_them() {
    let s = Shop::new().await;
    let customer = s.w.sign_in(&s.t.customer_admin).await;
    let seen = plan(&s, &s.master, s.small).await;
    assert_eq!(
        (&seen["name"], &seen["description"]),
        (&json!("Core-S"), &json!("About Core-S"))
    );
    assert_eq!(
        seen["offers"][0],
        json!({"interval": "month", "base_minor": 70_001,
                                          "extra_mailbox_minor": 7_003})
    );
    let seen = plan(&s, &s.reseller, s.small).await;
    assert_eq!(
        (&seen["name"], &seen["description"]),
        (&json!("Gold-S"), &Value::Null)
    );
    assert_eq!(seen["offers"][0]["base_minor"], 100_100);
    let seen = plan(&s, &customer, s.small).await;
    assert_eq!(seen["name"], "Shop-S");
    assert_eq!(seen["offers"][0]["base_minor"], 140_300);

    // A price for one buyer goes before the one for all.
    let special = json!({"plan": s.small, "interval": "month", "customer": s.t.customer,
                         "plan_name": "Friend", "base_minor": 1});
    send(&s.w, &s.reseller, "POST", "/prices", special)
        .await
        .expect(201);
    let seen = plan(&s, &customer, s.small).await;
    assert_eq!(seen["name"], "Friend");
    assert_eq!(
        seen["offers"][0],
        json!({"interval": "month", "base_minor": 1,
                                          "extra_mailbox_minor": null})
    );
    // Its seller does not sell it, or the platform retired it: it is not there.
    let path = format!("/plans/{}", s.big);
    send(&s.w, &s.boss, "PATCH", &path, json!({"status": "retired"}))
        .await
        .expect(200);
    for token in [&s.master, &s.reseller, &customer] {
        send(&s.w, token, "GET", &path, Value::Null)
            .await
            .expect_error(404, "NOT_FOUND");
        let list = send(&s.w, token, "GET", "/plans", Value::Null)
            .await
            .expect(200);
        assert_eq!(list.data().as_array().unwrap().len(), 1);
        // Neither can it get a new price.
        let price = json!({"plan": s.big, "interval": "month", "base_minor": 5});
        let reply = send(&s.w, token, "POST", "/prices", price).await;
        assert!([403, 422].contains(&reply.status.as_u16()));
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn prices_are_for_direct_buyers_only() {
    let s = Shop::new().await;
    let master_customer: Uuid =
        sqlx::query_scalar("SELECT customer_id FROM identity.users WHERE id = $1")
            .bind(s.t.master_customer_admin.id)
            .fetch_one(&s.w.root)
            .await
            .unwrap();
    let set = async |token: &str, field: &str, buyer: Uuid| {
        let mut body = json!({"plan": s.small, "interval": "month", "base_minor": 9});
        body[field] = json!(buyer);
        send(&s.w, token, "POST", "/prices", body).await
    };
    set(&s.master, "reseller", s.t.sibling).await.expect(201);
    set(&s.master, "customer", master_customer)
        .await
        .expect(201);
    set(&s.boss, "reseller", s.t.master).await.expect(201);
    for (token, field, buyer) in [
        (&s.master, "customer", s.t.customer),
        (&s.master, "reseller", s.t.master),
        (&s.reseller, "customer", master_customer),
        (&s.reseller, "reseller", s.t.sibling),
        (&s.boss, "reseller", s.t.reseller),
        (&s.boss, "customer", s.t.customer),
        (&s.boss, "customer", Uuid::now_v7()),
    ] {
        set(token, field, buyer)
            .await
            .expect_error(404, "NOT_FOUND");
    }
    // The reseller has no price of its sibling, and does not see it.
    assert_eq!(
        plan(&s, &s.reseller, s.small).await["offers"][0]["base_minor"],
        100_100
    );
    for wrong in [
        json!({"base_minor": -1}),
        json!({"base_minor": 100_000_000_001_i64}),
        json!({"extra_mailbox_minor": -1}),
        json!({"plan_name": ""}),
    ] {
        let mut body = json!({"plan": s.small, "interval": "month", "base_minor": 9});
        body.as_object_mut()
            .unwrap()
            .extend(wrong.as_object().unwrap().clone());
        send(&s.w, &s.master, "POST", "/prices", body)
            .await
            .expect(422);
    }
    let customer = s.w.sign_in(&s.t.customer_admin).await;
    send(&s.w, &customer, "GET", "/prices", Value::Null)
        .await
        .expect_error(403, "FORBIDDEN");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_new_price_ends_the_old_one() {
    let s = Shop::new().await;
    let list = async || {
        let path = format!("/prices?plan={}", s.small);
        let reply = send(&s.w, &s.master, "GET", &path, Value::Null).await;
        reply.expect(200).data().as_array().unwrap().clone()
    };
    assert_eq!(list().await.len(), 2);
    set_price(&s.w, &s.master, s.small, "month", Some("A"), (5, 5)).await;
    let now = list().await;
    assert_eq!((now.len(), &now[0]["base_minor"]), (2, &json!(5)));
    // At the same time: one current price is left, whoever wins.
    let body = json!({"plan": s.small, "interval": "month", "base_minor": 6});
    let sets = (0..6).map(|_| send(&s.w, &s.master, "POST", "/prices", body.clone()));
    for reply in futures_join(sets).await {
        assert!(
            [201, 409].contains(&reply.status.as_u16()),
            "{}",
            reply.body
        );
    }
    let now = list().await;
    assert_eq!((now.len(), &now[0]["base_minor"]), (2, &json!(6)));

    let id: Uuid = now[0]["id"].as_str().unwrap().parse().unwrap();
    let path = format!("/prices/{id}");
    for token in [&s.reseller, &s.boss] {
        send(&s.w, token, "DELETE", &path, Value::Null)
            .await
            .expect_error(404, "NOT_FOUND");
    }
    send(&s.w, &s.master, "DELETE", &path, Value::Null)
        .await
        .expect(204);
    send(&s.w, &s.master, "DELETE", &path, Value::Null)
        .await
        .expect_error(404, "NOT_FOUND");
    assert_eq!(list().await.len(), 1);
    for action in ["price.set", "price.ended"] {
        assert!(s.w.audited(action, id).await, "{action}");
    }
    // The entries stay with the seller.
    let log = send(
        &s.w,
        &s.reseller,
        "GET",
        "/audit-logs?action=price.set",
        Value::Null,
    )
    .await;
    let log = log.expect(200);
    assert!(log.data().as_array().unwrap().iter().all(|e| {
        e["detail"]["plan_name"]
            .as_str()
            .is_some_and(|name| name.starts_with("Shop"))
    }));
}

#[tokio::test]
#[ignore = "needs services"]
async fn lists_and_searches_are_limited() {
    let s = Shop::new().await;
    let entries = format!("/wallets/{}/entries", s.t.master);
    for (path, limit) in [
        ("/plans", 300),
        ("/prices", 300),
        ("/subscriptions", 300),
        (&entries, 300),
        ("/plans?search=a", 60),
        ("/wallets?search=a", 60),
        ("/aliases?search=a", 60),
        ("/users?search=a", 60),
        ("/search?q=ab", 60),
        // The bell on every page asks for it.
        ("/summary", 120),
    ] {
        s.w.reset_limits(s.t.master_admin.id).await;
        for _ in 0..limit {
            send(&s.w, &s.master, "GET", path, Value::Null)
                .await
                .expect(200);
        }
        send(&s.w, &s.master, "GET", path, Value::Null)
            .await
            .expect_error(429, "RATE_LIMITED");
    }
}
