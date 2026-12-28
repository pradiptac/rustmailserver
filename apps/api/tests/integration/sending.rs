//! Stolen mailboxes: counting, blocking, cases, complaints and blocklists.

use std::{collections::BTreeMap, sync::Mutex};

use aws_lc_rs::hmac::{self, HMAC_SHA256, Key};
use axum::{Router, body::Body, http::Request};
use base64::{Engine, engine::general_purpose::STANDARD};
use resellermail_abuse::{Detector, Lookup, check_blocklists, clean_up, read_reports};
use resellermail_config::AbuseSettings;
use resellermail_crypto::Sealer;
use resellermail_mail_engine::{
    AccountAccess, DmarcSource, ExternalReport, MailError, MailReports, ReportAbout, ReportId,
    id_text,
};
use resellermail_monitoring_worker::{conditions, hooks::mail_events};
use resellermail_rbac::Db;
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};
use tower::ServiceExt;
use uuid::Uuid;

use crate::{
    domains::{active, id_of, platform},
    mailboxes::publish,
    world::{Home, NODE, PASSWORD, Reply, World, encryption_keys, portals},
};

const SECRET: &str = "a secret of the mail server with enough letters";
const ANNA: &str = "anna@example.com";

/// A customer of a reseller that has example.com with the mailbox anna@, on the server
/// with the account number 1000.
struct Scene {
    w: World,
    customer: Uuid,
    /// Tokens of administrators.
    platform: String,
    seller: String,
    owner: String,
    domain: String,
    anna: String,
    hooks: Router,
    events: Mutex<u64>,
}

impl Scene {
    async fn new() -> Self {
        let w = World::new().await;
        w.check_node().await;
        let master = w.reseller(None).await;
        let reseller = w.reseller(Some(master)).await;
        let customer = w.customer(Some(reseller)).await;
        let platform = platform(&w).await;
        let seller = w.user(Home::Reseller(reseller), "RESELLER_ADMIN").await;
        let seller = w.sign_in(&seller).await;
        let owner = w.user(Home::Customer(customer), "CUSTOMER_ADMIN").await;
        let owner = w.sign_in(&owner).await;
        let domain = active(&w, &owner, "example.com").await;
        publish(&w, &owner, &domain).await;
        let secrets = BTreeMap::from([(NODE.to_owned(), SECRET.into())]);
        let mut scene = Self {
            hooks: mail_events::router(&Db::new(w.app.clone()), secrets),
            w,
            customer,
            platform,
            seller,
            owner,
            domain,
            anna: String::new(),
            events: Mutex::new(0),
        };
        scene.anna = scene.mailbox(ANNA, 1000).await;
        scene.w.deliver().await;
        scene
    }

    /// Creates a mailbox whose account has this number on the server.
    async fn mailbox(&self, address: &str, number: u64) -> String {
        let body = json!({"address": address, "password": PASSWORD});
        let made = self.call(&self.owner, "POST", "/mailboxes", body).await;
        let id = id_of(made.expect(202).data());
        self.w.provision().await;
        let engine_id = id_text(number);
        {
            let mut accounts = self.w.engine.accounts.lock().unwrap();
            accounts.get_mut(address).unwrap().id.clone_from(&engine_id);
        }
        sqlx::query("UPDATE mail.mailboxes SET engine_id = $2 WHERE id = $1")
            .bind(id.parse::<Uuid>().unwrap())
            .bind(engine_id)
            .execute(&self.w.root)
            .await
            .unwrap();
        id
    }

    async fn call(&self, token: &str, method: &str, path: &str, body: Value) -> Reply {
        let mut call = self.w.call(method, &format!("/api/v1{path}")).token(token);
        if !body.is_null() {
            call = call.json(body);
        }
        let reply = call.send().await;
        assert_ne!(reply.status, 500, "{method} {path}");
        reply
    }

    async fn read(&self, token: &str, path: &str) -> Value {
        let reply = self.call(token, "GET", path, Value::Null).await;
        reply.expect(200).data().clone()
    }

    async fn anna(&self) -> Value {
        let path = format!("/mailboxes/{}", self.anna);
        self.read(&self.owner, &path).await
    }

    fn event(&self, at: OffsetDateTime, kind: &str, data: &Value) -> Value {
        let mut next = self.events.lock().unwrap();
        *next += 1;
        json!({"id": next.to_string(), "createdAt": at.format(&Rfc3339).unwrap(),
               "type": kind, "data": data})
    }

    fn sent(&self, at: OffsetDateTime, from: &str, to: &[String], queue: u64) -> Value {
        let expires = (at + Duration::days(3)).format(&Rfc3339).unwrap();
        let data = json!({"from": from, "to": to, "queueId": queue, "spanId": 0,
                          "expires": expires});
        self.event(at, "queue.authenticated-message-queued", &data)
    }

    async fn post(&self, body: &[u8], signature: &str) -> u16 {
        let request = Request::post(format!("/hooks/mail-events/{NODE}"))
            .header("content-length", body.len())
            .header("x-signature", signature)
            .body(Body::from(body.to_vec()))
            .unwrap();
        let answer = self.hooks.clone().oneshot(request).await.unwrap();
        answer.status().as_u16()
    }

    async fn report(&self, events: &[Value]) {
        let body = json!({ "events": events }).to_string();
        assert_eq!(self.post(body.as_bytes(), &sign(&body)).await, 204);
    }

    fn detector(&self) -> Detector {
        let sealer = Sealer::new(&encryption_keys()).unwrap();
        let db = Db::new(self.w.app.clone());
        Detector::new(db, sealer, portals(), AbuseSettings::default())
    }

    /// Looks at the figures once, and lets the provisioning worker act on it.
    async fn detect(&self) -> usize {
        let blocked = self.detector().run_once().await.unwrap();
        self.w.provision().await;
        blocked
    }

    /// Sends to addresses that do not exist, as somebody with a bought list.
    async fn abuse(&self, from: &str, queue: u64) {
        let now = OffsetDateTime::now_utc();
        let mut events = Vec::new();
        for number in 0..30 {
            let to = [format!("p{number}@elsewhere.test")];
            events.push(self.sent(now, from, &to, queue + number));
            let refused = json!({"queueId": queue + number, "to": to[0], "from": from});
            if number < 20 {
                events.push(self.event(now, "delivery.dsn-perm-fail", &refused));
            }
        }
        self.report(&events).await;
    }

