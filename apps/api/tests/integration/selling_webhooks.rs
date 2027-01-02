//! What the selling portal is told: who may set it, what makes a message, and what becomes of
//! it when the receiver is slow, broken, or leads into a network of ours. And warnings before an
//! API key ends.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use resellermail_auth::warn_of_ending_keys;
use resellermail_crypto::Sealer;
use resellermail_monitoring_worker::conditions::{all, collect};
use resellermail_notifications::webhooks::{Names, Sender, Settings};
use resellermail_rbac::Db;
use resellermail_tenants::{erase_customers, forget_old};
use rustls::{
    ServerConfig,
    crypto::aws_lc_rs::default_provider,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;

use crate::{
    conditions::shows,
    mailboxes::with_mailbox,
    world::{Home, PASSWORD, Reply, World, auth_with, encryption_keys, portals, two_step_keys},
};

const HOOK: &str = "/api/v1/selling-webhook";
const SENT: &str = "/api/v1/selling-webhook/deliveries";
/// The certificate of the tests is for this one.
const SHOP: &str = "shop.hosting.example";

// The other portal ------------------------------------------------------------------

#[derive(Clone, Default)]
enum Mood {
    #[default]
    Works,
    Status(u16),
    /// Sends us elsewhere.
    Redirects(String),
    /// Takes the message and says nothing.
    Hangs,
    /// `200`, and then text without an end.
    TalksForEver,
    /// Takes the message, and the connection breaks before it says so.
    Forgets,
}

#[derive(Clone, Debug)]
pub struct Got {
    path: String,
    signature: String,
    headers: BTreeMap<String, String>,
    body: String,
}

impl Got {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap()
    }
    fn id(&self) -> String {
        self.json()["id"].as_str().unwrap().into()
    }
    fn kind(&self) -> String {
        self.json()["kind"].as_str().unwrap().into()
    }
    /// How a receiver has to check it, from docs/19.
    fn signed_with(&self, secret: &str) -> bool {
        use aws_lc_rs::hmac;
        let mut parts = self.signature.split(',');
        let time = parts.next().unwrap().strip_prefix("t=").unwrap();
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        assert!((now - time.parse::<i64>().unwrap()).abs() < 300);
        let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
        let tag = hmac::sign(&key, format!("{time}.{}", self.body).as_bytes());
        let right = tag.as_ref().iter().map(|byte| format!("{byte:02x}"));
        let right: String = right.collect();
        parts.any(|part| part == format!("v1={right}"))
    }
    fn signatures(&self) -> usize {
        self.signature.matches("v1=").count()
    }
}

pub struct Shop {
    port: u16,
    mood: Mutex<Mood>,
    got: Mutex<Vec<Got>>,
}

impl Shop {
    pub async fn open() -> Arc<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let shop = Arc::new(Self {
            port: listener.local_addr().unwrap().port(),
            mood: Mutex::default(),
            got: Mutex::default(),
        });
        let certificate = include_bytes!(
            "../../../../crates/mail-source/src/internet/tests/certificate/server.crt"
        );
        let key = include_bytes!(
            "../../../../crates/mail-source/src/internet/tests/certificate/server.key"
        );
        let config = ServerConfig::builder_with_provider(Arc::new(default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from_pem_slice(certificate).unwrap()],
                PrivateKeyDer::from_pem_slice(key).unwrap(),
            )
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let all = Arc::clone(&shop);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (one, acceptor) = (Arc::clone(&all), acceptor.clone());
                tokio::spawn(async move { drop(one.talk(stream, acceptor).await) });
            }
        });
        shop
    }

    pub fn url(&self) -> String {
        format!("https://{SHOP}:{}/hooks?key=not-for-logs", self.port)
    }

    fn is(&self, mood: Mood) {
        *self.mood.lock().unwrap() = mood;
    }

    /// What came since the last time.
    pub fn take(&self) -> Vec<Got> {
        std::mem::take(&mut self.got.lock().unwrap())
    }

    async fn talk(&self, stream: TcpStream, acceptor: TlsAcceptor) -> std::io::Result<()> {
        let mut stream = BufReader::new(acceptor.accept(stream).await?);
        let mut first = String::new();
        stream.read_line(&mut first).await?;
        let mut headers = BTreeMap::new();
        loop {
            let mut line = String::new();
            stream.read_line(&mut line).await?;
            let Some((name, value)) = line.trim().split_once(": ") else {
                break;
            };
            headers.insert(name.to_lowercase(), value.to_owned());
        }
        let length = headers
            .get("content-length")
            .map_or(0, |n| n.parse().unwrap());
        let mut body = vec![0; length];
        stream.read_exact(&mut body).await?;
        assert!(first.starts_with("POST "), "{first}");
        self.got.lock().unwrap().push(Got {
            path: first.split(' ').nth(1).unwrap().into(),
            signature: headers["resellermail-signature"].clone(),
            headers,
            body: String::from_utf8(body).unwrap(),
        });
        let mood = self.mood.lock().unwrap().clone();
        let answer = match mood {
            Mood::Works => "HTTP/1.1 204 No Content\r\n\r\n".into(),
            Mood::Status(status) => {
                format!("HTTP/1.1 {status} Something\r\ncontent-length: 6\r\n\r\nsecret")
            }
            Mood::Redirects(to) => {
                format!("HTTP/1.1 307 Elsewhere\r\nlocation: {to}\r\ncontent-length: 0\r\n\r\n")
            }
            Mood::Hangs => {
                tokio::time::sleep(Duration::from_secs(600)).await;
                return Ok(());
            }
            Mood::TalksForEver => {
                stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await?;
                loop {
                    stream.write_all(&[b'x'; 4096]).await?;
                }
            }
            Mood::Forgets => return Ok(()),
        };
        stream.write_all(answer.as_bytes()).await?;
        stream.flush().await
    }
}

