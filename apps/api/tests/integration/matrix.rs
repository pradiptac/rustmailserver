//! The acceptance test of the tenant boundary. Every route of the OpenAPI
//! document must be listed here; a new route without an entry fails the test.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use uuid::Uuid;

use crate::world::{Home, PASSWORD, Tree, User, World};

enum Access {
    /// Reachable without a session.
    Public,
    /// Any session, also one that still waits for the second factor.
    AnyStage,
    /// Any complete session; concerns only the caller.
    Own,
    /// The caller's own session in the path.
    OwnSession,
    Permission,
    /// Needs a permission and names a user in the path.
    OnUser(Value),
}
use Access::{AnyStage, OnUser, Own, OwnSession, Permission, Public};

fn routes() -> BTreeMap<&'static str, Access> {
    BTreeMap::from([
        ("GET /health/live", Public),
        ("GET /health/ready", Public),
        ("POST /api/v1/auth/login", Public),
        ("POST /api/v1/auth/refresh", Public), // cookie and origin instead
        ("POST /api/v1/auth/password/forgot", Public),
        ("POST /api/v1/auth/password/reset", Public),
        ("POST /api/v1/auth/invitation/accept", Public),
        ("POST /api/v1/auth/mfa/verify", AnyStage),
        ("POST /api/v1/auth/logout", AnyStage),
        ("GET /api/v1/me", AnyStage),
        ("POST /api/v1/me/mfa/setup", AnyStage),
        ("POST /api/v1/me/mfa/confirm", AnyStage),
        ("GET /api/v1/me/sessions", Own),
        ("DELETE /api/v1/me/sessions", Own),
        ("DELETE /api/v1/me/sessions/{id}", OwnSession),
        ("GET /api/v1/me/login-history", Own),
        ("POST /api/v1/me/password", Own),
        ("POST /api/v1/me/mfa/disable", Own),
        ("POST /api/v1/me/mfa/recovery-codes", Own),
        ("GET /api/v1/users", Permission),
        ("POST /api/v1/users", Permission),
        ("GET /api/v1/audit-logs", Permission),
        ("GET /api/v1/users/{id}", OnUser(Value::Null)),
        (
            "PATCH /api/v1/users/{id}",
            OnUser(json!({"display_name": "Changed"})),
        ),
        (
            "PUT /api/v1/users/{id}/role",
            OnUser(json!({"role": "CUSTOMER_STAFF"})),
        ),
        ("POST /api/v1/users/{id}/block", OnUser(Value::Null)),
        ("POST /api/v1/users/{id}/restore", OnUser(Value::Null)),
        ("POST /api/v1/users/{id}/invitation", OnUser(Value::Null)),
        ("POST /api/v1/users/{id}/mfa/reset", OnUser(Value::Null)),
        ("DELETE /api/v1/users/{id}/sessions", OnUser(Value::Null)),
    ])
}

async fn send(
    w: &World,
    route: &str,
    id: Uuid,
    token: Option<&str>,
    body: &Value,
) -> crate::world::Reply {
    let (method, path) = route.split_once(' ').unwrap();
    let mut call = w.call(method, &path.replace("{id}", &id.to_string()));
    if let Some(token) = token {
        call = call.token(token);
    }
    if !body.is_null() {
        call = call.json(body.clone());
    }
    call.send().await
}

/// Any body that parses, so that the test gets past the JSON extractor.
fn any_body(route: &str) -> Value {
    if route.starts_with("GET") || route.starts_with("DELETE") {
        return Value::Null;
    }
    json!({"email": "a@example.com", "password": PASSWORD, "current_password": PASSWORD,
           "code": "000000", "token": "x", "display_name": "A", "role": "CUSTOMER_STAFF"})
}

#[tokio::test]
#[ignore = "needs services"]
async fn every_route_is_covered() {
    let w = World::new().await;
    let document = w.get("/api/v1/openapi.json").send().await.expect(200).body;
    let mut documented = BTreeSet::new();
    for (path, operations) in document["paths"].as_object().unwrap() {
        for (method, operation) in operations.as_object().unwrap() {
            let route = format!("{} {path}", method.to_uppercase());
            let access = routes().remove(route.as_str());
            let access = access.unwrap_or_else(|| panic!("{route} has no access test"));
            let public = matches!(access, Public);
            assert_eq!(
                operation["security"].is_null(),
                public,
                "documentation of {route}"
            );
            documented.insert(route);
        }
    }
    let listed: BTreeSet<_> = routes().into_keys().map(str::to_owned).collect();
    assert_eq!(listed, documented);
}

