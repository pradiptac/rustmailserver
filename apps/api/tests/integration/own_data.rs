//! What people change about themselves: name, sign-in address, and the contact
//! data of the tenant they administer.

use serde_json::{Value, json};
use uuid::Uuid;

use crate::world::{Home, PASSWORD, Reply, User, World, link_token};

async fn ask(w: &World, token: &str, email: &str, password: &str) -> Reply {
    w.post(
        "/api/v1/me/email",
        json!({"email": email, "current_password": password}),
    )
    .token(token)
    .send()
    .await
}

async fn confirm(w: &World, link: &str) -> Reply {
    w.post("/api/v1/auth/email/confirm", json!({"token": link}))
        .send()
        .await
}

async fn me(w: &World, token: &str) -> Reply {
    w.get("/api/v1/me").token(token).send().await
}

/// Asks for the change and returns the token of the link.
async fn link_for(w: &World, token: &str, email: &str) -> String {
    ask(w, token, email, PASSWORD).await.expect(202);
    let mails = w.deliver().await;
    let to_new = mails.iter().find(|mail| mail.to == email).unwrap();
    link_token(to_new, "confirm-email")
}

#[tokio::test]
#[ignore = "needs services"]
async fn people_change_their_own_name() {
    let w = World::new().await;
    let tree = w.tree().await;
    // Even someone who may do nothing else.
    let token = w.sign_in(&tree.customer_staff).await;
    let rename = async |name: &str| {
        w.call("PATCH", "/api/v1/me")
            .token(&token)
            .json(json!({"display_name": name}))
            .send()
            .await
    };
    let reply = rename("  Asha Rao ").await.expect(200);
    assert_eq!(reply.data()["display_name"], "Asha Rao");
    assert_eq!(
        me(&w, &token).await.expect(200).data()["display_name"],
        "Asha Rao"
    );
    let refused = rename(" ").await.expect_error(422, "VALIDATION_FAILED");
    assert!(refused.body["error"]["fields"]["display_name"].is_string());
    assert!(w.audited("user.renamed", tree.customer_staff.id).await);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_new_address_counts_after_its_owner_confirms_it() {
    let w = World::new().await;
    let tree = w.tree().await;
    let user = &tree.reseller_admin;
    let (token, other) = (w.sign_in(user).await, w.sign_in(user).await);

    ask(&w, &token, "new@example.com", "wrong-password-x")
        .await
        .expect_error(401, "INVALID_CREDENTIALS");
    let refused = ask(&w, &token, "nonsense", PASSWORD)
        .await
        .expect_error(422, "VALIDATION_FAILED");
    assert!(refused.body["error"]["fields"]["email"].is_string());
    ask(&w, &token, &user.email.to_uppercase(), PASSWORD)
        .await
        .expect_error(422, "VALIDATION_FAILED");
    assert!(w.deliver().await.is_empty());

    ask(&w, &token, " New@Example.com ", PASSWORD)
        .await
        .expect(202);
    let mails = w.deliver().await;
    assert_eq!(mails.len(), 2);
    let to_new = mails
        .iter()
        .find(|mail| mail.to == "new@example.com")
        .unwrap();
    let to_old = mails.iter().find(|mail| mail.to == user.email).unwrap();
    let link = link_token(to_new, "confirm-email");
    assert!(!to_old.text.contains(&link) && to_old.text.contains("new@example.com"));
    let stored = "SELECT count(*) FROM identity.user_tokens
         WHERE user_id = $1 AND purpose = 'email_change' AND token_hash <> $1::text::bytea
           AND expires_at BETWEEN now() + interval '23 hours' AND now() + interval '24 hours'";
    assert_eq!(w.count(stored, user.id).await, 1);

    // Nothing has changed so far.
    assert_eq!(me(&w, &token).await.data()["email"], user.email.as_str());
    confirm(&w, &link).await.expect(204);
    // The session that asked goes on; the others are over.
    assert_eq!(me(&w, &token).await.data()["email"], "new@example.com");
    me(&w, &other).await.expect(401);
    w.login(&user.email, PASSWORD)
        .await
        .expect_error(401, "INVALID_CREDENTIALS");
    w.login("new@example.com", PASSWORD).await.expect(200);
    let mails = w.deliver().await;
    let told: Vec<&str> = mails.iter().map(|mail| mail.to.as_str()).collect();
    assert!(told.contains(&"new@example.com") && told.contains(&user.email.as_str()));
    assert!(w.audited("user.email_change_requested", user.id).await);
    assert!(w.audited("user.email_changed", user.id).await);
    confirm(&w, &link).await.expect_error(422, "INVALID_LINK");
}

#[tokio::test]
#[ignore = "needs services"]
async fn links_to_a_new_address_stop_working() {
    let w = World::new().await;
    let tree = w.tree().await;
    let user = &tree.reseller_staff;
    let token = w.sign_in(user).await;
    let unchanged = async |link: &str, why: &str| {
        assert_eq!(confirm(&w, link).await.code(), "INVALID_LINK", "{why}");
        let email: String = sqlx::query_scalar("SELECT email FROM identity.users WHERE id = $1")
            .bind(user.id)
            .fetch_one(&w.root)
            .await
            .unwrap();
        assert_eq!(email, user.email, "{why}");
    };

    let first = link_for(&w, &token, "one@example.com").await;
    let second = link_for(&w, &token, "two@example.com").await;
    unchanged(&first, "a newer request").await;
    // A link for one thing does nothing else.
    w.post(
        "/api/v1/auth/password/reset",
        json!({"token": second, "password": "quartz-meadow-tangent-9"}),
    )
    .send()
    .await
    .expect_error(422, "INVALID_LINK");

    let changed = w
        .post(
            "/api/v1/me/password",
            json!({"current_password": PASSWORD, "password": "quartz-meadow-tangent-9"}),
        )
        .token(&token)
        .send()
        .await
        .expect(200);
    unchanged(&second, "a new password").await;
    w.deliver().await;

    let token = changed.token();
    ask(&w, &token, "three@example.com", "quartz-meadow-tangent-9")
        .await
        .expect(202);
    let mails = w.deliver().await;
    let mail = mails.iter().find(|mail| mail.to == "three@example.com");
    let third = link_token(mail.unwrap(), "confirm-email");
    let admin = w.sign_in(&tree.reseller_admin).await;
    for act in ["block", "restore"] {
        w.post(&format!("/api/v1/users/{}/{act}", user.id), json!({}))
            .token(&admin)
            .send()
            .await
            .expect(200);
        unchanged(&third, act).await;
    }

    // Too late.
    let user = &tree.customer_admin;
    let token = w.sign_in(user).await;
    let link = link_for(&w, &token, "late@example.com").await;
    w.sql("UPDATE identity.user_tokens SET expires_at = now()")
        .await;
    confirm(&w, &link).await.expect_error(422, "INVALID_LINK");
}

/// A link to reset the password that went to the old address must not open the
/// account after the change.
#[tokio::test]
#[ignore = "needs services"]
async fn the_old_address_loses_its_links() {
    let w = World::new().await;
    let tree = w.tree().await;
    let user = &tree.customer_admin;
    let token = w.sign_in(user).await;
    let link = link_for(&w, &token, "new@example.com").await;
    w.post("/api/v1/auth/password/forgot", json!({"email": user.email}))
        .send()
        .await
        .expect(202);
    let reset = link_token(&w.deliver().await[0], "reset-password");
    confirm(&w, &link).await.expect(204);
    w.post(
        "/api/v1/auth/password/reset",
        json!({"token": reset, "password": "quartz-meadow-tangent-9"}),
    )
    .send()
    .await
    .expect_error(422, "INVALID_LINK");
}

#[tokio::test]
#[ignore = "needs services"]
async fn nobody_learns_which_addresses_are_taken() {
    let w = World::new().await;
    let (tree, foreign) = (w.tree().await, w.tree().await);
    let user = &tree.customer_admin;
    let taken = &foreign.customer_admin.email;
    let token = w.sign_in(user).await;
    let free = ask(&w, &token, "free@example.com", PASSWORD).await;
    let used = ask(&w, &token, taken, PASSWORD).await;
    assert_eq!((free.status.as_u16(), &free.body), (202, &used.body));
    assert_eq!(free.status, used.status);
    let mails = w.deliver().await;
    // Only whoever reads that mailbox is told, and gets no link.
    let told = mails.iter().find(|mail| &mail.to == taken).unwrap();
    assert!(!told.text.contains("#token="));

    // Taken by someone else after the request.
    let link = link_for(&w, &token, "late@example.com").await;
    sqlx::query("UPDATE identity.users SET email = 'late@example.com' WHERE id = $1")
        .bind(foreign.customer_staff.id)
        .execute(&w.root)
        .await
        .unwrap();
    confirm(&w, &link).await.expect_error(422, "INVALID_LINK");
    assert_eq!(me(&w, &token).await.data()["email"], user.email.as_str());
}

#[tokio::test]
#[ignore = "needs services"]
async fn asking_for_a_new_address_is_limited() {
    let w = World::new().await;
    let tree = w.tree().await;
    let token = w.sign_in(&tree.customer_staff).await;
    let mut limited = false;
    for n in 0..25 {
        let email = format!("n{n}@example.com");
        let reply = ask(&w, &token, &email, PASSWORD).await;
        limited |= reply.status == 429;
    }
    assert!(limited);
    let sent = "SELECT count(*) FROM identity.user_tokens
         WHERE user_id = $1 AND used_at IS NULL";
    assert_eq!(w.count(sent, tree.customer_staff.id).await, 1);
}

async fn own(w: &World, token: &str) -> Reply {
    w.get("/api/v1/me/tenant").token(token).send().await
}

async fn change(w: &World, token: &str, body: Value) -> Reply {
    w.call("PATCH", "/api/v1/me/tenant")
        .token(token)
        .json(body)
        .send()
        .await
}

#[tokio::test]
#[ignore = "needs services"]
async fn administrators_keep_the_contact_of_their_own_tenant() {
    let w = World::new().await;
    let tree = w.tree().await;
    let direct = w.customer(None).await;
    let direct_admin = w.user(Home::Customer(direct), "CUSTOMER_ADMIN").await;
    let cases: [(&User, &str, Uuid, bool); 4] = [
        (&tree.master_admin, "master", tree.master, true),
        (&tree.reseller_admin, "reseller", tree.reseller, false),
        (&tree.customer_admin, "customer", tree.customer, false),
        (&direct_admin, "customer", direct, true),
    ];
    for (user, kind, id, buys_directly) in cases {
        let token = w.sign_in(user).await;
        let before = everything(&w).await;
        let reply = own(&w, &token).await.expect(200);
        let tenant = reply.data();
        assert_eq!(tenant["id"], json!(id));
        assert_eq!(tenant["kind"], kind);
        assert_eq!(tenant["direct"], buys_directly, "{kind}");
        assert_eq!(me(&w, &token).await.data()["direct"], buys_directly);
        assert_eq!(tenant["billing_blocked"].is_null(), kind != "customer");

        let body = json!({"contact_email": " Office@Example.com", "contact_phone": "+91 22 12345"});
        let reply = change(&w, &token, body).await.expect(200);
        assert_eq!(reply.data()["contact_email"], "office@example.com");
        assert_eq!(reply.data()["contact_phone"], "+91 22 12345");
        // Absent stays, empty goes, and the name is not theirs to change.
        let body = json!({"contact_phone": "", "name": "Mine"});
        let reply = change(&w, &token, body).await.expect(200);
        assert_eq!(reply.data()["contact_email"], "office@example.com");
        assert_eq!(reply.data()["contact_phone"], Value::Null);
        assert_eq!(reply.data()["name"], tenant["name"]);
        let refused = change(&w, &token, json!({"contact_email": "x"}))
            .await
            .expect_error(422, "VALIDATION_FAILED");
        assert!(refused.body["error"]["fields"]["contact_email"].is_string());

        let resource = if kind == "customer" { kind } else { "reseller" };
        assert!(w.audited(&format!("{resource}.changed"), id).await);
        // No other row was touched.
        let after = everything(&w).await;
        let changed: Vec<_> = before.iter().filter(|row| !after.contains(row)).collect();
        assert_eq!(changed.len(), 1, "{changed:?}");
        assert!(changed[0].contains(&id.to_string()));
    }
}

async fn everything(w: &World) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT r::text FROM reseller.resellers r UNION ALL
         SELECT c::text FROM customer.customers c",
    )
    .fetch_all(&w.root)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "needs services"]