/// What a name leads to, and how often somebody asked.
#[derive(Clone)]
struct Phonebook(Arc<Mutex<(Vec<IpAddr>, usize)>>);

impl Phonebook {
    fn leads_to(addresses: &[&str]) -> Self {
        let book = Self(Arc::new(Mutex::new((Vec::new(), 0))));
        book.now(addresses);
        book
    }
    fn now(&self, addresses: &[&str]) {
        self.0.lock().unwrap().0 = addresses.iter().map(|ip| ip.parse().unwrap()).collect();
    }
    fn asked(&self) -> usize {
        self.0.lock().unwrap().1
    }
}

#[async_trait::async_trait]
impl Names for Phonebook {
    async fn look_up(&self, host: &str) -> std::io::Result<Vec<IpAddr>> {
        assert_eq!(host, SHOP);
        let mut book = self.0.lock().unwrap();
        book.1 += 1;
        if book.0.is_empty() {
            return Err(std::io::Error::other("no such name"));
        }
        Ok(book.0.clone())
    }
}

fn sender_with(w: &World, names: &Phonebook, allowed: &[&str], authority: bool) -> Sender {
    let ca = include_bytes!("../../../../crates/mail-source/src/internet/tests/certificate/ca.crt");
    let settings = Settings {
        allowed_networks: allowed.iter().map(|net| net.parse().unwrap()).collect(),
        authority: authority.then(|| ca.to_vec()),
        timeout: Some(Duration::from_secs(1)),
    };
    let sealer = Sealer::new(&encryption_keys()).unwrap();
    let db = Db::new(w.app.clone());
    Sender::with_names(db, sealer, portals(), settings, Box::new(names.clone())).unwrap()
}

pub fn sender(w: &World) -> Sender {
    let here = Phonebook::leads_to(&["127.0.0.1"]);
    sender_with(w, &here, &["127.0.0.0/8"], true)
}

pub async fn send_all(sender: &Sender) {
    while sender.send_due().await.unwrap() {}
}

// The platform ------------------------------------------------------------------------

struct Scene {
    w: World,
    /// Of a super administrator.
    boss: String,
    shop: Arc<Shop>,
    secret: String,
}

pub async fn boss(w: &World) -> String {
    let user = w.user(Home::Platform, "SUPER_ADMIN").await;
    w.sign_in(&user).await
}

impl Scene {
    async fn of(w: World) -> Self {
        let (boss, shop) = (boss(&w).await, Shop::open().await);
        let reply = w
            .call("PUT", HOOK)
            .json(json!({"url": shop.url()}))
            .token(&boss)
            .send()
            .await
            .expect(201);
        let secret = reply.data()["secret"].as_str().unwrap().to_owned();
        Self {
            w,
            boss,
            shop,
            secret,
        }
    }

    async fn new() -> Self {
        Self::of(World::new().await).await
    }

    async fn call(&self, method: &str, path: &str, body: Value) -> Reply {
        let call = self.w.call(method, path).token(&self.boss);
        if body.is_null() {
            call.send().await
        } else {
            call.json(body).send().await
        }
    }

    /// As if this had just happened.
    async fn happens(&self, count: i32) {
        self.w
            .sql_with(format!(
                "INSERT INTO audit.audit_logs (id, category, action, resource_type, resource_id)
                 SELECT uuidv7(), 'admin', 'domain.verified', 'domain', uuidv7()
                 FROM generate_series(1, {count})"
            ))
            .await;
    }

    async fn sent(&self) -> Vec<Value> {
        let reply = self.call("GET", SENT, Value::Null).await.expect(200);
        reply.data().as_array().unwrap().clone()
    }

    async fn receiver(&self) -> Value {
        let reply = self.call("GET", HOOK, Value::Null).await.expect(200);
        reply.data()["receiver"].clone()
    }

    /// The next try of each is due.
    async fn time_for_the_next(&self) {
        self.w
            .sql(
                "UPDATE infrastructure.webhook_messages SET next_attempt_at = now()
                 WHERE state = 'waiting'",
            )
            .await;
    }
}

async fn kinds(w: &World) -> Vec<String> {
    sqlx::query_scalar("SELECT kind FROM infrastructure.webhook_messages ORDER BY id")
        .fetch_all(&w.root)
        .await
        .unwrap()
}

