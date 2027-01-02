//! The own password once more before something that a stolen session must not do.

use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    api_keys::with_api_access,
    domains::active,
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
        // Ends none, but the question comes first.
        (
            "PUT",
            format!("/mailboxes/{anna}/copies"),
            json!({"to": []}),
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
    // Without the old mail a key can do it, and people are asked all the same.
    let boss = w.sign_in_reply(&boss).await.token();
    let path = format!("/mailboxes/{anna}/handover");
    let whole = ("POST", path.clone(), body);
    assert_eq!(asked(send(&w, &boss, &whole).await), ["password"]);
    let empty = json!({"members": [Uuid::now_v7()], "old_mail": false});
    let empty = ("POST", path, empty);
    assert_eq!(asked(send(&w, &boss, &empty).await), ["password"]);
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

struct Mail {
    /// What gives mail to somebody who does not get it now, in an order in which each works.
    leads: Vec<(&'static str, String, Value)>,
    /// The same routes, but nobody gets more.
    harmless: Vec<(&'static str, String, Value)>,
}

/// A company with everything that leads mail somewhere. `token` is of its administrator.
async fn mail(w: &World, token: &str, customer: Uuid, anna: Uuid) -> Mail {
    let made = async |path: &str, body: Value| {
        let reply = send(w, token, &("POST", path.into(), body)).await;
        assert!(reply.status.is_success(), "{path}: {}", reply.body);
        reply.data()["id"].as_str().unwrap().to_owned()
    };
    let person = async |name: &str| {
        let body = json!({"address": format!("{name}@example.com"), "password": PASSWORD});
        made("/mailboxes", body).await
    };
    let mate = person("mate").await;
    let (carl, dora) = (person("carl").await, person("dora").await);
    let (eve, finn, gita) = (
        person("eve").await,
        person("finn").await,
        person("gita").await,
    );
    w.provision().await;
    let board = json!({"address": "board@example.com", "kind": "shared", "members": [anna, mate]});
    let board = made("/mailboxes", board).await;
    let sales = json!({"address": "sales@example.com",
        "destinations": ["anna@example.com", "helper@other.test"]});
    let sales = made("/forwarders", sales).await;
    let team = json!({"address": "team@example.com", "members": [anna, mate],
        "destinations": ["helper@other.test"]});
    let team = made("/lists", team).await;
    let second = active(w, token, "example.net").await;
    w.provision().await;
    let main: Uuid = sqlx::query_scalar("SELECT domain_id FROM mail.mailboxes WHERE id = $1")
        .bind(anna)
        .fetch_one(&w.root)
        .await
        .unwrap();
    for request in [
        (
            "PUT",
            format!("/mailboxes/{anna}/aliases"),
            json!({"aliases": ["office", "orders"]}),
        ),
        (
            "PUT",
            format!("/domains/{second}/main"),
            json!({"main": main}),
        ),
        (
            "POST",
            format!("/mailboxes/{dora}/handover"),
            json!({"members": [anna], "old_mail": false}),
        ),
    ] {
        let reply = send(w, token, &request).await;
        assert!(reply.status.is_success(), "{request:?}: {}", reply.body);
    }
    w.provision_later().await;
    let friend = w.user(Home::Customer(customer), "CUSTOMER_ADMIN").await.id;
    w.sql_with(format!(
        "UPDATE identity.users SET status = 'blocked', blocked_rank = 1 WHERE id = '{friend}'"
    ))
    .await;
    let box_of = |id: &str, rest: &str| format!("/mailboxes/{id}{rest}");
    let catch_all = format!("/domains/{main}/catch-all");
    let new = json!({"address": "help@example.com", "destinations": ["thief@evil.test"]});
    let list = json!({"address": "all@example.com", "everyone": true});
    let leads = vec![
        (
            "PUT",
            box_of(&board, "/members"),
            json!({"members": [anna, gita]}),
        ),
        ("PUT", catch_all.clone(), json!({"mailbox": mate})),
        ("POST", "/forwarders".into(), new),
        (
            "PATCH",
            format!("/forwarders/{sales}"),
            json!({"destinations": ["thief@evil.test"]}),
        ),
        // Inside as well: a new mailbox with a password of the thief is quickly made.
        (
            "PATCH",
            format!("/forwarders/{sales}"),
            json!({"destinations": ["gita@example.com"]}),
        ),
        ("DELETE", format!("/forwarders/{sales}"), Value::Null),
        ("POST", "/lists".into(), list),
        (
            "PUT",
            format!("/lists/{team}/members"),
            json!({"members": [anna, gita]}),
        ),
        (
            "PATCH",
            format!("/lists/{team}"),
            json!({"members": [anna, gita, eve]}),
        ),
        (
            "PATCH",
            format!("/lists/{team}"),
            json!({"destinations": ["thief@evil.test"]}),
        ),
        ("PATCH", format!("/lists/{team}"), json!({"everyone": true})),
        ("DELETE", format!("/lists/{team}"), Value::Null),
        (
            "PUT",
            format!("/mailboxes/{anna}/aliases"),
            json!({"aliases": []}),
        ),
        (
            "POST",
            box_of(&carl, "/handover"),
            json!({"members": [gita], "old_mail": false}),
        ),
        (
            "DELETE",
            box_of(&dora, "/handover"),
            json!({"address_for_shared": "dora-team@example.com"}),
        ),
        ("DELETE", box_of(&eve, "?release_address=true"), Value::Null),
        ("DELETE", box_of(&finn, "?permanent=true"), Value::Null),
        ("DELETE", format!("/domains/{second}/main"), Value::Null),
        ("POST", format!("/users/{friend}/restore"), Value::Null),
    ];
    let harmless = vec![
        (
            "PUT",
            box_of(&board, "/members"),
            json!({"members": [anna]}),
        ),
        (
            "PATCH",
            format!("/forwarders/{sales}"),
            json!({"destinations": ["anna@example.com"]}),
        ),
        (
            "PUT",
            format!("/lists/{team}/members"),
            json!({"members": [anna]}),
        ),
        (
            "PATCH",
            format!("/lists/{team}"),
            json!({"internal_only": true, "destinations": []}),
        ),
        (
            "PUT",
            format!("/mailboxes/{anna}/aliases"),
            json!({"aliases": ["office", "orders", "desk"]}),
        ),
        ("DELETE", catch_all, Value::Null),
        (
            "POST",
            "/mailboxes".into(),
            json!({"address": "new@example.com", "password": PASSWORD}),
        ),
        ("DELETE", box_of(&mate, ""), Value::Null),
        ("POST", box_of(&mate, "/restore"), Value::Null),
    ];
    Mail { leads, harmless }
}

/// Where all mail goes, and who may open it.
async fn ways(w: &World) -> String {
    sqlx::query_scalar(
        "SELECT concat((SELECT string_agg(t::text, ',' ORDER BY t::text) FROM mail.mailbox_members t),
             (SELECT string_agg(t::text, ',' ORDER BY t::text) FROM mail.list_members t),
             (SELECT string_agg(concat(id, destinations, everyone, status), ',' ORDER BY id)
              FROM mail.mail_forwarders),
             (SELECT string_agg(concat(id, status, local_part), ',' ORDER BY id) FROM mail.mailboxes),
             (SELECT string_agg(concat(id, catch_all_mailbox_id, main_domain_id), ',' ORDER BY id)
              FROM mail.domains),
             (SELECT string_agg(t::text, ',' ORDER BY t::text) FROM mail.addresses t),
             (SELECT string_agg(concat(id, status), ',' ORDER BY id) FROM identity.users))",
    )
    .fetch_one(&w.root)
    .await
    .unwrap()
}

/// Found in a review: whoever had a session could make a mailbox with a password of his own and
/// lead the mail of others there.
#[tokio::test]
#[ignore = "needs services"]
async fn a_session_alone_leads_no_mail_to_anybody() {
    let (w, customer, anna) = with_mailbox().await;
    let boss = w.user(Home::Customer(customer), "CUSTOMER_ADMIN").await;
    let owner = w.sign_in(&boss).await;
    let mail = mail(&w, &owner, customer, anna).await;
    let stolen = w.sign_in_reply(&boss).await.token();
    let before = ways(&w).await;
    let mut open = Vec::new();
    for request in &mail.leads {
        let reply = send(&w, &stolen, request).await;
        if reply.body["error"]["code"] != NEEDED {
            open.push(format!("{request:?}: {} {}", reply.status, reply.body));
        }
    }
    assert!(open.is_empty(), "{open:#?}");
    let wrong = with(&mail.leads[0], json!({"password": "not my password"}));
    assert_eq!(asked(send(&w, &stolen, &wrong).await), ["password"]);
    assert_eq!(ways(&w).await, before, "something was changed");
    w.sql("DELETE FROM identity.attempt_delays").await;

    // Each of them takes the password, also those that had no body before.
    for request in &mail.leads {
        w.set_confirmed(&stolen, "NULL").await;
        w.reset_limits(boss.id).await;
        let given = with(request, json!({"password": PASSWORD}));
        let reply = send(&w, &stolen, &given).await;
        assert!(reply.status.is_success(), "{request:?}: {}", reply.body);
    }
    assert_ne!(ways(&w).await, before);
}

#[tokio::test]
#[ignore = "needs services"]
async fn taking_mail_away_from_people_needs_no_password() {
    let (w, customer, anna) = with_mailbox().await;
    let boss = w.user(Home::Customer(customer), "CUSTOMER_ADMIN").await;
    let owner = w.sign_in(&boss).await;
    let mail = mail(&w, &owner, customer, anna).await;
    let token = w.sign_in_reply(&boss).await.token();
    for request in &mail.harmless {
        let reply = send(&w, &token, request).await;
        assert!(reply.status.is_success(), "{request:?}: {}", reply.body);
    }
}

/// Programs of customers go on as before.
#[tokio::test]
#[ignore = "needs services"]
async fn an_api_key_leads_mail_as_before() {
    let (w, customer, anna) = with_mailbox().await;
    let boss = w.user(Home::Customer(customer), "CUSTOMER_ADMIN").await;
    let owner = w.sign_in(&boss).await;
    let mail = mail(&w, &owner, customer, anna).await;
    with_api_access(&w, customer).await;
    // This time everything happens, which is more than the small plan allows.
    w.sql("UPDATE billing.plans SET forwarders = 20, aliases = 20")
        .await;
    let key = w
        .api_key(boss.id, &["mailboxes:manage", "domains:manage"])
        .await;
    for request in &mail.leads {
        w.reset_limits(boss.id).await;
        let reply = send(&w, &key, request).await;
        if request.1.starts_with("/users/") {
            reply.expect_error(403, "FORBIDDEN");
        } else {
            assert!(reply.status.is_success(), "{request:?}: {}", reply.body);
        }
    }
    // One that may only read changes nothing.
    let reader = w.api_key(boss.id, &["mailboxes:read"]).await;
    for request in &mail.leads {
        send(&w, &reader, request)
            .await
            .expect_error(403, "FORBIDDEN");
    }
}
