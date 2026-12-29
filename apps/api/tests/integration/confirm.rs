//! The own password once more before something that a stolen session must not do.

use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    api_keys::with_api_access,
    mailboxes::with_mailbox,
    world::{Home, PASSWORD, Reply, World, code, random_ip},
};

const NEEDED: &str = "CONFIRMATION_NEEDED";

async fn send(w: &World, token: &str, (method, path, body): &(&str, String, Value)) -> Reply {
    let mut call = w.call(method, &format!("/api/v1{path}")).token(token);
    if !body.is_null() {
        call = call.json(body.clone());
    }
    call.send().await
}

fn with(request: &(&'static str, String, Value), confirm: Value) -> (&'static str, String, Value) {
    let (method, path, mut body) = request.clone();
    if body.is_null() {
        body = json!({});
    }
    body["confirm"] = confirm;
    (method, path, body)
}

/// The names of the fields that are missing or wrong.
#[track_caller]
fn asked(reply: Reply) -> Vec<String> {
    let reply = reply.expect_error(403, NEEDED);
    let fields = reply.body["error"]["fields"].as_object().unwrap();
    fields.keys().cloned().collect()
}

/// Everything that asks for it, in an order in which each still works.
async fn requests(w: &World, customer: Uuid, anna: Uuid) -> Vec<(&'static str, String, Value)> {
    let staff = w.user(Home::Customer(customer), "CUSTOMER_STAFF").await.id;
    let grant = json!({"permissions": ["mailboxes:read"]});
    let reset = json!({"password": "harbour-quilt-meadow-77", "remove_two_step": true});
    let friend = json!({"email": "x@other.test", "display_name": "X", "role": "CUSTOMER_ADMIN",
        "tenant": {"kind": "customer", "id": customer}});
    vec![
        // An administrator of the visitor's own is as lasting as a role.
        ("POST", "/users".into(), friend),
        ("PUT", format!("/users/{staff}/permissions"), grant),
        ("POST", format!("/users/{staff}/mfa/reset"), Value::Null),
        (
            "PUT",
            format!("/users/{staff}/role"),
            json!({"role": "CUSTOMER_ADMIN"}),
        ),
        ("POST", format!("/mailboxes/{anna}/password"), reset),
        (
            "POST",
            format!("/mailboxes/{anna}/invitation"),
            json!({"link": true}),
        ),
        // Whose address that is, nobody knows.
        (
            "POST",
            format!("/mailboxes/{anna}/invitation"),
            json!({"email": "x@other.test"}),
        ),
        (
            "PUT",
            format!("/customers/{customer}/sign-in-rules/countries"),
            json!({"warnings": false}),
        ),
    ]
}

/// What somebody could have changed.
async fn state(w: &World) -> String {
    sqlx::query_scalar(
        "SELECT concat((SELECT count(*) FROM audit.audit_logs WHERE action NOT LIKE 'session.%'),
             (SELECT string_agg(password_hash, ',' ORDER BY id) FROM mail.mailboxes),
             (SELECT string_agg(role, ',' ORDER BY user_id) FROM identity.user_roles),
             (SELECT count(*) FROM mail.mailbox_links), (SELECT count(*) FROM mail.handovers))",
    )
    .fetch_one(&w.root)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_session_alone_changes_no_password_role_or_second_factor() {
    let (w, customer, anna) = with_mailbox().await;
    let boss = w.user(Home::Customer(customer), "CUSTOMER_ADMIN").await;
    let token = w.sign_in_reply(&boss).await.token();
    let all = requests(&w, customer, anna).await;
    let before = state(&w).await;
    for request in &all {
        let fields = asked(send(&w, &token, request).await);
        assert_eq!(fields, ["password"], "{request:?}");
        let wrong = with(request, json!({"password": "not my password"}));
        // Each wrong one counts, and after a few there is a pause.
        w.sql("DELETE FROM identity.attempt_delays").await;
        assert_eq!(asked(send(&w, &token, &wrong).await), ["password"]);
        // Somebody who reads the message of a field does not find the password there.
        let odd = with(request, json!({"password": PASSWORD, "pin": "1"}));
        send(&w, &token, &odd).await.expect(422);
    }
    assert_eq!(state(&w).await, before, "something was changed");
    w.sql("DELETE FROM identity.attempt_delays").await;

    // Entered once, it counts for the others as well.
    let first = with(&all[0], json!({"password": PASSWORD}));
    let reply = send(&w, &token, &first).await;
    assert!(reply.status.is_success(), "{}", reply.body);
    for request in &all[1..] {
        let reply = send(&w, &token, request).await;
        assert!(reply.status.is_success(), "{request:?}: {}", reply.body);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_confirmation_ends_after_ten_minutes_and_with_the_session() {
    let (w, customer, anna) = with_mailbox().await;
    let boss = w.user(Home::Customer(customer), "CUSTOMER_ADMIN").await;
    let token = w.sign_in_reply(&boss).await.token();
    let reset = json!({"password": "harbour-quilt-meadow-77"});
    let reset = ("POST", format!("/mailboxes/{anna}/password"), reset);
    let given = with(&reset, json!({"password": PASSWORD}));
    send(&w, &token, &given).await.expect(202);
    w.set_confirmed(&token, "now() - interval '9 minutes'")
        .await;
    send(&w, &token, &reset).await.expect(202);
    for (at, why) in [
        ("now() - interval '601 seconds'", "it is over"),
        ("now() + interval '1 hour'", "the clock was wrong then"),
    ] {
        w.set_confirmed(&token, at).await;
        assert_eq!(asked(send(&w, &token, &reset).await), ["password"], "{why}");
    }
    send(&w, &token, &given).await.expect(202);
    // Another session of the same person, and the one that follows this one.
    let other = w.sign_in_reply(&boss).await.token();
    assert_eq!(asked(send(&w, &other, &reset).await), ["password"]);
    let kept = w.call("DELETE", "/api/v1/me/sessions?keep_current=true");
    let kept = kept.token(&token).send().await.expect(200);
    let next = kept.data()["sign_in"]["access_token"].as_str().unwrap();
    assert_eq!(asked(send(&w, next, &reset).await), ["password"]);
    send(&w, &token, &given).await.expect(401);
}

#[tokio::test]
#[ignore = "needs services"]
async fn with_two_step_sign_in_the_code_is_asked_as_well() {
    let (w, customer, anna) = with_mailbox().await;
    let boss = w.user(Home::Customer(customer), "CUSTOMER_ADMIN").await;
    let (token, secret) = w.enable_mfa(&w.sign_in_reply(&boss).await.token()).await;
    w.set_confirmed(&token, "NULL").await;
    let reset = json!({"password": "harbour-quilt-meadow-77"});
    let reset = ("POST", format!("/mailboxes/{anna}/password"), reset);
    let try_with = async |confirm: Value| send(&w, &token, &with(&reset, confirm)).await;
    assert_eq!(asked(send(&w, &token, &reset).await), ["code", "password"]);
    let only_password = json!({"password": PASSWORD});
    assert_eq!(asked(try_with(only_password).await), ["code"]);
    let wrong_code = json!({"password": PASSWORD, "code": "000000"});
    assert_eq!(asked(try_with(wrong_code).await), ["code"]);
    let now = code(&secret, 0);
    let wrong_password = json!({"password": "not my password", "code": now});
    assert_eq!(asked(try_with(wrong_password).await), ["password"]);
    let right = json!({"password": PASSWORD, "code": now});
    try_with(right.clone()).await.expect(202);
    // The same body for the next mailbox: the code is used, and not asked for.
    try_with(right.clone()).await.expect(202);
    w.set_confirmed(&token, "NULL").await;
    assert_eq!(asked(try_with(right).await), ["code"]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn guessing_the_password_with_a_stolen_session_is_slow() {
    let (w, customer, anna) = with_mailbox().await;
    let boss = w.user(Home::Customer(customer), "CUSTOMER_ADMIN").await;
    let token = w.sign_in_reply(&boss).await.token();
    let reset = json!({"password": "harbour-quilt-meadow-77"});
    let reset = ("POST", format!("/mailboxes/{anna}/password"), reset);
    let wrong = with(&reset, json!({"password": "not my password"}));
    let mut last = 403;
    for _ in 0..8 {
        last = send(&w, &token, &wrong).await.status.as_u16();
        if last == 429 {
            break;
        }
    }
    assert_eq!(last, 429, "nothing slows it down");
    // Without the pauses: twenty in ten minutes, and asking what is needed costs nothing.
    let mut tried = 0;
    while tried < 25 {
        w.sql("DELETE FROM identity.attempt_delays").await;
        let reply = send(&w, &token, &wrong).await;
        if reply.status == 429 {
            break;
        }
        tried += 1;
    }
    assert!(tried < 20, "{tried}");
    assert_eq!(asked(send(&w, &token, &reset).await), ["password"]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn who_may_not_do_it_is_not_asked_for_a_password() {
    let (w, customer, anna) = with_mailbox().await;
    let staff = w.user(Home::Customer(customer), "CUSTOMER_STAFF").await;
    let boss = w.user(Home::Customer(customer), "CUSTOMER_ADMIN").await;
    let nobody = w.sign_in_reply(&staff).await.token();
    let mut all = requests(&w, customer, anna).await;
    let body = json!({"members": [Uuid::now_v7()], "old_mail": true, "reason": "Orders"});
    all.push(("POST", format!("/mailboxes/{anna}/handover"), body.clone()));
    for request in &all {
        let given = with(request, json!({"password": PASSWORD}));
        send(&w, &nobody, &given)
            .await
            .expect_error(403, "FORBIDDEN");
    }
    // A key has no password to give, whatever it sends.
    with_api_access(&w, customer).await;
    let key = w.api_key(boss.id, &["mailboxes:manage"]).await;
    for request in all.iter().filter(|(_, path, _)| path.contains("mailboxes")) {
        let given = with(request, json!({"password": PASSWORD}));
        let reply = send(&w, &key, &given).await.expect_error(403, "FORBIDDEN");
        assert!(reply.body.to_string().contains("API key"), "{}", reply.body);
    }
    // Without the old mail nobody reads anything new, so nobody is asked.
    let boss = w.sign_in_reply(&boss).await.token();
    let path = format!("/mailboxes/{anna}/handover");
    let whole = ("POST", path.clone(), body);
    assert_eq!(asked(send(&w, &boss, &whole).await), ["password"]);
    let empty = json!({"members": [Uuid::now_v7()], "old_mail": false});
    let empty = ("POST", path, empty);
    assert_eq!(send(&w, &boss, &empty).await.status, 422);
    assert_eq!(send(&w, &key, &empty).await.status, 422);
}

/// Another session of the same person, from somewhere else, gains nothing.
#[tokio::test]
#[ignore = "needs services"]
async fn a_blocked_person_confirms_nothing() {
    let (w, customer, anna) = with_mailbox().await;
    let boss = w.user(Home::Customer(customer), "CUSTOMER_ADMIN").await;
    let token = w.sign_in(&boss).await;
    w.sql_with(format!(
        "UPDATE identity.users SET status = 'blocked', blocked_rank = 100 WHERE id = '{}'",
        boss.id
    ))
    .await;
    let path = format!("/api/v1/mailboxes/{anna}/password");
    let body = json!({"password": "harbour-quilt-meadow-77", "confirm": {"password": PASSWORD}});
    let call = w.post(&path, body).token(&token).from(random_ip());
    call.send().await.expect(401);
}