// Who sets it -----------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn only_a_super_administrator_with_the_password_leads_messages_somewhere() {
    let w = World::new().await;
    let user = w.user(Home::Platform, "SUPER_ADMIN").await;
    let token = w.sign_in(&user).await;
    let body = json!({"url": "https://shop.example/hooks?key=a1b2"});
    let put = async |credential: &str, body: Value| {
        let call = w.call("PUT", HOOK).json(body).token(credential);
        call.send().await
    };
    // A key of the same person, with everything that a key can have.
    let key = w
        .api_key(user.id, &["plans:assign", "customers:manage"])
        .await;
    for (method, path) in [
        ("GET", HOOK),
        ("DELETE", HOOK),
        ("GET", SENT),
        ("POST", "/api/v1/selling-webhook/test"),
        ("POST", "/api/v1/selling-webhook/secret"),
    ] {
        w.call(method, path).token(&key).send().await.expect(403);
    }
    put(&key, body.clone()).await.expect(403);

    w.set_confirmed(&token, "NULL").await;
    put(&token, body.clone())
        .await
        .expect_error(403, "CONFIRMATION_NEEDED");
    for (method, path) in [("DELETE", HOOK), ("POST", "/api/v1/selling-webhook/secret")] {
        let reply = w.call(method, path).token(&token).send().await;
        reply.expect_error(403, "CONFIRMATION_NEEDED");
    }
    w.set_confirmed(&token, "now()").await;

    let none = w.get(HOOK).token(&token).send().await.expect(200);
    assert_eq!(none.data()["receiver"], Value::Null);
    assert!(none.data()["events"].as_array().unwrap().len() > 20);
    for path in [
        "/api/v1/selling-webhook/test",
        "/api/v1/selling-webhook/secret",
    ] {
        w.post(path, json!({}))
            .token(&token)
            .send()
            .await
            .expect(404);
    }
    for url in [
        "http://shop.example/",
        "https://127.0.0.1/",
        "https://[::1]/",
        "https://postgres/",
        "https://a:b@shop.example/",
        "nothing",
    ] {
        let reply = put(&token, json!({"url": url})).await.expect(422);
        assert!(reply.body["error"]["fields"]["url"].is_string(), "{url}");
    }
    for events in [json!([]), json!(["test"]), json!(["customer.closed", "x"])] {
        let wrong = json!({"url": "https://shop.example", "events": events});
        let reply = put(&token, wrong).await.expect(422);
        assert!(reply.body["error"]["fields"]["events"].is_string());
    }

    let first = put(&token, body.clone()).await.expect(201);
    let secret = first.data()["secret"].as_str().unwrap().to_owned();
    assert!(secret.starts_with("whsec_"));
    let again = put(&token, body.clone()).await.expect(200);
    assert_eq!(again.data()["secret"], Value::Null);
    let some = json!({"url": "https://shop.example/hooks?key=a1b2", "events": ["customer.closed"]});
    let fewer = put(&token, some).await.expect(200);
    assert_eq!(
        fewer.data()["receiver"]["events"],
        json!(["customer.closed"])
    );

    // The same once more changed nothing, so it is in no list.
    let entries: Vec<String> = sqlx::query_scalar(
        "SELECT a::text FROM audit.audit_logs a WHERE action LIKE 'selling_webhook.%' ORDER BY id",
    )
    .fetch_all(&w.root)
    .await
    .unwrap();
    assert_eq!(entries.len(), 2, "{entries:?}");
    let stored: String =
        sqlx::query_scalar("SELECT encode(secret, 'escape') FROM infrastructure.webhook_receiver")
            .fetch_one(&w.root)
            .await
            .unwrap();
    for text in entries.iter().chain([&stored]) {
        assert!(!text.contains("a1b2") && !text.contains(&secret), "{text}");
        assert!(!text.contains(&secret[6..]));
    }
    assert!(entries[0].contains("shop.example"));
}

// What makes a message -------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn what_happens_makes_a_message_and_without_a_receiver_none() {
    let (w, customer, mailbox) = with_mailbox().await;
    let platform = boss(&w).await;
    let suspend = async |w: &World, token: &str| {
        for what in ["suspend", "restore"] {
            let path = format!("/api/v1/customers/{customer}/{what}");
            let call = w.post(&path, json!({"reason": "admin"})).token(token);
            call.send().await.expect(200);
        }
    };
    suspend(&w, &platform).await;
    assert!(kinds(&w).await.is_empty());

    let s = Scene::of(w).await;
    suspend(&s.w, &s.boss).await;
    assert_eq!(
        kinds(&s.w).await,
        ["customer.suspended", "customer.restored"]
    );
    let messages = s.sent().await;
    assert_eq!(messages[1]["customer"], json!(customer));
    assert_eq!(
        messages[1]["resource"],
        json!({"kind": "customer", "id": customer})
    );

    // Not committed: it did not happen.
    let mut tx = s.w.root.begin().await.unwrap();
    sqlx::query("UPDATE mail.mailboxes SET status = 'deleted', deleted_at = now() WHERE id = $1")
        .bind(mailbox)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(kinds(&s.w).await.len(), 2);

    // Mailboxes say it themselves: a file with many has one entry in the audit log.
    s.w.sql("DELETE FROM infrastructure.webhook_messages").await;
    s.w.sql_with(format!(
        "UPDATE mail.mailboxes SET status = 'deleted', deleted_at = now() WHERE id = '{mailbox}'"
    ))
    .await;
    s.w.sql_with(format!(
        "UPDATE mail.mailboxes SET deleted_at = now() WHERE id = '{mailbox}'"
    ))
    .await;
    assert_eq!(kinds(&s.w).await, ["mailbox.deleted"]);
    assert_eq!(
        s.sent().await[0]["resource"],
        json!({"kind": "mailbox", "id": mailbox})
    );

    // Only what was asked for.
    let body = json!({"url": s.shop.url(), "events": ["customer.restored"]});
    s.call("PUT", HOOK, body).await.expect(200);
    s.w.sql("DELETE FROM infrastructure.webhook_messages").await;
    suspend(&s.w, &s.boss).await;
    assert_eq!(kinds(&s.w).await, ["customer.restored"]);
}

/// The selling portal knows what it did itself, and its key acts for the platform. A reseller
/// does it in our portal.
#[tokio::test]
#[ignore = "needs services"]
async fn shares_and_totals_are_told_only_if_a_reseller_gave_them() {
    let s = Scene::new().await;
    let t = s.w.tree().await;
    let platform = s.w.user(Home::Platform, "SUPER_ADMIN").await;
    s.w.sql("DELETE FROM infrastructure.webhook_messages").await;
    for (action, kind, actor) in [
        ("customer.share_given", "customer", Some(platform.id)),
        ("customer.share_changed", "customer", None),
        (
            "customer.share_ended",
            "customer",
            Some(t.reseller_admin.id),
        ),
        (
            "reseller.total_changed",
            "reseller",
            Some(t.master_admin.id),
        ),
        ("reseller.total_ended", "reseller", Some(platform.id)),
    ] {
        // In the scope of the reseller, which does not see every user.
        let mut tx = crate::database::scoped(&s.w, &format!("reseller:{}", t.reseller)).await;
        sqlx::query(
            "INSERT INTO audit.audit_logs
                 (id, category, action, actor_user_id, resource_type, resource_id, reseller_id)
             VALUES (uuidv7(), 'admin', $1, $2, $3, uuidv7(), $4)",
        )
        .bind(action)
        .bind(actor)
        .bind(kind)
        .bind(t.reseller)
        .execute(&mut *tx)
        .await
        .unwrap();
        let scope: String = sqlx::query_scalar("SELECT current_setting('app.scope')")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(scope, format!("reseller:{}", t.reseller));
        tx.commit().await.unwrap();
    }
    assert_eq!(
        kinds(&s.w).await,
        ["customer.share_ended", "reseller.total_changed"]
    );
}

