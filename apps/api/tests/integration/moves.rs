//! Moving domains between mail servers: planning, refusals, and the workflow
//! with two mail servers in memory.

use std::{
    collections::BTreeMap,
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use resellermail_mail_engine::AccountAccess;
use resellermail_mail_moves::{Pace, Worker};
use serde_json::{Value, json};
use sqlx::Connection;
use uuid::Uuid;

use crate::{
    domains::{active, id_of, platform, read, world},
    internet::TOKEN,
    two_servers::{Box_, SOURCE, Servers, TARGET},
    world::{PASSWORD, Reply, World},
};

// Refusals ----------------------------------------------------------------------

/// Every way to change a domain or what is in it. `(method, path, body)`.
fn changes(
    customer: Uuid,
    domain: &str,
    anna: &str,
    sales: &str,
) -> Vec<(&'static str, String, Value)> {
    let none = Value::Null;
    vec![
        ("DELETE", format!("/domains/{domain}"), none.clone()),
        ("POST", format!("/domains/{domain}/restore"), none.clone()),
        (
            "POST",
            format!("/domains/{domain}/cloudflare/apply"),
            json!({"token": TOKEN, "fingerprint": "x"}),
        ),
        (
            "POST",
            "/mailboxes".into(),
            json!({"address": "new@example.com", "password": PASSWORD}),
        ),
        (
            "POST",
            "/mailboxes/import".into(),
            json!({"csv": "address\nnew@example.com"}),
        ),
        (
            "PATCH",
            format!("/mailboxes/{anna}"),
            json!({"display_name": "Changed"}),
        ),
        ("DELETE", format!("/mailboxes/{anna}"), none.clone()),
        (
            "DELETE",
            format!("/mailboxes/{anna}?permanent=true"),
            none.clone(),
        ),
        (
            "PUT",
            format!("/mailboxes/{anna}/aliases"),
            json!({"aliases": ["info"]}),
        ),
        (
            "POST",
            format!("/mailboxes/{anna}/password"),
            json!({"password": PASSWORD}),
        ),
        (
            "DELETE",
            format!("/mailboxes/{anna}/app-passwords"),
            none.clone(),
        ),
        ("POST", format!("/mailboxes/{anna}/restore"), none.clone()),
        (
            "POST",
            "/forwarders".into(),
            json!({"address": "new@example.com", "destinations": ["x@example.org"]}),
        ),
        (
            "PATCH",
            format!("/forwarders/{sales}"),
            json!({"destinations": ["y@example.org"]}),
        ),
        ("DELETE", format!("/forwarders/{sales}"), none),
        (
            "POST",
            format!("/customers/{customer}/move"),
            json!({"reseller": null}),
        ),
    ]
}

#[tokio::test]
#[ignore = "needs services"]
async fn nothing_can_be_changed_while_a_domain_is_closed() {
    let (w, customer, token) = world().await;
    let admin = platform(&w).await;
    let reseller = w.reseller(None).await;
    sqlx::query("UPDATE customer.customers SET reseller_id = $1")
        .bind(reseller)
        .execute(&w.root)
        .await
        .unwrap();
    let domain = active(&w, &token, "example.com").await;
    let send = async |token: &str, method: &str, path: &str, body: &Value| {
        let mut call = w.call(method, &format!("/api/v1{path}")).token(token);
        if !body.is_null() {
            call = call.json(body.clone());
        }
        call.send().await
    };
    let body = json!({"address": "anna@example.com", "password": PASSWORD});
    let anna = id_of(
        send(&token, "POST", "/mailboxes", &body)
            .await
            .expect(202)
            .data(),
    );
    let body = json!({"address": "sales@example.com", "destinations": ["x@example.org"]});
    let sales = id_of(
        send(&token, "POST", "/forwarders", &body)
            .await
            .expect(202)
            .data(),
    );
    w.provision().await;
    // So that there is something to restore.
    let admin_reason = json!({"reason": "admin"});
    for path in [
        format!("/domains/{domain}/suspend"),
        format!("/mailboxes/{anna}/suspend"),
    ] {
        send(&admin, "POST", &path, &admin_reason).await.expect(200);
    }
    w.sql("UPDATE mail.domains SET suspension_reason = 'abuse'")
        .await;
    w.provision().await;
    w.sql("UPDATE mail.domains SET moving_since = now()").await;
    let state = "SELECT md5(string_agg(t, '|' ORDER BY t)) FROM (
        SELECT d::text FROM mail.domains d UNION ALL SELECT m::text FROM mail.mailboxes m
        UNION ALL SELECT f::text FROM mail.mail_forwarders f
        UNION ALL SELECT a::text FROM mail.addresses a
        UNION ALL SELECT c.reseller_id::text FROM customer.customers c) x (t)";
    let before: String = sqlx::query_scalar(state).fetch_one(&w.root).await.unwrap();
    for (method, path, body) in changes(customer, &domain, &anna, &sales) {
        let reply = send(&admin, method, &path, &body).await;
        assert_eq!(reply.status, 409, "{method} {path}: {}", reply.body);
        let text = reply.body["error"]["message"].as_str().unwrap();
        assert!(
            text.contains("is being moved to another server until about"),
            "{text}"
        );
        assert!(text.contains(" UTC. Try again after that."), "{text}");
    }
    let after: String = sqlx::query_scalar(state).fetch_one(&w.root).await.unwrap();
    assert_eq!(before, after);
    // Blocking always works.
    let abuse = json!({"reason": "abuse"});
    for path in [
        format!("/domains/{domain}/suspend"),
        format!("/mailboxes/{anna}/suspend"),
        format!("/customers/{customer}/suspend"),
    ] {
        send(&admin, "POST", &path, &abuse).await.expect(200);
    }
    w.sql("UPDATE mail.domains SET moving_since = NULL").await;
    send(
        &admin,
        "POST",
        &format!("/domains/{domain}/restore"),
        &Value::Null,
    )
    .await
    .expect(200);
}

