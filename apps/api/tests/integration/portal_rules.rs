//! What a company asks of its people when they sign in to a portal.

use std::{
    collections::{HashMap, hash_map::Entry},
    net::IpAddr,
};

use resellermail_notifications::Message;
use resellermail_users::remind_of_two_step;
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::{
    api_keys::with_api_access,
    world::{Home, PASSWORD, Reply, Tree, User, World},
};

const NETWORK: &str = "NETWORK_NOT_ALLOWED";
/// In no network of these tests.
const ELSEWHERE: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(198, 51, 100, 77));

fn in_days(days: i64) -> String {
    let time = OffsetDateTime::now_utc() + Duration::days(days);
    time.format(&Rfc3339).unwrap()
}

fn required(days: i64) -> Value {
    json!({"required_from": in_days(days)})
}

fn of_customer(id: Uuid) -> String {
    format!("/api/v1/customers/{id}/sign-in-rules/portal")
}

fn of_reseller(id: Uuid) -> String {
    format!("/api/v1/resellers/{id}/sign-in-rules/portal")
}

async fn put(w: &World, token: &str, path: &str, two_step: Value, networks: Value) -> Reply {
    let body = json!({"two_step": two_step, "networks": networks});
    w.call("PUT", path).token(token).json(body).send().await
}

async fn show(w: &World, token: &str, path: &str) -> Value {
    let shown = w.get(path).token(token).send().await;
    shown.expect(200).data().clone()
}

/// Whoever this is asks for the own account, from an address.
async fn me(w: &World, token: &str, ip: IpAddr) -> Reply {
    w.get("/api/v1/me").token(token).from(ip).send().await
}

async fn login_from(w: &World, user: &User, password: &str, ip: IpAddr) -> Reply {
    let body = json!({"email": user.email, "password": password});
    w.post("/api/v1/auth/login", body).from(ip).send().await
}

async fn last_outcome(w: &World, user: &User) -> String {
    sqlx::query_scalar(
        "SELECT outcome FROM identity.login_history WHERE user_id = $1 ORDER BY id DESC LIMIT 1",
    )
    .bind(user.id)
    .fetch_one(&w.root)
    .await
    .unwrap()
}