/// The policy alone, without our code.
#[tokio::test]
#[ignore = "needs services"]
async fn resellers_and_customers_see_neither_the_address_nor_the_messages() {
    let s = Scene::new().await;
    let t = s.w.tree().await;
    s.happens(1).await;
    for (scope, seen) in [
        ("platform".to_owned(), 1_i64),
        (format!("reseller:{}", t.master), 0),
        (format!("customer:{}", t.customer), 0),
        ("none".to_owned(), 0),
    ] {
        for table in ["webhook_receiver", "webhook_messages"] {
            let mut tx = crate::database::scoped(&s.w, &scope).await;
            let sql = format!("SELECT count(*) FROM infrastructure.{table}");
            let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            assert_eq!(count, seen, "{scope} {table}");
        }
    }
}

// How it arrives --------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn a_message_arrives_once_signed_and_without_names() {
    let (w, customer, _) = with_mailbox().await;
    let s = Scene::of(w).await;
    s.w.sql("UPDATE customer.customers SET external_id = 'K-1001'")
        .await;
    let path = format!("/api/v1/customers/{customer}/suspend");
    let body = json!({"reason": "abuse"});
    s.call("POST", &path, body).await.expect(200);
    let sender = sender(&s.w);
    send_all(&sender).await;
    send_all(&sender).await;

    let got = s.shop.take();
    assert_eq!(got.len(), 1, "{got:?}");
    let sent = &s.sent().await[0];
    assert_eq!(
        got[0].json(),
        json!({"id": sent["id"], "kind": "customer.suspended", "at": sent["at"],
               "customer": customer, "external_id": "K-1001",
               "resource": {"kind": "customer", "id": customer}})
    );
    assert!(got[0].signed_with(&s.secret));
    assert!(!got[0].signed_with("whsec_another"));
    assert_eq!(got[0].signatures(), 1);
    assert_eq!(got[0].path, "/hooks?key=not-for-logs");
    assert_eq!(got[0].headers["content-type"], "application/json");
    assert!(!got[0].headers.contains_key("authorization"));
    assert_eq!(sent["state"], "delivered");
    assert_eq!(
        (&sent["status"], &sent["attempts"]),
        (&json!(204), &json!(1))
    );
    assert!(s.receiver().await["last_delivered_at"].is_string());
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_broken_receiver_gets_it_later_with_the_same_id() {
    let s = Scene::new().await;
    s.happens(1).await;
    let sender = sender(&s.w);
    let mut ids = BTreeSet::new();
    for (round, (mood, problem, status)) in [
        (Mood::Status(500), "status", json!(500)),
        (Mood::Status(404), "status", json!(404)),
        (Mood::Hangs, "timeout", Value::Null),
        (Mood::Forgets, "unreachable", Value::Null),
        (Mood::Redirects(s.shop.url()), "redirect", json!(307)),
    ]
    .into_iter()
    .enumerate()
    {
        s.shop.is(mood);
        send_all(&sender).await;
        let got = s.shop.take();
        // Not followed.
        assert_eq!(got.len(), 1, "{problem}");
        ids.insert(got[0].id());
        let sent = &s.sent().await[0];
        assert_eq!(sent["state"], "waiting");
        assert_eq!(
            (&sent["problem"], &sent["status"]),
            (&json!(problem), &status)
        );
        // 1 min, 2 min, 4 min.
        let pause: i32 = sqlx::query_scalar(
            "SELECT round(extract(epoch FROM next_attempt_at - last_attempt_at) / 60)::int
             FROM infrastructure.webhook_messages",
        )
        .fetch_one(&s.w.root)
        .await
        .unwrap();
        assert_eq!(pause, 1 << round);
        assert_eq!(s.receiver().await["last_problem"]["problem"], problem);
        s.time_for_the_next().await;
    }
    s.shop.is(Mood::TalksForEver);
    let before = Instant::now();
    send_all(&sender).await;
    assert!(before.elapsed() < Duration::from_secs(1));
    ids.insert(s.shop.take()[0].id());
    assert_eq!(ids.len(), 1, "{ids:?}");
    let sent = &s.sent().await[0];
    assert_eq!(
        (&sent["state"], &sent["problem"]),
        (&json!("delivered"), &Value::Null)
    );
    assert_eq!(s.receiver().await["last_problem"], Value::Null);
}

#[tokio::test]
#[ignore = "needs services"]
async fn after_three_days_it_is_given_up_and_a_person_can_send_it_again() {
    let s = Scene::new().await;
    s.happens(1).await;
    let sender = sender(&s.w);
    s.shop.is(Mood::Status(503));
    let state = async || s.sent().await[0]["state"].as_str().unwrap().to_owned();
    let days_ago = async |days: i32| {
        s.w.sql_with(format!(
            "UPDATE infrastructure.webhook_messages
             SET waiting_since = now() - interval '{days} days'"
        ))
        .await;
    };
    for _ in 0..9 {
        send_all(&sender).await;
        s.time_for_the_next().await;
    }
    assert_eq!(state().await, "waiting");
    // The clock has jumped: these three days may not have been.
    days_ago(4).await;
    s.w.clock_jumps().await;
    s.w.look_at_clock().await;
    s.time_for_the_next().await;
    send_all(&sender).await;
    assert_eq!(state().await, "waiting");
    s.w.waiting_is_over().await;
    days_ago(4).await;
    s.time_for_the_next().await;
    send_all(&sender).await;
    assert_eq!(state().await, "given_up");
    assert_eq!(s.receiver().await["given_up"], 1);
    let id = s.shop.take()[0].id();

    // The worker did not run for days: each message gets its chance first.
    s.happens(1).await;
    days_ago(9).await;
    send_all(&sender).await;
    assert_eq!(state().await, "waiting");

    s.shop.is(Mood::Works);
    s.shop.take();
    let again = format!("{SENT}/{id}/again");
    s.call("POST", &again, Value::Null).await.expect(202);
    send_all(&sender).await;
    assert!(s.shop.take().iter().any(|got| got.id() == id));
    let unknown = format!("{SENT}/{}/again", Uuid::now_v7());
    s.call("POST", &unknown, Value::Null).await.expect(404);
}

