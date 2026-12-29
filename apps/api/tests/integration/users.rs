use std::sync::Arc;

use resellermail_core::Client;
use resellermail_users::{UserError, Users};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::world::{Home, PASSWORD, World, link_token};

#[tokio::test]
#[ignore = "needs services"]
async fn invitation_from_email_to_first_sign_in() {
    let w = World::new().await;
    let tree = w.tree().await;
    let token = w.sign_in(&tree.master_admin).await;
    w.deliver().await;
    let body = json!({"email": "New.Person@Example.com", "display_name": " New Person ",
        "role": "RESELLER_ADMIN", "tenant": {"kind": "reseller", "id": tree.sibling}});
    let reply = w
        .post("/api/v1/users", body.clone())
        .token(&token)
        .send()
        .await
        .expect(201);
    assert_eq!(reply.data()["email"], "new.person@example.com");
    assert_eq!(reply.data()["display_name"], "New Person");
    assert_eq!(reply.data()["status"], "invited");
    let id: Uuid = reply.data()["id"].as_str().unwrap().parse().unwrap();
    w.post("/api/v1/users", body)
        .token(&token)
        .send()
        .await
        .expect_error(409, "CONFLICT");

    let first = link_token(&w.deliver().await[0], "accept-invitation");
    let path = format!("/api/v1/users/{id}/invitation");
    w.post(&path, json!({}))
        .token(&token)
        .send()
        .await
        .expect(202);
    let second = link_token(&w.deliver().await[0], "accept-invitation");
    let accept = async |link: &str| {
        w.post(
            "/api/v1/auth/invitation/accept",
            json!({"token": link, "password": PASSWORD}),
        )
        .send()
        .await
    };
    accept(&first).await.expect_error(422, "INVALID_LINK");
    // An invitation is not a password reset.
    w.post(
        "/api/v1/auth/password/reset",
        json!({"token": second, "password": PASSWORD}),
    )
    .send()
    .await
    .expect_error(422, "INVALID_LINK");
    accept(&second).await.expect(204);
    w.post(&path, json!({}))
        .token(&token)
        .send()
        .await
        .expect_error(409, "CONFLICT");
    let me = w
        .login("new.person@example.com", PASSWORD)
        .await
        .expect(200);
    let me = w
        .get("/api/v1/me")
        .token(&me.token())
        .send()
        .await
        .expect(200);
    assert_eq!(me.data()["tenant"]["id"], json!(tree.sibling));
    assert!(w.audited("user.invited", id).await);
    assert!(w.audited("user.invitation_accepted", id).await);
}

#[tokio::test]
#[ignore = "needs services"]
async fn blocking_works_at_once_and_can_be_undone() {
    let w = World::new().await;
    let tree = w.tree().await;
    let admin = w.sign_in(&tree.reseller_admin).await;
    let victim = w.sign_in_reply(&tree.customer_admin).await;
    let act = async |what: &str| {
        let path = format!("/api/v1/users/{}/{what}", tree.customer_admin.id);
        w.post(&path, json!({}))
            .token(&admin)
            .send()
            .await
            .expect(200)
    };
    assert_eq!(act("block").await.data()["status"], "blocked");
    w.get("/api/v1/me")
        .token(&victim.token())
        .send()
        .await
        .expect(401);
    w.refresh(&victim.cookie().unwrap()).await.expect(401);
    let blocked = w
        .login(&tree.customer_admin.email, PASSWORD)
        .await
        .expect_error(401, "INVALID_CREDENTIALS");
    let wrong = w
        .login(&tree.customer_admin.email, "wrong-password-x")
        .await;
    assert_eq!(blocked.body, wrong.body, "the answer reveals the block");
    assert_eq!(act("restore").await.data()["status"], "active");
    w.get("/api/v1/me")
        .token(&victim.token())
        .send()
        .await
        .expect(401);
    w.login(&tree.customer_admin.email, PASSWORD)
        .await
        .expect(200);
    assert!(w.audited("user.blocked", tree.customer_admin.id).await);
    assert!(w.audited("user.restored", tree.customer_admin.id).await);
}

