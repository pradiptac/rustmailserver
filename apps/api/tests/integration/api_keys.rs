//! API keys: who gets one, what it opens and what ends it.

use std::{
    collections::BTreeSet,
    io::Write,
    sync::{Arc, Mutex},
};

use resellermail_rbac::Permission;
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::{
    charging::{futures_join, subscription},
    matrix::active_domain,
    world::{Home, PASSWORD, Reply, World, code, link_token},
};

const KEYS: &str = "/api/v1/api-keys";
const DOMAINS: &str = "/api/v1/domains";

fn in_days(days: i64) -> String {
    (OffsetDateTime::now_utc() + Duration::days(days))
        .format(&Rfc3339)
        .unwrap()
}

fn wanted(permissions: &[&str]) -> Value {
    json!({"name": "Shop", "permissions": permissions, "expires_at": in_days(30),
           "password": PASSWORD})
}

/// The same request with other fields.
fn with(changes: &Value) -> Value {
    let mut body = wanted(&["domains:read"]);
    for (field, value) in changes.as_object().unwrap() {
        body[field] = value.clone();
    }
    body
}

async fn create(w: &World, token: &str, body: Value) -> Reply {
    w.post(KEYS, body).token(token).send().await
}

async fn get(w: &World, credential: &str, path: &str) -> Reply {
    w.get(path).token(credential).send().await
}

async fn revoke(w: &World, token: &str, id: &str) -> Reply {
    let path = format!("{KEYS}/{id}");
    w.call("DELETE", &path).token(token).send().await
}

fn key_of(reply: &Reply) -> String {
    reply.data()["key"].as_str().unwrap().to_owned()
}

fn ids(reply: &Reply) -> BTreeSet<String> {
    let items = reply.data().as_array().unwrap().iter();
    items
        .map(|item| item["id"].as_str().unwrap().to_owned())
        .collect()
}

/// Gives the customer a running subscription to a plan with API access.
pub async fn with_api_access(w: &World, customer: Uuid) {
    subscription(w, customer).await;
    w.sql("UPDATE billing.plans SET api_access = true").await;
}