// The whole way ------------------------------------------------------------------

const ANNA: &str = "anna@example.com";
const BEN: &str = "ben@example.com";
const CARL: &str = "carl@example.com";
const SALES: &str = "sales@example.com";

/// What is in a mailbox: text and whether it was read, and contacts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Content {
    letters: BTreeMap<String, bool>,
    contacts: Vec<String>,
}

/// A domain on the first of two mail servers, whose IDs mean something else on the
/// second one.
struct Lab {
    w: World,
    servers: Arc<Servers>,
    /// Of the platform.
    admin: String,
    customer: Uuid,
    domain: String,
    target: Uuid,
    /// What has to be in the mailboxes wherever they are.
    expected: Mutex<BTreeMap<String, Content>>,
    /// Something that nobody may use any more, once the workers know.
    blocked: Mutex<Vec<&'static str>>,
    letters: AtomicUsize,
}

/// What happens when the worker reaches a point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Then {
    Dies,
    Cancel,
    Event(usize),
}

const PATIENT: Pace = Pace {
    slice: Duration::from_secs(60),
    heartbeat: Duration::from_secs(45),
    mailboxes: 1,
};
/// Every step does as little as possible.
const SMALL_STEPS: Pace = Pace {
    slice: Duration::ZERO,
    ..PATIENT
};