async fn only_administrators_of_a_tenant_reach_it() {
    let w = World::new().await;
    let tree = w.tree().await;
    let support = w.user(Home::Platform, "SUPER_ADMIN").await;
    for user in [&tree.reseller_staff, &tree.customer_staff, &support] {
        let token = w.sign_in(user).await;
        own(&w, &token).await.expect_error(403, "FORBIDDEN");
        change(&w, &token, json!({"contact_phone": ""}))
            .await
            .expect_error(403, "FORBIDDEN");
        let reply = me(&w, &token).await.expect(200);
        assert_eq!(reply.data()["direct"].is_null(), user.id == support.id);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_customer_sees_that_it_is_blocked_for_money() {
    let w = World::new().await;
    let tree = w.tree().await;
    let token = w.sign_in(&tree.customer_admin).await;
    assert_eq!(own(&w, &token).await.data()["billing_blocked"], false);
    assert_eq!(own(&w, &token).await.data()["billing_state"], "exempt");
    w.sql("UPDATE customer.customers SET billing_blocked_at = now()")
        .await;
    let reply = own(&w, &token).await.expect(200);
    assert_eq!(reply.data()["billing_blocked"], true);
    assert_eq!(reply.data()["billing_state"], "unpaid");
}

/// The exception in the database, without the application.
#[tokio::test]
#[ignore = "needs services"]
async fn the_database_lets_a_tenant_change_only_its_own_contact() {
    let w = World::new().await;
    let tree = w.tree().await;
    let run = async |scope: String, sql: &'static str| {
        let mut tx = w.app.begin().await.unwrap();
        sqlx::query("SELECT set_config('app.scope', $1, true)")
            .bind(scope)
            .execute(&mut *tx)
            .await
            .unwrap();
        let result = sqlx::query(sql).execute(&mut *tx).await;
        tx.commit().await.unwrap();
        result.map(|done| done.rows_affected())
    };
    let function = "SELECT identity.change_own_contact('a@example.com', '12345')";
    let count = async || {
        let sql = "SELECT count(*) FROM (SELECT id, contact_email FROM reseller.resellers UNION ALL
             SELECT id, contact_email FROM customer.customers) t
             WHERE contact_email = 'a@example.com' AND $1 <> gen_random_uuid()";
        w.count(sql, tree.master).await
    };
    for scope in ["", "platform", "system", "nonsense"] {
        assert!(run(scope.into(), function).await.is_err(), "{scope}");
    }
    assert_eq!(count().await, 0);
    run(format!("reseller:{}", tree.reseller), function)
        .await
        .unwrap();
    assert_eq!(count().await, 1);
    run(format!("customer:{}", tree.customer), function)
        .await
        .unwrap();
    assert_eq!(count().await, 2);
    // The rows themselves stay out of reach.
    let direct = [
        (
            format!("reseller:{}", tree.reseller),
            "UPDATE reseller.resellers SET contact_phone = '1'",
        ),
        (
            format!("customer:{}", tree.customer),
            "UPDATE customer.customers SET contact_phone = '1'",
        ),
    ];
    for (scope, sql) in direct {
        let error = run(scope, sql).await.unwrap_err().to_string();
        assert!(error.contains("row-level security"), "{error}");
    }
}