async fn world() -> (World, Tree) {
    let w = World::new().await;
    let tree = w.tree().await;
    with_api_access(&w, tree.customer).await;
    (w, tree)
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_network_list_shuts_out_sessions_sign_ins_and_keys_from_elsewhere() {
    let (w, t) = world().await;
    let admin = w.sign_in(&t.customer_admin).await;
    let staff = w.sign_in_reply(&t.customer_staff).await;
    let key = w.api_key(t.customer_admin.id, &["domains:read"]).await;
    let path = of_customer(t.customer);
    let domains = async |ip: IpAddr| {
        let call = w.get("/api/v1/domains").token(&key).from(ip);
        call.send().await
    };
    me(&w, &staff.token(), ELSEWHERE).await.expect(200);
    domains(ELSEWHERE).await.expect(200);

    let networks = json!([w.ip.to_string(), "2001:db8::/32"]);
    let saved = put(&w, &admin, &path, json!("optional"), networks).await;
    let saved = saved.expect(200);
    assert_eq!(saved.data()["covers_you"], true);
    assert_eq!(saved.data()["your_address"], json!(w.ip.to_string()));
    assert_eq!(saved.data()["networks"].as_array().unwrap().len(), 2);
    assert_eq!(saved.data()["two_step"], "optional");
    assert!(w.audited("sign_in_rules.portal_changed", t.customer).await);

    // The open session, at its next request, and its next token.
    me(&w, &staff.token(), ELSEWHERE)
        .await
        .expect_error(401, NETWORK);
    me(&w, &staff.token(), w.ip).await.expect(200);
    let cookie = staff.cookie().unwrap();
    let refresh = async |ip: IpAddr| {
        w.call("POST", "/api/v1/auth/refresh")
            .header("cookie", &format!("__Host-rm_refresh={cookie}"))
            .header("origin", crate::world::PORTAL)
            .from(ip)
            .send()
            .await
    };
    refresh(ELSEWHERE).await.expect_error(401, NETWORK);
    // Not used up by that, even long after.
    w.sql("UPDATE identity.refresh_tokens SET used_at = used_at - interval '1 hour'")
        .await;
    refresh(w.ip).await.expect(200);

    // The key: the same answer as for any other that does not work.
    let refused = domains(ELSEWHERE)
        .await
        .expect_error(401, "UNAUTHENTICATED");
    assert!(refused.body.to_string().contains("API key"));
    domains(w.ip).await.expect(200);

    // Only the right password learns of the rule.
    let user = &t.customer_staff;
    login_from(&w, user, "not the password", ELSEWHERE)
        .await
        .expect_error(401, "INVALID_CREDENTIALS");
    assert_eq!(last_outcome(&w, user).await, "wrong_password");
    let before = w
        .count(
            "SELECT count(*) FROM identity.user_sessions WHERE user_id = $1",
            user.id,
        )
        .await;
    w.sql("DELETE FROM identity.attempt_delays").await;
    login_from(&w, user, PASSWORD, ELSEWHERE)
        .await
        .expect_error(401, NETWORK);
    assert_eq!(last_outcome(&w, user).await, "wrong_network");
    let after = w
        .count(
            "SELECT count(*) FROM identity.user_sessions WHERE user_id = $1",
            user.id,
        )
        .await;
    assert_eq!(before, after, "a session was made");
    login_from(&w, user, PASSWORD, w.ip).await.expect(200);

    // Signing out works everywhere: the session may be open on a strange computer.
    let left = w.sign_in_reply(user).await.token();
    let out = w.post("/api/v1/auth/logout", json!({})).token(&left);
    out.from(ELSEWHERE).send().await.expect(204);
    me(&w, &left, w.ip)
        .await
        .expect_error(401, "UNAUTHENTICATED");

    // A forged header is not where somebody is.
    let forged = w.get("/api/v1/me").token(&staff.token()).from(ELSEWHERE);
    let forged = forged.header("x-forwarded-for", &format!("{}, {ELSEWHERE}", w.ip));
    forged.send().await.expect_error(401, NETWORK);

    // Nobody above or beside the customer.
    for user in [&t.reseller_admin, &t.reseller_staff, &t.master_admin] {
        let token = w.sign_in(user).await;
        me(&w, &token, ELSEWHERE).await.expect(200);
    }
    let other = w.sign_in(&t.sibling_customer_admin).await;
    me(&w, &other, ELSEWHERE).await.expect(200);

    // The key has networks of its own as well: both must fit.
    w.sql("UPDATE identity.api_keys SET networks = '{198.51.100.0/24}'")
        .await;
    domains(w.ip).await.expect(401);
    domains(ELSEWHERE).await.expect(401);
}

#[tokio::test]
#[ignore = "needs services"]
async fn nobody_shuts_themselves_out() {
    let (w, t) = world().await;
    let admin = w.sign_in(&t.customer_admin).await;
    let path = of_customer(t.customer);
    let save = async |networks: Value| put(&w, &admin, &path, json!("optional"), networks).await;
    let own = w.ip.to_string();
    let refused = save(json!(["198.51.100.0/24"])).await;
    let refused = refused.expect_error(422, "VALIDATION_FAILED");
    assert!(refused.body["error"]["fields"]["networks"].is_string());
    for wrong in [
        json!([own, "0.0.0.0/0"]),
        json!([own, "::/0"]),
        json!([own, "office"]),
        json!([own, "::ffff:192.0.2.1"]),
    ] {
        save(wrong.clone()).await.expect(422);
    }
    let mut many: Vec<_> = (0..20).map(|n| format!("192.0.2.{n}")).collect();
    many.push(own.clone());
    save(json!(many)).await.expect(422);
    assert_eq!(show(&w, &admin, &path).await["networks"], json!([]));

    // Somebody from above does not come from the customer's office, and can help.
    let above = w.sign_in(&t.reseller_admin).await;
    put(
        &w,
        &above,
        &path,
        json!("optional"),
        json!(["198.51.100.0/24"]),
    )
    .await
    .expect(200);
    me(&w, &admin, w.ip).await.expect_error(401, NETWORK);
    let shown = show(&w, &above, &path).await;
    assert_eq!(shown["covers_you"], false);
    put(&w, &above, &path, json!("optional"), json!([]))
        .await
        .expect(200);
    me(&w, &admin, w.ip).await.expect(200);

    // The own company of a reseller counts the same way.
    put(
        &w,
        &above,
        &of_reseller(t.reseller),
        json!("optional"),
        json!(["198.51.100.0/24"]),
    )
    .await
    .expect(422);
}

#[tokio::test]
#[ignore = "needs services"]
async fn from_the_day_on_everybody_needs_two_step_sign_in() {
    let (w, t) = world().await;
    let admin = w.sign_in(&t.customer_admin).await;
    let staff = w.sign_in(&t.customer_staff).await;
    let key = w.api_key(t.customer_admin.id, &["domains:read"]).await;
    let path = of_customer(t.customer);
    put(&w, &admin, &path, required(31), json!([]))
        .await
        .expect_error(422, "VALIDATION_FAILED");
    let saved = put(&w, &admin, &path, required(29), json!([])).await;
    let saved = saved.expect(200);
    assert_eq!(saved.data()["people"], 2);
    assert_eq!(saved.data()["without_two_step"], 2);
    // Before the day: only a notice.
    let own = me(&w, &staff, w.ip).await.expect(200);
    assert_eq!(own.data()["stage"], "active");
    assert_eq!(own.data()["mfa_required"], false);
    assert_eq!(
        own.data()["two_step_required_from"],
        saved.data()["two_step"]["required_from"]
    );
    w.get("/api/v1/domains")
        .token(&key)
        .send()
        .await
        .expect(200);

    // The day comes, for open sessions, keys and new sign-ins.
    w.sql("UPDATE customer.sign_in_rules SET portal_two_step_from = now() - interval '1 second'")
        .await;
    let own = me(&w, &staff, w.ip).await.expect(200);
    assert_eq!(own.data()["stage"], "mfa_setup");
    assert_eq!(own.data()["mfa_required"], true);
    assert_eq!(own.data()["two_step_required_from"], Value::Null);
    assert_eq!(own.data()["permissions"], json!([]));
    for path in ["/api/v1/domains", "/api/v1/me/sessions"] {
        w.get(path)
            .token(&admin)
            .send()
            .await
            .expect_error(403, "MFA_REQUIRED");
    }
    put(&w, &admin, &path, json!("optional"), json!([]))
        .await
        .expect_error(403, "MFA_REQUIRED");
    w.get("/api/v1/domains")
        .token(&key)
        .send()
        .await
        .expect(401);
    let again = w.login(&t.customer_staff.email, PASSWORD).await.expect(200);
    assert_eq!(again.data()["stage"], "mfa_setup");

    // They set it up, in the open session or at the sign-in, and go on.
    let (admin, secret) = w.enable_mfa(&admin).await;
    show(&w, &admin, &path).await;
    w.sign_in(&t.customer_staff).await;
    w.get("/api/v1/domains")
        .token(&key)
        .send()
        .await
        .expect(200);
    let off = json!({"password": PASSWORD, "code": crate::world::code(&secret, 0)});
    let off = w.post("/api/v1/me/mfa/disable", off).token(&admin);
    let off = off.send().await.expect_error(403, "FORBIDDEN");
    assert!(off.body.to_string().contains("Your company"));
    assert_eq!(show(&w, &admin, &path).await["without_two_step"], 0);

    // Nobody above or beside it, and a time that has passed stays what it was.
    let above = w.sign_in(&t.reseller_admin).await;
    let shown = me(&w, &above, w.ip).await.expect(200);
    assert_eq!(shown.data()["mfa_required"], false);
    let since = show(&w, &admin, &path).await["two_step"].clone();
    put(&w, &admin, &path, required(-3), json!([]))
        .await
        .expect(200);
    assert_eq!(show(&w, &admin, &path).await["two_step"], since);
}

#[tokio::test]
#[ignore = "needs services"]
async fn only_administrators_of_the_company_and_those_above_change_its_rules() {
    let (w, t) = world().await;
    let mut tokens = HashMap::new();
    // Staff with the permission to manage people is no administrator.
    w.sql_with(format!(
        "INSERT INTO identity.user_permissions (user_id, role, tenant_kind, permission, granted_by)
         VALUES ('{0}', 'RESELLER_STAFF', 'reseller', 'users:manage', '{1}')",
        t.reseller_staff.id, t.reseller_admin.id
    ))
    .await;
    for (user, path, status) in [
        (&t.customer_admin, of_customer(t.customer), 200),
        (&t.customer_staff, of_customer(t.customer), 403),
        (&t.reseller_admin, of_customer(t.customer), 200),
        (&t.reseller_staff, of_customer(t.customer), 200),
        (&t.master_admin, of_customer(t.customer), 200),
        (&t.sibling_admin, of_customer(t.customer), 404),
        (&t.sibling_customer_admin, of_customer(t.customer), 404),
        (&t.customer_admin, of_reseller(t.reseller), 404),
        (&t.reseller_staff, of_reseller(t.reseller), 403),
        (&t.reseller_admin, of_reseller(t.reseller), 200),
        (&t.reseller_admin, of_reseller(t.master), 404),
        (&t.sibling_admin, of_reseller(t.reseller), 404),
        (&t.master_admin, of_reseller(t.reseller), 200),
        (&t.master_admin, of_reseller(t.master), 200),
    ] {
        // Once each: with a second factor, a later sign-in needs a code.
        if let Entry::Vacant(first) = tokens.entry(user.id) {
            first.insert(w.sign_in(user).await);
        }
        let token = &tokens[&user.id];
        let reply = put(&w, token, &path, json!("optional"), json!([])).await;
        assert_eq!(reply.status, status, "{} {path}", user.role);
    }
    // Without the own password nothing is saved, and with a key never.
    let path = of_customer(t.customer);
    let alone = w.sign_in_reply(&t.customer_admin).await.token();
    put(&w, &alone, &path, required(3), json!([]))
        .await
        .expect_error(403, "CONFIRMATION_NEEDED");
    let body = json!({"two_step": required(3), "networks": [], "confirm": {"password": PASSWORD}});
    let call = w.call("PUT", &path).token(&alone).json(body);
    call.send().await.expect(200);
    let key = w.api_key(t.customer_admin.id, &["domains:read"]).await;
    for call in [w.get(&path), w.call("PUT", &path)] {
        call.token(&key).send().await.expect(403);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_reseller_has_rules_for_its_own_people_only() {
    let (w, t) = world().await;
    let people = [
        &t.reseller_admin,
        &t.master_admin,
        &t.sibling_admin,
        &t.customer_admin,
    ];
    let mut tokens = Vec::new();
    for user in people {
        tokens.push(w.sign_in(user).await);
    }
    let master = tokens[1].clone();
    w.deliver().await;
    w.sql("INSERT INTO reseller.support_contacts (reseller_id, email, phone) SELECT id, 'help@seller.test', '+91 33 4000 1234' FROM reseller.resellers")
        .await;
    let networks = json!(["192.0.2.0/24"]);
    put(&w, &master, &of_reseller(t.reseller), required(0), networks)
        .await
        .expect(200);
    for (user, token) in people.iter().zip(&tokens) {
        let reply = me(&w, token, w.ip).await;
        if user.id == t.reseller_admin.id {
            let reply = reply.expect_error(401, NETWORK);
            // The only administrator can ask nobody in the own company.
            let said = reply.body.to_string();
            assert!(
                said.contains("(help@seller.test, +91 33 4000 1234)"),
                "{said}"
            );
        } else {
            reply.expect(200);
        }
    }
    // Its administrators are told who it was, and staff is not.
    let sent = w.deliver().await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].to, t.reseller_admin.email);
    for part in [
        "Your provider changed",
        "192.0.2.0/24",
        "required for everybody",
        "(help@seller.test, +91 33 4000 1234)",
        "does not open where you are now",
    ] {
        assert!(sent[0].text.contains(part), "{part}: {}", sent[0].text);
    }
    // The same again is no change. By themselves they need no email.
    let entries = "SELECT count(*) FROM audit.audit_logs WHERE resource_id = $1
                   AND action = 'sign_in_rules.portal_changed'";
    assert_eq!(w.count(entries, t.reseller).await, 1);
    let shown = show(&w, &master, &of_reseller(t.reseller)).await;
    let (two_step, networks) = (shown["two_step"].clone(), shown["networks"].clone());
    put(&w, &master, &of_reseller(t.reseller), two_step, networks)
        .await
        .expect(200);
    assert_eq!(w.count(entries, t.reseller).await, 1);
    put(
        &w,
        &master,
        &of_reseller(t.master),
        json!("optional"),
        json!([w.ip.to_string()]),
    )
    .await
    .expect(200);
    assert_eq!(w.deliver().await.len(), 0);
}

#[tokio::test]
#[ignore = "needs services"]
async fn people_without_two_step_sign_in_are_reminded_twice() {
    let (w, t) = world().await;
    let admin = w.sign_in(&t.customer_admin).await;
    w.enable_mfa(&w.sign_in(&t.customer_admin).await).await;
    let blocked = w.user(Home::Customer(t.customer), "CUSTOMER_STAFF").await;
    w.sql_with(format!(
        "UPDATE identity.users SET status = 'blocked', blocked_rank = 100 WHERE id = '{}'",
        blocked.id
    ))
    .await;
    let path = of_customer(t.customer);
    let above = w.sign_in(&t.reseller_admin).await;
    let reminded = async || -> Vec<Message> {
        while remind_of_two_step(w.auth.emails()).await.unwrap() {}
        let sent = w.deliver().await;
        let about = |message: &Message| message.subject.starts_with("Set up two-step");
        sent.into_iter().filter(about).collect()
    };
    let left = async |time: &str| {
        w.sql_with(format!(
            "UPDATE customer.sign_in_rules SET portal_two_step_from = now() + interval '{time}'"
        ))
        .await;
    };
    drop(admin);
    put(&w, &above, &path, required(20), json!([]))
        .await
        .expect(200);
    assert_eq!(reminded().await.len(), 0);
    left("6 days").await;
    let sent = reminded().await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].to, t.customer_staff.email);
    assert!(
        sent[0].text.contains("/account/security"),
        "{}",
        sent[0].text
    );
    left("2 days").await;
    assert_eq!(reminded().await.len(), 0);
    // Two workers at the same moment.
    left("23 hours").await;
    let emails = w.auth.emails();
    let (a, b) = tokio::join!(remind_of_two_step(emails), remind_of_two_step(emails));
    assert!(a.unwrap() || b.unwrap());
    assert_eq!(reminded().await.len(), 1);
    assert_eq!(reminded().await.len(), 0);
    left("-1 hours").await;
    assert_eq!(reminded().await.len(), 0);

    // Another day has reminders of its own, and one that is near needs only the last.
    put(&w, &above, &path, json!("optional"), json!([]))
        .await
        .expect(200);
    let soon = OffsetDateTime::now_utc() + Duration::hours(12);
    let soon = json!({"required_from": soon.format(&Rfc3339).unwrap()});
    put(&w, &above, &path, soon, json!([])).await.expect(200);
    assert_eq!(reminded().await.len(), 1);
    assert_eq!(reminded().await.len(), 0);
}