impl Lab {
    async fn new() -> Self {
        let (w, customer, token) = world().await;
        let admin = platform(&w).await;
        let servers = Servers::new(Arc::clone(&w.engine));
        let domain = active(&w, &token, "example.com").await;
        let target = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO infrastructure.mail_nodes (id, name, hostname, status)
             VALUES ($1, $2, 'mail2.test', 'active')",
        )
        .bind(target)
        .bind(TARGET)
        .execute(&w.root)
        .await
        .unwrap();
        w.sql(
            "UPDATE mail.domain_dns_records r SET value = CASE purpose
                 WHEN 'mx' THEN '10 ' || d.mail_code || '.names.test'
                 ELSE 'v=spf1 include:_spf.names.test ~all' END
             FROM mail.domains d WHERE d.id = r.domain_id AND purpose IN ('mx', 'spf');
             INSERT INTO infrastructure.move_worker (instance, seen_at, nodes)
             VALUES (NULL, now(), '{node01,node02}')",
        )
        .await;
        let lab = Self {
            w,
            servers,
            admin,
            customer,
            domain,
            target,
            expected: Mutex::default(),
            blocked: Mutex::default(),
            letters: AtomicUsize::default(),
        };
        for record in read(&lab.w, &token, &lab.domain).await["records"]
            .as_array()
            .unwrap()
        {
            lab.w.internet.publish(record);
        }
        for address in [ANNA, BEN] {
            let body = json!({"address": address, "password": PASSWORD});
            lab.send("POST", "/mailboxes", body).await.expect(202);
        }
        let body = json!({"address": SALES, "destinations": ["x@example.org"]});
        lab.send("POST", "/forwarders", body).await.expect(202);
        lab.w.provision_later().await;
        // The new server counts in the order of the addresses.
        for (address, id) in [(ANNA, "2"), (BEN, "1")] {
            lab.servers.renumber(address, id);
            sqlx::query(
                "UPDATE mail.mailboxes SET engine_id = $2 WHERE local_part || '@example.com' = $1",
            )
            .bind(address)
            .bind(id)
            .execute(&lab.w.root)
            .await
            .unwrap();
        }
        for address in [ANNA, BEN] {
            lab.letter(address);
            lab.letter(address);
            lab.people(address);
        }
        lab
    }

    async fn send(&self, method: &str, path: &str, body: Value) -> Reply {
        let mut call = self
            .w
            .call(method, &format!("/api/v1{path}"))
            .token(&self.admin);
        if !body.is_null() {
            call = call.json(body);
        }
        let reply = call.send().await;
        assert_ne!(reply.status, 500, "{method} {path}");
        reply
    }

    async fn plan(&self) -> String {
        let reply = self
            .send("POST", "/mail-moves", self.request(48))
            .await
            .expect(201);
        id_of(reply.data())
    }

    fn request(&self, hours: i64) -> Value {
        json!({"domain": self.domain, "mail_node": self.target, "close_at": after(hours)})
    }

    async fn one<T>(&self, sql: &str) -> T
    where
        T: Send + Unpin + for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
    {
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
            .fetch_one(&self.w.root)
            .await
            .unwrap()
    }

    /// Of the latest move; "removed" if a cancelled one has left nothing.
    async fn status(&self) -> String {
        self.one(
            "SELECT CASE WHEN status = 'cancelled' AND clean_at IS NULL THEN 'removed'
                         ELSE status END
             FROM infrastructure.mail_moves ORDER BY id DESC LIMIT 1",
        )
        .await
    }

    async fn node(&self) -> String {
        self.one(
            "SELECT n.name FROM mail.domains d
             JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id",
        )
        .await
    }

    /// Someone writes to this address, where the DNS leads.
    fn letter_to(&self, node: &str, address: &str) {
        let text = format!("letter {}", self.letters.fetch_add(1, Ordering::SeqCst));
        if self.servers.deliver(node, address, &text) {
            let mut expected = self.expected.lock().unwrap();
            let content = expected.entry(address.into()).or_default();
            content.letters.insert(text, false);
        }
    }
    fn letter(&self, address: &str) {
        self.letter_to(SOURCE, address);
    }

    /// The owner reads, deletes and writes a contact, if that is possible anywhere.
    fn people(&self, address: &str) {
        let number = self.letters.load(Ordering::SeqCst);
        for node in [SOURCE, TARGET] {
            let mut done = Content::default();
            let worked = self.servers.people(node, address, |mailbox| {
                if let Some(first) = mailbox.letters.first_mut() {
                    first.read = true;
                }
                if mailbox.letters.len() > 3 {
                    mailbox.letters.remove(1);
                }
                mailbox.contacts.push(format!("contact {number}"));
                done = content(mailbox);
            });
            if worked.is_some() {
                self.expected.lock().unwrap().insert(address.into(), done);
            }
        }
    }

    /// The provisioning workers of both servers do all that is due.
    async fn provision(&self) {
        self.w
            .sql(
                "UPDATE mail.mailboxes SET next_run_at = now(), leased_until = NULL;
                 UPDATE mail.mail_forwarders SET next_run_at = now(), leased_until = NULL;
                 UPDATE mail.domains SET next_run_at = now(), leased_until = NULL",
            )
            .await;
        for (node, engine) in &self.servers.engines {
            self.w.provision_on(node, engine).await;
        }
    }

    /// Holds at every moment.
    async fn check(&self) {
        let node = self.node().await;
        for address in [ANNA, BEN, CARL] {
            let open = |node| self.servers.people(node, address, |_| {}).is_some();
            if node == SOURCE {
                assert!(!open(TARGET), "{address} was opened before the switch");
            } else {
                assert!(!open(SOURCE), "{address} is open on both servers");
            }
            if self.blocked.lock().unwrap().contains(&address) {
                assert!(!open(TARGET), "{address} is blocked, but was opened");
            }
        }
    }

    /// The same once the provisioning workers had their turn.
    fn check_blocked(&self) {
        for address in self.blocked.lock().unwrap().iter() {
            for node in [SOURCE, TARGET] {
                let open = self.servers.people(node, address, |_| {});
                assert!(open.is_none(), "{address} is blocked, but open on {node}");
            }
        }
    }

    /// One step of the move worker. `then` happens at the point where it stops.
    async fn step(&self, worker: &Worker, then: Option<Then>) {
        let run = worker.run_once();
        tokio::pin!(run);
        loop {
            tokio::select! {
                biased;
                done = &mut run => {
                    done.unwrap();
                    return;
                }
                () = self.servers.stopped.notified() => match then.unwrap() {
                    Then::Dies => return,
                    Then::Cancel => {
                        self.cancel().await;
                        self.servers.goes_on.notify_one();
                    }
                    Then::Event(number) => {
                        self.event(number).await;
                        self.servers.goes_on.notify_one();
                    }
                }
            }
        }
    }

    /// `true` if it was possible. Then the mailboxes open again at once.
    async fn cancel(&self) -> bool {
        let id: Uuid = self.one("SELECT id FROM infrastructure.mail_moves").await;
        let status = self.status().await;
        let reply = self
            .send("POST", &format!("/mail-moves/{id}/cancel"), Value::Null)
            .await;
        let possible = ["planned", "copying", "closing"].contains(&status.as_str());
        assert_eq!(
            reply.status,
            if possible { 200 } else { 409 },
            "{status}: {}",
            reply.body
        );
        let moving: bool = self
            .one("SELECT moving_since IS NOT NULL FROM mail.domains")
            .await;
        assert_eq!(moving, status == "redirecting");
        if possible {
            self.provision().await;
            for address in [ANNA, BEN] {
                assert!(
                    self.servers.people(SOURCE, address, |_| {}).is_some(),
                    "{address}"
                );
            }
        }
        possible
    }

    async fn event(&self, number: usize) {
        let moving: bool = self
            .one("SELECT moving_since IS NOT NULL FROM mail.domains")
            .await;
        let mailbox = async |name: &str| -> Uuid {
            let sql = format!(
                "SELECT id FROM mail.mailboxes WHERE local_part = '{name}' AND status <> 'deleted'"
            );
            self.one(&sql).await
        };
        let abuse = json!({"reason": "abuse"});
        // Changes are refused while the domain is closed, blocking never is.
        let changed = |reply: Reply| {
            if moving {
                reply.expect_error(409, "conflict");
            } else {
                assert!(reply.status.is_success(), "{}", reply.body);
            }
            !moving
        };
        let everybody = vec![ANNA, BEN, CARL];
        match number % 7 {
            0 => {
                let path = format!("/domains/{}/suspend", self.domain);
                self.send("POST", &path, abuse).await.expect(200);
                *self.blocked.lock().unwrap() = everybody;
            }
            1 => {
                let path = format!("/customers/{}/suspend", self.customer);
                self.send("POST", &path, abuse).await.expect(200);
                *self.blocked.lock().unwrap() = everybody;
            }
            2 => {
                self.w
                    .sql("UPDATE customer.customers SET billing_blocked_at = now()")
                    .await;
                *self.blocked.lock().unwrap() = everybody;
            }
            3 => {
                let path = format!("/mailboxes/{}/suspend", mailbox("anna").await);
                self.send("POST", &path, abuse).await.expect(200);
                *self.blocked.lock().unwrap() = vec![ANNA];
            }
            4 => {
                let body = json!({"address": CARL, "password": PASSWORD});
                if changed(self.send("POST", "/mailboxes", body).await) {
                    let mut expected = self.expected.lock().unwrap();
                    expected.insert(CARL.into(), Content::default());
                }
            }
            5 => {
                let path = format!("/mailboxes/{}?permanent=true", mailbox("ben").await);
                if changed(self.send("DELETE", &path, Value::Null).await) {
                    self.expected.lock().unwrap().remove(BEN);
                }
            }
            _ => {
                let before = self.password();
                let path = format!("/mailboxes/{}/password", mailbox("anna").await);
                let body = json!({"password": "another-lantern-violet-43"});
                if changed(self.send("POST", &path, body).await) {
                    self.provision().await;
                    assert_ne!(before, self.password());
                }
            }
        }
    }

    /// Hash of Anna's password where she is now, or on both servers.
    fn password(&self) -> Vec<String> {
        let accounts = self
            .servers
            .engines
            .values()
            .filter_map(|engine| engine.account(ANNA));
        accounts.map(|account| account.password).collect()
    }

    /// Drives the move to its end, while people work and letters arrive.
    async fn drive(&self, worker: &Worker, then: Option<Then>) -> String {
        let mut opened = 0;
        for turn in 0..500 {
            self.provision().await;
            self.check().await;
            self.check_blocked();
            let status = self.status().await;
            if ["finished", "removed"].contains(&status.as_str()) {
                return status;
            }
            if turn < 24 {
                let node = self.node().await;
                self.letter_to(&node, ANNA);
                self.letter_to(&node, BEN);
                if status == "redirecting" && turn % 2 == 0 {
                    // Accepted before the redirection.
                    let text = format!("late {turn}");
                    if !self.servers.is_redirected("example.com")
                        && !self.blocked.lock().unwrap().contains(&BEN)
                    {
                        self.servers.accept(BEN, &text);
                        let mut expected = self.expected.lock().unwrap();
                        expected
                            .entry(BEN.into())
                            .or_default()
                            .letters
                            .insert(text, false);
                    }
                }
                self.people(ANNA);
                self.people(CARL);
            }
            // Time passes: leases and pauses end, and what was announced comes.
            opened += usize::from(status == "opened");
            if opened == 2 {
                self.w
                    .sql("UPDATE infrastructure.mail_moves SET clean_at = now()")
                    .await;
            }
            self.w
                .sql(
                    "UPDATE infrastructure.mail_moves SET close_at = now(), copied_at = now()
                     WHERE status = 'copying' AND copied_at IS NOT NULL;
                     UPDATE infrastructure.mail_moves
                     SET next_run_at = now(), leased_until = NULL",
                )
                .await;
            self.step(worker, then).await;
            self.check().await;
        }
        let error: Option<String> = self
            .one("SELECT last_error FROM infrastructure.mail_moves")
            .await;
        panic!("the move does not end: {} {error:?}", self.status().await);
    }

    /// Everything is on this server, exactly once, and nothing on the other.
    async fn all_is_on(&self, node: &str) {
        self.provision().await;
        self.check().await;
        self.check_blocked();
        assert_eq!(self.node().await, node);
        let other = if node == SOURCE { TARGET } else { SOURCE };
        let expected = self.expected.lock().unwrap().clone();
        for (address, wanted) in &expected {
            let found = self.servers.mailbox(node, address).unwrap();
            assert_eq!(content(&found), *wanted, "{address}");
            assert_eq!(
                found.letters.len(),
                wanted.letters.len(),
                "{address}: twice"
            );
            assert!(!found.silent);
        }
        for engine in [self.servers.engine(other)] {
            assert_eq!(engine.has("example.com"), None);
            assert!(engine.accounts.lock().unwrap().is_empty());
            assert!(engine.forwarders.lock().unwrap().is_empty());
        }
        assert!(!self.servers.is_redirected("example.com"));
        let engine = self.servers.engine(node);
        let known: Vec<(String, String, String, i64)> = sqlx::query_as(
            "SELECT v.address, m.engine_id, v.access, m.quota_bytes FROM mail.mailboxes m
             JOIN mail.mailbox_details v ON v.id = m.id WHERE m.status <> 'deleted' ORDER BY 1",
        )
        .fetch_all(&self.w.root)
        .await
        .unwrap();
        assert_eq!(
            known.iter().map(|row| &row.0).collect::<Vec<_>>(),
            expected.keys().collect::<Vec<_>>()
        );
        for (address, id, access, quota) in known {
            let account = engine.account(&address).unwrap();
            assert_eq!(account.id, id);
            assert_eq!(account.settings.quota_bytes, quota.unsigned_abs());
            let wanted = match access.as_str() {
                "full" => AccountAccess::Full,
                "no_sending" => AccountAccess::NoSending,
                "blocked" => AccountAccess::Blocked,
                _ => AccountAccess::Refused,
            };
            assert_eq!(account.settings.access, wanted, "{address}");
        }
        let suspended: bool = self
            .one("SELECT suspension_reason IS NOT NULL FROM mail.domains")
            .await;
        assert_eq!(engine.has("example.com"), Some(!suspended));
        let refused: bool = self
            .one("SELECT suspension_reason IS NOT NULL FROM customer.customers")
            .await;
        assert_eq!(engine.forwards(SALES).is_some(), !refused);
        let rest: i64 = self
            .one(
                "SELECT count(*) FROM mail.mailboxes
                 WHERE status <> 'deleted' AND (server_work OR last_error IS NOT NULL)",
            )
            .await;
        assert_eq!(rest, 0);
    }

    /// The database of a test is in memory, and some tests need hundreds.
    async fn throw_away(self) {
        let name: String = self.one("SELECT current_database()::text").await;
        self.w.app.close().await;
        self.w.root.close().await;
        let admin = std::env::var("TEST_ADMIN_DATABASE_URL").unwrap();
        let mut connection = sqlx::PgConnection::connect(&admin).await.unwrap();
        let sql = format!("DROP DATABASE {name} WITH (FORCE)");
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&mut connection)
            .await
            .unwrap();
    }
}