#[tokio::test]
#[ignore = "needs services"]
async fn suspending_a_master_stops_everyone_below_it() {
    let w = World::new().await;
    let (a, b) = (w.tree().await, w.tree().await);
    let (below, other) = (
        w.sign_in(&a.customer_admin).await,
        w.sign_in(&b.customer_admin).await,
    );
    sqlx::query("UPDATE reseller.resellers SET status = 'suspended' WHERE id = $1")
        .bind(a.master)
        .execute(&w.root)
        .await
        .unwrap();
    w.get("/api/v1/me").token(&below).send().await.expect(401);
    w.login(&a.customer_admin.email, PASSWORD)
        .await
        .expect_error(401, "INVALID_CREDENTIALS");
    w.get("/api/v1/me").token(&other).send().await.expect(200);
}

#[tokio::test]
#[ignore = "needs services"]
async fn nobody_rises_above_their_own_role() {
    let w = World::new().await;
    let tree = w.tree().await;
    let platform_support = w.user(Home::Platform, "SUPPORT_AGENT").await;
    let second_support = w.user(Home::Platform, "SUPPORT_AGENT").await;
    let root = w.user(Home::Platform, "SUPER_ADMIN").await;
    let master_staff = w.user(Home::Master(tree.master), "RESELLER_STAFF").await;
    let set_role = async |token: &str, id: Uuid, role: &str| {
        w.call("PUT", &format!("/api/v1/users/{id}/role"))
            .json(json!({"role": role}))
            .token(token)
            .send()
            .await
    };

    let master = w.sign_in(&tree.master_admin).await;
    set_role(&master, tree.master_admin.id, "RESELLER_STAFF")
        .await
        .expect_error(403, "FORBIDDEN");
    set_role(&master, master_staff.id, "SUPER_ADMIN")
        .await
        .expect_error(422, "VALIDATION_FAILED");
    set_role(&master, master_staff.id, "MASTER_RESELLER")
        .await
        .expect(200);

    let customer = w.sign_in(&tree.customer_admin).await;
    for role in ["RESELLER_ADMIN", "SUPER_ADMIN"] {
        set_role(&customer, tree.customer_staff.id, role)
            .await
            .expect_error(422, "VALIDATION_FAILED");
    }
    let staff = w.sign_in(&tree.customer_staff).await;
    set_role(&customer, tree.customer_staff.id, "CUSTOMER_ADMIN")
        .await
        .expect(200);
    w.get("/api/v1/me").token(&staff).send().await.expect(401);
    assert!(w.audited("user.role_changed", tree.customer_staff.id).await);

    // Support looks and changes nobody, neither a customer's user nor its peers.
    let support = w.sign_in(&platform_support).await;
    let post = async |id: Uuid, what: &str| {
        w.post(&format!("/api/v1/users/{id}/{what}"), json!({}))
            .token(&support)
            .send()
            .await
    };
    post(tree.master_admin.id, "mfa/reset")
        .await
        .expect_error(403, "FORBIDDEN");
    w.get("/api/v1/me").token(&master).send().await.expect(200);
    let path = format!("/api/v1/users/{}/mfa/reset", tree.master_admin.id);
    let admin = w.sign_in(&root).await;
    w.post(&path, json!({}))
        .token(&admin)
        .send()
        .await
        .expect(204);
    w.get("/api/v1/me").token(&master).send().await.expect(401);
    assert!(w.audited("user.mfa_reset", tree.master_admin.id).await);
    post(tree.customer_admin.id, "block")
        .await
        .expect_error(403, "FORBIDDEN");
    post(second_support.id, "mfa/reset")
        .await
        .expect_error(403, "FORBIDDEN");
    post(root.id, "mfa/reset")
        .await
        .expect_error(403, "FORBIDDEN");
    w.post(
        "/api/v1/users",
        json!({"email": "x@example.com", "display_name": "x",
            "role": "SUPER_ADMIN"}),
    )
    .token(&support)
    .send()
    .await
    .expect_error(403, "FORBIDDEN");
}