/// After an outage nobody waits for hours.
#[tokio::test]
#[ignore = "needs services"]
async fn one_that_arrives_brings_the_waiting_ones_with_it() {
    let s = Scene::new().await;
    let sender = sender(&s.w);
    s.shop.is(Mood::Status(502));
    s.happens(3).await;
    send_all(&sender).await;
    s.w.sql(
        "UPDATE infrastructure.webhook_messages SET last_attempt_at = now() - interval '2 hours',
             next_attempt_at = now() + interval '4 hours'",
    )
    .await;
    s.shop.is(Mood::Works);
    s.shop.take();
    send_all(&sender).await;
    assert!(s.shop.take().is_empty());
    s.happens(1).await;
    send_all(&sender).await;
    assert_eq!(s.shop.take().len(), 4);
}

/// Between the answer and the note about it a worker can die, and two can run.
#[tokio::test]
#[ignore = "needs services"]
async fn a_killed_worker_loses_nothing_and_two_send_nothing_twice() {
    let s = Scene::new().await;
    s.happens(1).await;
    s.shop.is(Mood::Hangs);
    let doomed = sender(&s.w);
    let task = tokio::spawn(async move { doomed.send_due().await });
    while s.shop.got.lock().unwrap().is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    task.abort();
    drop(task.await);
    let id = s.shop.take()[0].id();
    s.shop.is(Mood::Works);
    let (one, other) = (sender(&s.w), sender(&s.w));
    // It may still be on its way.
    send_all(&one).await;
    assert!(s.shop.take().is_empty());
    assert_eq!(s.sent().await[0]["state"], "waiting");
    s.time_for_the_next().await;
    send_all(&one).await;
    assert_eq!(s.shop.take()[0].id(), id);

    s.happens(60).await;
    tokio::join!(send_all(&one), send_all(&other));
    let got = s.shop.take();
    let ids: BTreeSet<String> = got.iter().map(Got::id).collect();
    assert_eq!((got.len(), ids.len()), (60, 60));
}

/// The name can lead elsewhere at any time, so it is looked up and checked at each delivery.
#[tokio::test]
#[ignore = "needs services"]
async fn a_name_that_leads_inside_is_refused_at_each_delivery() {
    let s = Scene::new().await;
    s.happens(1).await;
    s.w.sql("UPDATE infrastructure.mail_nodes SET ipv4 = '9.9.9.9'")
        .await;
    s.w.check_node().await;
    s.w.sql("UPDATE infrastructure.mail_nodes SET ipv4 = '9.9.9.9'")
        .await;
    let names = Phonebook::leads_to(&["127.0.0.1"]);
    let strict = sender_with(&s.w, &names, &[], true);
    for (addresses, problem) in [
        (&["127.0.0.1"][..], "private_address"),
        (&["10.1.2.3"], "private_address"),
        (&["172.18.0.5"], "private_address"),
        (&["169.254.169.254"], "private_address"),
        (&["::1"], "private_address"),
        (&["::ffff:127.0.0.1"], "private_address"),
        (&["fd00::1"], "private_address"),
        // Both: the connection could take the second.
        (&["8.8.8.8", "127.0.0.1"], "private_address"),
        (&["9.9.9.9"], "own_address"),
        (&[], "unknown_name"),
    ] {
        names.now(addresses);
        let asked = names.asked();
        s.time_for_the_next().await;
        send_all(&strict).await;
        assert_eq!(s.sent().await[0]["problem"], problem, "{addresses:?}");
        assert!(names.asked() > asked);
    }
    assert!(s.shop.take().is_empty());

    // It was right the last time, which does not count.
    let here = Phonebook::leads_to(&["127.0.0.1"]);
    let lenient = sender_with(&s.w, &here, &["127.0.0.1/32"], true);
    s.time_for_the_next().await;
    send_all(&lenient).await;
    assert_eq!(s.shop.take().len(), 1);
    here.now(&["127.0.0.2"]);
    s.happens(1).await;
    send_all(&lenient).await;
    assert!(s.shop.take().is_empty());
    assert_eq!(s.sent().await[0]["problem"], "private_address");

    // Whoever gets in between has no certificate for the name.
    here.now(&["127.0.0.1"]);
    let stranger = sender_with(&s.w, &here, &["127.0.0.1/32"], false);
    s.time_for_the_next().await;
    send_all(&stranger).await;
    assert!(s.shop.take().is_empty());
    assert_eq!(s.sent().await[0]["problem"], "certificate");
}

/// Somebody with access to the database alone put it there.
#[tokio::test]
#[ignore = "needs services"]
async fn a_number_in_place_of_the_name_is_never_reached() {
    let s = Scene::new().await;
    s.happens(1).await;
    let names = Phonebook::leads_to(&["127.0.0.1"]);
    let sender = sender_with(&s.w, &names, &["127.0.0.0/8"], true);
    for url in [
        format!("https://127.0.0.1:{}/", s.shop.port),
        format!("http://{SHOP}:{}/", s.shop.port),
    ] {
        sqlx::query("UPDATE infrastructure.webhook_receiver SET url = $1")
            .bind(url)
            .execute(&s.w.root)
            .await
            .unwrap();
        s.time_for_the_next().await;
        send_all(&sender).await;
        assert!(s.shop.take().is_empty());
        assert_eq!(s.sent().await[0]["state"], "waiting");
    }
}

