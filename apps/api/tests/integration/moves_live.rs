//! A move between two running mail servers, with everything that takes part in
//! it: `scripts/test-moves.sh`. Without the servers there is nothing to test.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI64, Ordering},
    },
    time::Duration,
};

use resellermail_mail_engine::{MailEngine, MoveNode, Movers, StalwartEngine, StalwartMovers};
use resellermail_mail_moves::{Pace, Worker};
use secrecy::{ExposeSecret, SecretString};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    domains::{id_of, platform, read, world},
    world::{PASSWORD, Reply, World, encryption_keys},
};

pub(crate) fn env(server: &str, name: &str) -> String {
    let name = format!("MOVE_{}_{name}", server.to_uppercase());
    std::env::var(&name).unwrap_or_else(|_| panic!("{name} is missing"))
}

mod way_back;

/// Somebody outside sends a letter. `true` if the server took it.
fn deliver(server: &str, to: &str, subject: &str) -> bool {
    let port: u16 = env(server, "SMTP").parse().unwrap();
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    // The server takes five a second from one address.
    std::thread::sleep(Duration::from_millis(250));
    let limit = Some(Duration::from_secs(60));
    stream.set_read_timeout(limit).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut writer = stream;
    let mut accepted = || {
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line.get(3..4) != Some("-") {
                let fine = line.starts_with(['2', '3']);
                if !fine {
                    eprintln!("{to} at {server}: {}", line.trim());
                }
                return fine;
            }
        }
    };
    accepted();
    [
        "EHLO sender.test".to_owned(),
        "MAIL FROM:<x@outside.test>".into(),
        format!("RCPT TO:<{to}>"),
        "DATA".into(),
        format!("From: x@outside.test\r\nTo: {to}\r\nSubject: {subject}\r\n\r\nHello\r\n."),
    ]
    .iter()
    .all(|command| {
        write!(writer, "{command}\r\n").unwrap();
        accepted()
    })
}

/// The subjects that the owner sees. `None` if nobody can sign in.
async fn subjects(server: &str, address: &str, account: &str) -> Option<Vec<String>> {
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let body = json!({"using": ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"],
        "methodCalls": [
            ["Email/query", {"accountId": account, "limit": 500}, "0"],
            ["Email/get", {"accountId": account, "properties": ["subject"], "#ids":
                {"resultOf": "0", "name": "Email/query", "path": "/ids"}}, "1"]]});
    let reply = http
        .post(format!("{}/jmap/", env(server, "URL")))
        .basic_auth(address, Some(PASSWORD))
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    if [401, 403].contains(&reply.status().as_u16()) {
        return None;
    }
    let text = reply.text().await.unwrap();
    let reply: Value = serde_json::from_str(&text).unwrap();
    let list = &reply["methodResponses"][1][1]["list"];
    let list = list.as_array().unwrap_or_else(|| panic!("{text}")).iter();
    let mut found: Vec<String> = list
        .map(|m| m["subject"].as_str().unwrap().into())
        .collect();
    found.sort();
    Some(found)
}