async fn usable_keys(w: &World, user: Uuid) -> i64 {
    w.count(
        "SELECT count(*) FROM identity.api_keys WHERE user_id = $1 AND revoked_at IS NULL",
        user,
    )
    .await
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_key_is_shown_once_and_then_works() {
    let w = World::new().await;
    let tree = w.tree().await;
    let token = w.sign_in(&tree.reseller_admin).await;
    let body = with(
        &json!({"name": " Shop ", "networks": ["10.0.0.9/8", "2001:db8::1"],
        "permissions": ["domains:read", "customers:manage", "domains:read"]}),
    );
    let reply = create(&w, &token, body).await.expect(201);
    let (key, data) = (key_of(&reply), reply.data());
    assert!(key.starts_with("rm_live_"));
    assert_eq!(key.len(), 8 + 43);
    assert_eq!(data["name"], "Shop");
    assert_eq!(data["user_id"], json!(tree.reseller_admin.id));
    assert_eq!(
        data["permissions"],
        json!(["customers:manage", "domains:read"])
    );
    assert_eq!(data["networks"], json!(["10.0.0.0/8", "2001:db8::1/128"]));
    assert_eq!(data["prefix"].as_str().unwrap(), &key[..14]);
    assert_eq!(data["last_used_at"], Value::Null);

    get(&w, &key, DOMAINS).await.expect(200);
    get(&w, &key, "/api/v1/mailboxes")
        .await
        .expect_error(403, "FORBIDDEN");

    let list = get(&w, &token, KEYS).await.expect(200);
    assert_eq!(list.data().as_array().unwrap().len(), 1);
    assert!(list.data()[0]["last_used_at"].is_string());
    let secret = key.strip_prefix("rm_live_").unwrap();
    assert!(!list.body.to_string().contains(secret));
    // Nowhere in the database either.
    for table in ["identity.api_keys", "audit.audit_logs"] {
        let sql = format!("SELECT coalesce(string_agg(t::text, ' '), '') FROM {table} t");
        let text: String = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_one(&w.root)
            .await
            .unwrap();
        assert!(!text.is_empty() && !text.contains(secret), "{table}");
    }
    let id: Uuid = data["id"].as_str().unwrap().parse().unwrap();
    assert!(w.audited("api_key.created", id).await);
    // The owner hears of it, in case it was somebody else.
    let told: i64 =
        sqlx::query_scalar("SELECT count(*) FROM identity.outgoing_emails WHERE user_id = $1")
            .bind(tree.reseller_admin.id)
            .fetch_one(&w.root)
            .await
            .unwrap();
    assert_eq!(told, 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_last_use_is_noted_once_a_minute() {
    let w = World::new().await;
    let tree = w.tree().await;
    let key = w.api_key(tree.reseller_admin.id, &["domains:read"]).await;
    let used = async || -> Option<OffsetDateTime> {
        get(&w, &key, DOMAINS).await.expect(200);
        sqlx::query_scalar("SELECT last_used_at FROM identity.api_keys")
            .fetch_one(&w.root)
            .await
            .unwrap()
    };
    let first = used().await;
    assert!(first.is_some());
    assert_eq!(used().await, first);
    w.sql("UPDATE identity.api_keys SET last_used_at = now() - interval '61 seconds'")
        .await;
    assert!(used().await > first);
}

#[tokio::test]
#[ignore = "needs services"]
async fn wrong_input_creates_nothing() {
    let w = World::new().await;
    let tree = w.tree().await;
    let token = w.sign_in(&tree.reseller_admin).await;
    let field = async |changes: Value, field: &str| {
        w.reset_limits(tree.reseller_admin.id).await;
        let reply = create(&w, &token, with(&changes)).await;
        let reply = reply.expect_error(422, "VALIDATION_FAILED");
        let fields = &reply.body["error"]["fields"];
        assert!(fields[field].is_string(), "{changes}: {}", reply.body);
    };
    for name in ["", "  ", "a\nb", &"x".repeat(101)] {
        field(json!({"name": name}), "name").await;
    }
    field(json!({"permissions": []}), "permissions").await;
    for permission in Permission::ALL.iter().filter(|p| !p.for_api_keys()) {
        let permissions = json!(["domains:read", permission]);
        field(json!({"permissions": permissions}), "permissions").await;
    }
    let networks = |n: usize| (0..n).map(|i| format!("10.0.0.{i}")).collect::<Vec<_>>();
    for wrong in [
        vec!["nonsense".into()],
        vec!["10.0.0.0/33".into()],
        networks(21),
    ] {
        field(json!({"networks": wrong}), "networks").await;
    }
    for days in [-1, 0, 367] {
        field(json!({"expires_at": in_days(days)}), "expires_at").await;
    }
    w.reset_limits(tree.reseller_admin.id).await;
    for missing in ["expires_at", "password", "permissions", "name"] {
        let mut body = wanted(&["domains:read"]);
        body.as_object_mut().unwrap().remove(missing);
        create(&w, &token, body)
            .await
            .expect_error(422, "VALIDATION_FAILED");
    }
    // Allowed for keys, but not held by this user.
    create(&w, &token, wanted(&["resellers:manage"]))
        .await
        .expect_error(403, "FORBIDDEN");
    create(&w, &token, with(&json!({"password": "wrong-password-x"})))
        .await
        .expect_error(401, "INVALID_CREDENTIALS");
    assert_eq!(usable_keys(&w, tree.reseller_admin.id).await, 0);
}

#[test]
fn money_users_and_keys_are_never_for_keys() {
    let refused: BTreeSet<&str> = Permission::ALL
        .iter()
        .filter(|p| !p.for_api_keys())
        .map(|p| p.as_str())
        .collect();
    let expected = [
        "users:read",
        "users:manage",
        "users:support",
        "api-keys:manage",
        "billing:manage",
        "plans:manage",
        "wallets:manage",
        "mail-nodes:manage",
        "mail-queue:manage",
        "branding:manage",
        "support:access",
        "abuse:manage",
        "monitoring:read",
        "backups:read",
        "mail-log:read",
    ];
    assert_eq!(refused, expected.into());
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_second_factor_is_asked_for_where_there_is_one() {
    let w = World::new().await;
    let tree = w.tree().await;
    let token = w.sign_in(&tree.reseller_admin).await;
    let (token, secret) = w.enable_mfa(&token).await;
    create(&w, &token, wanted(&["domains:read"]))
        .await
        .expect_error(403, "FORBIDDEN");
    create(&w, &token, with(&json!({"code": "000000"})))
        .await
        .expect_error(422, "INVALID_CODE");
    create(&w, &token, with(&json!({"code": code(&secret, 0)})))
        .await
        .expect(201);
    assert_eq!(usable_keys(&w, tree.reseller_admin.id).await, 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn at_most_twenty_usable_keys_also_at_the_same_time() {
    let w = World::new().await;
    let tree = w.tree().await;
    let user = tree.reseller_admin.id;
    let token = w.sign_in(&tree.reseller_admin).await;
    for _ in 0..21 {
        w.api_key(user, &["domains:read"]).await;
    }
    // One expired and one revoked key do not count.
    w.sql(
        "UPDATE identity.api_keys SET expires_at = now()
             WHERE id = (SELECT id FROM identity.api_keys ORDER BY id LIMIT 1);
         UPDATE identity.api_keys SET revoked_at = now()
             WHERE id = (SELECT id FROM identity.api_keys ORDER BY id DESC LIMIT 1)",
    )
    .await;
    let attempts = futures_join((0..3).map(|_| create(&w, &token, wanted(&["domains:read"]))));
    let created = attempts.await;
    let created = created.iter().filter(|reply| reply.status == 201).count();
    assert_eq!(created, 1);
    create(&w, &token, wanted(&["domains:read"]))
        .await
        .expect_error(409, "CONFLICT");
}

#[tokio::test]
#[ignore = "needs services"]
async fn every_reason_to_refuse_a_key_looks_the_same() {
    let w = World::new().await;
    let tree = w.tree().await;
    with_api_access(&w, tree.customer).await;
    let key = w.api_key(tree.customer_admin.id, &["domains:read"]).await;
    let unknown = get(&w, &format!("rm_live_{}", "A".repeat(43)), DOMAINS)
        .await
        .expect_error(401, "UNAUTHENTICATED");
    for (reason, undo) in [
        (
            "UPDATE identity.api_keys SET expires_at = now()",
            "UPDATE identity.api_keys SET expires_at = now() + interval '1 day'",
        ),
        (
            "UPDATE identity.api_keys SET revoked_at = now()",
            "UPDATE identity.api_keys SET revoked_at = NULL",
        ),
        (
            "UPDATE identity.api_keys SET networks = '{192.0.2.7}'",
            "UPDATE identity.api_keys SET networks = '{}'",
        ),
        (
            "UPDATE identity.users SET status = 'blocked'",
            "UPDATE identity.users SET status = 'active'",
        ),
        (
            "UPDATE customer.customers SET status = 'suspended'",
            "UPDATE customer.customers SET status = 'active'",
        ),
        (
            "UPDATE reseller.resellers SET status = 'suspended' WHERE kind = 'master'",
            "UPDATE reseller.resellers SET status = 'active'",
        ),
        (
            "UPDATE billing.plans SET api_access = false",
            "UPDATE billing.plans SET api_access = true",
        ),
        (
            "UPDATE billing.subscriptions SET status = 'grace'",
            "UPDATE billing.subscriptions SET status = 'active'",
        ),
        (
            "DELETE FROM identity.role_permissions
             WHERE role = 'CUSTOMER_ADMIN' AND permission = 'api-keys:manage'",
            "INSERT INTO identity.role_permissions VALUES ('CUSTOMER_ADMIN', 'api-keys:manage')",
        ),
    ] {
        get(&w, &key, DOMAINS).await.expect(200);
        w.sql(reason).await;
        let reply = get(&w, &key, DOMAINS).await;
        assert_eq!(
            (reply.status, &reply.body),
            (unknown.status, &unknown.body),
            "{reason}"
        );
        // Not a different answer where keys are refused anyway.
        let reply = get(&w, &key, "/api/v1/me").await;
        assert_eq!(
            (reply.status, &reply.body),
            (unknown.status, &unknown.body),
            "{reason}"
        );
        w.sql(undo).await;
    }
    get(&w, &key, DOMAINS).await.expect(200);
    get(&w, &key, "/api/v1/me")
        .await
        .expect_error(403, "FORBIDDEN");
    get(&w, &format!("{key}x"), DOMAINS).await.expect(401);
    get(&w, "rm_live_", DOMAINS).await.expect(401);
}

/// A role that requires a second factor gets nowhere without one, also not with
/// a key.
#[tokio::test]
#[ignore = "needs services"]
async fn a_key_does_not_replace_the_second_factor() {
    let w = World::new().await;
    let tree = w.tree().await;
    let key = w.api_key(tree.master_admin.id, &["domains:read"]).await;
    get(&w, &key, DOMAINS).await.expect(401);
    w.sign_in(&tree.master_admin).await;
    get(&w, &key, DOMAINS).await.expect(200);
}

#[tokio::test]
#[ignore = "needs services"]
async fn networks_are_compared_with_the_real_address() {
    let w = World::new().await;
    let tree = w.tree().await;
    let key = w.api_key(tree.reseller_admin.id, &["domains:read"]).await;
    w.sql(
        "UPDATE identity.api_keys
         SET networks = '{198.51.100.7, 203.0.113.0/24, 2001:db8:1::/48}'",
    )
    .await;
    let from = async |peer: &str, forwarded: Option<&str>| {
        let mut call = w.get(DOMAINS).token(&key).from(peer.parse().unwrap());
        if let Some(address) = forwarded {
            call = call.header("x-forwarded-for", address);
        }
        call.send().await.status.as_u16()
    };
    assert_eq!(from("198.51.100.7", None).await, 200);
    assert_eq!(from("198.51.100.8", None).await, 401);
    assert_eq!(from("203.0.113.200", None).await, 200);
    assert_eq!(from("::ffff:203.0.113.200", None).await, 200);
    assert_eq!(from("2001:db8:1:5::9", None).await, 200);
    assert_eq!(from("2001:db8:2::9", None).await, 401);
    // 192.0.2.0/24 is our proxy; anybody else only claims an address.
    assert_eq!(from("192.0.2.1", Some("198.51.100.7")).await, 200);
    assert_eq!(from("192.0.2.1", Some("198.51.100.8")).await, 401);
    assert_eq!(from("198.51.100.8", Some("198.51.100.7")).await, 401);
}

#[tokio::test]
#[ignore = "needs services"]
async fn what_the_user_loses_the_key_loses_at_once() {
    let w = World::new().await;
    let tree = w.tree().await;
    let permissions = ["domains:read", "mailboxes:read"];
    let key = w.api_key(tree.reseller_admin.id, &permissions).await;
    get(&w, &key, DOMAINS).await.expect(200);
    w.sql(
        "DELETE FROM identity.role_permissions
         WHERE role = 'RESELLER_ADMIN' AND permission = 'domains:read'",
    )
    .await;
    get(&w, &key, DOMAINS).await.expect_error(403, "FORBIDDEN");
    get(&w, &key, "/api/v1/mailboxes").await.expect(200);

    // Staff cannot have keys, so the keys of a former administrator end.
    let master = w.sign_in(&tree.master_admin).await;
    let path = format!("/api/v1/users/{}/role", tree.reseller_admin.id);
    w.call("PUT", &path)
        .json(json!({"role": "RESELLER_STAFF"}))
        .token(&master)
        .send()
        .await
        .expect(200);
    get(&w, &key, "/api/v1/mailboxes").await.expect(401);
}

#[tokio::test]
#[ignore = "needs services"]
async fn keys_end_when_the_account_may_be_in_other_hands() {
    let w = World::new().await;
    let tree = w.tree().await;
    let master = w.sign_in(&tree.master_admin).await;
    let user = &tree.reseller_admin;
    let token = w.sign_in(user).await;
    let new_key = async || {
        let key = w.api_key(user.id, &["domains:read"]).await;
        get(&w, &key, DOMAINS).await.expect(200);
        key
    };

    // Ending sessions says nothing about the programs that use keys.
    let key = new_key().await;
    let reply = w
        .call("DELETE", "/api/v1/me/sessions?keep_current=true")
        .token(&token)
        .send()
        .await
        .expect(200);
    let token = reply.data()["sign_in"]["access_token"]
        .as_str()
        .unwrap()
        .to_owned();
    get(&w, &key, DOMAINS).await.expect(200);

    let second = "harbour-quilt-meadow-77";
    w.post(
        "/api/v1/me/password",
        json!({"current_password": PASSWORD, "password": second}),
    )
    .token(&token)
    .send()
    .await
    .expect(200);
    get(&w, &key, DOMAINS).await.expect(401);

    let key = new_key().await;
    w.deliver().await;
    w.post("/api/v1/auth/password/forgot", json!({"email": user.email}))
        .send()
        .await
        .expect(202);
    let link = link_token(&w.deliver().await[0], "reset-password");
    w.post(
        "/api/v1/auth/password/reset",
        json!({"token": link, "password": PASSWORD}),
    )
    .send()
    .await
    .expect(200);
    get(&w, &key, DOMAINS).await.expect(401);

    let act = async |what: &str| {
        let path = format!("/api/v1/users/{}/{what}", user.id);
        let reply = w.post(&path, json!({})).token(&master).send().await;
        assert!(reply.status.is_success(), "{what}: {}", reply.body);
    };
    let key = new_key().await;
    act("mfa/reset").await;
    get(&w, &key, DOMAINS).await.expect(401);

    // A restored user starts without keys.
    let key = new_key().await;
    act("block").await;
    act("restore").await;
    get(&w, &key, DOMAINS).await.expect(401);

    let noted: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit.audit_logs
         WHERE resource_id = $1 AND detail ->> 'api_keys_revoked' = '1'",
    )
    .bind(user.id)
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert_eq!(noted, 4);
}

#[tokio::test]
#[ignore = "needs services"]
async fn customers_need_a_plan_with_api_access() {
    let w = World::new().await;
    let tree = w.tree().await;
    let token = w.sign_in(&tree.customer_admin).await;
    // Without a subscription, also not with the limits from before.
    create(&w, &token, wanted(&["domains:read"]))
        .await
        .expect_error(403, "FORBIDDEN");
    subscription(&w, tree.customer).await;
    create(&w, &token, wanted(&["domains:read"]))
        .await
        .expect_error(403, "FORBIDDEN");
    w.sql("UPDATE billing.plans SET api_access = true").await;
    let reply = create(&w, &token, wanted(&["domains:read"]))
        .await
        .expect(201);
    get(&w, &key_of(&reply), DOMAINS).await.expect(200);
}

#[tokio::test]
#[ignore = "needs services"]
async fn administrators_manage_the_keys_of_their_users_only() {
    let w = World::new().await;
    let tree = w.tree().await;
    let token = w.sign_in(&tree.reseller_admin).await;
    let colleague = w
        .user(Home::Reseller(tree.reseller), "RESELLER_ADMIN")
        .await;
    let users = [
        &tree.reseller_admin,
        &colleague,
        &tree.customer_admin,
        &tree.master_admin,
        &tree.sibling_admin,
    ];
    for user in users {
        w.api_key(user.id, &["domains:read"]).await;
    }
    let id_of = async |user: Uuid| -> String {
        sqlx::query_scalar("SELECT id::text FROM identity.api_keys WHERE user_id = $1")
            .bind(user)
            .fetch_one(&w.root)
            .await
            .unwrap()
    };
    let own = id_of(tree.reseller_admin.id).await;
    let list = get(&w, &token, KEYS).await.expect(200);
    assert_eq!(ids(&list), [own].into());

    let check = async || {
        for user in [&tree.master_admin, &tree.sibling_admin] {
            get(&w, &token, &format!("{KEYS}?user={}", user.id))
                .await
                .expect_error(404, "NOT_FOUND");
            revoke(&w, &token, &id_of(user.id).await)
                .await
                .expect_error(404, "NOT_FOUND");
            assert_eq!(usable_keys(&w, user.id).await, 1);
        }
    };
    check().await;
    // The conditions of the queries hold without the row policies.
    w.sql(
        "ALTER TABLE identity.api_keys DISABLE ROW LEVEL SECURITY;
         ALTER TABLE identity.users DISABLE ROW LEVEL SECURITY",
    )
    .await;
    check().await;
    w.sql(
        "ALTER TABLE identity.api_keys ENABLE ROW LEVEL SECURITY;
         ALTER TABLE identity.users ENABLE ROW LEVEL SECURITY",
    )
    .await;
    // And the row policies hold without the queries.
    let mut tx = w.app.begin().await.unwrap();
    sqlx::query("SELECT set_config('app.scope', 'reseller:' || $1, true)")
        .bind(tree.reseller.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    let visible: i64 = sqlx::query_scalar("SELECT count(*) FROM identity.api_keys")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(visible, 3);
    drop(tx);

    for user in [&colleague, &tree.customer_admin] {
        let id = id_of(user.id).await;
        let list = get(&w, &token, &format!("{KEYS}?user={}", user.id))
            .await
            .expect(200);
        assert_eq!(ids(&list), [id.clone()].into());
        for _ in 0..2 {
            revoke(&w, &token, &id).await.expect(204);
        }
        assert_eq!(usable_keys(&w, user.id).await, 0);
        let entries = w
            .count(
                "SELECT count(*) FROM audit.audit_logs
                 WHERE action = 'api_key.revoked' AND resource_id = $1",
                id.parse().unwrap(),
            )
            .await;
        assert_eq!(entries, 1);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_audit_log_names_the_key_to_whoever_may_see_the_actor() {
    let w = World::new().await;
    let tree = w.tree().await;
    let (above, below) = (
        w.sign_in(&tree.reseller_admin).await,
        w.sign_in(&tree.customer_admin).await,
    );
    let key = w.api_key(tree.reseller_admin.id, &["domains:manage"]).await;
    let id: Uuid = sqlx::query_scalar("SELECT id FROM identity.api_keys")
        .fetch_one(&w.root)
        .await
        .unwrap();
    let add = async |credential: &str, name: &str| {
        w.post(DOMAINS, json!({"customer": tree.customer, "name": name}))
            .token(credential)
            .send()
            .await
            .expect(201)
    };
    add(&key, "with-key.example").await;
    add(&above, "with-session.example").await;
    let path = "/api/v1/audit-logs?action=domain.added";
    let details = async |token: &str| -> Vec<Value> {
        let reply = get(&w, token, path).await.expect(200);
        let entries = reply.data().as_array().unwrap().iter();
        entries
            .map(|entry| entry["detail"]["api_key_id"].clone())
            .collect()
    };
    assert_eq!(details(&above).await, [Value::Null, json!(id)]);
    assert_eq!(details(&below).await, [Value::Null, Value::Null]);
}

/// A new mailbox is empty, so its first password opens nothing. A new password
/// for an existing one would open somebody's mail.
#[tokio::test]
#[ignore = "needs services"]
async fn a_key_creates_mailboxes_but_does_not_change_passwords() {
    let w = World::new().await;
    let tree = w.tree().await;
    let node = w.check_node().await;
    let domain = active_domain(&w, tree.customer, node).await;
    let name: String = sqlx::query_scalar("SELECT name FROM mail.domains WHERE id = $1")
        .bind(domain)
        .fetch_one(&w.root)
        .await
        .unwrap();
    let key = w
        .api_key(tree.reseller_admin.id, &["mailboxes:manage"])
        .await;
    let created = w
        .post(
            "/api/v1/mailboxes",
            json!({"address": format!("anna@{name}"), "password": PASSWORD}),
        )
        .token(&key)
        .send()
        .await
        .expect(202);
    let id = created.data()["id"].as_str().unwrap();
    let path = format!("/api/v1/mailboxes/{id}/password");
    let body = json!({"password": "harbour-quilt-meadow-77"});
    w.post(&path, body)
        .token(&key)
        .send()
        .await
        .expect_error(403, "FORBIDDEN");
}

#[tokio::test]
#[ignore = "needs services"]
async fn guessing_is_limited_by_address_and_use_by_key() {
    let w = World::new().await;
    let tree = w.tree().await;
    let key = w.api_key(tree.reseller_admin.id, &["domains:read"]).await;
    let other = w.api_key(tree.reseller_admin.id, &["domains:read"]).await;
    let ended = w.api_key(tree.reseller_admin.id, &["domains:read"]).await;
    w.sql(
        "UPDATE identity.api_keys SET expires_at = now()
         WHERE id = (SELECT id FROM identity.api_keys ORDER BY id DESC LIMIT 1)",
    )
    .await;
    // An expired key is no guess: others on the same server go on.
    for _ in 0..35 {
        get(&w, &ended, DOMAINS).await.expect(401);
    }
    get(&w, &key, DOMAINS).await.expect(200);

    let stranger = crate::world::random_ip();
    for n in 0..30 {
        let wrong = format!("rm_live_{n}");
        w.get(DOMAINS)
            .token(&wrong)
            .from(stranger)
            .send()
            .await
            .expect(401);
    }
    for credential in ["rm_live_x", &key] {
        let reply = w.get(DOMAINS).token(credential).from(stranger).send().await;
        let reply = reply.expect_error(429, "RATE_LIMITED");
        assert!(reply.headers.contains_key("retry-after"));
    }
    get(&w, &key, DOMAINS).await.expect(200);

    // Any route counts. The two uses above count as well.
    for _ in 2..300 {
        get(&w, &key, "/api/v1/me").await.expect(403);
    }
    get(&w, &key, DOMAINS)
        .await
        .expect_error(429, "RATE_LIMITED");
    get(&w, &other, DOMAINS).await.expect(200);
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_key_is_not_in_the_log() {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let w = World::new().await;
    let tree = w.tree().await;
    let token = w.sign_in(&tree.reseller_admin).await;
    // Tests on other threads, which have no log, may have switched places off
    // that log something. The first round finds them all, the second has them on.
    let mut keys = Vec::new();
    for _ in 0..2 {
        tracing::callsite::rebuild_interest_cache();
        log.0.lock().unwrap().clear();
        let reply = create(&w, &token, wanted(&["domains:read"])).await;
        let key = key_of(&reply.expect(201));
        get(&w, &key, DOMAINS).await.expect(200);
        get(&w, &key, "/api/v1/me").await.expect(403);
        w.sql("UPDATE identity.api_keys SET revoked_at = now()")
            .await;
        get(&w, &key, DOMAINS).await.expect(401);
        keys.push(key);
    }
    let key = &keys[1];
    let text = String::from_utf8_lossy(&log.0.lock().unwrap()).into_owned();
    assert!(text.contains("/api/v1/api-keys"), "nothing was logged");
    // Not even a part that is long enough to help.
    assert!(!text.contains(&key[..20]) && !text.contains(&key[20..]));
}