// The secret, and another address ------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn for_a_day_messages_are_signed_with_both_secrets() {
    let s = Scene::new().await;
    let sender = sender(&s.w);
    let change = async || {
        let path = "/api/v1/selling-webhook/secret";
        let reply = s.call("POST", path, Value::Null).await.expect(200);
        assert!(reply.data()["former_secret_until"].is_string());
        reply.data()["secret"].as_str().unwrap().to_owned()
    };
    let next = async || {
        s.happens(1).await;
        send_all(&sender).await;
        s.shop.take().remove(0)
    };
    let second = change().await;
    let got = next().await;
    assert_eq!(got.signatures(), 2);
    assert!(got.signed_with(&s.secret) && got.signed_with(&second));
    // The first has leaked: once more, and it ends at once.
    let third = change().await;
    let got = next().await;
    assert!(!got.signed_with(&s.secret));
    assert!(got.signed_with(&second) && got.signed_with(&third));
    assert!(s.receiver().await["former_secret_until"].is_string());

    s.w.sql(
        "UPDATE infrastructure.webhook_receiver SET former_until = now() - interval '1 second'",
    )
    .await;
    let got = next().await;
    assert!(got.signatures() == 1 && got.signed_with(&third));
    assert_eq!(s.receiver().await["former_secret_until"], Value::Null);
    forget_old(s.w.auth.db()).await.unwrap();
    let left: bool =
        sqlx::query_scalar("SELECT former_secret IS NOT NULL FROM infrastructure.webhook_receiver")
            .fetch_one(&s.w.root)
            .await
            .unwrap();
    assert!(!left);
    let got = next().await;
    assert!(got.signed_with(&third));
}

#[tokio::test]
#[ignore = "needs services"]
async fn what_waits_goes_to_a_changed_address_but_not_to_another_receiver() {
    let s = Scene::new().await;
    let sender = sender(&s.w);
    s.happens(2).await;
    let moved = Shop::open().await;
    s.call("PUT", HOOK, json!({"url": moved.url()}))
        .await
        .expect(200);
    send_all(&sender).await;
    assert!(s.shop.take().is_empty());
    assert!(moved.take().iter().all(|got| got.signed_with(&s.secret)));

    s.happens(2).await;
    s.call("DELETE", HOOK, Value::Null).await.expect(204);
    s.call("DELETE", HOOK, Value::Null).await.expect(204);
    s.happens(1).await;
    let reply = s.call("PUT", HOOK, json!({"url": moved.url()})).await;
    assert_ne!(reply.expect(201).data()["secret"], json!(s.secret));
    send_all(&sender).await;
    assert!(moved.take().is_empty());
    let sent = s.sent().await;
    assert_eq!(sent.len(), 4);
    for one in &sent[..2] {
        assert_eq!(
            (&one["state"], &one["problem"]),
            (&json!("given_up"), &json!("receiver_removed"))
        );
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_test_is_tried_once_and_the_list_has_pages() {
    let s = Scene::new().await;
    let sender = sender(&s.w);
    s.shop.is(Mood::Status(500));
    let test = "/api/v1/selling-webhook/test";
    let reply = s.call("POST", test, Value::Null).await.expect(202);
    assert_eq!(
        (&reply.data()["kind"], &reply.data()["state"]),
        (&json!("test"), &json!("waiting"))
    );
    send_all(&sender).await;
    let sent = &s.sent().await[0];
    assert_eq!(
        (&sent["state"], &sent["status"]),
        (&json!("given_up"), &json!(500))
    );
    assert_eq!(s.receiver().await["given_up"], 0);
    assert_eq!(s.shop.take()[0].kind(), "test");
    for _ in 0..9 {
        s.call("POST", test, Value::Null).await.expect(202);
    }
    s.call("POST", test, Value::Null).await.expect(429);

    let mut seen = BTreeSet::new();
    let mut path = format!("{SENT}?limit=4");
    loop {
        let reply = s.call("GET", &path, Value::Null).await.expect(200);
        for one in reply.data().as_array().unwrap() {
            assert!(seen.insert(one["id"].as_str().unwrap().to_owned()));
        }
        let Some(cursor) = reply.body["page"]["next_cursor"].as_str() else {
            break;
        };
        path = format!("{SENT}?limit=4&cursor={cursor}");
    }
    assert_eq!(seen.len(), 10);
    let waiting = format!("{SENT}?state=waiting");
    let reply = s.call("GET", &waiting, Value::Null).await.expect(200);
    assert_eq!(reply.data().as_array().unwrap().len(), 9);
    let wrong = format!("{SENT}?state=x");
    s.call("GET", &wrong, Value::Null).await.expect(422);
}

// What the platform does with it --------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn the_secret_gets_the_newest_key_and_works_on() {
    let s = Scene::new().await;
    let change = "/api/v1/selling-webhook/secret";
    let second = s.call("POST", change, Value::Null).await.expect(200);
    let second = second.data()["secret"].as_str().unwrap().to_owned();
    let new: secrecy::SecretString = {
        use base64::{Engine, engine::general_purpose::STANDARD};
        use secrecy::ExposeSecret;
        let (old, new) = (encryption_keys(), STANDARD.encode([99; 32]));
        format!("t2:{new},{}", old.expose_secret()).into()
    };
    let only_new: secrecy::SecretString = {
        use secrecy::ExposeSecret;
        new.expose_secret().split(',').next().unwrap().into()
    };
    let with = |emails| auth_with(&s.w.app, &s.w.signing_key, &two_step_keys(), emails);
    let missing = with(&only_new).missing_keys().await.unwrap().webhook;
    assert_eq!(missing.values().sum::<u64>(), 2);
    assert_eq!(missing.keys().next().unwrap().id.as_deref(), Some("t1"));
    let none = with(&only_new).renew_encryption().await.unwrap().webhook;
    assert_eq!((none.renewed, none.unreadable), (0, 2));
    let done = with(&new).renew_encryption().await.unwrap().webhook;
    assert_eq!((done.renewed, done.unreadable), (2, 0));
    let done = with(&new).renew_encryption().await.unwrap().webhook;
    assert_eq!((done.renewed, done.unreadable), (0, 0));
    assert!(
        with(&only_new)
            .missing_keys()
            .await
            .unwrap()
            .webhook
            .is_empty()
    );

    // A worker that has only the old one says so, and the message waits.
    s.happens(1).await;
    send_all(&sender(&s.w)).await;
    assert!(s.shop.take().is_empty());
    assert_eq!(s.sent().await[0]["problem"], "secret");
    s.time_for_the_next().await;
    let here = Phonebook::leads_to(&["127.0.0.1"]);
    let ca = include_bytes!("../../../../crates/mail-source/src/internet/tests/certificate/ca.crt");
    let settings = Settings {
        allowed_networks: vec!["127.0.0.0/8".parse().unwrap()],
        authority: Some(ca.to_vec()),
        timeout: None,
    };
    let sealer = Sealer::new(&only_new).unwrap();
    let db = Db::new(s.w.app.clone());
    let sender = Sender::with_names(db, sealer, portals(), settings, Box::new(here)).unwrap();
    send_all(&sender).await;
    let got = s.shop.take().remove(0);
    assert!(got.signed_with(&s.secret) && got.signed_with(&second));
}

#[tokio::test]
#[ignore = "needs services"]
async fn finished_messages_stay_thirty_days_and_waiting_ones_stay() {
    let s = Scene::new().await;
    s.happens(3).await;
    s.w.sql(
        "WITH n AS (SELECT id, row_number() OVER (ORDER BY id) AS n
                    FROM infrastructure.webhook_messages)
         UPDATE infrastructure.webhook_messages m
         SET at = now() - interval '40 days', waiting_since = now() - interval '40 days',
             state = CASE WHEN n.n = 3 THEN 'waiting' ELSE 'delivered' END,
             finished_at = CASE n.n WHEN 1 THEN now() - interval '31 days'
                                    WHEN 2 THEN now() - interval '29 days' END
         FROM n WHERE n.id = m.id",
    )
    .await;
    forget_old(s.w.auth.db()).await.unwrap();
    assert_eq!(s.sent().await.len(), 2);
}