fn content(mailbox: &Box_) -> Content {
    let letters = mailbox.letters.iter();
    Content {
        letters: letters
            .map(|letter| (letter.text.clone(), letter.read))
            .collect(),
        contacts: mailbox.contacts.clone(),
    }
}

fn after(hours: i64) -> String {
    (time::OffsetDateTime::now_utc() + time::Duration::hours(hours))
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap()
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_domain_moves_while_people_work() {
    for pace in [
        SMALL_STEPS,
        PATIENT,
        Pace {
            mailboxes: 4,
            ..PATIENT
        },
    ] {
        let lab = Lab::new().await;
        let password = lab.password();
        lab.plan().await;
        let worker = lab.w.move_worker(&lab.servers, pace);
        assert_eq!(lab.drive(&worker, None).await, "finished");
        lab.all_is_on(TARGET).await;
        assert_eq!(lab.password(), password);
        // The marks are gone, and after that nothing was copied.
        let calls = lab.servers.calls.lock().unwrap().clone();
        for address in [ANNA, BEN] {
            let last = |method: &str| {
                let call = format!("{method} {address}");
                calls.iter().rposition(|found| *found == call).unwrap()
            };
            assert!(last("copy") < last("finish_item"));
            assert!(last("compare") < last("finish_item"));
        }
        let position = |call: &str| {
            calls
                .iter()
                .position(|found| found.starts_with(call))
                .unwrap()
        };
        assert!(position("switch_target true") < position("redirect"));
        assert!(position("redirect") < position("finish_item"));
        assert_eq!(lab.servers.count("open"), lab.servers.count("end"));
        let audit: Vec<String> = sqlx::query_scalar(
            "SELECT action FROM audit.audit_logs
             WHERE action LIKE 'mail_move.%' AND customer_id IS NULL AND reseller_id IS NULL
             ORDER BY id",
        )
        .fetch_all(&lab.w.root)
        .await
        .unwrap();
        let steps = ["planned", "closed", "opened", "finished"].map(|s| format!("mail_move.{s}"));
        assert_eq!(audit, steps);
        lab.throw_away().await;
    }
}

/// Runs `test` for every number below `count`, some at the same time.
async fn for_all<F>(count: usize, test: impl Fn(usize) -> F)
where
    F: Future<Output = ()> + Send + 'static,
{
    let mut running = tokio::task::JoinSet::new();
    for number in 0..count {
        if running.len() == 6 {
            running.join_next().await.unwrap().unwrap();
        }
        running.spawn(test(number));
    }
    while let Some(done) = running.join_next().await {
        done.unwrap();
    }
}

/// How many points there are on the whole way.
async fn all_points() -> usize {
    let lab = Lab::new().await;
    lab.plan().await;
    let worker = lab.w.move_worker(&lab.servers, PATIENT);
    lab.drive(&worker, None).await;
    let points = lab.servers.points();
    lab.throw_away().await;
    assert!(points > 80, "{points}");
    points
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs services"]
async fn a_worker_can_die_before_and_after_every_call() {
    for_all(all_points().await, |point| async move {
        let lab = Lab::new().await;
        lab.plan().await;
        lab.servers.stop_at(Some(point));
        let worker = lab.w.move_worker(&lab.servers, PATIENT);
        let ended = lab.drive(&worker, Some(Then::Dies)).await;
        assert_eq!(ended, "finished", "point {point}");
        lab.all_is_on(TARGET).await;
        lab.throw_away().await;
    })
    .await;
}

/// Ends after so many polls, wherever that is: also between the statements of a
/// transaction and around every commit.
struct Dying<'a, F> {
    work: std::pin::Pin<Box<F>>,
    polls: &'a AtomicUsize,
}

impl<F: Future> Future for Dying<'_, F> {
    type Output = bool;
    fn poll(mut self: std::pin::Pin<&mut Self>, context: &mut Context<'_>) -> Poll<bool> {
        let left = self
            .polls
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            });
        if left == Ok(1) {
            return Poll::Ready(false);
        }
        self.work.as_mut().poll(context).map(|_| true)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs services"]
