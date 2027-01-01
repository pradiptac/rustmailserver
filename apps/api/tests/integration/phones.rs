//! Calendar, contacts and phones: what the gateway learns about each mailbox, the switches, the
//! profile for an iPhone, and the list of phones.

use std::net::IpAddr;

use resellermail_mail_engine::EnginePhone;
use serde_json::{Value, json};
use time::macros::datetime;
use uuid::Uuid;

use crate::{
    domains::{active, world},
    mailboxes::{call, create, forward, publish, with_anna},
    world::{Home, PASSWORD, PHONES, Reply, World, random_ip},
};

const ANNA: &str = "anna@example.com";

struct Office {
    w: World,
    customer: Uuid,
    token: String,
    anna: String,
}

/// Anna on the page of owners.
struct Owner<'a> {
    w: &'a World,
    ip: IpAddr,
    cookie: String,
}

impl Office {
    async fn new() -> Self {
        let (w, customer, token, anna) = with_anna().await;
        Self {
            w,
            customer,
            token,
            anna,
        }
    }
    async fn call(&self, method: &str, path: &str, body: Value) -> Reply {
        call(&self.w, &self.token, method, path, body).await
    }
    fn rule(&self) -> String {
        format!("/customers/{}/sign-in-rules/phones", self.customer)
    }
    async fn company(&self, on: bool) -> Reply {
        let body = json!({"active_sync": on});
        self.call("PUT", &self.rule(), body).await
    }
    async fn own(&self, uses: Value) {
        let body = json!({"allowed": uses});
        let path = format!("/mailboxes/{}", self.anna);
        self.call("PATCH", &path, body).await.expect(200);
    }
    async fn phones(&self) -> Value {
        let path = format!("/mailboxes/{}/phones", self.anna);
        let reply = self.call("GET", &path, Value::Null).await;
        reply.expect(200).data().clone()
    }
    /// Whom the gateway lets through.
    async fn open(&self) -> Vec<String> {
        let db = self.w.auth.db();
        resellermail_nodes::routes(db, true).await.unwrap().phones
    }
    /// As if these had signed in.
    fn on_server(&self, ids: &[&str]) {
        let account = self.w.engine.account(ANNA).unwrap().id;
        let phones = ids.iter().enumerate().map(|(slot, id)| EnginePhone {
            slot: slot.try_into().unwrap(),
            device_id: (*id).into(),
            kind: "iPhone".into(),
            first_seen_at: Some(datetime!(2026-12-01 08:00 UTC)),
            last_seen_at: Some(datetime!(2026-12-29 08:00 UTC)),
        });
        let mut all = self.w.engine.phones.lock().unwrap();
        all.insert(account, phones.collect());
    }
    fn left_on_server(&self) -> usize {
        let account = self.w.engine.account(ANNA).unwrap().id;
        self.w.engine.phones.lock().unwrap()[&account].len()
    }
    /// The last look at the mail server is long ago.
    async fn later(&self) {
        for sql in [
            "UPDATE mail.mailboxes SET checked_at = now() - interval '1 hour'",
            "UPDATE mail.mailbox_phones SET checked_at = now() - interval '1 hour'",
        ] {
            self.w.sql(sql).await;
        }
    }
    async fn owner(&self) -> Owner<'_> {
        let ip = random_ip();
        let body = json!({"address": ANNA, "password": PASSWORD});
        let open = self.w.post("/api/v1/mailbox-security/open", body);
        let reply = self.w.while_working(open.from(ip).send()).await.expect(200);
        let cookie = reply.headers["set-cookie"].to_str().unwrap();
        let cookie = cookie.split(';').next().unwrap().to_owned();
        Owner {
            w: &self.w,
            ip,
            cookie,
        }
    }
}

fn text_of(reply: &Reply) -> String {
    String::from_utf8(reply.bytes.clone()).unwrap()
}

impl Owner<'_> {
    async fn make(&self, body: Value) -> Reply {
        let call = self
            .w
            .call("POST", "/api/v1/mailbox-security/app-passwords");
        let call = call.from(self.ip).header("cookie", &self.cookie).json(body);
        self.w.while_working(call.send()).await
    }
    async fn send(&self, method: &str, path: &str) -> Reply {
        let path = format!("/api/v1/mailbox-security{path}");
        let call = self.w.call(method, &path).from(self.ip);
        call.header("cookie", &self.cookie).send().await
    }
}