/// It had only the ID, and the number of the other portal is gone with the customer.
#[tokio::test]
#[ignore = "needs services"]
async fn of_an_erased_customer_only_ids_are_told() {
    let s = Scene::new().await;
    let customer = s.w.customer(None).await;
    s.w.sql_with(format!(
        "UPDATE customer.customers SET external_id = 'K-77', name = 'Quillon Nine' WHERE id = '{customer}'"
    ))
    .await;
    let path = format!("/api/v1/customers/{customer}");
    s.call("POST", &format!("{path}/close"), Value::Null)
        .await
        .expect(200);
    let erase = format!("{path}/erase");
    let wanted = json!({"name": "Quillon Nine", "reason": "The customer asked for it"});
    s.call("POST", &erase, wanted).await.expect(202);
    s.w.sql_with(format!(
        "UPDATE customer.customers SET erase_requested_at = now() - interval '40 days'
         WHERE id = '{customer}' AND erase_requested_at IS NOT NULL"
    ))
    .await;
    while erase_customers(s.w.auth.db()).await.unwrap() {}
    assert_eq!(kinds(&s.w).await, ["customer.closed", "customer.erased"]);
    send_all(&sender(&s.w)).await;
    for got in s.shop.take() {
        assert!(
            !got.body.contains("K-77") && !got.body.contains("Quillon"),
            "{}",
            got.body
        );
        assert_eq!(got.json()["customer"], json!(customer));
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn what_waits_long_and_what_was_given_up_are_figures_for_alarms() {
    let s = Scene::new().await;
    s.happens(6).await;
    s.w.sql(
        "WITH n AS (SELECT id, row_number() OVER (ORDER BY id) AS n
                    FROM infrastructure.webhook_messages)
         UPDATE infrastructure.webhook_messages m SET
             waiting_since = CASE WHEN n.n = 1 THEN now() - interval '2 hours' ELSE now() END,
             state = CASE WHEN n.n > 2 THEN 'given_up' ELSE 'waiting' END,
             finished_at = CASE WHEN n.n > 2 THEN now() END,
             kind = CASE WHEN n.n = 3 THEN 'test' ELSE kind END,
             problem = CASE n.n WHEN 4 THEN 'receiver_removed' WHEN 5 THEN 'restored'
                                WHEN 6 THEN 'timeout' END
         FROM n WHERE n.id = m.id",
    )
    .await;
    let parts: Vec<_> = all()
        .into_iter()
        .filter(|part| part.part() == "selling")
        .collect();
    assert!(collect(&Db::new(s.w.app.clone()), &parts).await);
    for (state, number) in [("waiting", 2), ("late", 1), ("given_up", 1)] {
        let line = format!("resellermail_selling_messages{{state=\"{state}\"}} {number}");
        assert!(shows(&line), "{line}");
    }
}

/// Version 0.14 would send nothing, and nobody would know.
#[tokio::test]
#[ignore = "needs services"]
async fn the_way_back_is_closed_while_there_is_a_receiver() {
    let s = Scene::new().await;
    let waits = async || -> i64 {
        sqlx::query_scalar(
            "SELECT coalesce(sum(how_many), 0)::bigint FROM infrastructure.unknown_before()
             WHERE what LIKE '%selling portal%'",
        )
        .fetch_one(&s.w.root)
        .await
        .unwrap()
    };
    assert_eq!(waits().await, 1);
    s.call("DELETE", HOOK, Value::Null).await.expect(204);
    assert_eq!(waits().await, 0);
}

// Keys that end -----------------------------------------------------------------------

/// A key of this user that was made and ends so many days from now.
async fn key(w: &World, user: Uuid, name: &str, made: i32, ends: i32) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO identity.api_keys
             (id, user_id, name, prefix, secret_hash, permissions, created_at, expires_at)
         VALUES ($1, $2, $3, 'rm_live_abcdef', sha256($1::text::bytea), '{domains:read}',
             now() + make_interval(days => $4), now() + make_interval(days => $5))",
    )
    .bind(id)
    .bind(user)
    .bind(name)
    .bind(made)
    .bind(ends)
    .execute(&w.root)
    .await
    .unwrap();
    id
}

