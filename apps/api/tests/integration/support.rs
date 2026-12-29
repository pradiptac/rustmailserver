//! Support staff: names only, and one customer after giving a reason.

use axum::{Router, routing::get};
use resellermail_api::{Caller, SignedIn};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    database::scoped,
    internet::ZONE,
    matrix::{active_domain, mail_in},
    world::{Home, PASSWORD, Reply, Tree, User, World},
};

const REASON: &str = "Mail from the shop does not arrive";
const ENDED: &str =
    "This support access has ended or does not exist. Open the customer again and give a reason.";

async fn agent(w: &World) -> (User, String) {
    let user = w.user(Home::Platform, "SUPPORT_AGENT").await;
    let token = w.sign_in(&user).await;
    (user, token)
}

async fn open(w: &World, token: &str, customer: Uuid, reason: &str) -> Reply {
    let body = json!({"customer_id": customer, "reason": reason});
    let call = w.post("/api/v1/support-grants", body);
    call.token(token).send().await
}

async fn read(w: &World, token: &str, path: &str) -> Reply {
    let path = format!("/api/v1/{path}");
    w.get(&path).token(token).send().await
}

async fn entries(w: &World, customer: Uuid) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT action, detail ->> 'reason' FROM audit.audit_logs
         WHERE customer_id = $1 AND action LIKE 'support.%' ORDER BY id",
    )
    .bind(customer)
    .fetch_all(&w.root)
    .await
    .unwrap()
}

/// Something of every kind in both trees.
async fn furnished(w: &World) -> (Tree, Tree) {
    let (a, b) = (w.tree().await, w.tree().await);
    let node = w.check_node().await;
    for customer in [a.customer, b.customer] {
        let domain = active_domain(w, customer, node).await;
        mail_in(w, customer, domain).await;
    }
    (a, b)
}