/// All three switches, and everything that closes a mailbox.
#[tokio::test]
#[ignore = "needs services"]
async fn phones_get_in_only_with_every_switch() {
    let mut o = Office::new().await;
    let before = o.call("GET", &o.rule(), Value::Null).await.expect(200);
    assert_eq!(
        before.data(),
        &json!({"active_sync": false, "offered": true, "server": PHONES, "people": 1, "allowed": 1})
    );
    assert!(o.open().await.is_empty(), "off for every company at first");
    let none = o.phones().await;
    assert_eq!(
        (&none["active_sync"], &none["checking"]),
        (&json!(false), &json!(false))
    );

    let on = o.company(true).await.expect(200);
    assert_eq!(on.data()["active_sync"], true);
    assert_eq!(o.open().await, [ANNA]);
    let changed = "sign_in_rules.phones_changed";
    assert!(o.w.audited(changed, o.customer).await);
    assert!(o.w.deliver().await.is_empty(), "the company did it itself");
    let db = o.w.auth.db();
    let platform_off = resellermail_nodes::routes(db, false).await.unwrap();
    assert!(platform_off.phones.is_empty());

    o.own(json!({"active_sync": false})).await;
    assert!(o.open().await.is_empty());
    let rule = o.call("GET", &o.rule(), Value::Null).await.expect(200);
    assert_eq!(
        (&rule.data()["people"], &rule.data()["allowed"]),
        (&json!(1), &json!(0))
    );
    o.own(json!({"active_sync": true})).await;
    assert_eq!(o.open().await, [ANNA]);

    // Blocked for sending: reading goes on, as in other programs.
    o.w.sql("UPDATE mail.mailboxes SET sending_blocked_at = now(), sending_block_rank = 1")
        .await;
    assert_eq!(o.open().await, [ANNA]);
    o.w.sql("UPDATE mail.mailboxes SET sending_blocked_at = NULL, sending_block_rank = NULL")
        .await;
    let path = format!("/mailboxes/{}/suspend", o.anna);
    let body = json!({"reason": "admin"});
    o.call("POST", &path, body).await.expect(200);
    assert!(o.open().await.is_empty(), "suspended");
    let path = format!("/mailboxes/{}/restore", o.anna);
    o.call("POST", &path, json!({})).await.expect(200);
    assert_eq!(o.open().await, [ANNA]);

    // Somebody above tells the company.
    let platform = o.w.user(Home::Platform, "SUPER_ADMIN").await;
    let above = o.w.sign_in(&platform).await;
    o.w.deliver().await;
    let off = json!({"active_sync": false});
    call(&o.w, &above, "PUT", &o.rule(), off).await.expect(200);
    let sent = o.w.deliver().await;
    assert_eq!(sent.len(), 1);
    assert!(
        sent[0].text.contains("the operator of the platform"),
        "{}",
        sent[0].text
    );
    assert!(sent[0].text.contains("no longer synchronize"));
    assert!(o.open().await.is_empty());

    // Not offered: it can be turned off, not on.
    o.company(true).await.expect(200);
    o.w.without_active_sync();
    let rule = o.call("GET", &o.rule(), Value::Null).await.expect(200);
    assert_eq!(
        (&rule.data()["offered"], &rule.data()["server"]),
        (&json!(false), &Value::Null)
    );
    assert_eq!(o.phones().await["active_sync"], false);
    o.company(false).await.expect(200);
    o.company(true).await.expect_error(409, "CONFLICT");
}

/// A shared mailbox has no phones, whatever stands in its row.
#[tokio::test]
#[ignore = "needs services"]
async fn a_shared_mailbox_has_no_phones() {
    let o = Office::new().await;
    o.company(true).await.expect(200);
    let body = json!({"address": "team@example.com", "kind": "shared", "members": [o.anna]});
    let team = o.call("POST", "/mailboxes", body).await.expect(202);
    assert_eq!(team.data()["allowed"]["active_sync"], false);
    let id = team.data()["id"].as_str().unwrap().to_owned();
    o.w.provision().await;
    o.w.sql("UPDATE mail.mailboxes SET allow_active_sync = true")
        .await;
    assert_eq!(o.open().await, [ANNA]);
    let path = format!("/mailboxes/{id}/phones");
    o.call("GET", &path, Value::Null)
        .await
        .expect_error(409, "CONFLICT");
    let path = format!("/mailboxes/{id}");
    let body = json!({"allowed": {"active_sync": true}});
    o.call("PATCH", &path, body)
        .await
        .expect_error(422, "VALIDATION_FAILED");
}