#[tokio::test]
#[ignore = "needs services"]
async fn one_super_administrator_always_remains() {
    let w = World::new().await;
    let a = w.user(Home::Platform, "SUPER_ADMIN").await;
    let b = w.user(Home::Platform, "SUPER_ADMIN").await;
    let (token_a, token_b) = (w.sign_in(&a).await, w.sign_in(&b).await);
    let block = async |token: &str, id: Uuid| {
        w.post(&format!("/api/v1/users/{id}/block"), json!({}))
            .token(token)
            .send()
            .await
    };
    block(&token_a, a.id).await.expect_error(403, "FORBIDDEN");
    // Each blocks the other at the same moment, both already past the session
    // check: only one may succeed.
    let users = Users::new(Arc::clone(&w.auth));
    let client = Client {
        ip: w.ip,
        user_agent: String::new(),
        request_id: None,
    };
    let actor_a = w.auth.authenticate(&token_a, None).await.unwrap().unwrap();
    let actor_b = w.auth.authenticate(&token_b, None).await.unwrap().unwrap();
    let (x, y) = tokio::join!(
        users.block(&actor_a, actor_b.user_id, &client),
        users.block(&actor_b, actor_a.user_id, &client)
    );
    let refused = [x.err(), y.err()].into_iter().flatten().collect::<Vec<_>>();
    assert!(
        matches!(refused[..], [UserError::Conflict(_)]),
        "{refused:?}"
    );
    let left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM identity.users WHERE tenant_kind = 'platform' AND status = 'active'",
    )
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert_eq!(left, 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn lists_are_paged_and_input_is_checked() {
    let w = World::new().await;
    let tree = w.tree().await;
    let token = w.sign_in(&tree.master_admin).await;
    let mut seen = Vec::new();
    let mut path = "/api/v1/users?limit=3".to_owned();
    loop {
        let page = w.get(&path).token(&token).send().await.expect(200);
        let items = page.data().as_array().unwrap();
        assert!(items.len() <= 3);
        seen.extend(
            items
                .iter()
                .map(|user| user["id"].as_str().unwrap().to_owned()),
        );
        match page.body["page"]["next_cursor"].as_str() {
            Some(cursor) => path = format!("/api/v1/users?limit=3&cursor={cursor}"),
            None => break,
        }
    }
    let total = seen.len();
    seen.sort();
    seen.dedup();
    assert_eq!((total, seen.len()), (8, 8));

    for path in [
        "/api/v1/users?limit=0",
        "/api/v1/users?limit=201",
        "/api/v1/users?status=x",
        "/api/v1/users?cursor=1",
        "/api/v1/audit-logs?from=yesterday",
    ] {
        w.get(path)
            .token(&token)
            .send()
            .await
            .expect_error(422, "VALIDATION_FAILED");
    }
    w.get("/api/v1/users/1%20OR%201=1")
        .token(&token)
        .send()
        .await
        .expect_error(404, "NOT_FOUND");
    let invite = |email: &str, name: &str| {
        w.post(
            "/api/v1/users",
            json!({"email": email, "display_name": name, "role": "RESELLER_STAFF"}),
        )
        .token(&token)
    };
    let bad: Value = invite("a@b.c\r\nBcc: d@e.f", "A")
        .send()
        .await
        .expect_error(422, "VALIDATION_FAILED")
        .body;
    assert!(bad["error"]["fields"]["email"].is_string());
    invite("a@example.com", "  ")
        .send()
        .await
        .expect_error(422, "VALIDATION_FAILED");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_block_from_above_is_not_lifted_from_below() {
    let w = World::new().await;
    let tree = w.tree().await;
    let support = w.user(Home::Platform, "SUPER_ADMIN").await;
    let (platform, reseller) = (
        w.sign_in(&support).await,
        w.sign_in(&tree.reseller_admin).await,
    );
    let act = async |token: &str, what: &str| {
        let path = format!("/api/v1/users/{}/{what}", tree.customer_admin.id);
        w.post(&path, json!({})).token(token).send().await
    };
    act(&platform, "block").await.expect(200);
    act(&reseller, "restore")
        .await
        .expect_error(403, "FORBIDDEN");
    w.login(&tree.customer_admin.email, PASSWORD)
        .await
        .expect(401);
    act(&platform, "restore").await.expect(200);
    // The next block counts on its own.
    act(&reseller, "block").await.expect(200);
    act(&reseller, "restore").await.expect(200);
}