    async fn new_password(&self) {
        let path = format!("/mailboxes/{}/password", self.anna);
        let body = json!({"password": "another long password 77"});
        self.call(&self.owner, "POST", &path, body)
            .await
            .expect(202);
        self.w.provision().await;
    }

    async fn lift(&self, token: &str) -> Reply {
        let path = format!("/mailboxes/{}/sending-block", self.anna);
        self.call(token, "DELETE", &path, Value::Null).await
    }

    async fn block(&self, token: &str, body: Value) -> Reply {
        let path = format!("/mailboxes/{}/sending-block", self.anna);
        self.call(token, "POST", &path, body).await
    }

    async fn only_case(&self) -> Value {
        let cases = self.read(&self.seller, "/abuse-cases").await;
        let [case] = &cases.as_array().unwrap()[..] else {
            panic!("{cases}");
        };
        case.clone()
    }

    async fn figure(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&self.w.root)
            .await
            .unwrap()
    }
}

fn sign(body: &str) -> String {
    let key = Key::new(HMAC_SHA256, SECRET.as_bytes());
    STANDARD.encode(hmac::sign(&key, body.as_bytes()))
}

fn outside(count: usize) -> Vec<String> {
    (0..count).map(|n| format!("p{n}@elsewhere.test")).collect()
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_stolen_mailbox_is_blocked_and_its_waiting_mail_cancelled() {
    let s = Scene::new().await;
    s.mailbox("joanna@example.com", 1001).await;
    let call = json!({"aliases": ["office"]});
    let path = format!("/mailboxes/{}/aliases", s.anna);
    s.call(&s.owner, "PUT", &path, call).await.expect(200);
    s.w.provision().await;
    *s.w.engine.waiting.lock().unwrap() = [
        (1, ANNA),
        (2, "office@example.com"),
        // Known only from the events.
        (3, "Anna+shop@Example.com"),
        (4, "joanna@example.com"),
        (5, "anna@example.com.au"),
        (6, "x+anna@example.com"),
        (7, "friend@elsewhere.test"),
    ]
    .map(|(id, from)| (id, from.to_owned()))
    .into();
    let now = OffsetDateTime::now_utc();
    s.report(&[s.sent(now, "Anna+shop@Example.com", &outside(1), 3)])
        .await;
    s.abuse("office@example.com", 100).await;
    assert_eq!(s.detect().await, 1);

    let account = s.w.engine.account(ANNA).unwrap();
    assert_eq!(account.settings.access, AccountAccess::NoSending);
    let calls = s.w.engine.calls.lock().unwrap().join("\n");
    assert!(calls.contains("revoke"), "{calls}");
    let waiting: Vec<u64> = s.w.engine.waiting.lock().unwrap().keys().copied().collect();
    assert_eq!(waiting, [4, 5, 6, 7]);

    // Its owner learns what to do, and not why.
    let anna = s.anna().await;
    assert_eq!(anna["access"], "no_sending");
    assert_eq!(anna["sending_block"]["password_changed"], false);
    let message = anna["sending_block"]["message"].as_str().unwrap();
    assert!(message.contains("Set a new password"), "{message}");
    let case = s.only_case().await;
    assert_eq!(case["state"], "blocked");
    assert_eq!(case["severity"], "high");
    assert_eq!(case["signs"]["refused_recipients"], 20);
    assert_eq!(case["mailbox"]["address"], ANNA);
    let refused = s.call(&s.owner, "GET", "/abuse-cases", Value::Null).await;
    refused.expect_error(403, "FORBIDDEN");

    // One email to the customer and one to its reseller.
    let emails = s.w.deliver().await;
    let mut texts: Vec<String> = emails.iter().map(|email| email.text.clone()).collect();
    texts.sort_by_key(|text| text.contains("of your customer"));
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts.iter().all(|text| text.contains(ANNA)));
    assert!(texts[0].contains("ask your provider"), "{}", texts[0]);
    assert!(texts[1].contains("of your customer"), "{}", texts[1]);

    // Nothing happens twice.
    assert_eq!(s.detect().await, 0);
    assert!(s.w.deliver().await.is_empty());

    // Mail that was accepted before the block and is reported now.
    s.w.engine
        .waiting
        .lock()
        .unwrap()
        .insert(500, "Anna+Shop@example.com".into());
    s.report(&[s.sent(now, "Anna+Shop@example.com", &outside(1), 500)])
        .await;
    s.w.provision().await;
    assert!(!s.w.engine.waiting.lock().unwrap().contains_key(&500));
}

/// The address of anna went to somebody new. What was sent before is reported late, and does not
/// count for him.
#[tokio::test]
#[ignore = "needs services"]
async fn late_reports_do_not_count_for_the_next_holder_of_an_address() {
    let s = Scene::new().await;
    let path = format!("/mailboxes/{}?release_address=true", s.anna);
    let reply = s.call(&s.owner, "DELETE", &path, Value::Null).await;
    reply.expect(202);
    s.w.provision_and_rest().await;
    let new = s.mailbox(ANNA, 1001).await;
    let now = OffsetDateTime::now_utc();
    let before = now - Duration::minutes(20);
    s.report(&[s.sent(before, ANNA, &outside(9), 1)]).await;
    s.report(&[s.sent(now + Duration::seconds(5), ANNA, &outside(1), 2)])
        .await;
    let counted: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT mailbox_id, sum(recipients)::bigint FROM abuse.sending_counts GROUP BY 1 ORDER BY 1",
    )
    .fetch_all(&s.w.root)
    .await
    .unwrap();
    let mut expected = [
        (s.anna.parse::<Uuid>().unwrap(), 9),
        (new.parse().unwrap(), 1),
    ];
    expected.sort_unstable();
    assert_eq!(counted, expected);
}