#[tokio::test]
#[ignore = "needs services"]
async fn phones_are_listed_and_removed() {
    let o = Office::new().await;
    o.w.provision().await;
    let list = async || o.phones().await["items"].clone();
    o.on_server(&["APPLDNQWERTZ42", "SEC1234567890AB"]);
    assert_eq!(list().await, json!([]), "nobody looked while it was off");
    o.company(true).await.expect(200);
    o.later().await;
    assert_eq!(o.phones().await["checking"], true);
    o.w.provision().await;
    let now = o.phones().await;
    assert_eq!(now["checking"], false);
    assert_eq!(now["items"].as_array().unwrap().len(), 2);
    let first = &now["items"][0];
    assert_eq!(first["name"], "iPhone");
    assert_eq!(first["device_id"], "APPL…TZ42");
    assert_eq!(first["last_seen_at"], "2026-12-29T08:00:00Z");
    let all = now.to_string();
    assert!(!all.contains("APPLDNQWERTZ42"), "{all}");

    // Another list than the one that somebody looked at: the right one goes all the same.
    o.on_server(&["NEW1111111111", "SEC1234567890AB", "APPLDNQWERTZ42"]);
    let id = first["id"].as_str().unwrap();
    let path = format!("/mailboxes/{}/phones/{id}", o.anna);
    let gone = o.call("DELETE", &path, Value::Null).await.expect(202);
    assert_eq!(gone.data()["items"][0]["removing"], true);
    assert!(
        o.w.audited("mailbox.phone_removed", o.anna.parse().unwrap())
            .await
    );
    o.w.provision().await;
    let after = o.phones().await;
    let names: Vec<_> = after["items"].as_array().unwrap().iter().collect();
    assert_eq!(names.len(), 2);
    assert!(
        names
            .iter()
            .all(|one| one["id"] != id && one["removing"] == false)
    );
    o.call("DELETE", &path, Value::Null).await.expect(404);

    // The owner sees the same, and nobody without the cookie does.
    let owner = o.owner().await;
    let seen = owner.send("GET", "/phones").await.expect(200);
    assert_eq!(seen.data()["items"], after["items"]);
    let id = after["items"][0]["id"].as_str().unwrap();
    let path = format!("/phones/{id}");
    owner.send("DELETE", &path).await.expect(202);
    o.w.provision().await;
    assert_eq!(o.left_on_server(), 1);
    let stranger = Owner {
        cookie: "__Host-rm_mailbox=x".into(),
        ..owner
    };
    stranger.send("GET", "/phones").await.expect(401);
    stranger.send("DELETE", &path).await.expect(401);

    // With the app passwords go the phones that used them.
    let path = format!("/mailboxes/{}/app-passwords", o.anna);
    o.call("DELETE", &path, Value::Null).await;
    o.w.provision().await;
    assert_eq!(o.left_on_server(), 0);
    // Off: nothing is shown, and what is stored goes with the mailbox.
    o.company(false).await.expect(200);
    assert_eq!(list().await, json!([]));
    o.w.sql("UPDATE mail.mailboxes SET status = 'deleted', deleted_at = now()")
        .await;
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM mail.mailbox_phones")
        .fetch_one(&o.w.root)
        .await
        .unwrap();
    assert_eq!(rows, 0);
}

