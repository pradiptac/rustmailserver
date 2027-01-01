//! The page "Security of my mailbox", its rule and its reminders: as the owner uses it, and
//! mostly as somebody would who has stolen the password of a mailbox and nothing else.

use std::net::IpAddr;

use resellermail_mail_engine::MailError;
use resellermail_mailboxes::{remind_owners_of_two_step, tell_administrators_of_two_step};
use resellermail_notifications::Message;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    internet::Account,
    locked::{account, with_locked},
    mailboxes::{call, create, with_anna},
    world::{Home, PASSWORD, Reply, World, code, link_token, random_ip},
};

const ANNA: &str = "anna@example.com";
const PRIVATE: &str = "anna.k@gmail.test";
const NEW: &str = "harbor-copper-meadow-19";
const PAGE: &str = "mailbox/security";

struct Office {
    w: World,
    customer: Uuid,
    token: String,
    anna: Uuid,
}

/// A browser on the page.
struct Visitor<'a> {
    office: &'a Office,
    ip: IpAddr,
    cookie: Option<String>,
}

impl Office {
    async fn new() -> Self {
        let (w, customer, token, anna) = with_anna().await;
        let anna = anna.parse().unwrap();
        Self {
            w,
            customer,
            token,
            anna,
        }
    }

    async fn locked() -> Self {
        let (w, customer, token, anna) = with_locked().await;
        Self {
            w,
            customer,
            token,
            anna,
        }
    }

    fn visitor(&self) -> Visitor<'_> {
        Visitor {
            office: self,
            ip: random_ip(),
            cookie: None,
        }
    }

    async fn sql(&self, sql: String) {
        self.w.sql_with(sql).await;
    }

    async fn asks(&self) {
        self.sql(format!(
            "INSERT INTO customer.sign_in_rules (customer_id, mailbox_two_step_days)
             VALUES ('{}', 14)",
            self.customer
        ))
        .await;
    }

    async fn private_address(&self) {
        self.sql(format!(
            "INSERT INTO mail.mailbox_recovery (mailbox_id, customer_id, email, confirmed_at, usable_from)
             VALUES ('{}', '{}', '{PRIVATE}', now() - interval '90 days', now() - interval '83 days')",
            self.anna, self.customer
        ))
        .await;
    }

    async fn call(&self, method: &str, path: &str, body: Value) -> Reply {
        call(&self.w, &self.token, method, path, body).await
    }

    /// The link that the administrator has shown.
    async fn admin_link(&self) -> String {
        let path = format!("/mailboxes/{}/two-step/link", self.anna);
        let reply = self.call("POST", &path, json!({"link": true})).await;
        let link = reply.expect(202).data()["security_link"].clone();
        let link = link.as_str().unwrap().to_owned();
        let (page, token) = link.split_once("#token=").unwrap();
        assert!(page.ends_with(PAGE), "{page}");
        token.to_owned()
    }

    fn account(&self) -> Account {
        account(&self.w)
    }

    /// Set up as an owner does it, with a link from the administrator. Returns the secret of the
    /// app and the recovery codes.
    async fn set_up(&self) -> (String, Vec<String>) {
        let mut v = self.visitor();
        let link = self.admin_link().await;
        v.open(json!({"token": link, "password": PASSWORD}))
            .await
            .expect(200);
        let done = v.sets_up(json!({"password": PASSWORD})).await;
        self.w.deliver().await;
        done
    }

    async fn no_secrets_in_the_database(&self, more: &[&str]) {
        for table in ["audit.audit_logs", "mail.mailbox_security"] {
            let sql = format!("SELECT coalesce(string_agg(t::text, ' '), '') FROM {table} t");
            let all: String = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .fetch_one(&self.w.root)
                .await
                .unwrap();
            for secret in [PASSWORD, NEW, "otpauth", PRIVATE].iter().chain(more) {
                assert!(!all.contains(*secret), "{secret} in {table}");
            }
        }
    }
}

impl Visitor<'_> {
    async fn send(&self, method: &str, path: &str, body: Value) -> Reply {
        let w = &self.office.w;
        let path = format!("/api/v1/mailbox-security{path}");
        let mut call = w.call(method, &path).from(self.ip);
        if let Some(cookie) = &self.cookie {
            call = call.header("cookie", &format!("__Host-rm_mailbox={cookie}"));
        }
        if !body.is_null() {
            call = call.json(body);
        }
        let reply = w.while_working(call.send()).await;
        assert_ne!(reply.status, 500, "{method} {path}");
        reply
    }

    async fn open(&mut self, body: Value) -> Reply {
        let reply = self.send("POST", "/open", body).await;
        if let Some(cookie) = reply.headers.get("set-cookie") {
            let cookie = cookie.to_str().unwrap();
            for part in ["HttpOnly", "Secure", "SameSite=Strict", "Path=/;"] {
                assert!(cookie.contains(part), "{cookie}");
            }
            assert!(!cookie.contains("Domain"));
            let value = cookie.split(['=', ';']).nth(1).unwrap();
            self.cookie = Some(value.to_owned());
        }
        reply
    }

    async fn signs_in(&mut self) -> Value {
        let body = json!({"address": ANNA, "password": PASSWORD});
        self.open(body).await.expect(200).data().clone()
    }

    async fn sets_up(&self, begin: Value) -> (String, Vec<String>) {
        let begun = self.send("POST", "/two-step/begin", begin).await;
        let secret = begun.expect(200).data()["secret"].clone();
        let secret = secret.as_str().unwrap().to_owned();
        let body = json!({"code": code(&secret, 0)});
        let done = self.send("POST", "/two-step/confirm", body).await;
        let done = done.expect(200);
        let state = &done.data()["state"];
        assert_eq!(
            (&state["two_step"], &state["pending"], &state["locked"]),
            (&json!(true), &json!(false), &json!(false))
        );
        let codes = done.data()["recovery_codes"].as_array().unwrap();
        let codes: Vec<String> = codes
            .iter()
            .map(|code| code.as_str().unwrap().to_owned())
            .collect();
        assert_eq!(codes.len(), 10);
        (secret, codes)
    }
}

fn to<'a>(sent: &'a [Message], address: &str) -> Vec<&'a Message> {
    sent.iter().filter(|one| one.to == address).collect()
}