/// Somebody adds a route and thinks of everything but support.
#[tokio::test]
#[ignore = "needs services"]
async fn a_route_that_says_nothing_about_support_is_closed() {
    let mut w = World::new().await;
    let tree = w.tree().await;
    let router = Router::new()
        .route("/api/v1/new", get(async |Caller(_): Caller| "seen"))
        .route(
            "/api/v1/new/{id}",
            get(async |SignedIn(_): SignedIn| "seen"),
        )
        .with_state(w.state.clone());
    w.router = w.router.clone().merge(router);
    let admin = w.user(Home::Platform, "SUPER_ADMIN").await;
    let admin = w.sign_in(&admin).await;
    let customer = w.sign_in(&tree.customer_admin).await;
    let (_, token) = agent(&w).await;
    let opened = w.opened(&token, tree.customer).await;
    for path in ["new", "new/1"] {
        for token in [&admin, &customer] {
            assert_eq!(read(&w, token, path).await.expect(200).bytes, b"seen");
        }
        for token in [&token, &opened] {
            read(&w, token, path).await.expect_error(403, "FORBIDDEN");
        }
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn without_a_reason_there_are_only_names() {
    let w = World::new().await;
    let (a, _) = furnished(&w).await;
    for sql in [
        "UPDATE reseller.resellers SET contact_email = 'canary@example.com', contact_phone = '+915550001234'",
        "UPDATE customer.customers SET contact_email = 'canary@example.com', contact_phone = '+915550001234'",
    ] {
        w.sql(sql).await;
    }
    let (me, token) = agent(&w).await;
    let document = w.get("/api/v1/openapi.json").send().await.expect(200).body;
    let mut open = 0;
    for (path, operations) in document["paths"].as_object().unwrap() {
        if operations["get"]["security"].is_null() {
            continue;
        }
        for id in [a.customer, a.reseller] {
            let path = path.replace("{id}", &id.to_string());
            let reply = w.get(&path).token(&token).send().await;
            if !reply.status.is_success() {
                assert!([403, 404].contains(&reply.status.as_u16()), "{path}");
                continue;
            }
            open += 1;
            let text = reply.body.to_string().replace(&me.email, "");
            for secret in ["canary", "915550001234", ZONE, "@", "minor", "anna"] {
                assert!(!text.contains(secret), "{path} shows {secret}: {text}");
            }
        }
    }
    assert!(open >= 18, "{open}");

    for (path, count) in [("customers", 6), ("resellers", 6)] {
        let reply = read(&w, &token, &format!("support/{path}"))
            .await
            .expect(200);
        let items = reply.data().as_array().unwrap();
        assert_eq!(items.len(), count, "{path}");
        for item in items {
            let fields: Vec<&String> = item.as_object().unwrap().keys().collect();
            assert_eq!(
                fields,
                ["id", "name", "reseller", "reseller_name", "status"]
            );
        }
        let path = format!(
            "support/{path}?reseller={}&search=C&status=active",
            a.reseller
        );
        let found = read(&w, &token, &path).await.expect(200);
        let ids: Vec<&Value> = found
            .data()
            .as_array()
            .unwrap()
            .iter()
            .map(|i| &i["id"])
            .collect();
        let expected = if path.contains("customers") {
            vec![json!(a.customer)]
        } else {
            vec![]
        };
        assert_eq!(ids, expected.iter().collect::<Vec<_>>());
    }
    // Only the mail servers.
    let summary = read(&w, &token, "summary").await.expect(200);
    for block in [
        "resellers",
        "customers",
        "domains",
        "mailboxes",
        "subscriptions",
        "payments_this_month",
        "wallet",
    ] {
        assert_eq!(summary.data()[block], Value::Null, "{block}");
    }
    assert_eq!(summary.data()["mail_nodes"]["up"], 1);
    let me = read(&w, &token, "me").await.expect(200);
    assert_eq!(
        me.data()["permissions"],
        json!(["mail-nodes:read", "monitoring:read", "support:access"])
    );
}

/// The second line of defence, without the application's own filters.
#[tokio::test]
#[ignore = "needs services"]
async fn the_policies_show_support_staff_names_and_their_own_access() {
    let w = World::new().await;
    let (a, _) = furnished(&w).await;
    let (me, token) = agent(&w).await;
    let (_, other) = agent(&w).await;
    w.opened(&token, a.customer).await;
    w.opened(&other, a.customer).await;
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT format('%s.%s', n.nspname, c.relname)
         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE c.relrowsecurity AND n.nspname NOT IN ('pg_catalog', 'information_schema')",
    )
    .fetch_all(&w.root)
    .await
    .unwrap();
    assert!(tables.contains(&"tenant.usage_daily".to_owned()));
    for table in tables {
        let mut tx = scoped(&w, &format!("support:{}", me.id)).await;
        let sql = format!("SELECT count(*) FROM {table}");
        let rows: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        let expected = match table.as_str() {
            "reseller.resellers" | "customer.customers" => 6,
            "identity.support_grants" => 1,
            _ => 0,
        };
        assert_eq!(rows, expected, "{table}");
    }
    for sql in [
        "UPDATE reseller.resellers SET name = 'x'",
        "UPDATE customer.customers SET name = 'x'",
        "UPDATE identity.support_grants SET ended_at = NULL",
    ] {
        let mut tx = scoped(&w, &format!("support:{}", me.id)).await;
        match sqlx::query(sql).execute(&mut *tx).await {
            Ok(done) => assert_eq!(done.rows_affected(), 0, "{sql}"),
            Err(error) => assert!(error.to_string().contains("row-level security"), "{error}"),
        }
    }
    // Not even the platform itself lengthens one.
    for sql in [
        "UPDATE identity.support_grants SET expires_at = now()",
        "UPDATE identity.support_grants SET customer_id = customer_id",
        "DELETE FROM identity.support_grants",
    ] {
        let mut tx = scoped(&w, "system").await;
        let error = sqlx::query(sql).execute(&mut *tx).await.unwrap_err();
        assert!(
            error.to_string().contains("permission denied"),
            "{sql}: {error}"
        );
    }

    // A handler that forgets everything still cannot write.
    let grant = w.opened(&token, a.customer).await;
    let (token, grant) = grant.split_once('#').unwrap();
    let identity = w.auth.authenticate(token, None).await.unwrap().unwrap();
    let names = identity.scope();
    let inside = identity
        .opened(w.auth.db(), grant.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    for scope in [names, inside.scope()] {
        let mut tx = w.auth.db().begin(scope).await.unwrap();
        let error = sqlx::query("UPDATE mail.mailboxes SET display_name = 'x'")
            .execute(tx.conn())
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("read-only transaction"),
            "{error}"
        );
        let tx = w.auth.db().begin(scope).await.unwrap();
        let mut tx = tx.into_system().await.unwrap();
        let error = sqlx::query("UPDATE mail.mailboxes SET display_name = 'x'")
            .execute(tx.conn())
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("read-only transaction"),
            "{error}"
        );
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_reason_opens_one_customer_and_nothing_else() {
    let w = World::new().await;
    let (a, b) = furnished(&w).await;
    let (_, token) = agent(&w).await;
    // With and without the customer, in the same session.
    read(&w, &token, "domains")
        .await
        .expect_error(403, "FORBIDDEN");
    let reply = open(&w, &token, a.customer, &format!("  {REASON} "))
        .await
        .expect(201);
    let grant = reply.data();
    assert_eq!(grant["reason"], REASON);
    assert_eq!(grant["open"], true);
    let time = |field: &str| {
        let text = grant[field].as_str().unwrap();
        time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339).unwrap()
    };
    assert_eq!(
        time("expires_at") - time("created_at"),
        time::Duration::hours(1)
    );
    let opened = format!("{token}#{}", grant["id"].as_str().unwrap());

    let customer = w.sign_in(&a.customer_admin).await;
    // The same answers as for a person of the customer.
    for path in [
        "domains",
        "mailboxes",
        "forwarders",
        "users",
        "subscriptions",
        "summary",
    ] {
        let theirs = read(&w, &customer, path).await.expect(200);
        let ours = read(&w, &opened, path).await.expect(200);
        if path == "summary" {
            assert_eq!(ours.data()["usage"]["mailboxes"], 1);
            assert_eq!(ours.data()["mail_nodes"], Value::Null);
        }
        assert_eq!(ours.data(), theirs.data(), "{path}");
        read(&w, &token, path)
            .await
            .expect(if path == "summary" { 200 } else { 403 });
    }
    let path = format!("customers/{}", a.customer);
    assert_eq!(
        read(&w, &opened, &path).await.expect(200).data()["id"],
        json!(a.customer)
    );
    // How a team worked on single days is not even shown to the customer.
    let path = format!("customers/{}/usage", a.customer);
    for token in [&customer, &opened] {
        read(&w, token, &path).await.expect_error(403, "FORBIDDEN");
    }
    let path = format!("customers/{}", b.customer);
    read(&w, &opened, &path)
        .await
        .expect_error(404, "NOT_FOUND");
    read(&w, &opened, &format!("domains?customer={}", b.customer))
        .await
        .expect_error(404, "NOT_FOUND");

    // Nothing without the session that opened it, however well one knows the ID.
    let id = grant["id"].as_str().unwrap();
    let (_, other) = agent(&w).await;
    let admin = w.user(Home::Platform, "SUPER_ADMIN").await;
    let admin = w.sign_in(&admin).await;
    let reseller = w.sign_in(&a.reseller_admin).await;
    for token in [&other, &admin, &reseller, &customer] {
        let reply = read(&w, &format!("{token}#{id}"), "domains").await;
        let reply = reply.expect_error(403, "FORBIDDEN");
        assert_eq!(reply.body["error"]["message"], ENDED);
    }
    for id in [Uuid::now_v7().to_string(), "nonsense".into(), String::new()] {
        let reply = read(&w, &format!("{token}#{id}"), "domains").await;
        let reply = reply.expect_error(403, "FORBIDDEN");
        assert_eq!(reply.body["error"]["message"], ENDED);
    }
    // Nor from another session of the same person.
    sqlx::query(
        "UPDATE identity.support_grants SET session_id = (
             SELECT s.id FROM identity.user_sessions s
             JOIN identity.support_grants g ON s.user_id <> g.user_id
             WHERE s.revoked_at IS NULL LIMIT 1)",
    )
    .execute(&w.root)
    .await
    .unwrap();
    read(&w, &opened, "domains")
        .await
        .expect_error(403, "FORBIDDEN");
    // An API key has no session.
    let reseller = w.user(Home::Reseller(a.reseller), "RESELLER_ADMIN").await;
    let key = w.api_key(reseller.id, &["domains:read"]).await;
    read(&w, &key, "domains").await.expect(200);
    read(&w, &format!("{key}#{id}"), "domains")
        .await
        .expect_error(403, "FORBIDDEN");

    // An administrator needs none, and looks like support when using one.
    read(&w, &admin, "domains").await.expect(200);
    let opened = w.opened(&admin, b.customer).await;
    let reply = read(&w, &opened, "domains").await.expect(200);
    assert_eq!(reply.data().as_array().unwrap().len(), 1);
    let own = read(&w, &other, "support-grants").await.expect(200);
    assert_eq!(own.data(), &json!([]));
    let all = read(&w, &admin, "support-grants").await.expect(200);
    assert_eq!(all.data().as_array().unwrap().len(), 2);
    assert_eq!(all.data()[1]["user_name"], "Test User");
    let path = format!("support-grants?customer={}", a.customer);
    let one = read(&w, &admin, &path).await.expect(200);
    assert_eq!(one.data().as_array().unwrap().len(), 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn support_access_ends_with_everything_that_ends_a_session() {
    let w = World::new().await;
    let tree = w.tree().await;
    let admin = w.user(Home::Platform, "SUPER_ADMIN").await;
    let admin = w.sign_in(&admin).await;
    for case in [
        "ended",
        "by an administrator",
        "over",
        "signed out",
        "new password",
        "blocked",
        "all sessions",
        "customer closed",
        "reseller moved on",
    ] {
        let customer = w.customer(Some(tree.reseller)).await;
        let (user, token) = agent(&w).await;
        let opened = w.opened(&token, customer).await;
        let id = opened.split_once('#').unwrap().1;
        read(&w, &opened, "domains").await.expect(200);
        // What still works afterwards, and whether an end is written down.
        let mut session = Some(token.clone());
        let mut written = true;
        match case {
            "ended" | "by an administrator" => {
                let who = if case == "ended" { &token } else { &admin };
                let path = format!("/api/v1/support-grants/{id}");
                for _ in 0..2 {
                    w.call("DELETE", &path).token(who).send().await.expect(204);
                }
            }
            "over" => {
                sqlx::query(
                    "UPDATE identity.support_grants SET created_at = now() - interval '1 hour',
                         expires_at = now() WHERE id = $1::uuid",
                )
                .bind(id)
                .execute(&w.root)
                .await
                .unwrap();
                written = false;
            }
            "signed out" => {
                w.post("/api/v1/auth/logout", json!({}))
                    .token(&token)
                    .send()
                    .await
                    .expect(204);
                session = None;
            }
            "new password" => {
                let body = json!({"current_password": PASSWORD, "password": "another-Long-one-77"});
                let reply = w
                    .post("/api/v1/me/password", body)
                    .token(&token)
                    .send()
                    .await;
                session = Some(reply.expect(200).token());
            }
            "blocked" => {
                let path = format!("/api/v1/users/{}/block", user.id);
                w.post(&path, json!({}))
                    .token(&admin)
                    .send()
                    .await
                    .expect(200);
                session = None;
            }
            "all sessions" => {
                let path = format!("/api/v1/users/{}/sessions", user.id);
                w.call("DELETE", &path).token(&admin).send().await;
                session = None;
            }
            "customer closed" => {
                let path = format!("/api/v1/customers/{customer}/close");
                w.post(&path, json!({}))
                    .token(&admin)
                    .send()
                    .await
                    .expect(200);
            }
            // Something that ends nothing.
            _ => {
                let path = format!("/api/v1/customers/{customer}/suspend");
                let body = json!({"reason": "admin"});
                w.post(&path, body).token(&admin).send().await.expect(200);
                read(&w, &opened, "domains").await.expect(200);
                continue;
            }
        }
        if let Some(session) = session {
            let reply = read(&w, &format!("{session}#{id}"), "domains").await;
            let reply = reply.expect_error(403, "FORBIDDEN");
            assert_eq!(reply.body["error"]["message"], ENDED, "{case}");
            read(&w, &session, "me").await.expect(200);
        } else {
            read(&w, &opened, "domains")
                .await
                .expect_error(401, "UNAUTHENTICATED");
        }
        let mut expected = vec!["support.opened"];
        if written {
            expected.push("support.ended");
        }
        let found = entries(&w, customer).await;
        let actions: Vec<&str> = found.iter().map(|(action, _)| action.as_str()).collect();
        assert_eq!(actions, expected, "{case}");
        assert!(
            found
                .iter()
                .all(|(_, reason)| reason == "A question about mail")
        );
        let open: i64 = w
            .count(
                "SELECT count(*) FROM identity.support_grants
                 WHERE user_id = $1 AND ended_at IS NULL AND expires_at > now()",
                user.id,
            )
            .await;
        assert_eq!(open, 0, "{case}");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_reason_is_needed_and_the_number_a_day_is_limited() {
    let mut w = World::new().await;
    let tree = w.tree().await;
    let (user, token) = agent(&w).await;
    for (reason, valid) in [
        ("too short".to_owned(), false),
        (format!("  {}  ", "x".repeat(9)), false),
        ("ä".repeat(501), false),
        // The customer would see nothing.
        ("\u{200b}".repeat(12), false),
        (".".repeat(12), false),
        ("just right".to_owned(), true),
        ("ä".repeat(500), true),
    ] {
        let reply = open(&w, &token, tree.customer, &reason).await;
        if valid {
            reply.expect(201);
        } else {
            let reply = reply.expect_error(422, "VALIDATION_FAILED");
            assert!(reply.body["error"]["fields"]["reason"].is_string());
        }
    }
    for missing in [Uuid::now_v7(), tree.reseller] {
        open(&w, &token, missing, REASON)
            .await
            .expect_error(404, "NOT_FOUND");
    }
    let closed = w.customer(None).await;
    sqlx::query("UPDATE customer.customers SET status = 'closed' WHERE id = $1")
        .bind(closed)
        .execute(&w.root)
        .await
        .unwrap();
    open(&w, &token, closed, REASON)
        .await
        .expect_error(409, "CONFLICT");

    // Two are open. Yesterday's do not count.
    w.sql(
        "UPDATE identity.support_grants SET created_at = now() - interval '1 day',
             expires_at = now() - interval '23 hours'",
    )
    .await;
    for _ in 0..19 {
        open(&w, &token, tree.customer, REASON).await.expect(201);
    }
    // The last one is taken once, however many ask at the same time.
    let (one, two, three) = tokio::join!(
        open(&w, &token, tree.customer, REASON),
        open(&w, &token, tree.customer, REASON),
        open(&w, &token, tree.customer, REASON),
    );
    let mut taken = [
        one.status.as_u16(),
        two.status.as_u16(),
        three.status.as_u16(),
    ];
    taken.sort_unstable();
    assert_eq!(taken, [201, 409, 409]);
    let reply = open(&w, &token, tree.customer, REASON)
        .await
        .expect_error(409, "CONFLICT");
    assert!(
        reply.body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("today")
    );
    let today = "SELECT count(*) FROM identity.support_grants
                 WHERE user_id = $1 AND created_at > now() - interval '1 hour'";
    assert_eq!(w.count(today, user.id).await, 20);

    // The setting. Administrators are not limited.
    w.router = resellermail_api::router(
        w.state.clone().with_support_grants_per_day(1),
        std::sync::Arc::default(),
    );
    let (_, second) = agent(&w).await;
    open(&w, &second, tree.customer, REASON).await.expect(201);
    open(&w, &second, tree.customer, REASON)
        .await
        .expect_error(409, "CONFLICT");
    let admin = w.user(Home::Platform, "SUPER_ADMIN").await;
    let admin = w.sign_in(&admin).await;
    for _ in 0..3 {
        open(&w, &admin, tree.customer, REASON).await.expect(201);
    }
    // Nobody else opens anything.
    for user in [
        &tree.master_admin,
        &tree.reseller_admin,
        &tree.customer_admin,
    ] {
        let token = w.sign_in(user).await;
        open(&w, &token, tree.customer, REASON)
            .await
            .expect_error(403, "FORBIDDEN");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_customer_and_its_resellers_read_the_reason() {
    let w = World::new().await;
    let tree = w.tree().await;
    let (user, token) = agent(&w).await;
    let id = open(&w, &token, tree.customer, REASON)
        .await
        .expect(201)
        .data()["id"]
        .clone();
    let path = format!("/api/v1/support-grants/{}", id.as_str().unwrap());
    w.call("DELETE", &path)
        .token(&token)
        .send()
        .await
        .expect(204);
    for reader in [
        &tree.customer_admin,
        &tree.reseller_admin,
        &tree.master_admin,
    ] {
        let token = w.sign_in(reader).await;
        let reply = read(&w, &token, "audit-logs?category=security")
            .await
            .expect(200);
        let entries: Vec<&Value> = reply
            .data()
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["action"].as_str().unwrap().starts_with("support."))
            .collect();
        assert_eq!(entries.len(), 2, "{}", reader.role);
        for entry in entries {
            assert_eq!(entry["actor_name"], "Support");
            assert_eq!(entry["detail"], json!({"name": "C", "reason": REASON}));
            assert_eq!(entry["resource_id"], json!(tree.customer));
            for hidden in ["actor_email", "ip", "request_id"] {
                assert_eq!(entry[hidden], Value::Null, "{hidden}");
            }
        }
        assert!(!reply.body.to_string().contains(&user.email));
    }
    let sibling = w.sign_in(&tree.sibling_admin).await;
    let reply = read(&w, &sibling, "audit-logs").await.expect(200);
    assert!(!reply.body.to_string().contains("support."));
    let admin = w.user(Home::Platform, "SUPER_ADMIN").await;
    let admin = w.sign_in(&admin).await;
    let reply = read(&w, &admin, "audit-logs?action=support.opened")
        .await
        .expect(200);
    assert_eq!(reply.data()[0]["actor_email"], user.email.as_str());
    assert!(reply.data()[0]["ip"].is_string());
}