async fn warned(w: &World) -> Vec<(String, String)> {
    while warn_of_ending_keys(w.auth.emails()).await.unwrap() {}
    let mut sent: Vec<_> = w
        .deliver()
        .await
        .into_iter()
        .map(|message| (message.to, message.text))
        .collect();
    sent.sort();
    sent
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_owner_of_a_key_is_warned_thirty_and_seven_days_before_it_ends() {
    let w = World::new().await;
    let t = w.tree().await;
    w.deliver().await;
    let owner = &t.reseller_admin;
    let shop = key(&w, owner.id, "Shop", -335, 29).await;
    let later = key(&w, owner.id, "Later", -300, 31).await;
    // Chosen so a moment ago.
    key(&w, owner.id, "Short", 0, 5).await;
    key(&w, owner.id, "Over", -365, -1).await;
    let revoked = key(&w, owner.id, "Revoked", -335, 20).await;
    w.sql_with(format!(
        "UPDATE identity.api_keys SET revoked_at = now() WHERE id = '{revoked}'"
    ))
    .await;
    let blocked = &t.reseller_staff;
    key(&w, blocked.id, "Blocked", -335, 20).await;
    w.sql_with(format!(
        "UPDATE identity.users SET status = 'blocked' WHERE id = '{}'",
        blocked.id
    ))
    .await;

    // Nobody knows what day it is.
    w.clock_jumps().await;
    w.look_at_clock().await;
    assert!(warned(&w).await.is_empty());
    w.waiting_is_over().await;

    let emails = w.auth.emails();
    let (one, other) = tokio::join!(warn_of_ending_keys(emails), warn_of_ending_keys(emails));
    one.unwrap();
    other.unwrap();
    let sent = warned(&w).await;
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].0, owner.email);
    assert!(sent[0].1.contains("\"Shop\"") && sent[0].1.contains("rm_live_abcdef..."));
    assert!(warned(&w).await.is_empty());

    for (id, days) in [(shop, 6), (later, 29)] {
        w.sql_with(format!(
            "UPDATE identity.api_keys SET expires_at = now() + interval '{days} days'
             WHERE id = '{id}'"
        ))
        .await;
    }
    let sent = warned(&w).await;
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(warned(&w).await.is_empty());

    let token = w.sign_in(owner).await;
    let reply = w
        .get("/api/v1/api-keys")
        .token(&token)
        .send()
        .await
        .expect(200);
    let soon: BTreeMap<&str, bool> = reply
        .data()
        .as_array()
        .unwrap()
        .iter()
        .map(|key| {
            (
                key["name"].as_str().unwrap(),
                key["ends_soon"].as_bool().unwrap(),
            )
        })
        .collect();
    let expected = [
        ("Later", true),
        ("Over", false),
        ("Revoked", false),
        ("Shop", true),
        ("Short", true),
    ];
    assert_eq!(soon, expected.into());
}

#[tokio::test]
#[ignore = "needs services"]
async fn whoever_changes_the_password_learns_how_many_keys_end() {
    let w = World::new().await;
    let t = w.tree().await;
    let user = &t.reseller_admin;
    for name in ["One", "Two"] {
        key(&w, user.id, name, -1, 100).await;
    }
    key(&w, user.id, "Over", -365, -1).await;
    key(&w, t.sibling_admin.id, "Of somebody else", -1, 100).await;
    let token = w.sign_in(user).await;
    let me = w.get("/api/v1/me").token(&token).send().await.expect(200);
    assert_eq!(me.data()["api_keys"], 2);
    w.deliver().await;
    let second = "harbour-quilt-meadow-77";
    let body = json!({"current_password": PASSWORD, "password": second});
    let call = w.post("/api/v1/me/password", body).token(&token);
    let reply = call.send().await.expect(200);
    assert_eq!(reply.data()["api_keys_ended"], 2);
    assert!(reply.data()["access_token"].is_string() && reply.cookie().is_some());
    assert!(w.deliver().await[0].text.contains("2 API keys"));
    let token = reply.token();
    let me = w.get("/api/v1/me").token(&token).send().await.expect(200);
    assert_eq!(me.data()["api_keys"], 0);

    key(&w, user.id, "Three", -1, 100).await;
    let forgot = json!({"email": user.email});
    let call = w.post("/api/v1/auth/password/forgot", forgot);
    call.send().await.expect(202);
    let link = crate::world::link_token(&w.deliver().await[0], "reset-password");
    let body = json!({"token": link, "password": PASSWORD});
    let call = w.post("/api/v1/auth/password/reset", body);
    assert_eq!(
        call.send().await.expect(200).data(),
        &json!({"api_keys_ended": 1})
    );
    assert!(
        w.deliver().await[0]
            .text
            .contains("Your API key was revoked")
    );
}