async fn a_worker_can_die_anywhere_in_between() {
    for_all(120, |number| async move {
        let lab = Lab::new().await;
        lab.plan().await;
        // Dies again and again, each time after more or fewer polls.
        for round in 0..12 {
            let status = lab.status().await;
            if status == "finished" {
                break;
            }
            lab.w
                .sql(
                    "UPDATE infrastructure.mail_moves SET close_at = now(), copied_at = now()
                     WHERE status = 'copying' AND copied_at IS NOT NULL;
                     UPDATE infrastructure.mail_moves SET next_run_at = now(), leased_until = NULL",
                )
                .await;
            let worker = lab.w.move_worker(&lab.servers, PATIENT);
            let polls = AtomicUsize::new(3 + (number * 7 + round * 11) % 90);
            Dying {
                work: Box::pin(worker.run_once()),
                polls: &polls,
            }
            .await;
            lab.check().await;
            lab.provision().await;
            lab.check().await;
        }
        let worker = lab.w.move_worker(&lab.servers, PATIENT);
        assert_eq!(lab.drive(&worker, None).await, "finished", "{number}");
        lab.all_is_on(TARGET).await;
        lab.throw_away().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs services"]
async fn a_move_can_be_cancelled_until_it_is_redirected() {
    let cancelled = Arc::new(AtomicUsize::default());
    let points = all_points().await;
    for_all(points, |point| {
        let cancelled = Arc::clone(&cancelled);
        async move {
            let lab = Lab::new().await;
            lab.plan().await;
            lab.servers.stop_at(Some(point));
            let worker = lab.w.move_worker(&lab.servers, PATIENT);
            let ended = lab.drive(&worker, Some(Then::Cancel)).await;
            let node = if ended == "removed" {
                cancelled.fetch_add(1, Ordering::SeqCst);
                SOURCE
            } else {
                TARGET
            };
            lab.all_is_on(node).await;
            lab.throw_away().await;
        }
    })
    .await;
    let cancelled = cancelled.load(Ordering::SeqCst);
    assert!(
        cancelled > 20 && cancelled < points,
        "{cancelled} of {points}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs services"]
async fn blocks_and_changes_count_at_every_point() {
    let points = all_points().await;
    for_all(points, |point| async move {
        let lab = Lab::new().await;
        lab.plan().await;
        lab.servers.stop_at(Some(point));
        let worker = lab.w.move_worker(&lab.servers, PATIENT);
        let ended = lab.drive(&worker, Some(Then::Event(point))).await;
        assert_eq!(ended, "finished", "point {point}");
        lab.all_is_on(TARGET).await;
        lab.throw_away().await;
    })
    .await;
}