/// Ben shares support@ with others. Whoever stole his password writes as support@.
#[tokio::test]
#[ignore = "needs services"]
async fn whoever_signed_in_is_blocked_and_not_the_shared_mailbox() {
    let s = Scene::new().await;
    let ben = s.mailbox("ben@example.com", 1001).await;
    let shared = json!({"address": "support@example.com", "kind": "shared",
                        "members": [s.anna, ben]});
    let made = s.call(&s.owner, "POST", "/mailboxes", shared).await;
    let shared = id_of(made.expect(202).data());
    s.w.provision().await;
    let now = OffsetDateTime::now_utc();
    // Mail that waits: one of the thief, one of Anna, both as support@.
    *s.w.engine.waiting.lock().unwrap() =
        [(100, "support@example.com"), (900, "support@example.com")]
            .map(|(id, from)| (id, from.to_owned()))
            .into();
    let sign_in = |account: u64, span: u64| {
        let data = json!({"accountId": account, "spanId": span, "listenerId": "submissions",
                          "remoteIp": "192.0.2.7"});
        s.event(now, "auth.success", &data)
    };
    let by = |mut sent: Value, span: u64| {
        sent["data"]["spanId"] = json!(span);
        sent
    };
    // The connection is known from an earlier batch.
    s.report(&[sign_in(1000, 70), sign_in(1001, 71)]).await;
    s.report(&[by(s.sent(now, "support@example.com", &outside(1), 900), 70)])
        .await;
    let mut events = Vec::new();
    for number in 0..30 {
        let to = [format!("p{number}@elsewhere.test")];
        events.push(by(
            s.sent(now, "support@example.com", &to, 100 + number),
            71,
        ));
        let refused = json!({"queueId": 100 + number, "to": to[0], "from": "support@example.com"});
        if number < 20 {
            events.push(s.event(now, "delivery.dsn-perm-fail", &refused));
        }
    }
    s.report(&events).await;
    assert_eq!(s.detect().await, 1);

    let access = |address: &str| s.w.engine.access(address);
    assert_eq!(access("ben@example.com"), Some(AccountAccess::NoSending));
    assert_eq!(access(ANNA), Some(AccountAccess::Full));
    assert_eq!(s.only_case().await["mailbox"]["address"], "ben@example.com");
    let shared = s.read(&s.owner, &format!("/mailboxes/{shared}")).await;
    assert_eq!(shared["sending_block"], Value::Null);
    // Only the mail of the thief is taken away.
    let waiting: Vec<u64> = s.w.engine.waiting.lock().unwrap().keys().copied().collect();
    assert_eq!(waiting, [900]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_message_that_is_being_delivered_is_cancelled_later() {
    let s = Scene::new().await;
    s.w.engine.waiting.lock().unwrap().insert(1, ANNA.into());
    *s.w.engine.cannot_cancel.lock().unwrap() = Some(MailError::Busy);
    s.block(&s.seller, json!({"reason": "Asked by phone"}))
        .await
        .expect(200);
    s.w.provision().await;
    // The server refuses new mail, but the block is not complete.
    assert_eq!(s.w.engine.access(ANNA), Some(AccountAccess::NoSending));
    assert_eq!(s.anna().await["pending"], true);
    s.new_password().await;
    let early = s.lift(&s.seller).await.expect_error(409, "CONFLICT");
    assert!(
        early.body.to_string().contains("still being removed"),
        "{}",
        early.body
    );

    *s.w.engine.cannot_cancel.lock().unwrap() = None;
    s.w.provision_later().await;
    s.w.provision().await;
    assert!(s.w.engine.waiting.lock().unwrap().is_empty());
    s.lift(&s.seller).await.expect(204);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_busy_mailbox_is_not_blocked() {
    let s = Scene::new().await;
    let now = OffsetDateTime::now_utc();
    let staff: Vec<String> = (0..300).map(|n| format!("s{n}@example.com")).collect();
    let mut events = Vec::new();
    // To all colleagues, in three hours because of the limit.
    for (ago, part) in staff.chunks(100).enumerate() {
        let at = now - Duration::hours(i64::try_from(ago).unwrap());
        let sign_in = json!({"accountId": 1000, "spanId": 7 + ago, "listenerId": "submissions",
                             "remoteIp": format!("198.51.{ago}.7")});
        events.push(s.event(at, "auth.success", &sign_in));
        events.push(s.sent(at, ANNA, part, 10 + u64::try_from(ago).unwrap()));
        for _ in 0..40 {
            let limited = json!({"spanId": 7 + ago});
            events.push(s.event(at, "smtp.rate-limit-exceeded", &limited));
        }
    }
    s.report(&events).await;
    assert_eq!(s.detect().await, 0);
    let cases = s.read(&s.seller, "/abuse-cases").await;
    assert_eq!(cases, json!([]));
    let figures = s
        .read(&s.owner, &format!("/mailboxes/{}/sending", s.anna))
        .await;
    assert_eq!(figures["hours"].as_array().unwrap().len(), 3);
    assert_eq!(figures["hours"][2]["recipients"], 100);
    assert_eq!(figures["hours"][2]["recipients_elsewhere"], 0);
    assert_eq!(figures["hours"][2]["limit_reached"], true);
    assert_eq!(figures["hours"][2]["sign_ins"], 1);
    let days = figures["days"].as_array().unwrap();
    let sum: i64 = days
        .iter()
        .map(|day| day["recipients"].as_i64().unwrap())
        .sum();
    assert_eq!(sum, 300);
}

#[tokio::test]
#[ignore = "needs services"]
async fn many_networks_block_only_together_with_mail() {
    let s = Scene::new().await;
    let now = OffsetDateTime::now_utc();
    let sign_in = |listener: &str, network: usize| {
        let data = json!({"accountId": 1000, "spanId": 20 + network, "listenerId": listener,
                          "remoteIp": format!("198.51.{network}.7")});
        s.event(now, "auth.success", &data)
    };
    // The address of our proxy, and those that nobody trusts.
    let web: Vec<Value> = (0..20).map(|n| sign_in("http", n)).collect();
    s.report(&web).await;
    assert_eq!(s.detect().await, 0);
    assert_eq!(s.read(&s.seller, "/abuse-cases").await, json!([]));

    // The webmail asks for itself, from the network of its gateway.
    let gateway = json!({"accountId": 1000, "spanId": 60, "listenerId": "webmail",
                         "remoteIp": "10.213.6.253"});
    s.report(&[s.event(now, "auth.success", &gateway)]).await;

    // The gateway says the address of the visitor, so the webmail counts like a mail program.
    let imap: Vec<Value> = (0..6)
        .map(|n| sign_in(if n < 2 { "webmail" } else { "imaptls" }, n))
        .collect();
    s.report(&imap).await;
    assert_eq!(s.detect().await, 0);
    let case = s.only_case().await;
    assert_eq!(
        (&case["state"], &case["severity"]),
        (&json!("open"), &json!("medium"))
    );
    assert_eq!(case["signs"]["networks_in_an_hour"], 6);
    let path = format!("/abuse-cases/{}", id_of(&case));
    let detail = s.read(&s.seller, &path).await;
    assert_eq!(detail["networks"].as_array().unwrap().len(), 6);
    assert_eq!(detail["history"][0]["kind"], "opened");
    assert_eq!(detail["history"][0]["automatic"], true);
    // The same figures add nothing to the case.
    s.detect().await;
    assert_eq!(
        s.read(&s.seller, &path).await["history"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    s.report(&[s.sent(now, ANNA, &outside(30), 1)]).await;
    assert_eq!(s.detect().await, 1);
    let case = s.only_case().await;
    assert_eq!(case["state"], "blocked");
    assert_eq!(
        s.read(&s.seller, &path).await["history"][1]["kind"],
        "blocked"
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn forged_repeated_and_unreadable_batches_count_nothing() {
    let s = Scene::new().await;
    let now = OffsetDateTime::now_utc();
    let event = s.sent(now, ANNA, &outside(2), 1);
    let body = json!({"events": [event, event]}).to_string();
    assert_eq!(s.post(body.as_bytes(), &sign("else")).await, 401);
    assert_eq!(s.post(body.as_bytes(), "").await, 401);
    let messages = || s.figure("SELECT coalesce(sum(messages), 0) FROM abuse.sending_counts");
    assert_eq!(messages().await, 0);

    // Two at the same time, as after an answer that was lost.
    let right = sign(&body);
    let twice = tokio::join!(
        s.post(body.as_bytes(), &right),
        s.post(body.as_bytes(), &right)
    );
    assert_eq!(twice, (204, 204));
    assert_eq!(s.post(body.as_bytes(), &right).await, 204);
    assert_eq!(messages().await, 1);

    let nonsense = r#"{"events": 7}"#;
    assert_eq!(s.post(nonsense.as_bytes(), &sign(nonsense)).await, 204);
    let large = " ".repeat(32 * 1024 * 1024 + 1);
    assert_eq!(s.post(large.as_bytes(), &sign(&large)).await, 413);

    // Whoever is named by a stranger, or not known at all.
    let mut events = vec![s.sent(now, "nobody@elsewhere.test", &outside(9), 2)];
    for (kind, data) in [
        (
            "queue.unauthenticated-message-queued",
            json!({"from": ANNA, "to": ["a@b.test"]}),
        ),
        (
            "delivery.dsn-perm-fail",
            json!({"from": ANNA, "queueId": 77}),
        ),
        (
            "smtp.mailbox-does-not-exist",
            json!({"from": ANNA, "spanId": 99}),
        ),
        ("auth.success", json!({"accountId": 5, "accountName": ANNA})),
        ("something.new", json!({"from": ANNA})),
    ] {
        events.push(s.event(now, kind, &data));
    }
    s.report(&events).await;
    assert_eq!(messages().await, 1);
    let others = "SELECT sum(refused + unknown + sign_ins)::bigint FROM abuse.sending_counts";
    assert_eq!(s.figure(others).await, 0);
    // A server that nobody has named.
    let request = Request::post("/hooks/mail-events/node09").body(Body::empty());
    let answer = s.hooks.clone().oneshot(request.unwrap()).await.unwrap();
    assert_eq!(answer.status(), 404);
}

/// A batch of an hour, as large as a mail server can make it.
#[tokio::test]
#[ignore = "needs services"]
async fn a_very_large_batch_is_taken_at_once() {
    let s = Scene::new().await;
    let now = OffsetDateTime::now_utc();
    let events: Vec<Value> = (0..65_536)
        .map(|n| s.sent(now, ANNA, &outside(1), 1000 + n))
        .collect();
    let started = std::time::Instant::now();
    s.report(&events).await;
    let took = started.elapsed();
    assert_eq!(
        s.figure("SELECT messages::bigint FROM abuse.sending_counts")
            .await,
        65_536
    );
    assert!(took.as_secs() < 30, "{took:?}");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_block_ends_with_a_new_password_and_somebody_who_may() {
    let s = Scene::new().await;
    s.abuse(ANNA, 1).await;
    assert_eq!(s.detect().await, 1);
    let blocked = async || assert_eq!(s.w.engine.access(ANNA), Some(AccountAccess::NoSending));

    // The customer has many ways, and none of them opens it.
    s.lift(&s.owner).await.expect_error(403, "FORBIDDEN");
    let path = format!("/mailboxes/{}", s.anna);
    for allowed in [false, true] {
        let body = json!({"allowed": {"sending": allowed}});
        s.call(&s.owner, "PATCH", &path, body).await.expect(200);
        s.w.provision().await;
    }
    blocked().await;
    let suspend = json!({"reason": "admin"});
    s.call(&s.owner, "POST", &format!("{path}/suspend"), suspend)
        .await
        .expect(200);
    s.w.provision().await;
    s.call(&s.owner, "POST", &format!("{path}/restore"), json!({}))
        .await
        .expect(200);
    s.w.provision().await;
    blocked().await;
    s.call(&s.owner, "DELETE", &path, Value::Null)
        .await
        .expect(202);
    s.w.provision().await;
    s.call(&s.owner, "POST", &format!("{path}/restore"), json!({}))
        .await
        .expect(200);
    s.w.provision().await;
    blocked().await;

    let early = s.lift(&s.seller).await.expect_error(409, "CONFLICT");
    assert!(
        early.body.to_string().contains("Set a new one"),
        "{}",
        early.body
    );
    s.new_password().await;
    blocked().await;
    assert_eq!(s.anna().await["sending_block"]["password_changed"], true);
    let case = id_of(&s.only_case().await);
    let close = format!("/abuse-cases/{case}/close");
    let still = s.call(&s.seller, "POST", &close, json!({})).await;
    still.expect_error(409, "CONFLICT");
    s.lift(&s.owner).await.expect_error(403, "FORBIDDEN");
    s.lift(&s.seller).await.expect(204);
    s.w.provision().await;
    assert_eq!(s.w.engine.access(ANNA), Some(AccountAccess::Full));
    assert_eq!(s.anna().await["sending_block"], Value::Null);
    let detail = s.read(&s.seller, &format!("/abuse-cases/{case}")).await;
    assert_eq!(detail["state"], "closed");
    assert_eq!(detail["history"][1]["kind"], "unblocked");
    s.lift(&s.seller).await.expect_error(409, "CONFLICT");
    // The same figures do not block it again.
    assert_eq!(s.detect().await, 0);
    assert_eq!(
        s.read(&s.seller, "/abuse-cases")
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    for action in ["mailbox.sending_blocked", "mailbox.sending_allowed"] {
        assert!(
            s.w.audited(action, s.anna.parse().unwrap()).await,
            "{action}"
        );
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn creating_a_blocked_mailbox_again_does_not_open_it() {
    let s = Scene::new().await;
    s.block(&s.seller, json!({"reason": "Spam"}))
        .await
        .expect(200);
    s.w.provision().await;
    let path = format!("/mailboxes/{}?permanent=true", s.anna);
    let gone = s.call(&s.owner, "DELETE", &path, Value::Null).await;
    assert!(gone.status.is_success(), "{}", gone.body.to_string());
    s.w.sql(
        "UPDATE mail.mailboxes SET purge_at = now(), next_run_at = now(), leased_until = NULL
             WHERE purge_at IS NOT NULL",
    )
    .await;
    s.w.provision_and_rest().await;
    let body = json!({"address": ANNA, "password": PASSWORD});
    let made = s.call(&s.owner, "POST", "/mailboxes", body).await;
    let again = id_of(made.expect(202).data());
    assert_ne!(again, s.anna);
    s.w.provision().await;
    assert_eq!(s.w.engine.access(ANNA), Some(AccountAccess::NoSending));
    // Its case is that of the new one, and the new password counts.
    assert_eq!(s.detect().await, 0);
    let case = s.only_case().await;
    assert_eq!(case["mailbox"]["id"], json!(again));
    let lift = format!("/mailboxes/{again}/sending-block");
    s.call(&s.seller, "DELETE", &lift, Value::Null)
        .await
        .expect(204);
    s.w.provision().await;
    assert_eq!(s.w.engine.access(ANNA), Some(AccountAccess::Full));
    assert_eq!(s.only_case().await["state"], "closed");
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_third_block_and_what_the_platform_keeps_are_not_for_resellers() {
    let s = Scene::new().await;
    let reason = json!({"reason": "Spam"});
    for _ in 0..2 {
        s.block(&s.seller, reason.clone()).await.expect(200);
        s.block(&s.seller, reason.clone())
            .await
            .expect_error(409, "CONFLICT");
        s.w.provision().await;
        s.new_password().await;
        s.lift(&s.seller).await.expect(204);
        s.w.provision().await;
    }
    let third = s.block(&s.seller, reason.clone()).await.expect(200);
    assert_eq!(third.data()["platform_only"], true);
    s.w.provision().await;
    s.new_password().await;
    s.lift(&s.seller).await.expect_error(403, "FORBIDDEN");
    // The platform hands it back.
    let case = format!("/abuse-cases/{}", id_of(third.data()));
    let change = |to: bool| json!({"platform_only": to, "note": "Seen"});
    let refused = s.call(&s.seller, "PATCH", &case, change(false)).await;
    refused.expect_error(403, "FORBIDDEN");
    let changed = s.call(&s.platform, "PATCH", &case, change(false)).await;
    let changed = changed.expect(200).data().clone();
    assert_eq!(changed["platform_only"], false);
    let history = s.read(&s.seller, &case).await["history"].clone();
    let last = history.as_array().unwrap().last().unwrap().clone();
    assert_eq!(
        (&last["kind"], &last["text"]),
        (&json!("note"), &json!("Seen"))
    );
    // Somebody of the platform did it, and that is all that a reseller learns.
    assert_eq!(
        (&last["by"], &last["automatic"]),
        (&Value::Null, &json!(false))
    );
    s.lift(&s.seller).await.expect(204);
    s.w.provision().await;

    let mine = json!({"reason": "Phishing", "platform_only": true});
    s.block(&s.seller, mine.clone())
        .await
        .expect_error(403, "FORBIDDEN");
    s.block(&s.platform, mine).await.expect(200);
    s.w.provision().await;
    s.new_password().await;
    s.lift(&s.seller).await.expect_error(403, "FORBIDDEN");
    s.lift(&s.platform).await.expect(204);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_weak_sign_opens_a_case_that_people_close() {
    let s = Scene::new().await;
    let now = OffsetDateTime::now_utc();
    s.report(&[s.sent(now, ANNA, &outside(100), 1)]).await;
    assert_eq!(s.detect().await, 0);
    assert_eq!(s.w.engine.access(ANNA), Some(AccountAccess::Full));
    let case = s.only_case().await;
    assert_eq!(
        (&case["state"], &case["severity"]),
        (&json!("open"), &json!("low"))
    );
    assert!(s.w.deliver().await.is_empty());
    let close = format!("/abuse-cases/{}/close", id_of(&case));
    let empty = s
        .call(&s.seller, "POST", &close, json!({"note": " "}))
        .await;
    empty.expect_error(422, "VALIDATION_FAILED");
    let note = json!({"note": "Invitation to an event"});
    s.call(&s.seller, "POST", &close, note).await.expect(200);
    s.call(&s.seller, "POST", &close, json!({}))
        .await
        .expect_error(409, "CONFLICT");
    assert_eq!(s.detect().await, 0);
    assert_eq!(s.only_case().await["state"], "closed");
    // Nothing of it is in the audit log of the customer.
    let log = s.read(&s.owner, "/audit-logs").await.to_string();
    assert!(!log.contains("abuse_case"), "{log}");
    let log = s.read(&s.seller, "/audit-logs").await.to_string();
    assert!(log.contains("abuse_case.closed"), "{log}");
}

struct Reports(Mutex<Vec<ExternalReport>>, Mutex<bool>);

#[async_trait::async_trait]
impl MailReports for Reports {
    async fn waiting(&self) -> Result<Vec<ExternalReport>, MailError> {
        Ok(self.0.lock().unwrap().clone())
    }
    async fn delete(&self, id: &ReportId) -> Result<(), MailError> {
        if std::mem::take(&mut *self.1.lock().unwrap()) {
            return Err(MailError::Unavailable("lost".into()));
        }
        self.0.lock().unwrap().retain(|report| report.id != *id);
        Ok(())
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn complaints_become_cases_and_never_block() {
    let s = Scene::new().await;
    s.w.sql("UPDATE infrastructure.mail_nodes SET ipv4 = '203.0.113.5'")
        .await;
    let ours = "203.0.113.5".parse().unwrap();
    let complaint = |id: u32, sender: &str, source: Option<&str>| ExternalReport {
        id: ReportId::Complaint(id.to_string()),
        about: ReportAbout::Complaint {
            sender: Some(sender.to_owned()),
            domains: vec!["example.com".into()],
            source: source.map(|source| source.parse().unwrap()),
        },
    };
    let mut waiting: Vec<ExternalReport> = (0..60)
        .map(|id| complaint(id, ANNA, Some("203.0.113.5")))
        .collect();
    // Forged by somebody else, about nobody, and of an unknown kind.
    waiting.push(complaint(70, ANNA, Some("198.51.100.1")));
    waiting.push(ExternalReport {
        id: ReportId::Complaint("71".into()),
        about: ReportAbout::Complaint {
            sender: Some("a@elsewhere.test".into()),
            domains: vec!["elsewhere.test".into()],
            source: None,
        },
    });
    waiting.push(ExternalReport {
        id: ReportId::Complaint("72".into()),
        about: ReportAbout::Other,
    });
    waiting.push(complaint(73, "old-name@example.com", None));
    let source = |address, messages, passed| DmarcSource {
        address,
        messages,
        passed,
    };
    let yesterday = OffsetDateTime::now_utc().date().previous_day().unwrap();
    waiting.push(ExternalReport {
        id: ReportId::Dmarc("0".into()),
        about: ReportAbout::Dmarc {
            domain: "Example.com".into(),
            day: yesterday,
            sources: vec![
                source(Some(ours), 5, true),
                source(Some(ours), 2, false),
                source(None, u64::MAX, false),
            ],
        },
    });
    let reports = Reports(Mutex::new(waiting), Mutex::new(true));
    let db = Db::new(s.w.app.clone());
    // The first was stored, but not deleted. It does not count twice.
    assert!(read_reports(&db, NODE, &reports).await.is_err());
    assert!(read_reports(&db, NODE, &reports).await.unwrap());
    assert!(!read_reports(&db, NODE, &reports).await.unwrap());

    assert_eq!(s.detect().await, 0);
    assert_eq!(s.w.engine.access(ANNA), Some(AccountAccess::Full));
    let cases = s.read(&s.seller, "/abuse-cases?kind=complaint").await;
    let [domain, anna] = &cases.as_array().unwrap()[..] else {
        panic!("{cases}");
    };
    assert_eq!(domain["mailbox"], Value::Null);
    assert_eq!(domain["customer"]["id"], json!(s.customer));
    assert_eq!(anna["signs"], json!({"complaints": 60}));
    assert_eq!(
        (&anna["state"], &anna["severity"]),
        (&json!("open"), &json!("medium"))
    );
    let detail = s
        .read(&s.seller, &format!("/abuse-cases/{}", id_of(anna)))
        .await;
    assert_eq!(detail["history"].as_array().unwrap().len(), 50);

    let days = s
        .read(&s.owner, &format!("/domains/{}/dmarc", s.domain))
        .await;
    assert_eq!(
        days,
        json!([{"day": yesterday.to_string(), "ours": 7, "ours_failed": 2,
                "others": 1_000_000_000, "others_failed": 1_000_000_000}])
    );
}

/// The answers to every question, by the list.
struct Lists(Mutex<BTreeMap<&'static str, &'static str>>);

#[async_trait::async_trait]
impl Lookup for Lists {
    async fn addresses(&self, name: &str) -> [Option<Vec<String>>; 2] {
        let answers = self.0.lock().unwrap();
        let (_, answer) = answers
            .iter()
            .find(|(list, _)| name.ends_with(*list))
            .unwrap();
        let answer = match (name.split('.').next().unwrap(), *answer) {
            (_, "lost") => return [None, None],
            // The two tests of RFC 5782, and then our own address.
            ("2", _) => vec!["127.0.0.2".to_owned()],
            ("1", _) | (_, "") => Vec::new(),
            (_, code) => vec![code.to_owned()],
        };
        [Some(answer.clone()), Some(answer)]
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn blocklists_are_kept_as_history() {
    let s = Scene::new().await;
    s.w.sql("UPDATE infrastructure.mail_nodes SET ipv4 = '203.0.113.5'")
        .await;
    let db = Db::new(s.w.app.clone());
    let lists = Lists(Mutex::new(
        [("one.test", "127.0.0.4"), ("two.test", "127.255.255.254")].into(),
    ));
    let names = vec!["one.test".to_owned(), "two.test".to_owned()];
    let ask = async || check_blocklists(&db, &lists, &names).await.unwrap();
    let says = async || {
        let reply = s.read(&s.platform, "/blocklists").await;
        let entries = reply.as_array().unwrap().iter();
        entries
            .map(|entry| {
                let ended = if entry["ended_at"].is_null() {
                    ""
                } else {
                    " (ended)"
                };
                format!(
                    "{} {}{ended}",
                    entry["list"].as_str().unwrap(),
                    entry["state"].as_str().unwrap()
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(ask().await, 1);
    assert_eq!(ask().await, 1);
    assert_eq!(says().await, ["one.test listed", "two.test unknown"]);
    // No answer for an hour changes nothing. After a day nobody knows any more.
    lists.0.lock().unwrap().insert("one.test", "lost");
    ask().await;
    assert_eq!(says().await, ["one.test listed", "two.test unknown"]);
    s.w.sql("UPDATE abuse.blocklist_states SET checked_at = now() - interval '25 hours'")
        .await;
    ask().await;
    assert_eq!(
        says().await,
        [
            "one.test unknown",
            "two.test unknown",
            "one.test listed (ended)"
        ]
    );
    lists.0.lock().unwrap().insert("one.test", "");
    ask().await;
    assert_eq!(says().await[0], "one.test clean");
    // A list that is asked no longer.
    check_blocklists(&db, &lists, &names[1..].to_vec())
        .await
        .unwrap();
    assert_eq!(says().await[0], "two.test unknown");
    s.call(&s.seller, "GET", "/blocklists", Value::Null)
        .await
        .expect_error(403, "FORBIDDEN");
}

#[tokio::test]
#[ignore = "needs services"]
async fn old_figures_are_deleted() {
    let s = Scene::new().await;
    s.abuse(ANNA, 1).await;
    let db = Db::new(s.w.app.clone());
    assert_eq!(clean_up(&db).await.unwrap(), 0);
    s.w.sql(
        "UPDATE abuse.sending_counts SET hour = hour - interval '31 days';
         UPDATE abuse.seen SET forget_at = now();
         UPDATE abuse.queued SET forget_at = now()",
    )
    .await;
    // One hour, 50 events and 30 messages.
    assert_eq!(clean_up(&db).await.unwrap(), 81);
}

#[tokio::test]
#[ignore = "needs services"]
async fn abuse_has_figures_for_the_alarms() {
    let s = Scene::new().await;
    s.w.check_node().await;
    s.report(&[]).await;
    s.block(&s.seller, json!({"reason": "Spam"}))
        .await
        .expect(200);
    let db = Db::new(s.w.app.clone());
    assert!(conditions::collect(&db, &conditions::all()).await);
    let text = resellermail_metrics::text();
    for line in [
        "resellermail_abuse_blocks 1",
        "resellermail_abuse_customers_blocked 0",
        "resellermail_abuse_complaints 0",
        "resellermail_abuse_cases{kind=\"sending\",state=\"blocked\"} 1",
        "resellermail_abuse_cases{kind=\"complaint\",state=\"open\"} 0",
    ] {
        assert!(text.lines().any(|found| found == line), "{line}\n{text}");
    }
    let start = format!("resellermail_abuse_events_age_seconds{{node=\"{NODE}\"}} ");
    let age = text
        .lines()
        .find_map(|line| line.strip_prefix(&start))
        .unwrap();
    assert!(age.parse::<f64>().unwrap() < 60.0, "{age}");
}

/// A break-in at a customer: everything that leaves it stops, and only the platform ends that.
#[tokio::test]
#[ignore = "needs services"]
async fn several_stolen_mailboxes_stop_the_whole_customer() {
    let s = Scene::new().await;
    for (number, name) in (1001..).zip(["ben", "carl", "dora"]) {
        s.mailbox(&format!("{name}@example.com"), number).await;
    }
    let forwarder = |name: &str| json!({"address": name, "destinations": ["x@elsewhere.test"]});
    let sales = forwarder("sales@example.com");
    s.call(&s.owner, "POST", "/forwarders", sales)
        .await
        .expect(202);
    s.w.provision().await;
    let contacts = async || {
        let db = s.w.auth.db();
        while resellermail_mailboxes::provide_contacts(db).await.unwrap() {}
        s.w.provision().await;
    };
    contacts().await;
    let forwards = |address: &str| {
        let all = s.w.engine.forwarders.lock().unwrap();
        all.contains_key(address)
    };
    assert!(forwards("sales@example.com"));
    let access = |name: &str| {
        let account = s.w.engine.account(&format!("{name}@example.com")).unwrap();
        account.settings.access
    };
    let path = format!("/customers/{}", s.customer);
    let block = format!("{path}/sending-block");

    // Two mailboxes are two people.
    s.abuse(ANNA, 100).await;
    s.abuse("ben@example.com", 200).await;
    assert_eq!(s.detect().await, 2);
    assert_eq!(s.detect().await, 0);
    assert_eq!(access("dora"), AccountAccess::Full);
    // Somebody who blocks a third one knows what it is about.
    let boxes = s.read(&s.owner, "/mailboxes").await;
    let mut boxes = boxes.as_array().unwrap().iter();
    let carl = boxes.find(|one| one["address"] == "carl@example.com");
    let by_hand = format!("/mailboxes/{}/sending-block", id_of(carl.unwrap()));
    let reason = json!({"reason": "Spam"});
    s.call(&s.platform, "POST", &by_hand, reason.clone())
        .await
        .expect(200);
    s.detect().await;
    assert_eq!(access("dora"), AccountAccess::Full);
    s.w.sql(
        "UPDATE mail.mailboxes SET sending_blocked_at = NULL, sending_block_rank = NULL
         WHERE local_part = 'carl'",
    )
    .await;
    s.w.deliver().await;

    s.abuse("carl@example.com", 300).await;
    assert_eq!(s.detect().await, 1);
    // It still receives, and people can sign in.
    assert_eq!(access("dora"), AccountAccess::NoSending);
    assert!(!forwards("sales@example.com"));
    // They lead to a mailbox of the domain, and somebody may write there about the break-in.
    contacts().await;
    assert!(forwards("abuse@example.com") && forwards("postmaster@example.com"));
    let emails = s.w.deliver().await;
    let whole = emails
        .iter()
        .filter(|email| email.subject.contains("all mailboxes"));
    assert_eq!(whole.count(), 2, "customer and reseller");
    let customer = s.read(&s.seller, &path).await;
    assert!(customer["sending_blocked_at"].is_string(), "{customer}");
    let boxes = s.read(&s.owner, "/mailboxes").await;
    for one in boxes.as_array().unwrap() {
        assert!(one["customer_sending_blocked_at"].is_string(), "{one}");
        assert_eq!(one["access"], "no_sending");
    }
    let forwarders = s.read(&s.owner, "/forwarders").await;
    let mut forwarders = forwarders.as_array().unwrap().iter();
    let sales = forwarders.find(|one| one["address"] == "sales@example.com");
    assert!(sales.unwrap()["customer_sending_blocked_at"].is_string());

    // What is new begins closed as well.
    s.mailbox("eva@example.com", 1005).await;
    assert_eq!(access("eva"), AccountAccess::NoSending);
    let more = forwarder("more@example.com");
    s.call(&s.owner, "POST", "/forwarders", more)
        .await
        .expect(202);
    s.w.provision().await;
    assert!(!forwards("more@example.com"));

    // The reseller sees the case and can end nothing.
    let cases = s.read(&s.seller, "/abuse-cases?state=blocked").await;
    let mut cases = cases.as_array().unwrap().iter();
    let case = cases.find(|case| case["mailbox"].is_null()).unwrap();
    assert_eq!(case["platform_only"], true);
    assert_eq!(case["signs"]["stolen_mailboxes"], 3);
    assert_eq!(case["signs"]["mailboxes"], 4);
    let at = format!("/abuse-cases/{}", id_of(case));
    for (method, path, body) in [
        ("DELETE", &block, Value::Null),
        ("POST", &block, reason.clone()),
        ("PATCH", &at, json!({"platform_only": false})),
    ] {
        let refused = s.call(&s.seller, method, path, body).await;
        refused.expect_error(403, "FORBIDDEN");
    }
    let close = format!("{at}/close");
    for token in [&s.seller, &s.platform] {
        s.call(token, "POST", &close, json!({}))
            .await
            .expect_error(409, "CONFLICT");
    }
    // Neither suspending and restoring, nor ending the block of a mailbox.
    let suspend = format!("{path}/suspend");
    s.call(&s.seller, "POST", &suspend, json!({"reason": "admin"}))
        .await
        .expect(200);
    s.w.provision().await;
    let restore = format!("{path}/restore");
    s.call(&s.seller, "POST", &restore, Value::Null)
        .await
        .expect(200);
    s.new_password().await;
    s.lift(&s.seller).await.expect(204);
    s.w.provision().await;
    for name in ["anna", "dora"] {
        assert_eq!(access(name), AccountAccess::NoSending, "{name}");
    }

    let end = || s.call(&s.platform, "DELETE", &block, Value::Null);
    end().await.expect(204);
    end().await.expect_error(409, "CONFLICT");
    s.w.provision().await;
    assert_eq!(access("dora"), AccountAccess::Full);
    assert_eq!(access("anna"), AccountAccess::Full);
    // It has a block of its own.
    assert_eq!(access("ben"), AccountAccess::NoSending);
    assert!(forwards("sales@example.com") && forwards("more@example.com"));
    assert_eq!(s.read(&s.seller, &at).await["state"], "closed");
    // The same three do not count again.
    s.detect().await;
    assert_eq!(access("dora"), AccountAccess::Full);
    for action in ["customer.sending_blocked", "customer.sending_allowed"] {
        assert!(s.w.audited(action, s.customer).await, "{action}");
    }

    s.call(&s.platform, "POST", &block, reason)
        .await
        .expect(200);
    s.w.provision().await;
    assert_eq!(access("dora"), AccountAccess::NoSending);
}

/// Whoever recorded a signed batch can send it again after the platform has forgotten it.
#[tokio::test]
#[ignore = "needs services"]
async fn an_old_batch_counts_nothing_and_is_no_sign_of_life() {
    let s = Scene::new().await;
    let sent = |ago| s.sent(OffsetDateTime::now_utc() - ago, ANNA, &outside(50), 1);
    let old = [sent(Duration::DAY), sent(Duration::days(3))];
    s.report(&old).await;
    let counted = "SELECT coalesce(sum(recipients), 0) FROM abuse.sending_counts";
    assert_eq!(s.figure(counted).await, 0);
    let heard = "SELECT count(*) FROM abuse.event_sources";
    assert_eq!(s.figure(heard).await, 0);

    // A server that was cut off for a while still gets everything through.
    let late = [sent(Duration::hours(2))];
    s.report(&late).await;
    assert_eq!(s.figure(counted).await, 50);
    assert_eq!(s.figure(heard).await, 1);
    let long_ago = "UPDATE abuse.event_sources SET last_at = now() - interval '1 hour'";
    sqlx::query(long_ago).execute(&s.w.root).await.unwrap();
    s.report(&late).await;
    assert_eq!(s.figure(counted).await, 50);
    let recent =
        "SELECT count(*) FROM abuse.event_sources WHERE last_at > now() - interval '9 min'";
    assert_eq!(s.figure(recent).await, 0);
}

/// The case and the email say who can end the block, whoever set it.
#[tokio::test]
#[ignore = "needs services"]
async fn a_reseller_is_not_promised_what_it_may_not_do() {
    let s = Scene::new().await;
    s.w.deliver().await;
    let master = "SELECT parent_id FROM reseller.resellers WHERE parent_id IS NOT NULL";
    let master: Uuid = sqlx::query_scalar(master)
        .fetch_one(&s.w.root)
        .await
        .unwrap();
    let master = s.w.user(Home::Master(master), "MASTER_RESELLER").await;
    let master = s.w.sign_in(&master).await;
    let reason = json!({"reason": "Spam"});
    for (by, platform_only) in [(&master, false), (&s.platform, true)] {
        let case = s.block(by, reason.clone()).await.expect(200).data().clone();
        assert_eq!(case["platform_only"], platform_only);
        let emails = s.w.deliver().await;
        let text = emails.iter().map(|email| &email.text);
        let text: Vec<_> = text.filter(|t| t.contains("of your customer")).collect();
        assert_eq!(text.len(), 1);
        assert!(!text[0].contains("you can allow"), "{}", text[0]);
        s.w.provision().await;
        s.new_password().await;
        s.lift(&s.seller).await.expect_error(403, "FORBIDDEN");
        if platform_only {
            // The platform hands it back.
            let case = format!("/abuse-cases/{}", id_of(&case));
            let change = json!({"platform_only": false});
            s.call(by, "PATCH", &case, change).await.expect(200);
            s.lift(&s.seller).await.expect(204);
        } else {
            s.lift(by).await.expect(204);
        }
        s.w.provision().await;
    }
}
