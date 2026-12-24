//! A move between two running mail servers, with everything that takes part in
//! it: `scripts/test-moves.sh`. Without the servers there is nothing to test.

use std::{
    collections::BTreeSet,
    io::{BufRead, BufReader, Write},
    net::TcpStream,
    sync::Arc,
    time::Duration,
};

use resellermail_mail_engine::{MoveNode, StalwartEngine, StalwartMovers};
use resellermail_mail_moves::{Pace, Worker};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    domains::{id_of, platform, read, world},
    world::{PASSWORD, Reply, World},
};

fn env(server: &str, name: &str) -> String {
    let name = format!("MOVE_{}_{name}", server.to_uppercase());
    std::env::var(&name).unwrap_or_else(|_| panic!("{name} is missing"))
}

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
                return line.starts_with(['2', '3']);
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

struct Live {
    w: World,
    admin: String,
    domain: String,
    name: String,
    engines: [(&'static str, Arc<StalwartEngine>); 2],
    accepted: BTreeSet<String>,
    sent: usize,
}

impl Live {
    async fn send(&self, method: &str, path: &str, body: Value) -> Reply {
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
            .text("SELECT status FROM infrastructure.mail_moves")
            .await;
        status.unwrap()
    }

    async fn provision(&self) {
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

    async fn letters_at(&self, server: &str, account: &'static str) -> Option<Vec<String>> {
        let id = self.text(account).await.unwrap_or_default();
        subjects(server, &self.anna(), &id).await
    }

    /// The owner deletes everything.
    async fn remove(&self) {
        for kind in ["mailboxes", "forwarders"] {
            let path = format!("/{kind}");
            let all = self.send("GET", &path, Value::Null).await.expect(200);
            let id = all.data()[0]["id"].as_str().unwrap();
            self.delete(&format!("{path}/{id}?permanent=true")).await;
        }
        self.provision().await;
        self.delete(&format!("/domains/{}", self.domain)).await;
        self.provision().await;
    }

    async fn delete(&self, path: &str) {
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

async fn live() -> Live {
    let (w, _, token) = world().await;
    let engines = ["source", "target"].map(|name| {
        let key = env(name, "PROVISIONING_KEY").into();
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
    for case in ["in peace", "killed", "suspended", "deleted"] {
        let (killed, suspended) = (case == "killed", case == "suspended");
        let mut live = live().await;
        for _ in 0..20 {
            live.letter("source");
        }
        assert_eq!(live.accepted.len(), 20);
        let target = live
            .text("SELECT id::text FROM infrastructure.mail_nodes WHERE name = 'target'")
            .await;
        // Closed at the next look after the first copy.
        let close_at = (time::OffsetDateTime::now_utc() + time::Duration::hours(30))
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap();
        let body = json!({"domain": live.domain, "mail_node": target, "close_at": close_at});
        live.send("POST", "/mail-moves", body).await.expect(201);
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
        let worker = live.w.move_worker_with(movers, names, pace);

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
            if turns < 40 {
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
            }
            let alive =
                (killed && turns < 60).then(|| Duration::from_millis(40 * turns * turns % 4007));
            live.turn(&worker, alive).await;
        }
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
        let expected: Vec<String> = live.accepted.iter().cloned().collect();
        let mut found = Vec::new();
        for _ in 0..60 {
            found = live.letters_at("target", AT_TARGET).await.unwrap();
            if found.len() >= expected.len() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        assert_eq!(found, expected, "{case}: each letter once");

        if case == "deleted" {
            live.remove().await;
            assert!(!deliver("target", &live.anna(), "deleted"));
        }
        // The old copy goes, and nothing on the new server.
        live.w
            .sql(
                "INSERT INTO infrastructure.mail_names (name, type, domain_id, value, state)
                 SELECT mail_code || '.names.test', 'A', id, '192.0.2.2', 'verified'
                 FROM mail.domains;
                 UPDATE infrastructure.mail_moves SET clean_at = now()",
            )
            .await;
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
        let left = (case != "deleted").then_some(expected);
        assert_eq!(live.letters_at("target", AT_TARGET).await, left);

        if case != "deleted" {
            live.remove().await;
        }
    }
}