#[tokio::test]
#[ignore = "needs services"]
async fn nobody_learns_whether_there_is_such_a_mailbox() {
    let o = Office::new().await;
    let answer = |reply: Reply| {
        let reply = reply.expect_error(401, "INVALID_CREDENTIALS");
        assert!(reply.headers.get("set-cookie").is_none());
        reply.body
    };
    let wrong = |address: &str, password: &str| json!({"address": address, "password": password});
    let begun = std::time::Instant::now();
    let unknown = o
        .visitor()
        .open(wrong("nobody@example.com", PASSWORD))
        .await;
    assert!(begun.elapsed() >= std::time::Duration::from_secs(1));
    let unknown = answer(unknown);
    assert_eq!(answer(o.visitor().open(wrong(ANNA, NEW)).await), unknown);
    assert_eq!(answer(o.visitor().open(wrong("x", NEW)).await), unknown);
    // Only the networks of the company: the mail server is not even asked.
    o.sql(format!(
        "INSERT INTO customer.sign_in_rules (customer_id, mailbox_networks)
         VALUES ('{}', '{{203.0.113.0/24}}')",
        o.customer
    ))
    .await;
    o.w.engine.calls.lock().unwrap().clear();
    let reply = o.visitor().open(wrong(ANNA, PASSWORD)).await;
    assert_eq!(answer(reply), unknown);
    let calls = o.w.engine.calls.lock().unwrap().clone();
    assert!(
        !calls.iter().any(|call| call.starts_with("owner")),
        "{calls:?}"
    );
    let mut inside = o.visitor();
    inside.ip = "203.0.113.9".parse().unwrap();
    o.w.provision().await;
    let state = inside.signs_in().await;
    assert_eq!(state["networks_limited"], true);
    // The same as administrators see for this mailbox.
    let path = format!("/mailboxes/{}/connection", o.anna);
    let shown = o.call("GET", &path, Value::Null).await.expect(200);
    assert_eq!(state["mail_server"], shown.data()["servers"][0]["host"]);
    assert!(state["mail_server"].is_string());
    // The address of the visitor goes along, never ours.
    let calls = o.w.engine.calls.lock().unwrap().clone();
    assert!(
        calls.contains(&format!("owner {ANNA} 203.0.113.9")),
        "{calls:?}"
    );
    // And whoever is inside goes with his session.
    inside.ip = random_ip();
    inside
        .send("GET", "", Value::Null)
        .await
        .expect_error(401, "UNAUTHENTICATED");
    // Suspended.
    o.sql("DELETE FROM customer.sign_in_rules".into()).await;
    let path = format!("/mailboxes/{}/suspend", o.anna);
    o.call("POST", &path, json!({"reason": "abuse"}))
        .await
        .expect(200);
    assert_eq!(
        answer(o.visitor().open(wrong(ANNA, PASSWORD)).await),
        unknown
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn wrong_passwords_are_limited_before_the_mail_server_is_asked() {
    let o = Office::new().await;
    let mut v = o.visitor();
    let body = json!({"address": ANNA, "password": NEW});
    for _ in 0..10 {
        v.open(body.clone())
            .await
            .expect_error(401, "INVALID_CREDENTIALS");
    }
    let asked = o.w.engine.calls.lock().unwrap().len();
    v.open(body).await.expect_error(429, "RATE_LIMITED");
    assert_eq!(o.w.engine.calls.lock().unwrap().len(), asked);
    // The owner somewhere else still gets in.
    o.visitor().signs_in().await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_session_ends_and_belongs_to_one_browser() {
    let o = Office::new().await;
    let mut v = o.visitor();
    for (method, path) in [
        ("GET", ""),
        ("POST", "/two-step/link"),
        ("DELETE", "/app-passwords"),
        ("DELETE", "/app-passwords/b"),
    ] {
        v.send(method, path, Value::Null)
            .await
            .expect_error(401, "UNAUTHENTICATED");
    }
    v.signs_in().await;
    v.send("GET", "", Value::Null).await.expect(200);
    let cookie = v.cookie.clone();
    v.send("POST", "/close", Value::Null).await.expect(204);
    v.cookie = cookie;
    v.send("GET", "", Value::Null)
        .await
        .expect_error(401, "UNAUTHENTICATED");
    v.signs_in().await;
    o.sql("UPDATE mail.mailbox_sessions SET expires_at = now()".into())
        .await;
    v.send("GET", "", Value::Null)
        .await
        .expect_error(401, "UNAUTHENTICATED");
    // A new password from the administrator ends it at once.
    v.signs_in().await;
    let path = format!("/mailboxes/{}/password", o.anna);
    o.call("POST", &path, json!({"password": NEW}))
        .await
        .expect(202);
    v.send("GET", "", Value::Null)
        .await
        .expect_error(401, "UNAUTHENTICATED");
}

/// A stolen password, and nothing else.
#[tokio::test]
#[ignore = "needs services"]
async fn the_password_alone_sets_up_nothing_where_the_company_asks() {
    for (locked, private) in [(false, false), (false, true), (true, false), (true, true)] {
        let o = if locked {
            Office::locked().await
        } else {
            let o = Office::new().await;
            o.asks().await;
            o
        };
        if private {
            o.private_address().await;
        }
        let before = o.account();
        let mut thief = o.visitor();
        let state = thief.signs_in().await;
        assert_eq!(
            (
                &state["asked"],
                &state["locked"],
                &state["app_passwords_allowed"]
            ),
            (&json!(true), &json!(locked), &json!(false))
        );
        let proof = match (locked, private) {
            (_, true) => "private",
            (true, false) => "administrator",
            (false, false) => "mailbox",
        };
        assert_eq!(state["proof"], proof);
        thief
            .send("POST", "/two-step/begin", json!({"password": PASSWORD}))
            .await
            .expect_error(403, "FORBIDDEN");
        thief
            .send("POST", "/two-step/confirm", json!({"code": "123456"}))
            .await
            .expect_error(409, "CONFLICT");
        let app = json!({"description": "phone", "password": PASSWORD});
        thief
            .send("POST", "/app-passwords", app)
            .await
            .expect_error(409, "CONFLICT");
        let new = json!({"password": PASSWORD, "new_password": NEW});
        thief
            .send("POST", "/password", new)
            .await
            .expect_error(409, "CONFLICT");
        thief
            .send("DELETE", "/app-passwords", Value::Null)
            .await
            .expect_error(409, "CONFLICT");
        let link = thief.send("POST", "/two-step/link", Value::Null).await;
        let sent = o.w.deliver().await;
        match proof {
            "administrator" => {
                link.expect_error(409, "CONFLICT");
                assert!(sent.is_empty());
            }
            _ => {
                let link = link.expect(202);
                let hint = private.then_some("a•••@gmail.test");
                assert_eq!(link.data(), &json!({"to": proof, "hint": hint}));
                let whom = if private { PRIVATE } else { ANNA };
                assert_eq!(sent.len(), 1);
                assert_eq!(to(&sent, whom).len(), 1);
            }
        }
        let after = o.account();
        assert_eq!(
            (after.password, after.two_step, after.locked),
            (before.password, before.two_step, before.locked)
        );
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_owner_sets_it_up_with_the_link_and_uses_it() {
    let o = Office::locked().await;
    o.private_address().await;
    let mut v = o.visitor();
    v.signs_in().await;
    v.send("POST", "/two-step/link", Value::Null)
        .await
        .expect(202);
    let sent = o.w.deliver().await;
    let link = link_token(to(&sent, PRIVATE)[0], PAGE);
    // The link alone is not enough either.
    let look = v.send("POST", "/link", json!({"token": link})).await;
    assert_eq!(look.expect(200).data()["address"], ANNA);
    let mut other = o.visitor();
    other
        .open(json!({"token": link, "password": NEW}))
        .await
        .expect_error(401, "INVALID_CREDENTIALS");
    let state = v.open(json!({"token": link, "password": PASSWORD})).await;
    let state = state.expect(200);
    assert_eq!(state.data()["proof"], "none");
    v.send("POST", "/link", json!({"token": link}))
        .await
        .expect_error(422, "INVALID_LINK");
    let mut second = o.visitor();
    second
        .open(json!({"token": link, "password": PASSWORD}))
        .await
        .expect_error(422, "INVALID_LINK");

    let begun = v
        .send("POST", "/two-step/begin", json!({"password": NEW}))
        .await;
    begun.expect_error(401, "INVALID_CREDENTIALS");
    let begun = v
        .send("POST", "/two-step/begin", json!({"password": PASSWORD}))
        .await
        .expect(200);
    let url = begun.data()["url"].as_str().unwrap();
    assert!(url.starts_with("otpauth://totp/"), "{url}");
    v.send("POST", "/two-step/confirm", json!({"code": "000000"}))
        .await
        .expect_error(422, "INVALID_CODE");
    assert!(o.account().locked, "nothing happens before the right code");
    let first = begun.data()["secret"].as_str().unwrap();
    o.no_secrets_in_the_database(&[first]).await;
    let (secret, codes) = v.sets_up(json!({"password": PASSWORD})).await;
    let there = o.account();
    assert!(there.two_step && !there.locked);
    assert_eq!(there.two_step_secret.as_deref(), Some(secret.as_str()));
    let sent = o.w.deliver().await;
    assert_eq!((to(&sent, ANNA).len(), to(&sent, PRIVATE).len()), (1, 1));
    for message in &sent {
        assert!(!message.text.contains(&secret) && !message.text.contains(&codes[0]));
        let page = message.text.lines().find(|line| line.ends_with(PAGE));
        assert!(page.is_some_and(|line| line.starts_with("http")), "where");
    }
    assert!(o.w.audited("mailbox.two_step_set", o.anna).await);
    assert!(o.w.audited("mailbox.unlocked", o.anna).await);

    // From now on with a code.
    let mut later = o.visitor();
    later
        .open(json!({"address": ANNA, "password": PASSWORD}))
        .await
        .expect_error(403, "MFA_REQUIRED");
    later
        .open(json!({"address": ANNA, "password": PASSWORD, "code": "000000"}))
        .await
        .expect_error(401, "INVALID_CREDENTIALS");
    let body = json!({"address": ANNA, "password": PASSWORD, "code": code(&secret, 0)});
    let state = later.open(body).await.expect(200);
    assert_eq!(state.data()["proof"], "code");
    assert_eq!(state.data()["app_passwords_allowed"], true);
    // A new phone takes the code of the old one.
    later
        .send("POST", "/two-step/begin", json!({"password": PASSWORD}))
        .await
        .expect_error(403, "MFA_REQUIRED");
    // It stays on while the company asks for it.
    let body = json!({"password": PASSWORD, "code": code(&secret, 0)});
    later
        .send("POST", "/two-step/remove", body.clone())
        .await
        .expect_error(409, "CONFLICT");
    o.sql("UPDATE customer.sign_in_rules SET mailbox_two_step_days = NULL".into())
        .await;
    let off = later.send("POST", "/two-step/remove", body).await;
    assert_eq!(off.expect(200).data()["two_step"], false);
    assert!(!o.account().two_step);
    assert!(o.w.audited("mailbox.two_step_off", o.anna).await);
    let mut shown: Vec<&str> = codes.iter().map(String::as_str).collect();
    shown.push(&secret);
    o.no_secrets_in_the_database(&shown).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_app_password_is_shown_once_and_can_go() {
    let o = Office::new().await;
    o.asks().await;
    let (secret, _) = o.set_up().await;
    let mut v = o.visitor();
    let proof = |more: Value| {
        let mut body = json!({"password": PASSWORD, "code": code(&secret, 0)});
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        body
    };
    v.open(proof(json!({"address": ANNA}))).await.expect(200);
    for (field, body) in [
        ("description", json!({"description": " "})),
        ("description", json!({"description": "x".repeat(61)})),
        ("days", json!({"description": "phone", "days": 0})),
        ("days", json!({"description": "phone", "days": 3651})),
    ] {
        let reply = v.send("POST", "/app-passwords", proof(body)).await;
        let reply = reply.expect_error(422, "VALIDATION_FAILED");
        assert!(reply.body["error"]["fields"][field].is_string());
    }
    let without = json!({"description": "phone", "password": PASSWORD});
    v.send("POST", "/app-passwords", without)
        .await
        .expect_error(403, "MFA_REQUIRED");
    let body = proof(json!({"description": "My phone", "days": 30}));
    let made = v.send("POST", "/app-passwords", body).await.expect(201);
    let (id, password) = (&made.data()["id"], made.data()["password"].as_str());
    assert!(password.unwrap().starts_with("app_"));
    let state = &made.data()["state"];
    assert_eq!(&state["app_passwords"][0]["id"], id);
    assert_eq!(state["app_passwords"][0]["description"], "My phone");
    assert!(state["app_passwords"][0]["expires_at"].is_string());
    assert_eq!(state["pending"], false);
    assert_eq!(o.account().places, 0, "nobody can make another one");
    let sent = o.w.deliver().await;
    assert_eq!(to(&sent, ANNA).len(), 1);
    assert!(!sent[0].text.contains("app_"));
    assert!(o.w.audited("mailbox.app_password_created", o.anna).await);
    let seen = v.send("GET", "", Value::Null).await.expect(200);
    assert!(!seen.body.to_string().contains(password.unwrap()));
    o.no_secrets_in_the_database(&[password.unwrap()]).await;

    let second = proof(json!({"description": "Laptop"}));
    v.send("POST", "/app-passwords", second).await.expect(201);
    v.send("DELETE", "/app-passwords/unknown", Value::Null)
        .await
        .expect_error(404, "NOT_FOUND");
    let path = format!("/app-passwords/{}", id.as_str().unwrap());
    let left = v.send("DELETE", &path, Value::Null).await.expect(200);
    let left = left.data()["app_passwords"].as_array().unwrap().clone();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0]["description"], "Laptop");
    assert_eq!(o.account().credentials.len(), 1);
    v.send("DELETE", "/app-passwords", Value::Null)
        .await
        .expect(200);
    assert!(o.account().credentials.is_empty());
    assert!(o.w.audited("mailbox.app_password_removed", o.anna).await);
}

/// The page asked for a place, and then the mail server refuses.
#[tokio::test]
#[ignore = "needs services"]
async fn a_failure_leaves_no_way_in() {
    let o = Office::new().await;
    let mut v = o.visitor();
    v.signs_in().await;
    *o.w.engine.fails.lock().unwrap() = Some(MailError::Unavailable("down".into()));
    let body = json!({"description": "phone", "password": PASSWORD});
    v.send("POST", "/app-passwords", body.clone())
        .await
        .expect_error(503, "SERVICE_UNAVAILABLE");
    *o.w.engine.fails.lock().unwrap() = None;
    o.w.provision_later().await;
    assert_eq!(o.account().places, 0);
    v.send("POST", "/app-passwords", body).await.expect(201);
    assert_eq!(o.account().credentials.len(), 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_recovery_code_gives_a_new_set_up_and_a_new_password() {
    let o = Office::new().await;
    o.asks().await;
    o.private_address().await;
    let (old, codes) = o.set_up().await;
    let mut v = o.visitor();
    let with =
        |recovery: &str| json!({"address": ANNA, "password": PASSWORD, "recovery_code": recovery});
    v.open(with("aaaa-aaaa-aaaa-aaaa"))
        .await
        .expect_error(401, "INVALID_CREDENTIALS");
    let mut body = with(&codes[0]);
    body["password"] = json!(NEW);
    v.open(body).await.expect_error(401, "INVALID_CREDENTIALS");
    // As people type it.
    let typed = codes[0].to_uppercase().replace('-', " ");
    let state = v.open(with(&typed)).await.expect(200);
    assert_eq!(
        (
            &state.data()["recovering"],
            &state.data()["proof"],
            &state.data()["recovery_codes_left"]
        ),
        (&json!(true), &json!("none"), &json!(9))
    );
    let sent = o.w.deliver().await;
    assert_eq!((to(&sent, ANNA).len(), to(&sent, PRIVATE).len()), (1, 1));
    o.visitor()
        .open(with(&codes[0]))
        .await
        .expect_error(401, "INVALID_CREDENTIALS");
    // Nothing else is possible.
    let app = json!({"description": "phone", "password": PASSWORD, "code": code(&old, 0)});
    v.send("POST", "/app-passwords", app)
        .await
        .expect_error(409, "CONFLICT");
    v.send("POST", "/two-step/begin", json!({"password": PASSWORD}))
        .await
        .expect_error(422, "VALIDATION_FAILED");
    for weak in ["short", PASSWORD] {
        let body = json!({"password": PASSWORD, "new_password": weak});
        let reply = v.send("POST", "/two-step/begin", body).await;
        let reply = reply.expect_error(422, "VALIDATION_FAILED");
        assert!(reply.body["error"]["fields"]["new_password"].is_string());
    }
    let body = json!({"password": PASSWORD, "new_password": NEW});
    let (secret, new_codes) = v.sets_up(body).await;
    assert_ne!(secret, old);
    assert!(!new_codes.contains(&codes[1]));
    let mut later = o.visitor();
    later
        .open(json!({"address": ANNA, "password": PASSWORD, "code": code(&old, 0)}))
        .await
        .expect_error(401, "INVALID_CREDENTIALS");
    let mut body = with(&codes[1]);
    body["password"] = json!(NEW);
    later
        .open(body)
        .await
        .expect_error(401, "INVALID_CREDENTIALS");
    later
        .open(json!({"address": ANNA, "password": NEW, "code": code(&secret, 0)}))
        .await
        .expect(200);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_new_password_ends_everybody_else() {
    let o = Office::new().await;
    o.private_address().await;
    let mut other = o.visitor();
    other.signs_in().await;
    let mut v = o.visitor();
    v.signs_in().await;
    let app = json!({"description": "phone", "password": PASSWORD});
    v.send("POST", "/app-passwords", app).await.expect(201);
    let body = |old: &str, new: &str| json!({"password": old, "new_password": new});
    v.send("POST", "/password", body(NEW, NEW))
        .await
        .expect_error(401, "INVALID_CREDENTIALS");
    v.send("POST", "/password", body(PASSWORD, "short"))
        .await
        .expect_error(422, "VALIDATION_FAILED");
    let done = v.send("POST", "/password", body(PASSWORD, NEW)).await;
    assert_eq!(done.expect(200).data()["app_passwords"], json!([]));
    other
        .send("GET", "", Value::Null)
        .await
        .expect_error(401, "UNAUTHENTICATED");
    v.send("GET", "", Value::Null).await.expect(200);
    assert!(o.account().credentials.is_empty());
    assert!(
        o.w.audited("mailbox.password_changed_by_owner", o.anna)
            .await
    );
    let mut later = o.visitor();
    later
        .open(json!({"address": ANNA, "password": PASSWORD}))
        .await
        .expect_error(401, "INVALID_CREDENTIALS");
    later
        .open(json!({"address": ANNA, "password": NEW}))
        .await
        .expect(200);
}

/// For somebody whose phone is gone. The link needs the password as well.
#[tokio::test]
#[ignore = "needs services"]
async fn the_link_of_an_administrator_replaces_a_lost_phone() {
    let o = Office::new().await;
    o.asks().await;
    let (old, _) = o.set_up().await;
    let first = o.admin_link().await;
    let link = o.admin_link().await;
    let sent = o.w.deliver().await;
    assert!(!to(&sent, ANNA).is_empty(), "the owner hears of it");
    assert!(sent.iter().all(|one| !one.text.contains(&link)));
    assert!(o.w.audited("mailbox.two_step_link", o.anna).await);
    let mut v = o.visitor();
    v.open(json!({"token": first, "password": PASSWORD}))
        .await
        .expect_error(422, "INVALID_LINK");
    v.open(json!({"token": link, "password": PASSWORD}))
        .await
        .expect(200);
    let (secret, _) = v.sets_up(json!({"password": PASSWORD})).await;
    assert_ne!(secret, old);
    // Sent, it is not in the answer.
    let path = format!("/mailboxes/{}/two-step/link", o.anna);
    let reply = o.call("POST", &path, json!({"email": PRIVATE})).await;
    assert!(reply.expect(202).data().get("security_link").is_none());
    let sent = o.w.deliver().await;
    assert_eq!(to(&sent, PRIVATE).len(), 1);
    link_token(to(&sent, PRIVATE)[0], PAGE);
    o.call("POST", &path, json!({"email": ANNA}))
        .await
        .expect_error(422, "VALIDATION_FAILED");
    let suspend = format!("/mailboxes/{}/suspend", o.anna);
    o.call("POST", &suspend, json!({"reason": "abuse"}))
        .await
        .expect(200);
    o.call("POST", &path, json!({"link": true}))
        .await
        .expect_error(409, "CONFLICT");
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_rule_is_set_counted_and_told() {
    let o = Office::new().await;
    let path = format!("/customers/{}/sign-in-rules/mailboxes", o.customer);
    let none = o.call("GET", &path, Value::Null).await.expect(200);
    assert_eq!(
        none.data(),
        &json!({"two_step_days": null, "networks": [], "people": 1, "set_up": 0, "missing": 1,
                "locked": 0, "exempt": 0, "networks_exempt": 0})
    );
    for (field, body) in [
        ("two_step_days", json!({"two_step_days": 2, "networks": []})),
        (
            "two_step_days",
            json!({"two_step_days": 31, "networks": []}),
        ),
        ("networks", json!({"networks": ["0.0.0.0/0"]})),
        ("networks", json!({"networks": ["office"]})),
    ] {
        let reply = o.call("PUT", &path, body).await;
        let reply = reply.expect_error(422, "VALIDATION_FAILED");
        assert!(reply.body["error"]["fields"][field].is_string());
    }
    let body = json!({"two_step_days": 14, "networks": ["203.0.113.7", "203.0.113.0/24"]});
    let set = o.call("PUT", &path, body).await.expect(200);
    assert_eq!(set.data()["two_step_days"], 14);
    assert_eq!(set.data()["networks"].as_array().unwrap().len(), 2);
    assert!(
        o.w.audited("sign_in_rules.mailboxes_changed", o.customer)
            .await
    );
    assert!(
        o.w.deliver().await.is_empty(),
        "the company did it itself, the reminders come later"
    );
    // Somebody above.
    let platform = o.w.user(Home::Platform, "SUPER_ADMIN").await;
    let token = o.w.sign_in(&platform).await;
    o.w.deliver().await; // that he set up his own second factor
    let off = json!({"two_step_days": null, "networks": []});
    call(&o.w, &token, "PUT", &path, off).await.expect(200);
    let sent = o.w.deliver().await;
    assert_eq!(sent.len(), 1, "to the administrator of the company");
    assert!(
        sent[0].text.contains("the operator of the platform"),
        "{}",
        sent[0].text
    );
}

/// Whoever finds an open portal does not get into the mailboxes with it.
#[tokio::test]
#[ignore = "needs services"]
async fn what_opens_a_mailbox_asks_for_the_own_password() {
    let o = Office::new().await;
    let mailbox = format!("/mailboxes/{}", o.anna);
    let rule = format!("/customers/{}/sign-in-rules/mailboxes", o.customer);
    let link = format!("{mailbox}/two-step/link");
    let asking = [
        ("PUT", &rule, json!({"two_step_days": 14, "networks": []})),
        ("PATCH", &mailbox, json!({"two_step_exempt": true})),
        ("PATCH", &mailbox, json!({"networks_exempt": true})),
        ("POST", &link, json!({"link": true})),
    ];
    for (method, path, body) in &asking {
        o.w.set_confirmed(&o.token, "NULL").await;
        let reply = o.call(method, path, body.clone()).await;
        let reply = reply.expect_error(403, "CONFIRMATION_NEEDED");
        assert!(reply.body["error"]["fields"]["password"].is_string());
    }
    let same = o.call("GET", &mailbox, Value::Null).await.expect(200);
    assert_eq!(same.data()["two_step_exempt"], false);
    assert_eq!(same.data()["networks_exempt"], false);
    let none = o.call("GET", &rule, Value::Null).await.expect(200);
    assert_eq!(none.data()["two_step_days"], Value::Null);
    // Off again is no way in.
    let off = json!({"two_step_exempt": false, "networks_exempt": false});
    o.call("PATCH", &mailbox, off).await.expect(200);
    for (method, path, body) in asking {
        o.w.set_confirmed(&o.token, "NULL").await;
        let mut body = body;
        body["confirm"] = json!({"password": PASSWORD});
        let reply = o.call(method, path, body).await;
        assert!(reply.status.is_success(), "{method} {path}: {}", reply.body);
    }
    let boss = o.w.user(Home::Platform, "SUPER_ADMIN").await;
    o.w.sign_in(&boss).await; // sets up the second factor
    let key = o.w.api_key(boss.id, &["mailboxes:manage"]).await;
    let body = json!({"two_step_exempt": true});
    call(&o.w, &key, "PATCH", &mailbox, body)
        .await
        .expect_error(403, "FORBIDDEN");
}

#[tokio::test]
#[ignore = "needs services"]
async fn mailboxes_are_filtered_exempted_and_reminded() {
    let o = Office::locked().await;
    let ben = create(&o.w, &o.token, "ben@example.com").await.expect(202);
    let ben = ben.data()["id"].as_str().unwrap().to_owned();
    o.w.provision().await;
    let of = async |filter: &str| -> Vec<String> {
        let path = format!("/mailboxes?two_step={filter}");
        let reply = o.call("GET", &path, Value::Null).await.expect(200);
        let found = reply.body["data"].as_array().unwrap().iter();
        found
            .map(|one| one["address"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(of("locked").await, [ANNA]);
    assert_eq!(of("missing").await, ["ben@example.com"]);
    assert!(of("on").await.is_empty() && of("exempt").await.is_empty());
    let csv = o
        .call("GET", "/mailboxes/export?two_step=locked", Value::Null)
        .await
        .expect(200);
    let csv = String::from_utf8(csv.bytes).unwrap();
    assert!(csv.contains("Two-step sign-in") && csv.contains(",locked,"));
    assert!(!csv.contains("ben@"));

    o.w.deliver().await;
    let bulk = json!({"mailboxes": [o.anna, ben], "action": "remind"});
    let done = o
        .call("POST", "/mailboxes/bulk", bulk.clone())
        .await
        .expect(200);
    let oks = |reply: &Reply| -> Vec<bool> {
        let rows = reply.data()["results"].as_array().unwrap();
        rows.iter()
            .map(|one| one["ok"].as_bool().unwrap())
            .collect()
    };
    assert_eq!(oks(&done), [true, true]);
    let sent = o.w.deliver().await;
    assert!(to(&sent, ANNA)[0].subject.contains("waits"));
    assert!(to(&sent, "ben@example.com")[0].text.contains(PAGE));
    let again = o.call("POST", "/mailboxes/bulk", bulk).await.expect(200);
    assert_eq!(oks(&again), [false, false]);

    let path = format!("/mailboxes/{}", o.anna);
    let body = json!({"two_step_exempt": true, "networks_exempt": true});
    let exempt = o.call("PATCH", &path, body).await.expect(200);
    assert_eq!(exempt.data()["two_step_exempt"], true);
    assert_eq!(exempt.data()["two_step_due_at"], Value::Null);
    o.w.provision().await;
    assert!(!o.account().locked);
    assert_eq!(of("exempt").await, [ANNA]);
    // Off again, the owner has the whole time once more.
    let body = json!({"two_step_exempt": false});
    let back = o.call("PATCH", &path, body).await.expect(200);
    assert!(back.data()["two_step_due_at"].is_string());
    o.w.provision().await;
    assert!(!o.account().locked);
}

#[tokio::test]
#[ignore = "needs services"]
async fn owners_and_administrators_are_told_in_time() {
    let o = Office::new().await;
    o.private_address().await;
    o.asks().await;
    o.w.provision_later().await;
    let emails = o.w.auth.emails();
    let owner = async || {
        while remind_owners_of_two_step(emails).await.unwrap() {}
        o.w.deliver().await
    };
    let boss = async || {
        while tell_administrators_of_two_step(emails).await.unwrap() {}
        o.w.deliver().await
    };
    // At the start.
    assert_eq!(owner().await.len(), 2, "in the mailbox and outside");
    assert!(owner().await.is_empty());
    let start = boss().await;
    assert_eq!(start.len(), 1);
    assert!(start[0].text.contains("14"), "{}", start[0].text);
    assert!(boss().await.is_empty());
    let day = "UPDATE customer.sign_in_rules SET mailbox_summary_at = now() - interval '2 days'";
    o.sql(day.into()).await;
    assert!(boss().await.is_empty());
    for (days, mails) in [(8, 0), (6, 2), (5, 0), (2, 2), (1, 0)] {
        // The time passes: the trigger is for another date, not for this.
        o.sql(format!(
            "ALTER TABLE mail.mailboxes DISABLE TRIGGER two_step_date_changed;
             UPDATE mail.mailboxes SET two_step_due_at = now() + interval '{days} days 1 hour',
                 two_step_reminded_at = two_step_reminded_at - interval '2 days',
                 two_step_told_at = two_step_told_at - interval '2 days';
             ALTER TABLE mail.mailboxes ENABLE TRIGGER two_step_date_changed"
        ))
        .await;
        assert_eq!(owner().await.len(), mails, "{days} days before");
    }
    let soon = boss().await;
    assert_eq!(soon.len(), 1);
    assert!(soon[0].text.contains(ANNA));
    // Whoever is suspended hears nothing, and nobody does while the clock may be wrong.
    o.sql(
        "ALTER TABLE mail.mailboxes DISABLE TRIGGER two_step_date_changed;
         UPDATE mail.mailboxes SET two_step_due_at = now() - interval '1 hour';
         ALTER TABLE mail.mailboxes ENABLE TRIGGER two_step_date_changed"
            .into(),
    )
    .await;
    assert!(owner().await.is_empty(), "not before it is locked");
    o.w.provision_later().await;
    let locked = owner().await;
    assert_eq!(locked.len(), 2);
    assert!(locked[0].text.contains("over"));
    assert!(boss().await.is_empty(), "once a day");
    o.sql(day.into()).await;
    let told = boss().await;
    assert_eq!(told.len(), 1);
    assert!(told[0].text.contains("no longer opens"));
    assert!(owner().await.is_empty());
}

/// Names a private address with nothing but what comes into the mailbox, as somebody with an app
/// password could. Returns the first answer that is not good.
async fn names(o: &Office, email: &str) -> Result<(), Reply> {
    let ip = random_ip();
    let guest = |path: &'static str, body: Value| {
        let w = &o.w;
        async move {
            let path = format!("/api/v1/mailbox-recovery/{path}");
            w.post(&path, body).from(ip).send().await
        }
    };
    guest("request", json!({"address": ANNA})).await.expect(202);
    let sent = o.w.deliver().await;
    let text = &to(&sent, ANNA)[0].text;
    if !text.contains("mailbox/recovery#token=") {
        assert!(text.contains(PAGE), "{text}");
        // It is told, and a link from before does not help.
        o.sql(format!(
            "INSERT INTO mail.mailbox_links (token_hash, mailbox_id, customer_id, purpose, expires_at)
             VALUES (sha256('from before'), '{}', '{}', 'address', now() + interval '1 hour')",
            o.anna, o.customer
        ))
        .await;
        let body = json!({"token": "from before", "email": email});
        let open = guest("open", json!({"token": "from before"})).await;
        open.expect_error(409, "CONFLICT");
        return Err(guest("change", body).await);
    }
    let read = link_token(to(&sent, ANNA)[0], "mailbox/recovery");
    let named = guest("change", json!({"token": read, "email": email})).await;
    named.expect(202);
    let read = link_token(
        to(&o.w.deliver().await, email)[0],
        "mailbox/recovery/confirm",
    );
    guest("confirm", json!({"token": read})).await.expect(200);
    o.w.deliver().await;
    Ok(())
}

async fn days_pass(o: &Office, days: u8) {
    o.sql(format!(
        "UPDATE mail.mailbox_recovery SET usable_from = usable_from - interval '{days} days',
             confirmed_at = confirmed_at - interval '{days} days';
         UPDATE mail.mailboxes SET two_step_asked_at = two_step_asked_at - interval '{days} days',
             two_step_due_at = two_step_due_at - interval '{days} days',
             two_step_told_at = coalesce(two_step_told_at, now()) - interval '{days} days'
         WHERE two_step_due_at IS NOT NULL"
    ))
    .await;
}

/// Whether a code for a new password goes to a private address.
async fn helps(o: &Office, email: &str) -> bool {
    let asked =
        o.w.post("/api/v1/mailbox-password/forgot", json!({"address": ANNA}));
    asked.from(random_ip()).send().await.expect(202);
    !to(&o.w.deliver().await, email).is_empty()
}

/// The thief has an app password, so he reads what arrives and nothing else.
#[tokio::test]
#[ignore = "needs services"]
async fn whoever_only_reads_the_mail_gets_no_further_where_the_company_asks() {
    const THIEF: &str = "thief@gmail.test";
    for locked in [false, true] {
        let o = if locked {
            Office::locked().await
        } else {
            let o = Office::new().await;
            o.asks().await;
            o
        };
        o.w.deliver().await;
        let refused = names(&o, THIEF).await.expect_err("named an address");
        refused.expect_error(409, "CONFLICT");
        // The link to confirm it was sent before the company asked.
        o.sql(format!(
            "INSERT INTO mail.mailbox_links (token_hash, mailbox_id, customer_id, purpose, email, expires_at)
             VALUES (sha256('confirms'), '{}', '{}', 'confirm', '{THIEF}', now() + interval '1 hour')",
            o.anna, o.customer
        ))
        .await;
        let confirm = o.w.post(
            "/api/v1/mailbox-recovery/confirm",
            json!({"token": "confirms"}),
        );
        let confirm = confirm.from(random_ip()).send().await;
        confirm.expect_error(409, "CONFLICT");
        assert!(!helps(&o, THIEF).await);
    }
    // With two-step sign-in the owner names one again.
    let o = Office::new().await;
    o.asks().await;
    o.set_up().await;
    assert!(names(&o, PRIVATE).await.is_ok());
}

/// Named by a thief some days before the company began to ask: it helps with nothing until
/// two-step sign-in is set up. The owner still can do that alone, while there is time.
#[tokio::test]
#[ignore = "needs services"]
async fn an_address_counts_only_if_it_worked_before_the_company_asked() {
    for (days_before, counts) in [(6, false), (8, true)] {
        let o = Office::new().await;
        assert!(names(&o, PRIVATE).await.is_ok());
        days_pass(&o, days_before).await;
        o.asks().await;
        days_pass(&o, 5).await;
        assert_eq!(helps(&o, PRIVATE).await, counts);
        let mut v = o.visitor();
        let proof = if counts { "private" } else { "mailbox" };
        assert_eq!(v.signs_in().await["proof"], proof);
        days_pass(&o, 10).await;
        o.w.provision_later().await;
        assert!(o.account().locked);
        o.w.deliver().await;
        let proof = if counts { "private" } else { "administrator" };
        assert_eq!(v.signs_in().await["proof"], proof);
        assert_eq!(helps(&o, PRIVATE).await, counts);
        // An administrator who invites the owner there knows the address.
        let path = format!("/mailboxes/{}/invitation", o.anna);
        let invited = o.call("POST", &path, json!({"email": PRIVATE})).await;
        invited.expect(202);
        let sent = o.w.deliver().await;
        let token = link_token(to(&sent, PRIVATE)[0], "mailbox/password");
        o.sql("UPDATE mail.mailbox_recovery SET confirmed_at = now() - interval '40 days'".into())
            .await;
        let body = json!({"token": token, "password": NEW});
        let chosen = o.w.post("/api/v1/mailbox-password/set", body);
        chosen.from(random_ip()).send().await.expect(204);
        o.w.provision_later().await;
        o.w.deliver().await;
        assert!(o.account().locked);
        let state = v.open(json!({"address": ANNA, "password": NEW})).await;
        assert_eq!(state.expect(200).data()["proof"], "private");
        // The end of the rule ends that as well.
        o.sql("UPDATE customer.sign_in_rules SET mailbox_two_step_days = NULL".into())
            .await;
        o.sql("UPDATE mail.mailbox_recovery SET vouched = false".into())
            .await;
        assert!(helps(&o, PRIVATE).await);
    }
}

/// Without a private address and without an administrator, before the time is over.
#[tokio::test]
#[ignore = "needs services"]
async fn the_owner_sets_it_up_alone_while_there_is_time() {
    let o = Office::new().await;
    o.asks().await;
    let mut v = o.visitor();
    assert_eq!(v.signs_in().await["proof"], "mailbox");
    let sent = v.send("POST", "/two-step/link", Value::Null).await;
    sent.expect(202);
    let link = link_token(to(&o.w.deliver().await, ANNA)[0], PAGE);
    v.open(json!({"token": link, "password": PASSWORD}))
        .await
        .expect(200);
    v.sets_up(json!({"password": PASSWORD})).await;
    assert!(o.account().two_step);
}

#[tokio::test]
#[ignore = "needs services"]
async fn strangers_do_not_shut_the_owner_out() {
    let o = Office::new().await;
    let (link, second) = (o.admin_link().await, "second");
    let mut at_home = o.visitor();
    at_home.ip = "198.51.100.7".parse().unwrap();
    let mut in_the_webmail = o.visitor();
    in_the_webmail.ip = "203.0.113.7".parse().unwrap();
    o.sql(format!(
        "INSERT INTO abuse.sign_in_networks (mailbox_id, customer_id, day, network, last_at)
         VALUES ('{0}', '{1}', current_date, '198.51.100.0/24', now());
         INSERT INTO trace.sign_ins (day, mailbox_id, customer_id, way, result, address, count, first_at, last_at)
         VALUES (current_date, '{0}', '{1}', 'webmail', 'ok', '203.0.113.200', 1, now(), now()),
                (current_date, '{0}', '{1}', 'webmail', 'wrong_password', '192.0.2.9', 1, now(), now());
         INSERT INTO mail.mailbox_links (token_hash, mailbox_id, customer_id, purpose, expires_at)
         VALUES (sha256('{second}'), '{0}', '{1}', 'security', now() + interval '1 hour')",
        o.anna, o.customer
    ))
    .await;
    let wrong = json!({"address": ANNA, "password": "a wrong one"});
    let tries = async |ips: &[IpAddr], body: &Value| {
        o.w.engine.calls.lock().unwrap().clear();
        for ip in ips {
            let mut one = o.visitor();
            one.ip = *ip;
            one.open(body.clone()).await;
        }
        let calls = o.w.engine.calls.lock().unwrap();
        calls
            .iter()
            .filter(|call| call.starts_with("owner"))
            .count()
    };
    // However many they are, they ask the mail server only so often.
    let strangers: Vec<IpAddr> = (0..70).map(|_| random_ip()).collect();
    assert_eq!(tries(&strangers, &wrong).await, 60);
    let right = json!({"address": ANNA, "password": PASSWORD});
    let refused = o.visitor().open(right.clone()).await;
    refused.expect_error(429, "RATE_LIMITED");
    let mut unlucky = o.visitor();
    unlucky.ip = "192.0.2.10".parse().unwrap();
    let refused = unlucky.open(right.clone()).await;
    refused.expect_error(429, "RATE_LIMITED");
    // The owner gets in where he did before, and with a link from everywhere.
    at_home.open(right.clone()).await.expect(200);
    in_the_webmail.open(right.clone()).await.expect(200);
    // Nobody guesses for ever with a link, or in such a network.
    let guess = json!({"token": second, "password": "a wrong one"});
    assert_eq!(tries(&strangers[..12], &guess).await, 10);
    let neighbours: Vec<IpAddr> = (10..40)
        .map(|host| format!("198.51.100.{host}").parse().unwrap())
        .collect();
    assert_eq!(tries(&neighbours, &wrong).await, 19);
    in_the_webmail.open(right).await.expect(200);
    let linked = json!({"token": link, "password": PASSWORD});
    o.visitor().open(linked).await.expect(200);
}

/// The owner has confirmed the set-up, and the worker is busy or away: for the mail server the
/// password alone is still enough.
#[tokio::test]
#[ignore = "needs services"]
async fn the_password_alone_undoes_no_set_up_that_is_not_written_yet() {
    for asks in [true, false] {
        let o = Office::new().await;
        if asks {
            o.asks().await;
        }
        o.private_address().await;
        let code_asked =
            o.w.post("/api/v1/mailbox-password/forgot", json!({"address": ANNA}));
        code_asked.from(random_ip()).send().await.expect(202);
        o.w.deliver().await;
        let mut owner = o.visitor();
        let link = o.admin_link().await;
        owner
            .open(json!({"token": link, "password": PASSWORD}))
            .await
            .expect(200);
        let begun = json!({"password": PASSWORD});
        let begun = owner
            .send("POST", "/two-step/begin", begun)
            .await
            .expect(200);
        let secret = begun.data()["secret"].as_str().unwrap().to_owned();
        let cookie = format!("__Host-rm_mailbox={}", owner.cookie.clone().unwrap());
        let page = |path: &str, body: Value| {
            let path = format!("/api/v1/mailbox-security{path}");
            let call = o.w.call("POST", &path).from(owner.ip);
            call.header("cookie", &cookie).json(body).send()
        };
        // Nobody works, so this waits, and ends with what it has.
        let confirmed = page("/two-step/confirm", json!({"code": code(&secret, 0)}));
        let others = async {
            while !step_is(&o, "confirmed").await {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            let open = o.w.call("POST", "/api/v1/mailbox-security/open");
            let right = json!({"address": ANNA, "password": PASSWORD});
            let opened = open.from(random_ip()).json(right).send().await;
            let opened = opened.expect_error(409, "CONFLICT");
            assert!(opened.headers.get("set-cookie").is_none());
            // Whoever does not know the password learns nothing from it.
            let open = o.w.call("POST", "/api/v1/mailbox-security/open");
            let wrong = json!({"address": ANNA, "password": NEW});
            let wrong = open.from(random_ip()).json(wrong).send().await;
            wrong.expect_error(401, "INVALID_CREDENTIALS");
            // Nor does another tab of the owner undo it by mistake.
            let new = json!({"password": PASSWORD, "new_password": NEW});
            let changed = page("/password", new).await;
            changed.expect_error(409, "CONFLICT");
            let app = json!({"password": PASSWORD, "description": "phone"});
            let made = page("/app-passwords", app).await;
            made.expect_error(409, "CONFLICT");
            // Nor a code for a forgotten password.
            o.sql(format!(
                "INSERT INTO mail.mailbox_links (token_hash, mailbox_id, customer_id, purpose, email, expires_at)
                 VALUES (sha256('reset'), '{}', '{}', 'reset', '{PRIVATE}', now() + interval '1 hour')",
                o.anna, o.customer
            ))
            .await;
            let set = o.w.post(
                "/api/v1/mailbox-password/set",
                json!({"token": "reset", "password": NEW}),
            );
            let set = set.from(random_ip()).send().await;
            set.expect_error(409, "CONFLICT");
            assert!(step_is(&o, "confirmed").await);
        };
        let (confirmed, ()) = tokio::join!(confirmed, others);
        let state = confirmed.expect(200).data()["state"].clone();
        assert_eq!(state["pending"], true);
        assert_eq!(state["app_passwords_allowed"], false);
        o.w.provision_later().await;
        assert!(o.account().two_step);
        assert!(step_is(&o, "").await);
        // And now with a code.
        let right = json!({"address": ANNA, "password": PASSWORD, "code": code(&secret, 0)});
        o.visitor().open(right).await.expect(200);
    }
}

async fn step_is(o: &Office, step: &str) -> bool {
    sqlx::query_scalar(
        "SELECT coalesce((SELECT step FROM mail.mailbox_security WHERE mailbox_id = $1), '') = $2",
    )
    .bind(o.anna)
    .bind(step)
    .fetch_one(&o.w.root)
    .await
    .unwrap()
}