#[tokio::test]
#[ignore = "needs services"]
async fn everybody_who_sees_a_person_sees_the_last_sign_in() {
    let (w, t) = world().await;
    let admin = w.sign_in(&t.reseller_admin).await;
    let path = format!("/api/v1/users/{}", t.customer_staff.id);
    let shown = show(&w, &admin, &path).await;
    assert_eq!(shown["last_sign_in_at"], Value::Null);
    // A wrong password is no sign-in.
    w.login(&t.customer_staff.email, "not the password").await;
    assert_eq!(
        show(&w, &admin, &path).await["last_sign_in_at"],
        Value::Null
    );
    w.sql("DELETE FROM identity.attempt_delays").await;
    w.sign_in(&t.customer_staff).await;
    let at = show(&w, &admin, &path).await["last_sign_in_at"].clone();
    assert!(at.is_string());
    let list = format!("/api/v1/users?customer={}", t.customer);
    let all = show(&w, &admin, &list).await;
    let of = |user: &User| {
        let mut all = all.as_array().unwrap().iter();
        let id = json!(user.id);
        all.find(|one| one["id"] == id).unwrap()["last_sign_in_at"].clone()
    };
    assert_eq!(of(&t.customer_staff), at);
    assert_eq!(of(&t.customer_admin), Value::Null);
}

/// Every request reads the session with these rules. A plan that PostgreSQL thinks is expensive
/// is compiled first, for some hundred milliseconds.
#[tokio::test]
#[ignore = "needs services"]
async fn reading_the_rules_is_a_small_thing_for_the_planner() {
    let (w, t) = world().await;
    let sql = format!(
        "EXPLAIN (FORMAT JSON) SELECT * FROM identity.users u
         LEFT JOIN LATERAL identity.portal_rules(u.reseller_id, u.customer_id) r ON true
         WHERE u.id = '{}'",
        t.customer_admin.id
    );
    let plan: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .fetch_one(&w.root)
        .await
        .unwrap();
    assert_eq!(plan[0]["Plan"]["Plan Rows"], 1, "{plan}");
}