pub(crate) struct Live {
    pub(crate) w: World,
    admin: String,
    pub(crate) domain: String,
    pub(crate) name: String,
    engines: [(&'static str, Arc<StalwartEngine>); 2],
    accepted: BTreeSet<String>,
    /// Accepted by a server that could not deliver them any more: their sender has to
    /// be told.
    returned: BTreeSet<String>,
    sent: usize,
}

impl Live {
    pub(crate) async fn send(&self, method: &str, path: &str, body: Value) -> Reply {
        let mut call = self
            .w
            .call(method, &format!("/api/v1{path}"))
            .token(&self.admin);
        if !body.is_null() {
            call = call.json(body);
        }
        call.send().await
    }

    async fn text(&self, sql: &'static str) -> Option<String> {
        sqlx::query_scalar(sql)
            .fetch_one(&self.w.root)
            .await
            .unwrap()
    }

    async fn status(&self) -> String {
        let status = self
            // Finished once the old copies of all its domains are gone.
            .text(
                "SELECT CASE WHEN status = 'finished' AND EXISTS (
                            SELECT 1 FROM infrastructure.mail_moves WHERE ended_at IS NULL)
                        THEN 'opened' ELSE status END
                 FROM infrastructure.mail_moves WHERE main_move_id IS NULL",
            )
            .await;
        status.unwrap()
    }

    pub(crate) async fn provision(&self) {
        for sql in [
            "UPDATE mail.domains SET next_run_at = now(), leased_until = NULL",
            "UPDATE mail.mailboxes SET next_run_at = now(), leased_until = NULL",
            "UPDATE mail.mail_forwarders SET next_run_at = now(), leased_until = NULL",
        ] {
            self.w.sql(sql).await;
        }
        for (name, engine) in &self.engines {
            self.w.provision_on(name, engine).await;
        }
    }

    /// Until the names of destroyed mailboxes are free, as if they had rested for their time.
    async fn provision_and_rest(&self) {
        for _ in 0..3 {
            self.provision().await;
            self.w.names_have_rested().await;
        }
        self.provision().await;
    }

    pub(crate) fn engine(&self, name: &str) -> &StalwartEngine {
        &self
            .engines
            .iter()
            .find(|(node, _)| *node == name)
            .unwrap()
            .1
    }

    fn anna(&self) -> String {
        format!("anna@{}", self.name)
    }

    /// The DNS leads to the server where the domain is.
    fn letter(&mut self, server: &str) {
        let subject = format!("letter {}", self.sent);
        self.sent += 1;
        if deliver(server, &self.anna(), &subject) {
            self.accepted.insert(subject);
        }
    }

    /// Whoever writes to a suspended domain gets an answer, at once or by mail.
    fn letter_to_nobody(&mut self, server: &str) {
        let subject = format!("letter {}", self.sent);
        self.sent += 1;
        if deliver(server, &self.anna(), &subject) {
            self.returned.insert(subject);
        }
    }

    /// Error messages that reached the senders outside name all these letters.
    async fn senders_are_told(&self, case: &str) {
        let url = std::env::var("MOVE_MAILPIT_URL").unwrap();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let get = async |path: String| {
            let reply = http.get(format!("{url}/api/v1/{path}")).send().await;
            reply.unwrap().text().await.unwrap()
        };
        let mut left = self.returned.clone();
        for _ in 0..60 {
            let list = get("messages?limit=200".into()).await;
            let list: Value = serde_json::from_str(&list).unwrap();
            for message in list["messages"].as_array().unwrap() {
                let id = message["ID"].as_str().unwrap();
                let raw = get(format!("message/{id}/raw")).await;
                if raw.contains(&self.name) && raw.contains("delivery-status") {
                    left.retain(|letter| !raw.contains(&format!("Subject: {letter}\r\n")));
                }
            }
            if left.is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        panic!("{case}: nobody heard of {left:?}");
    }

    /// What an administrator does at the first server.
    async fn queue(&self, action: &str) {
        let body = json!({"using": ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"],
            "methodCalls": [["x:Action/set", {"create": {"new": {"@type": action}}}, "0"]]});
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let password = std::env::var("MOVE_ADMIN_PASSWORD").unwrap();
        let reply = http
            .post(format!("{}/jmap/", env("source", "URL")))
            .basic_auth("recovery", Some(password))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        assert!(reply.text().await.unwrap().contains("created"), "{action}");
    }

    /// The move worker is away right after the redirection, and the customer is
    /// blocked for abuse. Then that was a mistake.
    async fn blocked_for_a_while(&mut self) {
        self.letter("source");
        // The queue passes it on within a moment.
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(deliver("target", &self.anna(), "direct"));
        self.accepted.insert("direct".into());
        // Accepted before the suspension, and still on its way.
        self.queue("PauseMtaQueue").await;
        self.letter_to_nobody("source");
        assert_eq!(self.returned.len(), 1);
        let customer = self
            .text("SELECT id::text FROM customer.customers")
            .await
            .unwrap();
        let path = format!("/customers/{customer}");
        let abuse = json!({"reason": "abuse"});
        let reply = self.send("POST", &format!("{path}/suspend"), abuse).await;
        reply.expect(200);
        self.provision().await;
        self.queue("ResumeMtaQueue").await;
        assert!(!deliver("target", &self.anna(), "refused"));
        // The worker was stopped before or after the old server gave up the domain. Before, that
        // still knows the mailbox as closed and refuses at once. After, it passes the letter on,
        // and what the new one refuses returns.
        let (_, source) = self
            .engines
            .iter()
            .find(|(name, _)| *name == "source")
            .unwrap();
        let still_there = source
            .find_domain(&self.name)
            .await
            .unwrap()
            .unwrap()
            .enabled;
        eprintln!("the old server still has the domain: {still_there}");
        self.letter_to_nobody("source");
        assert_eq!(self.returned.len(), if still_there { 1 } else { 2 });
        self.senders_are_told("blocked").await;
        let path = format!("{path}/restore");
        self.send("POST", &path, Value::Null).await.expect(200);
    }

    async fn letters_at(&self, server: &str, account: &'static str) -> Option<Vec<String>> {
        let id = self.text(account).await.unwrap_or_default();
        subjects(server, &self.anna(), &id).await
    }

    async fn plan(&self) {
        let target = self
            .text("SELECT id::text FROM infrastructure.mail_nodes WHERE name = 'target'")
            .await;
        // Closed at the next look after the first copy.
        let close_at = (time::OffsetDateTime::now_utc() + time::Duration::hours(30))
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap();
        let body = json!({"domain": self.domain, "mail_node": target, "close_at": close_at});
        self.send("POST", "/mail-moves", body).await.expect(201);
    }

    /// Our DNS shows the new address, and the week is over.
    async fn week_is_over(&self) {
        self.w
            .sql(
                "INSERT INTO infrastructure.mail_names (name, type, domain_id, value, state)
                 SELECT mail_code || '.names.test', 'A', id, '192.0.2.2', 'verified'
                 FROM mail.domains ON CONFLICT DO NOTHING;
                 UPDATE infrastructure.mail_moves SET clean_at = now() WHERE status = 'opened'",
            )
            .await;
    }

    /// Each letter once.
    async fn all_letters_at_target(&self, case: &str) {
        let expected: Vec<String> = self.accepted.iter().cloned().collect();
        let mut found = Vec::new();
        for _ in 0..60 {
            found = self.letters_at("target", AT_TARGET).await.unwrap();
            if found.len() >= expected.len() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        assert_eq!(found, expected, "{case}: each letter once");
    }

    /// The owner deletes everything.
    async fn remove(&self) {
        for kind in ["mailboxes", "forwarders"] {
            let path = format!("/{kind}");
            let all = self.send("GET", &path, Value::Null).await.expect(200);
            let id = all.data()[0]["id"].as_str().unwrap();
            self.delete(&format!("{path}/{id}?permanent=true")).await;
        }
        self.provision_and_rest().await;
        self.delete(&format!("/domains/{}", self.domain)).await;
        self.provision().await;
    }

    pub(crate) async fn delete(&self, path: &str) {
        let reply = self.send("DELETE", path, Value::Null).await;
        assert!(reply.status.is_success(), "{path}: {}", reply.body);
    }

    /// One turn of the worker, killed after `alive`.
    async fn turn(&self, worker: &Worker, alive: Option<Duration>) {
        self.w
            .sql(
                "UPDATE infrastructure.mail_moves SET close_at = now(), copied_at = now()
                 WHERE status = 'copying' AND copied_at IS NOT NULL;
                 UPDATE infrastructure.mail_moves SET next_run_at = now(), leased_until = NULL",
            )
            .await;
        match alive {
            Some(alive) => {
                let _ = tokio::time::timeout(alive, worker.run_once()).await;
            }
            None => {
                worker.run_once().await.unwrap();
            }
        }
    }
}

const AT_SOURCE: &str =
    "SELECT coalesce((SELECT source_engine_id FROM infrastructure.mail_move_items
    WHERE kind = 'mailbox'), (SELECT engine_id FROM mail.mailboxes))";
const AT_TARGET: &str =
    "SELECT target_engine_id FROM infrastructure.mail_move_items WHERE kind = 'mailbox'";

pub(crate) async fn live() -> Live {
    let (w, _, token) = world().await;
    let engines = ["source", "target"].map(|name| {
        // That of the provisioning worker. The move worker's own cannot see what waits to be sent.
        let key = env(name, "PLATFORM_KEY").into();
        let engine = StalwartEngine::new(&env(name, "URL"), key, None).unwrap();
        (name, Arc::new(engine))
    });
    w.sql(
        "UPDATE infrastructure.mail_nodes SET name = 'source', ipv4 = '192.0.2.1';
         INSERT INTO infrastructure.mail_nodes (id, name, hostname, status, ipv4)
         VALUES (gen_random_uuid(), 'target', 'mail2.test', 'draining', '192.0.2.2')",
    )
    .await;
    let name = format!("m{}.example", &Uuid::new_v4().simple().to_string()[..12]);
    let created = w
        .post("/api/v1/domains", json!({"name": name}))
        .token(&token)
        .send()
        .await
        .expect(201);
    w.internet.publish(&created.data()["records"][0]);
    let live = Live {
        admin: platform(&w).await,
        domain: id_of(created.data()),
        name,
        engines,
        accepted: BTreeSet::new(),
        returned: BTreeSet::new(),
        sent: 0,
        w,
    };
    // The server makes its signing keys in its own time.
    let mut shown = Value::Null;
    for _ in 0..50 {
        live.provision().await;
        shown = read(&live.w, &live.admin, &live.domain).await;
        if shown["status"] == "active" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(shown["status"], "active", "{shown}");
    let body = json!({"address": live.anna(), "password": PASSWORD});
    live.send("POST", "/mailboxes", body).await.expect(202);
    let body =
        json!({"address": format!("sales@{}", live.name), "destinations": ["x@outside.test"]});
    live.send("POST", "/forwarders", body).await.expect(202);
    live.provision().await;
    live.w
        .sql(
            "UPDATE mail.domain_dns_records r SET state = 'verified', value = CASE purpose
                 WHEN 'mx' THEN '10 ' || d.mail_code || '.names.test'
                 ELSE 'v=spf1 include:_spf.names.test ~all' END
             FROM mail.domains d WHERE d.id = r.domain_id AND purpose IN ('mx', 'spf');
             UPDATE infrastructure.mail_nodes SET status = 'active';
             UPDATE infrastructure.mail_zone SET zone = 'names.test', automatic = true;
             INSERT INTO infrastructure.move_worker (instance, seen_at, nodes)
             VALUES (NULL, now(), '{source,target}')",
        )
        .await;
    let shown = read(&live.w, &live.admin, &live.domain).await;
    for record in shown["records"].as_array().unwrap() {
        live.w.internet.publish(record);
    }
    live
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs services"]
async fn a_domain_moves_between_real_servers() {
    if std::env::var("MOVE_SOURCE_URL").is_err() {
        eprintln!("no mail servers: scripts/test-moves.sh starts them");
        return;
    }
    // The last one is deleted by its owner after the move.
    for case in ["blocked", "in peace", "killed", "suspended", "deleted"] {
        let (killed, suspended) = (case == "killed", case == "suspended");
        let mut blocked = case == "blocked";
        let mut is_suspended = false;
        let mut tries = 0;
        eprintln!("{case}");
        let mut live = live().await;
        for _ in 0..20 {
            live.letter("source");
        }
        assert_eq!(live.accepted.len(), 20);
        live.plan().await;
        let nodes = ["source", "target"].map(|name| MoveNode {
            name: name.into(),
            base_url: env(name, "URL"),
            move_key: env(name, "KEY").into(),
            provisioning_key: env(name, "PROVISIONING_KEY").into(),
            ca_certificate: None,
        });
        let movers = Arc::new(StalwartMovers::new(nodes.into()).unwrap());
        let names = vec!["source".into(), "target".into()];
        let pace = Pace {
            slice: Duration::from_secs(60),
            heartbeat: Duration::from_secs(45),
            mailboxes: 2,
        };
        let worker = live.w.move_worker_with(movers.clone(), names, pace);

        let mut turns = 0;
        while live.status().await != "opened" {
            turns += 1;
            assert!(
                turns < 150,
                "{}: {:?}",
                live.status().await,
                live.text("SELECT last_error FROM infrastructure.mail_moves")
                    .await
            );
            live.provision().await;
            if is_suspended {
                live.letter_to_nobody("source");
            } else if turns < 40 {
                live.letter("source");
            }
            let status = live.status().await;
            if ["closing", "redirecting"].contains(&status.as_str()) {
                assert_eq!(live.letters_at("source", AT_SOURCE).await, None);
                assert_eq!(live.letters_at("target", AT_TARGET).await, None);
            }
            if suspended && status == "redirecting" {
                let path = format!("/domains/{}/suspend", live.domain);
                live.send("POST", &path, json!({"reason": "abuse"})).await;
                is_suspended = true;
            }
            let mut alive =
                (killed && turns < 60).then(|| Duration::from_millis(40 * turns * turns % 4007));
            if blocked && status == "redirecting" {
                let redirected = "SELECT redirected_at::text FROM infrastructure.mail_moves";
                if live.text(redirected).await.is_some() {
                    live.blocked_for_a_while().await;
                    blocked = false;
                } else {
                    tries += 1;
                    alive = Some(Duration::from_millis(300 * tries));
                }
            }
            live.turn(&worker, alive).await;
            if alive.is_some() {
                // As every process does that starts after a killed one: it removes
                // the keys, of which a server allows only some.
                movers.tidy().await.unwrap();
            }
        }
        assert!(!blocked, "it was never redirected for a moment");
        // Before any provisioning worker had its turn.
        assert_eq!(live.letters_at("target", AT_TARGET).await, None);
        live.provision().await;
        assert_eq!(live.letters_at("source", AT_SOURCE).await, None);
        if suspended {
            assert_eq!(live.letters_at("target", AT_TARGET).await, None);
            assert!(!deliver("target", &live.anna(), "refused"));
            let path = format!("/domains/{}/restore", live.domain);
            live.send("POST", &path, Value::Null).await.expect(200);
            live.provision().await;
        }
        live.letter("target");
        // Senders with the old address in their cache.
        live.letter("source");
        live.all_letters_at_target(case).await;
        live.senders_are_told(case).await;

        if case == "deleted" {
            live.remove().await;
            assert!(!deliver("target", &live.anna(), "deleted"));
        }
        // The old copy goes, and nothing on the new server.
        live.week_is_over().await;
        for _ in 0..30 {
            if live.status().await == "finished" {
                break;
            }
            live.turn(&worker, None).await;
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        let error = live
            .text("SELECT last_error FROM infrastructure.mail_moves")
            .await;
        assert_eq!((live.status().await.as_str(), error), ("finished", None));
        assert!(!deliver("source", &live.anna(), "unknown there"));
        live.provision().await;
        let left = (case != "deleted").then(|| live.accepted.iter().cloned().collect());
        assert_eq!(live.letters_at("target", AT_TARGET).await, left);

        if case != "deleted" {
            live.remove().await;
        }
    }
}

// The process ------------------------------------------------------------------

/// Between the move worker and the mail servers. Kills the worker with SIGKILL at a
/// certain request: before the server gets it, or before its answer arrives.
#[derive(Default)]
pub(crate) struct Cut {
    left: AtomicI64,
    answered: AtomicBool,
    child: Mutex<Option<Child>>,
}

impl Cut {
    fn is_over(&self) -> bool {
        self.left.load(Ordering::SeqCst) <= 0
    }

    pub(crate) fn kill(&self) {
        if let Some(child) = &mut *self.child.lock().unwrap() {
            child.kill().unwrap();
            child.wait().unwrap();
        }
    }

    /// The process must not see that a connection ends.
    fn wait_for_the_kill(&self) {
        while !self.has_ended() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub(crate) fn has_ended(&self) -> bool {
        let mut child = self.child.lock().unwrap();
        child.as_mut().unwrap().try_wait().unwrap().is_some()
    }

    /// Address to give to the worker in place of the server.
    pub(crate) fn before(self: &Arc<Self>, url: &str) -> String {
        let server = url.strip_prefix("http://").unwrap().to_owned();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let cut = Arc::clone(self);
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let client = client.unwrap();
                // It may be down as well.
                let Ok(server) = TcpStream::connect(&server) else {
                    continue;
                };
                let (from, to) = (client.try_clone().unwrap(), server.try_clone().unwrap());
                let up = Arc::clone(&cut);
                std::thread::spawn(move || up.relay(from, to, true));
                let down = Arc::clone(&cut);
                std::thread::spawn(move || down.relay(server, client, false));
            }
        });
        format!("http://{address}")
    }

    fn relay(&self, mut from: TcpStream, mut to: TcpStream, up: bool) {
        let mut buffer = vec![0; 65536];
        while let Ok(length @ 1..) = from.read(&mut buffer) {
            let chunk = &buffer[..length];
            if self.is_over() {
                self.wait_for_the_kill();
                break;
            }
            let begins = [&b"POST "[..], b"GET ", b"PUT ", b"DELETE "];
            if up && begins.iter().any(|begin| chunk.starts_with(begin)) {
                match self.left.fetch_sub(1, Ordering::SeqCst) {
                    1 => {
                        if self.answered.load(Ordering::SeqCst) {
                            // The body may come in a piece of its own.
                            let _ = to.write_all(chunk);
                            let _ = from.set_read_timeout(Some(Duration::from_millis(100)));
                            while let Ok(length @ 1..) = from.read(&mut buffer) {
                                let _ = to.write_all(&buffer[..length]);
                            }
                            std::thread::sleep(Duration::from_millis(200));
                        }
                        self.kill();
                        break;
                    }
                    ..=0 => {
                        self.wait_for_the_kill();
                        break;
                    }
                    _ => {}
                }
            }
            if to.write_all(chunk).is_err() {
                break;
            }
        }
        let _ = from.shutdown(std::net::Shutdown::Both);
        let _ = to.shutdown(std::net::Shutdown::Both);
    }
}

impl Drop for Cut {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Starts the real program, which ends at the `requests`th request.
pub(crate) async fn start(
    live: &Live,
    cut: &Arc<Cut>,
    urls: &[String; 2],
    requests: i64,
    answered: bool,
) {
    let database = live.text("SELECT current_database()::text").await.unwrap();
    let url = std::env::var("TEST_DATABASE_URL").unwrap();
    let (server, _) = url.rsplit_once('/').unwrap();
    let mut command = Command::new(std::env::var("MOVE_WORKER").unwrap());
    command
        .arg("--wait")
        .env("RM__ENVIRONMENT", "development")
        .env("RM__HTTP__BIND", "127.0.0.1:0")
        .env("RM__DATABASE__URL", format!("{server}/{database}"))
        .env("RM__REDIS__URL", std::env::var("TEST_REDIS_URL").unwrap())
        .env(
            "RM__EMAILS__ENCRYPTION_KEYS",
            encryption_keys().expose_secret(),
        )
        .env("NO_PROXY", "127.0.0.1")
        .env("RM__PORTALS__ADMIN_URL", "https://admin.test")
        .env("RM__PORTALS__RESELLER_URL", "https://reseller.test")
        .env("RM__PORTALS__CUSTOMER_URL", "https://portal.test")
        .env("RM__PORTALS__BRAND_URL", "https://{brand}.brands.test")
        .env("RM__PORTALS__WEBMAIL_URL", "https://webmail.test")
        .env(
            "RM__PORTALS__BRAND_WEBMAIL_URL",
            "https://{brand}-mail.brands.test",
        )
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (name, url) in ["source", "target"].into_iter().zip(urls) {
        let prefix = format!("RM__MOVE_NODES__{}", name.to_uppercase());
        command
            .env(format!("{prefix}__BASE_URL"), url)
            .env(format!("{prefix}__API_KEY"), env(name, "KEY"))
            .env(
                format!("{prefix}__PROVISIONING_KEY"),
                env(name, "PROVISIONING_KEY"),
            );
    }
    // The two minutes after a killed process are over.
    live.w
        .sql(
            "UPDATE infrastructure.move_worker SET seen_at = now() - interval '3 minutes';
             UPDATE infrastructure.mail_moves SET leased_until = NULL",
        )
        .await;
    cut.answered.store(answered, Ordering::SeqCst);
    let mut child = cut.child.lock().unwrap();
    cut.left.store(requests, Ordering::SeqCst);
    *child = Some(command.spawn().unwrap());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs services"]
async fn the_real_process_is_killed_in_every_step() {
    if std::env::var("MOVE_SOURCE_URL").is_err() {
        eprintln!("no mail servers: scripts/test-moves.sh starts them");
        return;
    }
    let mut killed_in = BTreeMap::<String, usize>::new();
    // Other requests are hit each time.
    for case in 0..4_i64 {
        let mut live = live().await;
        for _ in 0..10 {
            live.letter("source");
        }
        live.plan().await;
        let cut = Arc::new(Cut::default());
        let urls = ["source", "target"].map(|name| cut.before(&env(name, "URL")));
        for run in 0.. {
            assert!(
                run < 100,
                "{case}: {} {:?}",
                live.status().await,
                live.text("SELECT last_error FROM infrastructure.mail_moves")
                    .await
            );
            // The longest step has 200 requests: some runs end it, others do not.
            let requests = 5 + (11 * case + 37 * run) % 300;
            start(&live, &cut, &urls, requests, (run + case) % 2 == 1).await;
            let begun = std::time::Instant::now();
            let mut status = live.status().await;
            while !cut.has_ended() && status != "finished" {
                assert!(begun.elapsed() < Duration::from_secs(180), "{status}");
                live.provision().await;
                if ["closing", "redirecting"].contains(&status.as_str()) {
                    assert_eq!(live.letters_at("source", AT_SOURCE).await, None);
                }
                if status == "opened" {
                    live.week_is_over().await;
                }
                live.w
                    .sql(
                        "UPDATE infrastructure.mail_moves SET close_at = now(), copied_at = now()
                         WHERE status = 'copying' AND copied_at IS NOT NULL;
                         UPDATE infrastructure.mail_moves SET next_run_at = now()
                         WHERE leased_until IS NULL AND next_run_at > now()",
                    )
                    .await;
                tokio::time::sleep(Duration::from_millis(100)).await;
                status = live.status().await;
            }
            if status == "finished" {
                break;
            }
            assert!(cut.is_over(), "{status}: the process ended by itself");
            let status = live.status().await;
            assert_ne!(status, "cancelled");
            *killed_in.entry(status).or_default() += 1;
            if run < 20 {
                live.letter("source");
            }
        }
        cut.kill();
        live.provision().await;
        live.letter("target");
        live.all_letters_at_target(&format!("case {case}")).await;
        assert_eq!(live.letters_at("source", AT_SOURCE).await, None);
        assert!(!deliver("source", &live.anna(), "unknown there"));
        live.remove().await;
    }
    eprintln!("killed: {killed_in:?}");
    for status in ["planned", "copying", "closing", "redirecting", "opened"] {
        assert!(killed_in.contains_key(status), "{status}: {killed_in:?}");
    }
}

// A company -----------------------------------------------------------------------

/// A second domain, somebody else, a shared mailbox for both, which also gets the mail to
/// unknown names, a list for our own people and one for everybody.
struct Company {
    live: Live,
    second: String,
    second_id: String,
    /// Subjects by mailbox: `anna`, `ben` and `support`.
    wanted: BTreeMap<&'static str, BTreeSet<String>>,
    sent: usize,
}

const PEOPLE: [&str; 3] = ["anna", "ben", "support"];

impl Company {
    async fn new() -> Self {
        let live = live().await;
        let second = format!("second-{}", live.name);
        let owner = live
            .text("SELECT customer_id::text FROM mail.domains LIMIT 1")
            .await;
        let owner = owner.unwrap().parse().unwrap();
        let token = crate::domains::admin_of(&live.w, owner).await;
        let made = crate::domains::add(&live.w, &token, &second).await;
        let made = made.expect(201);
        live.w.internet.publish(&made.data()["records"][0]);
        // Only the first server gives new domains a place here.
        live.w
            .sql("UPDATE infrastructure.mail_nodes SET status = 'draining' WHERE name = 'target'")
            .await;
        let second_id = id_of(made.data());
        for _ in 0..50 {
            live.provision().await;
            if read(&live.w, &live.admin, &second_id).await["status"] == "active" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        live.w
            .sql(
                "UPDATE mail.domain_dns_records r SET state = 'verified', value = CASE purpose
                     WHEN 'mx' THEN '10 ' || d.mail_code || '.names.test'
                     ELSE 'v=spf1 include:_spf.names.test ~all' END
                 FROM mail.domains d WHERE d.id = r.domain_id AND purpose IN ('mx', 'spf');
                 UPDATE infrastructure.mail_nodes SET status = 'active'",
            )
            .await;
        let shown = read(&live.w, &live.admin, &second_id).await;
        assert_eq!(shown["status"], "active", "{shown}");
        for record in shown["records"].as_array().unwrap() {
            live.w.internet.publish(record);
        }
        let at = |name: &str| format!("{name}@{}", live.name);
        let make = async |path: &str, body: Value| {
            let made = live.send("POST", path, body).await.expect(202);
            id_of(made.data())
        };
        let body = json!({"address": at("ben"), "password": PASSWORD});
        let ben = make("/mailboxes", body).await;
        let anna = live
            .text("SELECT id::text FROM mail.mailboxes WHERE local_part = 'anna'")
            .await;
        let body = json!({"address": at("support"), "kind": "shared", "members": [anna, ben]});
        let support = make("/mailboxes", body).await;
        make("/lists", json!({"address": at("team"), "everyone": true})).await;
        let body = json!({"address": at("news"), "members": [ben], "internal_only": false});
        make("/lists", body).await;
        live.provision().await;
        for (path, body) in [
            (
                format!("/domains/{second_id}/main"),
                json!({"main": live.domain}),
            ),
            (
                format!("/domains/{}/catch-all", live.domain),
                json!({"mailbox": support}),
            ),
        ] {
            live.send("PUT", &path, body).await.expect(200);
        }
        live.provision().await;
        live.provision().await;
        Self {
            live,
            second,
            second_id,
            wanted: BTreeMap::new(),
            sent: 0,
        }
    }

    /// One letter from outside to every kind of address.
    fn letters(&mut self, server: &str) {
        for (name, of_second, wanted) in [
            ("ben", false, &["ben"][..]),
            ("anna", true, &["anna"]),
            ("support", true, &["support"]),
            ("news", true, &["ben"]),
            ("nobody", false, &["support"]),
            ("nobody", true, &["support"]),
            ("team", false, &[]),
            ("team", true, &[]),
        ] {
            let domain = if of_second {
                &self.second
            } else {
                &self.live.name
            };
            let subject = format!("letter {} to {name}", self.sent);
            self.sent += 1;
            let taken = deliver(server, &format!("{name}@{domain}"), &subject);
            // Outsiders cannot write to the list for our own people.
            assert_eq!(taken, !wanted.is_empty(), "{name}@{domain} at {server}");
            for person in wanted {
                self.wanted
                    .entry(person)
                    .or_default()
                    .insert(subject.clone());
            }
        }
    }

    async fn account(&self, name: &'static str) -> String {
        let sql = "SELECT engine_id FROM mail.mailboxes WHERE local_part = $1";
        let id = sqlx::query_scalar(sql).bind(name);
        id.fetch_one(&self.live.w.root).await.unwrap()
    }

    /// Anna writes to the list for our own people, by its second name.
    async fn anna_writes(&mut self, server: &str) {
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let account = self.account("anna").await;
        let subject = format!("letter {} from Anna", self.sent);
        self.sent += 1;
        let call = async |calls: Value| -> Value {
            let body = json!({"using": ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail",
                "urn:ietf:params:jmap:submission"], "methodCalls": calls});
            let reply = http
                .post(format!("{}/jmap/", env(server, "URL")))
                .basic_auth(self.live.anna(), Some(PASSWORD))
                .header("content-type", "application/json")
                .body(body.to_string());
            let reply = reply.send().await.unwrap().text().await.unwrap();
            serde_json::from_str(&reply).unwrap_or_else(|_| panic!("{reply}"))
        };
        let known = call(json!([
            ["Identity/get", {"accountId": account}, "0"],
            ["Mailbox/get", {"accountId": account, "properties": ["role"]}, "1"]
        ]))
        .await;
        let first = |reply: &Value, index: usize, role: Option<&str>| {
            let list = reply["methodResponses"][index][1]["list"].as_array();
            let list = list.unwrap_or_else(|| panic!("{reply}"));
            let mut fits = list.iter();
            let found = fits.find(|one| role.is_none_or(|role| one["role"] == role));
            found.unwrap_or_else(|| panic!("{reply}"))["id"].clone()
        };
        let sent = first(&known, 1, Some("sent"));
        let to = format!("team@{}", self.second);
        let reply = call(json!([
            ["Email/set", {"accountId": account, "create": {"m": {
                "mailboxIds": {sent.as_str().unwrap(): true}, "from": [{"email": self.live.anna()}],
                "to": [{"email": to}], "subject": subject,
                "bodyValues": {"t": {"value": "Hello"}},
                "textBody": [{"partId": "t", "type": "text/plain"}]}}}, "0"],
            ["EmailSubmission/set", {"accountId": account, "create": {"s": {
                "emailId": "#m", "identityId": first(&known, 0, None)}}}, "1"]
        ]))
        .await;
        let done = &reply["methodResponses"][1][1]["created"]["s"];
        assert!(done.is_object(), "{reply}");
        // Her own copy in `Sent`, and what the list brings to both.
        for person in ["anna", "ben"] {
            let mail = self.wanted.entry(person).or_default();
            mail.insert(subject.clone());
        }
        self.live.accepted.insert(subject);
    }

    /// Everybody has each letter once, and both members see the shared mailbox.
    async fn all_letters(&self, server: &str, case: &str) {
        for person in PEOPLE {
            let account = self.account(person).await;
            let wanted: Vec<String> = self.wanted[person].iter().cloned().collect();
            let readers = if person == "support" {
                vec!["anna", "ben"]
            } else {
                vec![person]
            };
            for reader in readers {
                let reader = format!("{reader}@{}", self.live.name);
                let mut found = Vec::new();
                for _ in 0..60 {
                    found = subjects(server, &reader, &account).await.unwrap();
                    if person == "anna" {
                        // One is in `Sent`, the other one came by the list.
                        let own = found.len();
                        found.dedup();
                        let twice = own - found.len();
                        let written = wanted.iter().filter(|s| s.ends_with("from Anna"));
                        if twice != written.count() {
                            tokio::time::sleep(Duration::from_millis(500)).await;
                            continue;
                        }
                    }
                    if found.len() >= wanted.len() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                assert_eq!(found, wanted, "{case}: {person} read by {reader}");
            }
        }
    }

    /// Rules on this server that name one of the domains.
    async fn rules(&self, server: &str) -> Vec<String> {
        let found = self.live.engine(server).lookups().await.unwrap();
        let ours = |name: &str| name.ends_with(&self.live.name);
        let mut all: Vec<String> = found
            .lists
            .iter()
            .filter(|(address, _)| ours(address))
            .map(|(address, writers)| format!("{address} {writers:?}"))
            .collect();
        all.extend(found.quiet.into_iter().filter(|name| ours(name)));
        all.extend(found.elsewhere.into_iter().filter(|name| ours(name)));
        for name in [&self.live.name, &self.second] {
            let domain = self.live.engine(server).find_domain(name).await.unwrap();
            if let Some(domain) = domain {
                all.push(format!("{name}: {:?} {}", domain.catch_all, domain.enabled));
            }
        }
        all
    }
}

/// With the real process, killed at some request again and again, and once in peace.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs services"]
async fn a_company_moves_between_real_servers() {
    if std::env::var("MOVE_SOURCE_URL").is_err() {
        eprintln!("no mail servers: scripts/test-moves.sh starts them");
        return;
    }
    let mut killed_in = BTreeMap::<String, usize>::new();
    for case in 0..4_i64 {
        eprintln!("company {case}");
        let mut company = Company::new().await;
        company.letters("source");
        company.anna_writes("source").await;
        company.all_letters("source", "before").await;
        let rules = company.rules("source").await;
        // Two lists under two names, and the two domains.
        assert_eq!(rules.len(), 6, "{rules:?}");
        company.live.plan().await;
        let cut = Arc::new(Cut::default());
        let urls = ["source", "target"].map(|name| cut.before(&env(name, "URL")));
        let mut opened = false;
        for run in 0.. {
            assert!(
                run < 120,
                "{case}: {} {:?}",
                company.live.status().await,
                company
                    .live
                    .text("SELECT last_error FROM infrastructure.mail_moves WHERE main_move_id IS NULL")
                    .await
            );
            let requests = if case == 0 {
                1_000_000
            } else {
                // Later more, because a last copy of so many addresses is one long step.
                5 + (13 * case + 41 * run) % (400 + 15 * run)
            };
            start(&company.live, &cut, &urls, requests, (run + case) % 2 == 1).await;
            let begun = std::time::Instant::now();
            let mut status = company.live.status().await;
            let mut round = 0;
            while !cut.has_ended() && status != "finished" {
                assert!(begun.elapsed() < Duration::from_secs(240), "{status}");
                company.live.provision().await;
                if !opened && round % 20 == 0 && company.sent < 120 {
                    // Outsiders find the old server until the end.
                    company.letters("source");
                }
                round += 1;
                if status == "opened" {
                    if !opened {
                        opened = true;
                        company.live.provision().await;
                        assert_eq!(company.rules("target").await, rules);
                        company.letters("source");
                        company.letters("target");
                        company.anna_writes("target").await;
                        company
                            .all_letters("target", &format!("opened {case}"))
                            .await;
                    }
                    company.live.week_is_over().await;
                }
                company
                    .live
                    .w
                    .sql(
                        "UPDATE infrastructure.mail_moves SET close_at = now(), copied_at = now()
                         WHERE status = 'copying' AND copied_at IS NOT NULL;
                         UPDATE infrastructure.mail_moves SET next_run_at = now()
                         WHERE leased_until IS NULL AND next_run_at > now()",
                    )
                    .await;
                tokio::time::sleep(Duration::from_millis(100)).await;
                status = company.live.status().await;
            }
            if status == "finished" {
                break;
            }
            assert!(cut.is_over(), "{status}: the process ended by itself");
            let status = company.live.status().await;
            assert_ne!(status, "cancelled");
            eprintln!("  {run}: {status} after {requests} requests");
            *killed_in.entry(status).or_default() += 1;
        }
        cut.kill();
        assert!(opened);
        company.live.provision().await;
        company.letters("target");
        company
            .all_letters("target", &format!("finished {case}"))
            .await;
        assert_eq!(company.rules("target").await, rules);
        assert_eq!(company.rules("source").await, Vec::<String>::new());
        for name in ["anna", "support", "team"] {
            for domain in [&company.live.name, &company.second] {
                assert!(!deliver(
                    "source",
                    &format!("{name}@{domain}"),
                    "unknown there"
                ));
            }
        }

        // Second names first, then everything else.
        let live = &company.live;
        live.delete(&format!("/domains/{}/catch-all", live.domain))
            .await;
        live.delete(&format!("/domains/{}", company.second_id))
            .await;
        for kind in ["lists", "forwarders", "mailboxes?kind=shared", "mailboxes"] {
            let all = live.send("GET", &format!("/{kind}"), Value::Null).await;
            let all = all.expect(200).data().clone();
            let kind = kind.split('?').next().unwrap();
            for one in all.as_array().unwrap() {
                let id = one["id"].as_str().unwrap();
                live.delete(&format!("/{kind}/{id}?permanent=true")).await;
            }
            live.provision().await;
        }
        live.provision_and_rest().await;
        live.delete(&format!("/domains/{}", live.domain)).await;
        live.provision().await;
        live.provision().await;
        assert_eq!(company.rules("target").await, Vec::<String>::new());
    }
    eprintln!("killed: {killed_in:?}");
    for status in ["copying", "closing", "redirecting", "opened"] {
        assert!(killed_in.contains_key(status), "{status}: {killed_in:?}");
    }
}

impl Company {
    /// Names of lists that lead to the hidden one on this server.
    async fn doors(&self, server: &str) -> Vec<String> {
        let body = json!({"using": ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"],
            "methodCalls": [["x:MemoryLookupKeyValue/get", {"ids": null}, "0"]]});
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let password = std::env::var("MOVE_ADMIN_PASSWORD").unwrap();
        let reply = http
            .post(format!("{}/jmap/", env(server, "URL")))
            .basic_auth("recovery", Some(password))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        let reply: Value = serde_json::from_str(&reply.text().await.unwrap()).unwrap();
        let all = reply["methodResponses"][0][1]["list"].as_array().unwrap();
        let mut doors: Vec<String> = all
            .iter()
            .filter(|entry| entry["namespace"] == "doors")
            .map(|entry| entry["key"].as_str().unwrap().to_owned())
            .filter(|name| name.ends_with(&self.live.name))
            .collect();
        doors.sort();
        doors
    }

    fn hidden(&self, name: Uuid) -> [String; 2] {
        let name = resellermail_mail_engine::HiddenName::new(name).local_part();
        [&self.live.name, &self.second].map(|domain| format!("{name}@{domain}"))
    }
}

/// The server has a list under a hidden name, and only a rule leads there. What our own people
/// wrote before the domain left, and still waits, reaches their closed list; strangers reach the
/// open one through the old server, and never the closed one, nor either by its hidden name.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs services"]
async fn lists_go_on_while_a_domain_moves() {
    if std::env::var("MOVE_SOURCE_URL").is_err() {
        eprintln!("no mail servers: scripts/test-moves.sh starts them");
        return;
    }
    let mut company = Company::new().await;
    let mut names = Vec::new();
    for list in ["news", "team"] {
        for domain in [&company.live.name, &company.second] {
            names.push(format!("{list}@{domain}"));
        }
    }
    names.sort();
    assert_eq!(company.doors("source").await, names);
    let id = async |live: &Live, list: &str| {
        let sql = "SELECT hidden_name FROM mail.mail_forwarders WHERE local_part = $1";
        let id = sqlx::query_scalar(sql).bind(list.to_owned());
        id.fetch_one(&live.w.root).await.unwrap()
    };
    let mut hidden = Vec::new();
    for list in ["news", "team"] {
        let id: Uuid = id(&company.live, list).await;
        hidden.extend(company.hidden(id));
    }
    let nobody_knows = |server: &str| {
        for name in &hidden {
            assert!(!deliver(server, name, "hidden"), "{name} at {server}");
        }
    };
    nobody_knows("source");
    company.letters("source");
    company.live.plan().await;
    let nodes = ["source", "target"].map(|name| MoveNode {
        name: name.into(),
        base_url: env(name, "URL"),
        move_key: env(name, "KEY").into(),
        provisioning_key: env(name, "PROVISIONING_KEY").into(),
        ca_certificate: None,
    });
    let movers = Arc::new(StalwartMovers::new(nodes.into()).unwrap());
    let pace = Pace {
        slice: Duration::from_secs(60),
        heartbeat: Duration::from_secs(45),
        mailboxes: 2,
    };
    let servers = vec!["source".into(), "target".into()];
    let worker = company.live.w.move_worker_with(movers, servers, pace);
    let (mut waits, mut passed_on, mut is_open, mut turns) = (false, false, false, 0);
    while company.live.status().await != "finished" {
        turns += 1;
        assert!(turns < 150, "{}", company.live.status().await);
        company.live.provision().await;
        let status = company.live.status().await;
        if status == "copying" && !waits {
            waits = true;
            company.live.queue("PauseMtaQueue").await;
            // They stay in the queue of the old server until it passes them on.
            company.anna_writes("source").await;
            company.letters("source");
        }
        let gone = "SELECT redirected_at::text FROM infrastructure.mail_moves
                    WHERE main_move_id IS NULL";
        if !passed_on && company.live.text(gone).await.is_some() {
            passed_on = true;
            // Our own tables still name the old server, or do so no more.
            company.letters("source");
            nobody_knows("source");
            nobody_knows("target");
            company.live.queue("ResumeMtaQueue").await;
        }
        if status == "opened" && !is_open {
            is_open = true;
            company.live.provision().await;
            assert_eq!(company.doors("target").await, names);
            company.letters("source");
            company.letters("target");
            company.anna_writes("target").await;
            nobody_knows("source");
            nobody_knows("target");
            company.all_letters("target", "opened").await;
            company.live.week_is_over().await;
        }
        company.live.turn(&worker, None).await;
    }
    assert!(waits && passed_on && is_open);
    company.letters("target");
    company.all_letters("target", "finished").await;
    assert_eq!(company.doors("source").await, Vec::<String>::new());
    assert_eq!(company.doors("target").await, names);
    for name in names.iter().chain(&hidden) {
        assert!(!deliver("source", name, "unknown there"), "{name}");
    }
}