#[tokio::test]
#[ignore = "needs services"]
async fn every_route_needs_a_complete_session_and_its_permission() {
    let w = World::new().await;
    let tree = w.tree().await;
    let half = w
        .login(&tree.master_admin.email, PASSWORD)
        .await
        .expect(200);
    assert_eq!(half.data()["stage"], "mfa_setup");
    let nobody = w.sign_in(&tree.customer_staff).await;
    let target = tree.customer_admin.id;

    for (route, access) in routes() {
        let body = any_body(route);
        if matches!(access, Public) {
            continue;
        }
        send(&w, route, target, None, &body)
            .await
            .expect_error(401, "UNAUTHENTICATED");
        send(&w, route, target, Some("a.b.c"), &body)
            .await
            .expect_error(401, "UNAUTHENTICATED");
        if !matches!(access, AnyStage) {
            send(&w, route, target, Some(&half.token()), &body)
                .await
                .expect_error(403, "MFA_REQUIRED");
        }
        if matches!(access, Permission | OnUser(_)) {
            send(&w, route, target, Some(&nobody), &body)
                .await
                .expect_error(403, "FORBIDDEN");
        }
    }
}

/// Everything that a foreign tenant must not be able to change.
async fn state_of(w: &World, users: &[Uuid]) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT concat_ws('|', u::text, r::text,
             (SELECT string_agg(s::text, ',' ORDER BY s.id)
              FROM (SELECT id, revoked_at FROM identity.user_sessions
                    WHERE user_id = u.id) s),
             (SELECT string_agg(m::text, ',') FROM identity.mfa_settings m WHERE m.user_id = u.id),
             (SELECT count(*) FROM identity.outgoing_emails e WHERE e.user_id = u.id))
         FROM identity.users u JOIN identity.user_roles r ON r.user_id = u.id
         WHERE u.id = ANY($1) ORDER BY u.id",
    )
    .bind(users)
    .fetch_all(&w.root)
    .await
    .unwrap()
}

fn ids(users: &[&User]) -> Vec<Uuid> {
    users.iter().map(|user| user.id).collect()
}

/// Callers with every permission of their level, and whom they may see.
fn callers<'a>(a: &'a Tree, direct: &'a User) -> Vec<(&'a User, Vec<&'a User>)> {
    vec![
        (&a.master_admin, a.users()),
        (
            &a.reseller_admin,
            vec![
                &a.reseller_admin,
                &a.reseller_staff,
                &a.customer_admin,
                &a.customer_staff,
            ],
        ),
        (
            &a.sibling_admin,
            vec![&a.sibling_admin, &a.sibling_customer_admin],
        ),
        (
            &a.customer_admin,
            vec![&a.customer_admin, &a.customer_staff],
        ),
        (&a.master_customer_admin, vec![&a.master_customer_admin]),
        (direct, vec![direct]),
    ]
}

#[tokio::test]
#[ignore = "needs services"]
async fn foreign_users_do_not_exist() {
    let w = World::new().await;
    let (a, b) = (w.tree().await, w.tree().await);
    let platform = w.user(Home::Platform, "SUPPORT_AGENT").await;
    let direct_customer = w.customer(None).await;
    let direct = w
        .user(Home::Customer(direct_customer), "CUSTOMER_ADMIN")
        .await;
    // Something to lose for every possible victim.
    for user in a
        .users()
        .into_iter()
        .chain(b.users())
        .chain([&platform, &direct])
    {
        sqlx::query(
            "INSERT INTO identity.user_sessions (id, user_id, stage, ip, user_agent, expires_at)
             VALUES ($1, $2, 'active', '10.0.0.1', 'x', now() + interval '1 day')",
        )
        .bind(Uuid::now_v7())
        .bind(user.id)
        .execute(&w.root)
        .await
        .unwrap();
    }
    let everyone: Vec<&User> = a
        .users()
        .into_iter()
        .chain(b.users())
        .chain([&platform, &direct])
        .collect();

    let mut checked = 0;
    for (caller, visible) in callers(&a, &direct) {
        let token = w.sign_in(caller).await;
        let visible = ids(&visible);
        let foreign: Vec<Uuid> = ids(&everyone)
            .into_iter()
            .filter(|id| !visible.contains(id))
            .collect();
        let before = state_of(&w, &foreign).await;
        for (route, access) in routes() {
            let OnUser(body) = access else { continue };
            let missing = send(&w, route, Uuid::now_v7(), Some(&token), &body).await;
            assert_eq!(missing.status, 404, "{route}");
            for id in &foreign {
                let reply = send(&w, route, *id, Some(&token), &body).await;
                assert_eq!(reply.status, 404, "{} {route}: {}", caller.role, reply.body);
                assert_eq!(
                    reply.body, missing.body,
                    "{route} reveals that the user exists"
                );
                checked += 1;
            }
        }
        assert_eq!(
            state_of(&w, &foreign).await,
            before,
            "{} changed something",
            caller.role
        );

        // Lists contain exactly the visible users and nothing about others.
        let list = w
            .get("/api/v1/users?limit=200")
            .token(&token)
            .send()
            .await
            .expect(200);
        let listed: BTreeSet<Uuid> = list
            .data()
            .as_array()
            .unwrap()
            .iter()
            .map(|user| user["id"].as_str().unwrap().parse().unwrap())
            .collect();
        assert_eq!(listed, visible.iter().copied().collect(), "{}", caller.role);

        // Naming a foreign tenant in an invitation does not work either.
        let tenants = [
            ("master", b.master),
            ("reseller", b.reseller),
            ("customer", b.customer),
        ];
        for (kind, id) in tenants {
            let role = match kind {
                "customer" => "CUSTOMER_STAFF",
                _ => "RESELLER_STAFF",
            };
            w.post(
                "/api/v1/users",
                json!({"email": "new@example.com", "display_name": "N",
                    "role": role, "tenant": {"kind": kind, "id": id}}),
            )
            .token(&token)
            .send()
            .await
            .expect_error(404, "NOT_FOUND");
        }
        w.post(
            "/api/v1/users",
            json!({"email": "new@example.com", "display_name": "N",
                "role": "SUPPORT_AGENT", "tenant": {"kind": "platform", "id": null}}),
        )
        .token(&token)
        .send()
        .await
        .expect_error(404, "NOT_FOUND");
    }
    assert!(checked > 400, "only {checked} combinations");
}