/// The mail server does not answer about phones. Everything else goes on.
#[tokio::test]
#[ignore = "needs services"]
async fn a_phone_goes_also_when_the_first_try_fails() {
    let o = Office::new().await;
    o.company(true).await.expect(200);
    o.on_server(&["APPLDNQWERTZ42"]);
    o.later().await;
    o.phones().await;
    o.w.provision().await;
    let id = o.phones().await["items"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let path = format!("/mailboxes/{}/phones/{id}", o.anna);
    o.call("DELETE", &path, Value::Null).await.expect(202);
    *o.w.engine.no_phones.lock().unwrap() = true;
    o.own(json!({"pop3": true})).await;
    o.w.provision().await;
    let mailbox = o
        .call("GET", &format!("/mailboxes/{}", o.anna), Value::Null)
        .await;
    assert_eq!(mailbox.expect(200).data()["pending"], false);
    assert_eq!(o.left_on_server(), 1);
    *o.w.engine.no_phones.lock().unwrap() = false;
    o.w.provision_later().await;
    assert_eq!(o.left_on_server(), 0);
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_page_and_the_connection_say_what_a_phone_needs() {
    let o = Office::new().await;
    o.w.provision().await;
    let connection = format!("/mailboxes/{}/connection", o.anna);
    let phones = o.call("GET", &connection, Value::Null).await.expect(200);
    let phones = phones.data()["phones"].clone();
    assert_eq!(phones["username"], ANNA);
    assert_eq!(phones["mail"]["imap"]["port"], 993);
    assert_eq!(phones["mail"]["smtp"]["port"], 465);
    let url = phones["calendars"]["url"].as_str().unwrap();
    assert!(
        url.starts_with("http") && url.ends_with("/dav/cal"),
        "{url}"
    );
    assert_eq!(phones["active_sync"], Value::Null);

    o.company(true).await.expect(200);
    let owner = o.owner().await;
    let state = owner.send("GET", "").await.expect(200);
    let exchange = json!({"server": PHONES, "username": ANNA, "domain": ""});
    assert_eq!(state.data()["phones"]["active_sync"], exchange);
    assert_eq!(state.data()["may_use"]["active_sync"], true);
    let phones = o.call("GET", &connection, Value::Null).await.expect(200);
    assert_eq!(phones.data()["phones"], state.data()["phones"]);

    o.own(json!({"active_sync": false, "dav": false, "sending": false}))
        .await;
    let state = owner.send("GET", "").await.expect(200);
    let phones = &state.data()["phones"];
    for off in ["calendars", "contacts", "active_sync"] {
        assert_eq!(phones[off], Value::Null);
    }
    assert_eq!(phones["mail"]["smtp"], Value::Null);
    assert_eq!(state.data()["may_use"]["active_sync"], false);
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_iphone_gets_its_profile_for_ten_minutes() {
    let o = Office::new().await;
    o.w.provision().await;
    let owner = o.owner().await;
    let make = async || {
        let made = owner.send("POST", "/phone-profile").await.expect(201);
        let url = made.data()["url"].as_str().unwrap().to_owned();
        let at = url.find("/api/v1/mailbox-phone-profile/").unwrap();
        url[at..].to_owned()
    };
    let get = async |path: &str| o.w.get(path).from(random_ip()).send().await;
    let first = make().await;
    let profile = get(&first).await.expect(200);
    let kind = profile.headers["content-type"].to_str().unwrap();
    assert_eq!(kind, "application/x-apple-aspen-config");
    assert_eq!(profile.headers["cache-control"], "no-store");
    let text = text_of(&profile);
    for part in [
        "com.apple.mail.managed",
        "com.apple.caldav.account",
        "com.apple.carddav.account",
        ANNA,
    ] {
        assert!(text.contains(part), "{part} is not in {text}");
    }
    assert!(!text.contains(PASSWORD));
    get(&first).await.expect(200);

    // Only the last one works, and it says what holds now.
    let second = make().await;
    let over = get(&first).await;
    assert_eq!(over.status, 404);
    assert!(text_of(&over).starts_with("This link does not work any more"));
    o.own(json!({"dav": false})).await;
    let text = text_of(&get(&second).await.expect(200));
    assert!(text.contains("mail.managed") && !text.contains("caldav"));

    // It opens nothing else, and no other link opens it.
    let token = second.rsplit('/').next().unwrap();
    for path in [
        "/api/v1/mailbox-security/link",
        "/api/v1/mailbox-password/open",
    ] {
        let reply = o.w.post(path, json!({"token": token})).send().await;
        reply.expect_error(422, "INVALID_LINK");
    }
    assert_eq!(get("/api/v1/mailbox-phone-profile/x").await.status, 404);
    let id: Uuid = o.anna.parse().unwrap();
    assert!(o.w.audited("mailbox.phone_profile_made", id).await);
    for table in ["audit.audit_logs", "mail.mailbox_links"] {
        let sql = format!("SELECT coalesce(string_agg(t::text, ' '), '') FROM {table} t");
        let all: String = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_one(&o.w.root)
            .await
            .unwrap();
        assert!(!all.contains(token), "{table}");
    }

    o.w.sql("UPDATE mail.mailbox_links SET expires_at = now() - interval '1 second', created_at = now() - interval '11 minutes'").await;
    assert_eq!(get(&second).await.status, 404);
    let third = make().await;
    o.w.sql("UPDATE mail.mailboxes SET suspension_reason = 'admin', suspension_rank = 1")
        .await;
    assert_eq!(get(&third).await.status, 404);
}

#[tokio::test]
#[ignore = "needs services"]
async fn nothing_is_offered_where_everything_is_off() {
    let o = Office::new().await;
    o.w.provision().await;
    o.own(json!({"imap": false, "dav": false})).await;
    let owner = o.owner().await;
    let reply = owner.send("POST", "/phone-profile").await;
    reply.expect_error(409, "CONFLICT");
}

/// Calendars are named by the first address of a mailbox. The gateway compares with it, and
/// must know every other address of the same person, in second domains as well.
#[tokio::test]
#[ignore = "needs services"]
async fn the_gateway_learns_every_name_of_a_mailbox() {
    let (w, _, token) = world().await;
    let main = active(&w, &token, "company.example").await;
    publish(&w, &token, &main).await;
    let second = active(&w, &token, "company.test").await;
    let names = async || {
        let mut names = resellermail_nodes::routes(w.auth.db(), true)
            .await
            .unwrap()
            .names;
        names.sort();
        names
    };
    let pair = |name: &str, main: &str| (name.to_owned(), main.to_owned());
    let anna = create(&w, &token, "anna@company.example").await.expect(202);
    let anna = anna.data()["id"].as_str().unwrap().to_owned();
    forward(&w, &token, "away@company.example", &["x@outside.test"])
        .await
        .expect(202);
    w.provision().await;
    assert_eq!(names().await, [], "a first address alone says nothing new");

    let path = format!("/mailboxes/{anna}/aliases");
    let body = json!({"aliases": ["info"]});
    call(&w, &token, "PUT", &path, body).await.expect(200);
    let path = format!("/domains/{second}/main");
    let body = json!({"main": main});
    call(&w, &token, "PUT", &path, body).await.expect(200);
    let of_anna = "anna@company.example";
    assert_eq!(
        names().await,
        [
            pair("anna@company.test", of_anna),
            pair("info@company.example", of_anna),
            pair("info@company.test", of_anna),
        ]
    );
    w.provision().await;
    let path = format!("/mailboxes/{anna}/address");
    let body = json!({"address": "anna.k@company.example"});
    call(&w, &token, "POST", &path, body).await.expect(202);
    let now = names().await;
    assert!(now.contains(&pair("info@company.example", "anna.k@company.example")));
    assert!(now.iter().all(|(_, main)| main == "anna.k@company.example"));

    let path = format!("/mailboxes/{anna}");
    call(&w, &token, "DELETE", &path, Value::Null).await;
    assert!(
        names()
            .await
            .iter()
            .all(|(_, main)| main == "anna.k@company.example")
    );
}

/// Only a password that was made for ActiveSync works there, and it has more rights only while
/// all three switches are on.
#[tokio::test]
#[ignore = "needs services"]
async fn an_app_password_for_exchange_follows_the_switches() {
    let o = Office::new().await;
    o.w.provision().await;
    let owner = o.owner().await;
    let ask = |more: Value| {
        let mut body = json!({"password": PASSWORD, "description": "Phone"});
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        body
    };
    let exchange = || ask(json!({"active_sync": true}));
    // The company has not switched it on.
    owner.make(exchange()).await.expect_error(409, "CONFLICT");
    assert!(o.w.engine.account(ANNA).unwrap().credentials.is_empty());
    o.company(true).await.expect(200);
    o.w.provision_later().await;
    // The worker of `make` stops with its answer, and must not have begun something else.
    o.own(json!({"active_sync": false})).await;
    o.w.provision().await;
    owner.make(exchange()).await.expect_error(409, "CONFLICT");
    o.own(json!({"active_sync": true})).await;
    o.w.provision().await;

    let made = owner.make(exchange()).await.expect(201);
    assert_eq!(
        made.data()["state"]["app_passwords"][0]["active_sync"],
        true
    );
    let usual = owner.make(ask(json!({}))).await.expect(201);
    let shown = usual.data()["state"]["app_passwords"].as_array().unwrap();
    let kinds: Vec<&Value> = shown.iter().map(|one| &one["active_sync"]).collect();
    assert_eq!(kinds, [&json!(true), &json!(false)]);
    let on = || o.w.engine.account(ANNA).unwrap().settings.active_sync;
    o.w.provision().await;
    assert!(on());

    // The switch of the company reaches a mailbox with such a password at once.
    o.company(false).await.expect(200);
    o.w.provision().await;
    assert!(!on());
    o.company(true).await.expect(200);
    o.w.provision().await;
    assert!(on());
    o.own(json!({"active_sync": false})).await;
    o.w.provision().await;
    assert!(!on());
}