/// Proves that the 404 answers above come from the tenant check: the same
/// requests work inside the scope.
#[tokio::test]
#[ignore = "needs services"]
async fn the_same_requests_work_inside_the_scope() {
    let w = World::new().await;
    let a = w.tree().await;
    let token = w.sign_in(&a.reseller_admin).await;
    for (route, access) in routes() {
        let OnUser(body) = access else { continue };
        let target = w.user(Home::Customer(a.customer), "CUSTOMER_ADMIN").await;
        if route.ends_with("/invitation") {
            sqlx::query("UPDATE identity.users SET status = 'invited' WHERE id = $1")
                .bind(target.id)
                .execute(&w.root)
                .await
                .unwrap();
        }
        let reply = send(&w, route, target.id, Some(&token), &body).await;
        assert!(reply.status.is_success(), "{route}: {}", reply.body);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn audit_log_and_own_data_stay_inside_the_tenant() {
    let w = World::new().await;
    let (a, b) = (w.tree().await, w.tree().await);
    // Sign-ins and one administrative action per tenant create entries.
    let mut tokens = BTreeMap::new();
    for user in a.users().into_iter().chain(b.users()) {
        tokens.insert(user.id, w.sign_in(user).await);
    }
    for tree in [&a, &b] {
        w.post(
            &format!("/api/v1/users/{}/block", tree.customer_staff.id),
            json!({}),
        )
        .token(&tokens[&tree.master_admin.id])
        .send()
        .await
        .expect(200);
    }
    let direct_customer = w.customer(None).await;
    let direct = w
        .user(Home::Customer(direct_customer), "CUSTOMER_ADMIN")
        .await;
    tokens.insert(direct.id, w.sign_in(&direct).await);

    for (caller, visible) in callers(&a, &direct) {
        let token = &tokens[&caller.id];
        let visible = ids(&visible);
        let reply = w
            .get("/api/v1/audit-logs?limit=200")
            .token(token)
            .send()
            .await
            .expect(200);
        let entries = reply.data().as_array().unwrap().clone();
        let seen: BTreeSet<Uuid> = entries
            .iter()
            .map(|entry| entry["resource_id"].as_str().unwrap().parse().unwrap())
            .collect();
        assert_eq!(seen, visible.iter().copied().collect(), "{}", caller.role);
        // The actor above the scope is not named.
        if caller.id == a.reseller_admin.id {
            let block = entries
                .iter()
                .find(|e| e["action"] == "user.blocked")
                .unwrap();
            for hidden in ["actor_email", "ip", "request_id"] {
                assert_eq!(block[hidden], Value::Null, "{hidden}");
            }
            let own = entries
                .iter()
                .find(|e| e["actor_email"] == a.reseller_admin.email.as_str())
                .unwrap();
            assert!(own["ip"].is_string());
        }
        // A filter for a foreign user finds nothing.
        let path = format!("/api/v1/audit-logs?resource={}", b.customer_staff.id);
        let reply = w.get(&path).token(token).send().await.expect(200);
        assert_eq!(reply.data(), &json!([]));

        let sessions = w
            .get("/api/v1/me/sessions")
            .token(token)
            .send()
            .await
            .expect(200);
        assert_eq!(sessions.data().as_array().unwrap().len(), 1);
        let history = w
            .get("/api/v1/me/login-history")
            .token(token)
            .send()
            .await
            .expect(200);
        assert_eq!(history.data().as_array().unwrap().len(), 1);
    }

    // Not even a colleague's session, although their row is visible.
    let session: Uuid =
        sqlx::query_scalar("SELECT id FROM identity.user_sessions WHERE user_id = $1")
            .bind(a.reseller_staff.id)
            .fetch_one(&w.root)
            .await
            .unwrap();
    let path = format!("/api/v1/me/sessions/{session}");
    w.call("DELETE", &path)
        .token(&tokens[&a.reseller_admin.id])
        .send()
        .await
        .expect_error(404, "NOT_FOUND");
    w.call("DELETE", &path)
        .token(&tokens[&a.reseller_staff.id])
        .send()
        .await
        .expect(204);
}
