//! Moving domains between mail servers: planning, refusals, and the workflow
//! with two mail servers in memory.

use std::{
    collections::BTreeMap,
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use resellermail_mail_engine::{AccountAccess, MailError};
use resellermail_mail_moves::{Pace, Worker};
use resellermail_mailboxes::Lane;
use resellermail_move_worker::Waits;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    domains::{active, add, admin_of, id_of, platform, read, world},
    internet::TOKEN,
    two_servers::{Box_, SOURCE, Servers, TARGET},
    world::{PASSWORD, Reply, World},
};

mod company;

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
    let paths = [
        format!("/domains/{domain}"),
        format!("/mailboxes/{anna}"),
        "/domains".into(),
        "/mailboxes".into(),
        "/forwarders".into(),
    ];
    // For everyone, and without a word about servers.
    let moving = async |expected: bool| {
        for path in &paths {
            for token in [&admin, &token] {
                let reply = send(token, "GET", path, &Value::Null).await.expect(200);
                let shown = reply.data();
                let shown = shown.as_array().map_or(shown, |rows| &rows[0]);
                assert_eq!(shown["moving"], expected, "{path}");
            }
        }
    };
    moving(false).await;
    w.sql("UPDATE mail.domains SET moving_since = now()").await;
    moving(true).await;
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
    /// Of the customer.
    token: String,
    customer: Uuid,
    domain: String,
    target: Uuid,
    /// What has to be in the mailboxes wherever they are.
    expected: Mutex<BTreeMap<String, Content>>,
    /// Something that nobody may use any more, once the workers know.
    blocked: Mutex<Vec<&'static str>>,
    blocked_before_opening: AtomicBool,
    /// No server takes mail for the domain either, once the workers know.
    refused: AtomicBool,
    /// Letters to it do not count any more.
    destroyed: Mutex<Option<&'static str>>,
    letters: AtomicUsize,
    /// With everything that a company can have beside mailboxes.
    company: Option<company::Company>,
}

/// What happens when the worker reaches a point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Then {
    Dies,
    Cancel,
    Event(usize),
    Lift,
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
            "INSERT INTO infrastructure.mail_nodes (id, name, hostname, status, ipv4)
             VALUES ($1, $2, 'mail2.test', 'active', '192.0.2.2')",
        )
        .bind(target)
        .bind(TARGET)
        .execute(&w.root)
        .await
        .unwrap();
        // Its provisioning worker says that it knows lists and second domains.
        w.provision_on(TARGET, servers.engine(TARGET)).await;
        w.sql(
            "UPDATE mail.domain_dns_records r SET value = CASE purpose
                 WHEN 'mx' THEN '10 ' || d.mail_code || '.names.test'
                 ELSE 'v=spf1 include:_spf.names.test ~all' END
             FROM mail.domains d WHERE d.id = r.domain_id AND purpose IN ('mx', 'spf');
             UPDATE infrastructure.mail_zone SET zone = 'names.test', automatic = true;
             INSERT INTO infrastructure.move_worker (instance, seen_at, nodes)
             VALUES (NULL, now(), '{node01,node02}')",
        )
        .await;
        let lab = Self {
            w,
            servers,
            admin,
            token: token.clone(),
            customer,
            domain,
            target,
            expected: Mutex::default(),
            blocked: Mutex::default(),
            blocked_before_opening: AtomicBool::default(),
            refused: AtomicBool::default(),
            destroyed: Mutex::default(),
            letters: AtomicUsize::default(),
            company: None,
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
            // Of a second domain the copy goes by itself.
            "SELECT CASE WHEN m.ended_at IS NOT NULL AND EXISTS (
                             SELECT 1 FROM infrastructure.mail_moves f WHERE f.main_move_id = m.id
                               AND (f.ended_at IS NULL OR f.status = 'cancelled'
                                    AND f.clean_at IS NOT NULL))
                         THEN CASE status WHEN 'finished' THEN 'opened' ELSE status END
                         WHEN status = 'cancelled' AND clean_at IS NULL THEN 'removed'
                         ELSE status END
             FROM infrastructure.mail_moves m
             WHERE main_move_id IS NULL ORDER BY id DESC LIMIT 1",
        )
        .await
    }

    async fn node(&self) -> String {
        self.one(
            "SELECT n.name FROM mail.domains d
             JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
             WHERE d.name = 'example.com'",
        )
        .await
    }

    /// A letter to an address of any kind.
    fn letter_from(&self, node: &str, sender: &str, address: &str) -> Vec<String> {
        let text = format!("letter {}", self.letters.fetch_add(1, Ordering::SeqCst));
        let got = self.servers.deliver_from(node, sender, address, &text);
        for name in &got {
            if *self.destroyed.lock().unwrap() != Some(name.as_str()) {
                let mut expected = self.expected.lock().unwrap();
                let content = expected.entry(name.clone()).or_default();
                content.letters.insert(text.clone(), false);
            }
        }
        got
    }

    /// Someone writes to this address, where the DNS leads.
    fn letter_to(&self, node: &str, address: &'static str) {
        let text = format!("letter {}", self.letters.fetch_add(1, Ordering::SeqCst));
        let counts = *self.destroyed.lock().unwrap() != Some(address);
        if self.servers.deliver(node, address, &text) && counts {
            let mut expected = self.expected.lock().unwrap();
            let content = expected.entry(address.into()).or_default();
            content.letters.insert(text, false);
        }
    }
    fn letter(&self, address: &'static str) {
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
        // So does the time in which a name rests.
        self.w.names_have_rested().await;
        for (node, engine) in &self.servers.engines {
            self.w.provision_on(node, engine).await;
        }
        self.write_rules().await;
    }

    /// Mail rules of companies, on both servers.
    async fn write_rules(&self) {
        let engines = self.servers.engines.iter();
        let engines = engines.map(|(node, engine)| (node.as_str(), engine));
        let worker = self.w.rule_worker_on(engines);
        while worker.run_once().await.unwrap() {}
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
            // Afterwards it takes a visit of the provisioning worker, as always.
            let before = self.blocked_before_opening.load(Ordering::SeqCst);
            if before && self.blocked.lock().unwrap().contains(&address) {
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
                let refused = self.refused.load(Ordering::SeqCst);
                assert!(
                    !refused || !self.servers.deliver(node, address, "too late"),
                    "{address} is suspended, but gets mail through {node}"
                );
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
                    Then::Lift => {
                        self.lift().await;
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
        let id: Uuid = self
            .one("SELECT id FROM infrastructure.mail_moves WHERE main_move_id IS NULL ORDER BY id DESC LIMIT 1")
            .await;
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
            .one("SELECT moving_since IS NOT NULL FROM mail.domains WHERE name = 'example.com'")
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
        self.company_disturbed();
        let moving: bool = self
            .one("SELECT moving_since IS NOT NULL FROM mail.domains WHERE name = 'example.com'")
            .await;
        let mailbox = async |name: &str| -> Uuid {
            let sql = format!(
                "SELECT id FROM mail.mailboxes WHERE local_part = '{name}' AND status <> 'deleted'"
            );
            self.one(&sql).await
        };
        let before = self.node().await == SOURCE;
        self.blocked_before_opening.store(before, Ordering::SeqCst);
        let abuse = json!({"reason": "abuse"});
        // Changes are refused while the domain is closed, blocking never is.
        let changed = |reply: Reply| {
            if moving {
                reply.expect_error(409, "CONFLICT");
            } else {
                assert!(reply.status.is_success(), "{}", reply.body);
            }
            !moving
        };
        if number >= company::EVENTS {
            return self.company_event(number - company::EVENTS, moving).await;
        }
        let everybody = vec![ANNA, BEN, CARL];
        match number % 8 {
            0 => {
                let path = format!("/domains/{}/suspend", self.domain);
                self.send("POST", &path, abuse).await.expect(200);
                *self.blocked.lock().unwrap() = everybody;
                self.refused.store(true, Ordering::SeqCst);
            }
            1 => {
                let path = format!("/customers/{}/suspend", self.customer);
                self.send("POST", &path, abuse).await.expect(200);
                *self.blocked.lock().unwrap() = everybody;
                self.refused.store(true, Ordering::SeqCst);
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
                    *self.destroyed.lock().unwrap() = Some(BEN);
                    self.expected.lock().unwrap().remove(BEN);
                }
            }
            6 => {
                // Can be restored for 30 days, so it moves as well.
                let path = format!("/mailboxes/{}", mailbox("ben").await);
                if changed(self.send("DELETE", &path, Value::Null).await) {
                    *self.blocked.lock().unwrap() = vec![BEN];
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

    /// The domain and its customer are not suspended any more. While a domain moves
    /// only the platform itself can do that, as a paid invoice does.
    async fn lift(&self) {
        self.w
            .sql(
                "UPDATE mail.domains SET suspension_reason = NULL, suspension_rank = NULL,
                        next_run_at = now();
                 UPDATE customer.customers SET status = 'active', suspension_reason = NULL,
                        status_rank = NULL, billing_blocked_at = NULL",
            )
            .await;
        self.blocked.lock().unwrap().clear();
        self.refused.store(false, Ordering::SeqCst);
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
                self.company_letters(&node);
                if status == "redirecting" && turn % 2 == 0 {
                    // Accepted before the redirection.
                    let text = format!("late {turn}");
                    if !self.servers.is_redirected("example.com")
                        && !self.blocked.lock().unwrap().contains(&BEN)
                        && self.destroyed.lock().unwrap().is_none()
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
                self.name_leads_to("192.0.2.2").await;
                self.w
                    .sql("UPDATE infrastructure.mail_moves SET clean_at = now() WHERE clean_at IS NOT NULL")
                    .await;
            }
            if opened == 10
                && self
                    .one("SELECT bool_or(suspension_reason IS NOT NULL) FROM mail.domains")
                    .await
            {
                let held: Vec<String> = self
                    .one("SELECT array_agg(name) FILTER (WHERE suspension_reason IS NOT NULL) FROM mail.domains")
                    .await;
                // The old copy waits, however often the worker looks.
                assert_eq!(self.error().await, None);
                for name in held {
                    assert!(self.servers.engine(SOURCE).has(&name).is_some(), "{name}");
                    if name == "example.com" {
                        assert!(self.servers.mailbox(SOURCE, ANNA).is_some());
                    }
                }
                self.lift().await;
                self.provision().await;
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
            .one("SELECT last_error FROM infrastructure.mail_moves WHERE main_move_id IS NULL")
            .await;
        panic!("the move does not end: {} {error:?}", self.status().await);
    }

    /// Everything is on this server, exactly once, and nothing on the other.
    async fn all_is_on(&self, node: &str) {
        self.provision().await;
        // A domain opens when its mailboxes have, two seconds later, and only then does the server
        // hear about its settings. Without help: the platform itself has to come back in time.
        for _ in 0..40 {
            let waits = "SELECT EXISTS (SELECT 1 FROM mail.domains WHERE status = 'active'
                             AND (applied_settings <> settings_revision
                                  OR engine_enabled IS DISTINCT FROM (suspension_reason IS NULL)))";
            if !self.one::<bool>(waits).await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
            self.provision().await;
        }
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
        let empty = self.servers.engine(other);
        assert_eq!(empty.has("example.com"), None);
        assert!(empty.accounts.lock().unwrap().is_empty());
        assert!(empty.forwarders.lock().unwrap().is_empty());
        assert!(!self.servers.is_redirected("example.com"));
        self.company_is_on(node).await;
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
            .one(
                "SELECT suspension_reason IS NOT NULL FROM mail.domains WHERE name = 'example.com'",
            )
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
    }
}

/// Runs `test` for every number below `count`, some at the same time, and names
/// all that failed.
async fn for_all<F>(count: usize, test: impl Fn(usize) -> F)
where
    F: Future<Output = ()> + Send + 'static,
{
    let mut running = tokio::task::JoinSet::new();
    let mut failed = Vec::new();
    let mut numbers = 0..count;
    loop {
        while running.len() < 4
            && let Some(number) = numbers.next()
        {
            let test = tokio::spawn(test(number));
            running.spawn(async move { (number, test.await) });
        }
        match running.join_next().await {
            None => break,
            Some(done) => {
                if let (number, Err(error)) = done.unwrap() {
                    failed.push(format!("{number}: {error}"));
                }
            }
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// How many points there are on the whole way.
async fn all_points() -> usize {
    let lab = Lab::new().await;
    lab.plan().await;
    let worker = lab.w.move_worker(&lab.servers, PATIENT);
    lab.drive(&worker, None).await;
    let points = lab.servers.points();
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
    })
    .await;
}

/// Ends after so many polls, wherever that is: also between the statements of a
/// transaction and around every commit.
pub struct Dying<'a, F> {
    pub work: std::pin::Pin<Box<F>>,
    pub polls: &'a AtomicUsize,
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
    })
    .await;
}

/// Suspended before the domain is closed, and paid or cleared up at any point.
#[tokio::test]
#[ignore = "needs services"]
async fn a_suspension_that_ends_opens_everything_at_every_point() {
    let points = all_points().await;
    for_all(points, |point| async move {
        let lab = Lab::new().await;
        lab.plan().await;
        let worker = lab.w.move_worker(&lab.servers, PATIENT);
        lab.until(&worker, "copying").await;
        lab.event(point % 3).await;
        lab.servers.stop_at(Some(lab.servers.points() + point));
        let ended = lab.drive(&worker, Some(Then::Lift)).await;
        assert_eq!(ended, "finished", "point {point}");
        lab.servers.stop_at(None);
        lab.lift().await;
        lab.all_is_on(TARGET).await;
        lab.letter_to(TARGET, ANNA);
        assert!(lab.servers.people(TARGET, ANNA, |_| {}).is_some());
        lab.all_is_on(TARGET).await;
    })
    .await;
}

// Single situations --------------------------------------------------------------

impl Lab {
    /// Runs the workers until the move is that far.
    async fn until(&self, worker: &Worker, status: &str) {
        for _ in 0..60 {
            if self.status().await == status {
                return;
            }
            self.turn(worker).await;
        }
        panic!(
            "{} instead of {status}: {:?}",
            self.status().await,
            self.error().await
        );
    }

    async fn turn(&self, worker: &Worker) {
        self.provision().await;
        self.now().await;
        self.step(worker, None).await;
    }

    /// Everything of the move worker is due.
    async fn now(&self) {
        self.w
            .sql(
                "UPDATE infrastructure.mail_moves SET close_at = now(), copied_at = now()
                 WHERE status = 'copying' AND copied_at IS NOT NULL;
                 UPDATE infrastructure.mail_moves SET next_run_at = now(), leased_until = NULL",
            )
            .await;
    }

    /// As a person does it: first everything in it.
    async fn delete_domain(&self) {
        for kind in ["mailboxes", "forwarders"] {
            let all = self
                .send("GET", &format!("/{kind}"), Value::Null)
                .await
                .expect(200);
            for item in all.data().as_array().unwrap() {
                let id = item["id"].as_str().unwrap();
                let path = format!("/{kind}/{id}?permanent=true");
                let gone = self.send("DELETE", &path, Value::Null).await;
                assert!(gone.status.is_success(), "{}", gone.body);
            }
        }
        // Until the addresses are free: the lists go first, and then the names rest.
        for _ in 0..3 {
            self.provision().await;
        }
        let path = format!("/domains/{}", self.domain);
        let gone = self.send("DELETE", &path, Value::Null).await;
        assert!(gone.status.is_success(), "{}", gone.body);
        self.provision().await;
    }

    /// The provisioning worker has changed our own DNS, and everybody sees it.
    async fn name_leads_to(&self, address: &str) {
        sqlx::query(
            "INSERT INTO infrastructure.mail_names (name, type, domain_id, value, state)
             SELECT mail_code || '.names.test', 'A', id, $1, 'verified' FROM mail.domains
             ON CONFLICT (name, type) DO UPDATE SET value = $1, state = 'verified'",
        )
        .bind(address)
        .execute(&self.w.root)
        .await
        .unwrap();
    }

    async fn error(&self) -> Option<String> {
        self.one("SELECT last_error FROM infrastructure.mail_moves WHERE main_move_id IS NULL ORDER BY id DESC LIMIT 1")
            .await
    }

    async fn reason(&self) -> Option<String> {
        self.one("SELECT cancel_reason FROM infrastructure.mail_moves WHERE main_move_id IS NULL ORDER BY id DESC LIMIT 1")
            .await
    }

    /// Subjects and texts for the customer. No server is ever named.
    async fn told(&self) -> Vec<(String, String)> {
        let sent = self.w.deliver().await;
        for message in &sent {
            let text = format!("{} {}", message.subject, message.text);
            for name in [SOURCE, TARGET, "mail2.test", "mx1", "names.test"] {
                assert!(!text.contains(name), "{text}");
            }
        }
        sent.into_iter()
            .map(|message| (message.subject, message.text))
            .collect()
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_move_is_planned_only_if_everything_is_ready() {
    let lab = Lab::new().await;
    lab.told().await;
    let refused = async |body: Value, words: &str| {
        let reply = lab.send("POST", "/mail-moves", body).await;
        assert_eq!(reply.status, 409, "{words}: {}", reply.body);
        assert!(reply.body.to_string().contains(words), "{}", reply.body);
    };
    // (before, after, words of the answer)
    for (before, after, words) in [
        (
            "UPDATE mail.domains SET status = 'pending'",
            "UPDATE mail.domains SET status = 'active'",
            "Only an active domain",
        ),
        (
            "UPDATE infrastructure.mail_nodes SET status = 'draining' WHERE name = 'node02'",
            "UPDATE infrastructure.mail_nodes SET status = 'active' WHERE name = 'node02'",
            "does not take domains",
        ),
        (
            "UPDATE infrastructure.mail_nodes SET max_domains = 1, max_mailboxes = 1
             WHERE name = 'node02'",
            "UPDATE infrastructure.mail_nodes SET max_domains = NULL, max_mailboxes = NULL",
            "has no room",
        ),
        (
            "UPDATE infrastructure.mail_nodes SET ipv4 = NULL WHERE name = 'node02'",
            "UPDATE infrastructure.mail_nodes SET ipv4 = '192.0.2.2' WHERE name = 'node02'",
            "has no address",
        ),
        (
            "UPDATE infrastructure.mail_zone SET zone = NULL",
            "UPDATE infrastructure.mail_zone SET zone = 'names.test'",
            "permanent mail names",
        ),
        (
            "UPDATE infrastructure.move_worker SET nodes = '{node01}'",
            "UPDATE infrastructure.move_worker SET nodes = '{node01,node02}'",
            "does not know both",
        ),
        (
            "UPDATE mail.domain_dns_records SET state = 'missing' WHERE purpose = 'mx'",
            "UPDATE mail.domain_dns_records SET state = 'verified'",
            "permanent mail names",
        ),
        (
            "UPDATE mail.domain_dns_records SET value = 'v=spf1 include:mx1.test ~all'
             WHERE purpose = 'spf'",
            "UPDATE mail.domain_dns_records SET value = 'v=spf1 include:_spf.names.test ~all'
             WHERE purpose = 'spf'",
            "permanent mail names",
        ),
        (
            "UPDATE infrastructure.mail_nodes SET rules_version = 2 WHERE name = 'node02'",
            "UPDATE infrastructure.mail_nodes SET rules_version = 1000 WHERE name = 'node02'",
            "was set up by an older version",
        ),
    ] {
        lab.w.sql(before).await;
        refused(lab.request(48), words).await;
        lab.w.sql(after).await;
    }
    refused(lab.request(-1), "in the past").await;
    refused(lab.request(23), "at least 24 hours").await;
    let source: Uuid = lab
        .one("SELECT id FROM infrastructure.mail_nodes WHERE name = 'node01'")
        .await;
    let mut body = lab.request(48);
    body["mail_node"] = json!(source);
    refused(body.clone(), "is on this mail server already").await;
    body["mail_node"] = json!(Uuid::now_v7());
    lab.send("POST", "/mail-moves", body)
        .await
        .expect_error(422, "VALIDATION_FAILED");
    assert!(lab.told().await.is_empty());

    let mut body = lab.request(23);
    body["short_notice"] = json!(true);
    let planned = lab.send("POST", "/mail-moves", body).await.expect(201);
    assert_eq!(planned.data()["status"], "planned");
    assert_eq!(planned.data()["dns_by_hand"], false);
    lab.w
        .sql("UPDATE infrastructure.mail_zone SET automatic = false")
        .await;
    let path = format!("/mail-moves/{}", id_of(planned.data()));
    let shown = lab.send("GET", &path, Value::Null).await.expect(200);
    assert_eq!(shown.data()["dns_by_hand"], true);
    refused(lab.request(48), "has a move already").await;
    // Cancelled before a worker did anything: nothing keeps the next plan.
    assert!(lab.cancel().await);
    lab.plan().await;
    // What belongs to the domain moves with it, so it can still be changed.
    let mailbox: Uuid = lab.one("SELECT id FROM mail.mailboxes LIMIT 1").await;
    let path = format!("/domains/{}/catch-all", lab.domain);
    lab.send("PUT", &path, json!({"mailbox": mailbox}))
        .await
        .expect(200);
    // And a domain that has one can be planned.
    assert!(lab.cancel().await);
    lab.plan().await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_customer_is_told() {
    let lab = Lab::new().await;
    lab.told().await;
    let id = lab.plan().await;
    let told = lab.told().await;
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].0, "example.com moves to another mail server");
    for words in [
        "UTC",
        "App passwords",
        "POP3",
        "Booking pages and polls",
        "another domain are no longer shared",
        "subscribed to a folder",
        "Masked email addresses",
    ] {
        assert!(told[0].1.contains(words), "{words}: {}", told[0].1);
    }

    let path = format!("/mail-moves/{id}");
    lab.send("PATCH", &path, json!({"close_at": after(20)}))
        .await
        .expect_error(409, "CONFLICT");
    let changed = lab
        .send("PATCH", &path, json!({"close_at": after(72)}))
        .await;
    changed.expect(200);
    let told = lab.told().await;
    assert_eq!(told.len(), 1);
    assert_eq!(
        told[0].0,
        "New time: example.com moves to another mail server"
    );

    let worker = lab.w.move_worker(&lab.servers, PATIENT);
    lab.until(&worker, "closing").await;
    lab.send("PATCH", &path, json!({"close_at": after(72)}))
        .await
        .expect_error(409, "CONFLICT");
    assert!(lab.told().await.is_empty());
    assert!(lab.cancel().await);
    let told = lab.told().await;
    assert_eq!(told.len(), 1);
    assert!(
        told[0]
            .1
            .contains("The mailboxes work as before the move again.")
    );

    // The next plan has to wait for the rest of this one.
    lab.send("POST", "/mail-moves", lab.request(48))
        .await
        .expect_error(409, "CONFLICT");
    lab.until(&worker, "removed").await;
    assert_eq!(lab.servers.engine(TARGET).has("example.com"), None);
    lab.w
        .sql("UPDATE infrastructure.mail_moves SET created_at = created_at")
        .await;
    lab.plan().await;
    lab.told().await;
    lab.w
        .sql("UPDATE infrastructure.mail_moves SET next_run_at = now()")
        .await;
    lab.until(&worker, "opened").await;
    let told = lab.told().await;
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].0, "example.com has moved to another mail server");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_move_waits_until_a_mailbox_is_closed_again_after_the_copy_of_old_mail() {
    let lab = Lab::new().await;
    lab.plan().await;
    let worker = lab.w.move_worker(&lab.servers, PATIENT);
    lab.until(&worker, "copying").await;
    lab.w
        .sql(
            "INSERT INTO mail.handovers (mailbox_id, shared_id, domain_id, customer_id, folder,
                 old_mail, open_there, address_moved_at, next_run_at)
             SELECT a.id, b.id, a.domain_id, a.customer_id, 'Anna', 'copying', true, now(),
                 'infinity'
             FROM mail.mailboxes a JOIN mail.mailboxes b ON b.domain_id = a.domain_id
             WHERE a.local_part = 'anna' AND b.local_part = 'ben'",
        )
        .await;
    for _ in 0..4 {
        lab.turn(&worker).await;
        assert_eq!(lab.status().await, "copying");
    }
    lab.w
        .sql("UPDATE mail.handovers SET open_there = false")
        .await;
    lab.until(&worker, "opened").await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_move_that_cannot_work_ends_before_people_notice() {
    // What cannot move is found while people still work.
    let lab = Lab::new().await;
    lab.plan().await;
    lab.servers.cannot_move.lock().unwrap().insert(BEN.into());
    let worker = lab.w.move_worker(&lab.servers, PATIENT);
    lab.until(&worker, "removed").await;
    assert_eq!(lab.reason().await.as_deref(), Some("encrypted_mailbox"));
    let closed: i64 = lab
        .one("SELECT count(*) FROM infrastructure.mail_moves WHERE closed_at IS NOT NULL")
        .await;
    assert_eq!(closed, 0);
    lab.all_is_on(SOURCE).await;

    // Never opened with a difference, and not closed for longer than an hour.
    lab.plan().await;
    lab.servers.cannot_move.lock().unwrap().clear();
    *lab.servers.differs.lock().unwrap() = true;
    lab.until(&worker, "closing").await;
    for _ in 0..3 {
        lab.turn(&worker).await;
        assert_eq!(lab.status().await, "closing");
    }
    assert_eq!(lab.error().await.as_deref(), Some("difference"));
    lab.w
        .sql(
            "UPDATE infrastructure.mail_moves SET closed_at = now() - interval '61 minutes'
              WHERE status = 'closing'",
        )
        .await;
    lab.until(&worker, "removed").await;
    assert_eq!(lab.reason().await.as_deref(), Some("took_too_long"));
    *lab.servers.differs.lock().unwrap() = false;
    lab.all_is_on(SOURCE).await;

    // The time came, but the first copy was not ready.
    lab.plan().await;
    lab.w
        .sql(
            "UPDATE infrastructure.mail_moves SET close_at = now() - interval '31 minutes'
              WHERE status = 'planned'",
        )
        .await;
    lab.w
        .sql("UPDATE infrastructure.mail_moves SET next_run_at = now()")
        .await;
    lab.step(&worker, None).await;
    assert_eq!(lab.reason().await.as_deref(), Some("not_ready"));
    lab.until(&worker, "removed").await;
    lab.all_is_on(SOURCE).await;

    // The customer deletes the domain while it is copied.
    lab.plan().await;
    lab.until(&worker, "copying").await;
    lab.turn(&worker).await;
    lab.delete_domain().await;
    lab.until(&worker, "removed").await;
    assert_eq!(lab.reason().await.as_deref(), Some("domain_deleted"));
    assert_eq!(lab.servers.engine(TARGET).has("example.com"), None);
}

/// The item of this mailbox, as the platform sees it.
async fn shown_item(lab: &Lab, address: &str) -> Value {
    let id: Uuid = lab
        .one("SELECT id FROM infrastructure.mail_moves WHERE main_move_id IS NULL ORDER BY id DESC LIMIT 1")
        .await;
    let path = format!("/mail-moves/{id}");
    let shown = lab.send("GET", &path, Value::Null).await.expect(200);
    let items = shown.data()["items"].as_array().unwrap();
    let found = items.iter().find(|item| item["address"] == address);
    found.unwrap_or_else(|| panic!("{items:?}")).clone()
}

#[tokio::test]
#[ignore = "needs services"]
async fn whoever_cannot_move_learns_why() {
    let lab = Lab::new().await;
    let worker = lab.w.move_worker(&lab.servers, PATIENT);
    lab.plan().await;
    lab.told().await;
    lab.servers.cannot_move.lock().unwrap().insert(BEN.into());
    lab.until(&worker, "removed").await;
    let item = shown_item(&lab, BEN).await;
    assert_eq!(item["problem"], "encrypted_mailbox");
    assert_eq!(item["problem_message"], Value::Null);
    assert_eq!(shown_item(&lab, ANNA).await["problem"], Value::Null);
    let told = lab.told().await;
    assert_eq!(told.len(), 1);
    assert!(told[0].1.contains(BEN) && told[0].1.contains("encryption"));
    assert!(!told[0].1.contains("you do not have to do anything"));
    lab.servers.cannot_move.lock().unwrap().clear();

    // Repeating does not help if the new server refuses a message. Found while
    // people work, or by the last copy.
    let refused = MailError::InvalidInput {
        message: "Email aaaabq: invalidEmail".into(),
        properties: Vec::new(),
    };
    for status in ["copying", "closing"] {
        lab.plan().await;
        lab.told().await;
        lab.until(&worker, status).await;
        lab.servers
            .fails
            .lock()
            .unwrap()
            .insert("copy", refused.clone());
        lab.until(&worker, "removed").await;
        lab.servers.fails.lock().unwrap().clear();
        assert_eq!(lab.reason().await.as_deref(), Some("refused_message"));
        let items = [shown_item(&lab, ANNA).await, shown_item(&lab, BEN).await];
        let named = items
            .iter()
            .filter(|item| item["problem"] == "refused_message");
        for item in named.clone() {
            assert_eq!(item["problem_message"], "aaaabq");
        }
        assert!(named.count() > 0, "{status}: {items:?}");
        let told = lab.told().await;
        assert!(told[0].1.contains("does not accept"), "{}", told[0].1);
        assert!(!told[0].1.contains("aaaabq"));
        lab.all_is_on(SOURCE).await;
    }

    // Too late to cancel: it waits for a person, who sees the same.
    lab.plan().await;
    lab.until(&worker, "redirecting").await;
    lab.servers.fails.lock().unwrap().insert("copy", refused);
    lab.turn(&worker).await;
    assert_eq!(lab.status().await, "redirecting");
    assert_eq!(lab.error().await.as_deref(), Some("refused_message"));
    lab.servers.fails.lock().unwrap().clear();
    lab.until(&worker, "opened").await;
    assert_eq!(shown_item(&lab, ANNA).await["problem"], Value::Null);

    // Not yet is no reason to wait for long.
    lab.name_leads_to("192.0.2.2").await;
    lab.w
        .sql("UPDATE infrastructure.mail_moves SET clean_at = now(), failures = 9 WHERE status = 'opened'")
        .await;
    lab.servers
        .fails
        .lock()
        .unwrap()
        .insert("clean_source", MailError::Busy);
    lab.turn(&worker).await;
    let pause: f64 = lab
        .one(
            "SELECT extract(epoch FROM next_run_at - now())::float8
             FROM infrastructure.mail_moves WHERE status = 'opened'",
        )
        .await;
    assert!(pause < 61.0, "{pause}");
}

#[tokio::test]
#[ignore = "needs services"]
async fn after_the_redirection_it_only_goes_forward() {
    let lab = Lab::new().await;
    lab.plan().await;
    let worker = lab.w.move_worker(&lab.servers, PATIENT);
    let fails = |method, error| {
        lab.servers.fails.lock().unwrap().insert(method, error);
    };
    let step = async || {
        let list = lab.send("GET", "/mail-moves", Value::Null).await;
        list.expect(200).data()[0]["step"].clone()
    };
    assert_eq!(step().await, Value::Null);
    lab.until(&worker, "redirecting").await;
    assert_eq!(step().await, "redirect");
    for method in ["redirect", "settled", "copy", "compare", "finish_item"] {
        fails(method, MailError::Unavailable("down".into()));
        for expected in 1..=3_i16 {
            lab.turn(&worker).await;
            let failures: i16 = lab
                .one("SELECT failures FROM infrastructure.mail_moves")
                .await;
            assert_eq!(failures, expected, "{method}");
        }
        assert_eq!(lab.status().await, "redirecting");
        assert!(!lab.cancel().await);
        let pause: bool = lab
            .one("SELECT next_run_at > now() + interval '5 seconds' FROM infrastructure.mail_moves")
            .await;
        assert!(pause);
        let shown = lab
            .send("GET", "/mail-moves", Value::Null)
            .await
            .expect(200);
        assert_eq!(shown.data()[0]["last_error"], "unavailable");
        assert_eq!(shown.data()[0]["failures"], 3);
        let expected = if method == "redirect" {
            "redirect"
        } else {
            "compare"
        };
        assert_eq!(shown.data()[0]["step"], expected, "{method}");
        lab.servers.fails.lock().unwrap().clear();
        // One good step, so that the count begins again.
        if method == "finish_item" {
            break;
        }
        fails(
            match method {
                "redirect" => "settled",
                "settled" => "copy",
                "copy" => "compare",
                _ => "finish_item",
            },
            MailError::Unavailable("down".into()),
        );
        lab.w
            .sql("UPDATE infrastructure.mail_moves SET failures = 0")
            .await;
    }
    // Hours do not matter any more.
    lab.w
        .sql("UPDATE infrastructure.mail_moves SET closed_at = now() - interval '9 hours'")
        .await;
    lab.until(&worker, "opened").await;
    assert_eq!(step().await, Value::Null);
    lab.check().await;

    let found = async |text: &str| {
        let path = format!("/mail-moves?search={text}");
        let list = lab.send("GET", &path, Value::Null).await.expect(200);
        list.data().as_array().unwrap().len()
    };
    assert_eq!(found("XAMPLE.c").await, 1);
    assert_eq!(found("").await, 1);
    assert_eq!(found("other").await, 0);
    // Signs that mean something to LIKE do not here.
    assert_eq!(found("%25").await, 0);
}

/// The move worker dies while people are locked out, and nobody starts it again.
#[tokio::test]
#[ignore = "needs services"]
async fn a_domain_opens_again_although_the_worker_is_gone() {
    let lab = Lab::new().await;
    lab.plan().await;
    let worker = lab.w.move_worker(&lab.servers, PATIENT);
    lab.until(&worker, "closing").await;
    lab.provision().await;
    let open = || lab.servers.people(SOURCE, ANNA, |_| {}).is_some();
    assert!(!open());
    drop(worker);
    let watch = lab.w.move_watch();
    assert!(!watch.cancel_once().await.unwrap(), "not yet");
    lab.w
        .sql(
            "UPDATE infrastructure.mail_moves SET closed_at = now() - interval '61 minutes',
                 leased_until = now() + interval '3 minutes'",
        )
        .await;
    // The process does it, and goes on.
    let watch = resellermail_billing_worker::watch_moves(watch);
    let goes_on = tokio::time::timeout(Duration::from_secs(2), watch).await;
    assert!(goes_on.is_err());
    let watch = lab.w.move_watch();
    assert!(!watch.cancel_once().await.unwrap());
    assert_eq!(lab.reason().await.as_deref(), Some("took_too_long"));
    lab.provision().await;
    assert!(open());
    let told = lab.told().await;
    assert!(told.last().unwrap().0.contains("example.com"), "{told:?}");
    // Its next start removes the copy.
    let worker = lab.w.move_worker(&lab.servers, PATIENT);
    lab.until(&worker, "removed").await;
    lab.all_is_on(SOURCE).await;

    // After the redirection nobody else can help, and nothing is cancelled.
    lab.plan().await;
    lab.until(&worker, "redirecting").await;
    lab.w
        .sql("UPDATE infrastructure.mail_moves SET closed_at = now() - interval '9 hours'")
        .await;
    assert!(!watch.cancel_once().await.unwrap());
    watch.report().await.unwrap();
    assert_eq!(lab.status().await, "redirecting");
}

/// Otherwise the copy could never be removed, and the domain never moved again.
#[tokio::test]
#[ignore = "needs services"]
async fn a_server_stays_until_the_copy_of_a_cancelled_move_is_gone() {
    let lab = Lab::new().await;
    lab.plan().await;
    let worker = lab.w.move_worker(&lab.servers, PATIENT);
    lab.until(&worker, "closing").await;
    assert!(lab.cancel().await);
    assert!(lab.servers.mailbox(TARGET, ANNA).is_some());
    let empty = "UPDATE infrastructure.mail_nodes SET status = 'draining' WHERE name = 'node02';
         INSERT INTO monitoring.mail_node_checks (mail_node_id, reachable, response_ms, queue_length)
         SELECT id, true, 1, 0 FROM infrastructure.mail_nodes WHERE name = 'node02'";
    lab.w.sql(empty).await;
    let path = format!("/mail-nodes/{}", lab.target);
    let refused = lab.send("DELETE", &path, Value::Null).await;
    refused.expect_error(409, "CONFLICT");
    lab.until(&worker, "removed").await;
    let removed = lab.send("DELETE", &path, Value::Null).await;
    assert!(removed.status.is_success(), "{}", removed.body);
}

/// A key from before the refresh was needed stops a move while it can be cancelled,
/// and not after the redirection, when nobody can sign in.
#[tokio::test]
#[ignore = "needs services"]
async fn a_key_that_cannot_refresh_stops_a_move_at_its_beginning() {
    let lab = Lab::new().await;
    lab.plan().await;
    let worker = lab.w.move_worker(&lab.servers, PATIENT);
    let old_key = MailError::Forbidden("sysActionCreate".into());
    lab.servers.fails.lock().unwrap().insert("refresh", old_key);
    for _ in 0..2 {
        lab.now().await;
        lab.turn(&worker).await;
        assert_eq!(lab.status().await, "planned");
        assert_eq!(lab.error().await.as_deref(), Some("forbidden"));
    }
    lab.servers.fails.lock().unwrap().clear();
    lab.until(&worker, "opened").await;
}

/// Aliases, quota, forwarding addresses and deleted mailboxes, at each step and on
/// the day after.
#[tokio::test]
#[ignore = "needs services"]
async fn whatever_is_changed_on_the_way_is_so_on_the_new_server() {
    for step in ["planned", "copying", "closing", "redirecting", "opened"] {
        let lab = Lab::new().await;
        lab.plan().await;
        let worker = lab.w.move_worker(&lab.servers, PATIENT);
        lab.until(&worker, step).await;
        let anna = lab.mailbox_id("anna").await;
        let ben = lab.mailbox_id("ben").await;
        let sales: Uuid = lab.one("SELECT id FROM mail.mail_forwarders").await;
        let closed = ["closing", "redirecting"].contains(&step);
        let changes = [
            (
                "PUT",
                format!("/mailboxes/{anna}/aliases"),
                json!({"aliases": ["info"]}),
            ),
            (
                "PATCH",
                format!("/mailboxes/{anna}"),
                json!({"quota_bytes": 3_i64 << 30}),
            ),
            ("DELETE", format!("/mailboxes/{ben}"), Value::Null),
            ("POST", format!("/mailboxes/{ben}/restore"), Value::Null),
            (
                "PATCH",
                format!("/forwarders/{sales}"),
                json!({"destinations": ["y@example.org"]}),
            ),
            (
                "POST",
                "/forwarders".into(),
                json!({"address": "new@example.com", "destinations": ["z@example.org"]}),
            ),
        ];
        let change = async || {
            for (method, path, body) in &changes {
                let reply = lab.send(method, path, body.clone()).await;
                let fine = reply.status.is_success();
                assert_eq!(fine, !closed, "{step}: {method} {path} {}", reply.body);
                // While one works, the other waits for it.
                lab.provision().await;
            }
        };
        change().await;
        let quota = lab
            .servers
            .engine(TARGET)
            .account(ANNA)
            .map(|a| a.settings.quota_bytes);
        if closed {
            assert_ne!(quota, Some(3 << 30));
        }
        lab.until(&worker, "opened").await;
        lab.provision().await;
        let target = lab.servers.engine(TARGET);
        let account = target.account(ANNA).unwrap();
        if !closed {
            assert_eq!(account.settings.aliases, ["info"], "{step}");
            assert_eq!(account.settings.quota_bytes, 3 << 30, "{step}");
            assert_eq!(target.forwards(SALES), Some(vec!["y@example.org".into()]));
            assert_eq!(
                target.forwards("new@example.com"),
                Some(vec!["z@example.org".into()])
            );
        }
        assert_eq!(target.access(BEN), Some(AccountAccess::Full), "{step}");
        lab.name_leads_to("192.0.2.2").await;
        lab.w
            .sql("UPDATE infrastructure.mail_moves SET clean_at = now() WHERE clean_at IS NOT NULL")
            .await;
        lab.until(&worker, "finished").await;
        lab.all_is_on(TARGET).await;
    }
}

/// The accounts have other numbers on the new server. A mailbox for the inside that is left out
/// there would be open for everybody.
#[tokio::test]
#[ignore = "needs services"]
async fn mail_rules_are_on_the_new_server_before_it_gets_mail() {
    let lab = Lab::new().await;
    for sql in [
        "INSERT INTO mail.rules (customer_id, footer) SELECT id, 'Acme' FROM customer.customers",
        "UPDATE mail.mailboxes SET inside_only = true WHERE local_part = 'ben'",
    ] {
        lab.w.sql(sql).await;
    }
    lab.plan().await;
    let worker = lab.w.move_worker(&lab.servers, PATIENT);
    lab.until(&worker, "copying").await;
    let inside = |node: &str| {
        let all = lab.servers.engine(node).company_rules.lock().unwrap();
        let key = ("inside".to_owned(), "example.com".to_owned());
        all.get("example.com")?.get(&key).cloned()
    };
    let number = |node: &str| {
        let id = lab.servers.engine(node).account(BEN).unwrap().id;
        let number = resellermail_mail_engine::number_of(&id).unwrap();
        Some(format!("|{number}|ben@example.com|"))
    };
    // A rule that is not written yet keeps the domain open.
    for _ in 0..6 {
        lab.w
            .sql("INSERT INTO mail.rules_due (customer_id) SELECT customer_id FROM mail.rules")
            .await;
        lab.now().await;
        lab.step(&worker, None).await;
    }
    assert_eq!(lab.status().await, "copying");
    lab.write_rules().await;
    assert_eq!(inside(SOURCE), number(SOURCE));
    assert_eq!(inside(TARGET), number(TARGET), "before it is closed");
    lab.until(&worker, "opened").await;
    assert_ne!(number(SOURCE), number(TARGET));
    assert_eq!(inside(TARGET), number(TARGET));
    lab.provision().await;
    assert!(inside(SOURCE).is_some(), "it still passes mail on");
    lab.name_leads_to("192.0.2.2").await;
    lab.w
        .sql("UPDATE infrastructure.mail_moves SET clean_at = now() WHERE clean_at IS NOT NULL")
        .await;
    lab.until(&worker, "finished").await;
    lab.provision().await;
    assert_eq!(inside(TARGET), number(TARGET));
    // What is left on the old server belongs to nobody there. The comparison of each day finds it.
    let engines = lab.servers.engines.iter();
    let engines = engines.map(|(node, engine)| (node.as_str(), engine));
    assert!(lab.w.rule_worker_on(engines).compare(SOURCE).await.unwrap());
    assert_eq!(inside(SOURCE), None);
}

/// Two-step sign-in was asked for in time, and nobody set it up. The password of such a mailbox
/// may be stolen, so it opens on neither server until the company no longer asks.
#[tokio::test]
#[ignore = "needs services"]
async fn a_mailbox_that_waits_for_two_step_sign_in_waits_on_the_new_server() {
    for step in ["planned", "copying", "opened"] {
        let lab = Lab::new().await;
        lab.plan().await;
        let worker = lab.w.move_worker(&lab.servers, PATIENT);
        lab.until(&worker, step).await;
        lab.w
            .sql(
                "INSERT INTO customer.sign_in_rules (customer_id, mailbox_two_step_days)
                 SELECT customer_id, 14 FROM mail.mailboxes WHERE local_part = 'anna';
                 UPDATE mail.mailboxes SET two_step_due_at = now() - interval '1 minute',
                     two_step_told_at = now() - interval '2 days',
                     next_run_at = now() WHERE local_part = 'anna'",
            )
            .await;
        lab.provision().await;
        let on = if step == "opened" { TARGET } else { SOURCE };
        assert!(
            lab.servers.engine(on).account(ANNA).unwrap().locked,
            "{step}"
        );
        for node in [SOURCE, TARGET] {
            lab.servers.engine(node).open.lock().unwrap().clear();
        }
        lab.until(&worker, "opened").await;
        lab.provision().await;
        let target = lab.servers.engine(TARGET);
        assert!(target.account(ANNA).unwrap().locked, "{step}");
        assert!(!target.account(BEN).unwrap().locked, "{step}");
        for node in [SOURCE, TARGET] {
            let open = lab.servers.engine(node).open.lock().unwrap().clone();
            assert!(!open.contains(ANNA), "{step}: open for a moment on {node}");
        }
        lab.w
            .sql("UPDATE customer.sign_in_rules SET mailbox_two_step_days = NULL")
            .await;
        lab.provision().await;
        assert!(!target.account(ANNA).unwrap().locked, "{step}");
    }
}

/// A stolen mailbox, noticed at any time.
#[tokio::test]
#[ignore = "needs services"]
async fn a_mailbox_that_must_not_send_does_not_send_from_the_new_server() {
    for step in ["planned", "copying", "closing", "redirecting", "opened"] {
        let lab = Lab::new().await;
        lab.plan().await;
        let worker = lab.w.move_worker(&lab.servers, PATIENT);
        lab.until(&worker, step).await;
        let path = format!("/mailboxes/{}/sending-block", lab.mailbox_id("anna").await);
        let reason = json!({"reason": "Spam"});
        lab.send("POST", &path, reason).await.expect(200);
        lab.provision().await;
        if ["planned", "copying"].contains(&step) {
            let access = lab.servers.engine(SOURCE).access(ANNA);
            assert_eq!(access, Some(AccountAccess::NoSending), "{step}");
        }
        lab.until(&worker, "opened").await;
        lab.provision().await;
        let target = lab.servers.engine(TARGET);
        assert_eq!(
            target.access(ANNA),
            Some(AccountAccess::NoSending),
            "{step}"
        );
        assert_eq!(target.access(BEN), Some(AccountAccess::Full), "{step}");
        lab.name_leads_to("192.0.2.2").await;
        lab.w
            .sql("UPDATE infrastructure.mail_moves SET clean_at = now() WHERE clean_at IS NOT NULL")
            .await;
        lab.until(&worker, "finished").await;
        lab.all_is_on(TARGET).await;
    }
}

impl Lab {
    async fn mailbox_id(&self, name: &str) -> Uuid {
        let sql = format!("SELECT id FROM mail.mailboxes WHERE local_part = '{name}'");
        self.one(&sql).await
    }
}

/// The name is free again, while the old server still has the copy.
#[tokio::test]
#[ignore = "needs services"]
async fn a_new_domain_of_the_same_name_is_not_mixed_up_with_the_old_copy() {
    let lab = Lab::new().await;
    lab.plan().await;
    let worker = lab.w.move_worker(&lab.servers, PATIENT);
    lab.until(&worker, "opened").await;
    lab.provision().await;
    lab.delete_domain().await;
    let customer = admin_of(&lab.w, lab.customer).await;
    let new = add(&lab.w, &customer, "example.com").await.expect(201);
    lab.w.internet.publish(&new.data()["records"][0]);
    // It gets the old server.
    lab.w
        .sql("UPDATE infrastructure.mail_nodes SET status = 'draining' WHERE name = 'node02'")
        .await;
    lab.provision().await;
    lab.provision().await;
    let state = "SELECT status || ' ' || coalesce(last_error, '') FROM mail.domains
                 WHERE status <> 'deleted'";
    // It waits, and touches nothing of the copy.
    assert_eq!(lab.one::<String>(state).await, "verified conflict");
    assert!(lab.servers.is_redirected("example.com"));
    lab.until(&worker, "finished").await;
    lab.provision().await;
    lab.provision().await;
    assert_eq!(lab.one::<String>(state).await, "active ");
    lab.turn(&worker).await;
    assert_eq!(lab.servers.engine(SOURCE).has("example.com"), Some(true));
    assert!(!lab.servers.is_redirected("example.com"));
}

/// A worker of the old server that began before the move and answers after it.
#[tokio::test]
#[ignore = "needs services"]
async fn an_old_provisioning_worker_cannot_write_over_the_new_ids() {
    let lab = Lab::new().await;
    lab.plan().await;
    let worker = lab.w.move_worker(&lab.servers, PATIENT);
    lab.until(&worker, "redirecting").await;
    lab.w
        .sql(
            "UPDATE mail.mailboxes SET revision = revision + 1, next_run_at = now();
             UPDATE mail.mail_forwarders SET revision = revision + 1, next_run_at = now();
             UPDATE mail.domains SET next_run_at = now(), leased_until = NULL",
        )
        .await;
    // Takes its time with every answer.
    let source = lab.servers.engine(SOURCE);
    *source.slow.lock().unwrap() = Some(Duration::from_secs(8));
    let mailboxes = lab.w.mailbox_worker_on(SOURCE, source);
    let domains = lab.w.worker_on(SOURCE, source);
    let old = tokio::spawn(async move {
        tokio::join!(
            async { mailboxes.run_once(Lane::Mailboxes).await.unwrap() },
            async { mailboxes.run_once(Lane::Mailboxes).await.unwrap() },
            async { mailboxes.run_once(Lane::Rest).await.unwrap() },
            async { domains.run_once().await.unwrap() },
        )
    });
    let mut leases: i64 = 0;
    for _ in 0..100 {
        leases = lab
            .one("SELECT count(*) FROM mail.mailboxes WHERE leased_until > now()")
            .await;
        if leases == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(leases, 2);
    // While a lease is valid, the domain does not switch.
    for _ in 0..3 {
        lab.now().await;
        lab.step(&worker, None).await;
    }
    assert_eq!(lab.status().await, "redirecting");
    // The leases run out although the worker lives.
    lab.w
        .sql(
            "UPDATE mail.mailboxes SET leased_until = NULL, applied_revision = revision;
             UPDATE mail.mail_forwarders SET leased_until = NULL, applied_revision = revision;
             UPDATE mail.domains SET leased_until = NULL",
        )
        .await;
    lab.now().await;
    lab.step(&worker, None).await;
    assert_eq!(lab.status().await, "opened");
    let rows = "SELECT string_agg(t::text, ' ' ORDER BY t::text) FROM (
                    SELECT id, engine_id, revision, applied_revision, status, last_error
                    FROM mail.mailboxes
                    UNION ALL SELECT id, engine_id, revision, applied_revision, status, last_error
                    FROM mail.mail_forwarders
                    UNION ALL SELECT id, engine_id, 0, 0, status || engine_enabled, last_error
                    FROM mail.domains) t";
    let before: String = lab.one(rows).await;
    // Nobody can sign in before the new server's own worker comes.
    for address in [ANNA, BEN] {
        assert_eq!(
            lab.servers.engine(TARGET).access(address),
            Some(AccountAccess::Blocked)
        );
    }
    old.await.unwrap();
    assert_eq!(lab.one::<String>(rows).await, before);
    *source.slow.lock().unwrap() = None;
    lab.provision().await;
    for address in [ANNA, BEN] {
        assert_eq!(
            lab.servers.engine(TARGET).access(address),
            Some(AccountAccess::Full)
        );
    }
    lab.check().await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_block_during_the_move_reaches_the_old_server_at_once() {
    let lab = Lab::new().await;
    // Open on the old server while it is copied.
    lab.plan().await;
    let worker = lab.w.move_worker(&lab.servers, PATIENT);
    lab.until(&worker, "copying").await;
    lab.turn(&worker).await;
    assert!(lab.servers.people(SOURCE, ANNA, |_| {}).is_some());
    lab.event(3).await;
    // Without any help by the clock.
    lab.w.provision_on(SOURCE, lab.servers.engine(SOURCE)).await;
    lab.check_blocked();
    // No mail for a customer that is blocked, also while its domain is closed.
    lab.until(&worker, "closing").await;
    lab.event(1).await;
    lab.w.provision_on(SOURCE, lab.servers.engine(SOURCE)).await;
    let engine = lab.servers.engine(SOURCE);
    for address in [ANNA, BEN] {
        assert_eq!(engine.access(address), Some(AccountAccess::Refused));
    }
    lab.until(&worker, "opened").await;
    for _ in 0..3 {
        lab.provision().await;
        lab.check_blocked();
    }
    // Unblocked, it opens on the new server only.
    let path = format!("/customers/{}/restore", lab.customer);
    lab.send("POST", &path, Value::Null).await.expect(200);
    lab.blocked.lock().unwrap().clear();
    lab.provision().await;
    assert!(lab.servers.people(TARGET, BEN, |_| {}).is_some());
    assert!(lab.servers.people(TARGET, ANNA, |_| {}).is_none());
    assert!(lab.servers.people(SOURCE, BEN, |_| {}).is_none());
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_old_copy_is_deleted_only_if_nothing_is_missing_elsewhere() {
    let lab = Lab::new().await;
    lab.plan().await;
    let since: String = lab
        .one("SELECT sending_since::text FROM mail.domains")
        .await;
    let worker = lab.w.move_worker(&lab.servers, PATIENT);
    lab.until(&worker, "opened").await;
    assert_eq!(
        lab.one::<String>("SELECT sending_since::text FROM mail.domains")
            .await,
        since
    );
    let week: bool = lab
        .one(
            "SELECT clean_at BETWEEN now() + interval '167 hours' AND now() + interval '169 hours'
              FROM infrastructure.mail_moves",
        )
        .await;
    assert!(week);
    for _ in 0..3 {
        lab.turn(&worker).await;
    }
    assert!(lab.servers.engine(SOURCE).account(ANNA).is_some());
    let copy = lab.servers.engine(SOURCE);
    lab.w
        .sql("UPDATE infrastructure.mail_moves SET clean_at = now() WHERE clean_at IS NOT NULL")
        .await;

    // The clock may be wrong: the week is perhaps not over.
    lab.name_leads_to("192.0.2.2").await;
    lab.w.clock_jumps().await;
    for _ in 0..2 {
        lab.turn(&worker).await;
        assert_eq!(lab.error().await, None);
        assert!(copy.account(ANNA).is_some());
        let calm: bool = lab
            .one(
                "SELECT next_run_at > now() + interval '59 minutes' FROM infrastructure.mail_moves",
            )
            .await;
        assert!(calm, "it is looked at again, but not all the time");
        assert!(!lab.w.look_at_clock().await);
    }
    lab.w.waiting_is_over().await;

    // Our own DNS still leads there, because nobody has changed it.
    lab.name_leads_to("192.0.2.1").await;
    lab.turn(&worker).await;
    assert_eq!(lab.error().await.as_deref(), Some("old_address"));
    lab.name_leads_to("192.0.2.2").await;
    lab.w
        .sql("UPDATE infrastructure.mail_names SET state = 'propagating'")
        .await;
    lab.turn(&worker).await;
    assert_eq!(lab.error().await.as_deref(), Some("old_address"));
    assert!(copy.account(ANNA).is_some());
    lab.name_leads_to("192.0.2.2").await;

    // Something still waits in the queue there: later, and no failure.
    *lab.servers.undrained.lock().unwrap() = true;
    lab.turn(&worker).await;
    assert_eq!(lab.error().await, None);
    assert!(copy.account(ANNA).is_some());
    *lab.servers.undrained.lock().unwrap() = false;

    // A message that nobody has seen on the new server.
    let id = copy.account(ANNA).unwrap().id;
    lab.servers.store(SOURCE, &id, "forgotten");
    lab.turn(&worker).await;
    assert_eq!(lab.error().await.as_deref(), Some("late_mail"));
    assert!(copy.account(ANNA).is_some());

    // The database says that the domain is still there.
    lab.w
        .sql(
            "UPDATE mail.domains SET mail_node_id =
                 (SELECT id FROM infrastructure.mail_nodes WHERE name = 'node01')",
        )
        .await;
    lab.now().await;
    lab.step(&worker, None).await;
    assert_eq!(lab.error().await.as_deref(), Some("not_elsewhere"));
    assert!(copy.account(ANNA).is_some());
    assert_eq!(lab.servers.count("clean_"), 0);
}

/// The old server passes mail on already, and the move worker is away or cannot go
/// on: only the provisioning worker of the new server is there.
#[tokio::test]
#[ignore = "needs services"]
async fn a_suspension_needs_no_move_worker_to_stop_mail() {
    for (event, refuses) in [(0, true), (1, true), (2, false)] {
        let lab = Lab::new().await;
        lab.plan().await;
        let worker = lab.w.move_worker(&lab.servers, PATIENT);
        lab.until(&worker, "redirecting").await;
        let down = MailError::Unavailable("down".into());
        lab.servers.fails.lock().unwrap().insert("settled", down);
        lab.turn(&worker).await;
        assert!(lab.servers.is_redirected("example.com"));
        lab.letter(ANNA);
        let engine = lab.servers.engine(TARGET);
        assert_eq!(engine.has("example.com"), Some(true));

        lab.event(event).await;
        // Without any help by the clock.
        lab.w.provision_on(TARGET, engine).await;
        // Billing keeps mail coming in, also during a move.
        assert_eq!(engine.has("example.com"), Some(!refuses), "event {event}");
        lab.check_blocked();
        lab.turn(&worker).await;
        assert_eq!(engine.has("example.com"), Some(!refuses), "event {event}");

        lab.lift().await;
        lab.turn(&worker).await;
        assert_eq!(engine.has("example.com"), Some(true));
        lab.letter(BEN);

        lab.event(event).await;
        lab.servers.fails.lock().unwrap().clear();
        lab.until(&worker, "opened").await;
        assert_eq!(engine.has("example.com"), Some(!refuses), "event {event}");
        lab.provision().await;
        lab.check_blocked();
        lab.lift().await;
        lab.provision().await;
        for address in [ANNA, BEN] {
            assert!(lab.servers.people(TARGET, address, |_| {}).is_some());
            assert!(lab.servers.deliver(TARGET, address, "after it"));
        }
        assert!(engine.forwards(SALES).is_some());
    }
}

/// The domain is on when it opens. Its mailboxes wait until it is off.
#[tokio::test]
#[ignore = "needs services"]
async fn nothing_opens_in_a_domain_that_is_suspended_right_after_its_move() {
    let lab = Lab::new().await;
    lab.plan().await;
    let worker = lab.w.move_worker(&lab.servers, PATIENT);
    lab.until(&worker, "opened").await;
    lab.event(0).await;
    let target = lab.servers.engine(TARGET);
    let mailboxes = lab.w.mailbox_worker_on(TARGET, target);
    while mailboxes.run_once(Lane::Mailboxes).await.unwrap() {}
    assert_eq!(target.access(ANNA), Some(AccountAccess::Blocked));
    lab.provision().await;
    assert_eq!(target.access(ANNA), Some(AccountAccess::Full));
    lab.check_blocked();
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_old_copy_of_a_suspended_domain_waits_and_of_a_deleted_one_goes() {
    let lab = Lab::new().await;
    lab.plan().await;
    let worker = lab.w.move_worker(&lab.servers, PATIENT);
    lab.until(&worker, "redirecting").await;
    // Suspended with everything on two servers. It opens switched off.
    lab.event(0).await;
    lab.until(&worker, "opened").await;
    lab.check().await;
    // The mailbox worker comes first: nothing opens before the domain is off.
    let target = lab.servers.engine(TARGET);
    let mailboxes = lab.w.mailbox_worker_on(TARGET, target);
    while mailboxes.run_once(Lane::Mailboxes).await.unwrap() {}
    lab.check_blocked();
    assert_eq!(target.has("example.com"), Some(false));
    lab.provision().await;
    lab.check_blocked();
    assert_eq!(target.access(ANNA), Some(AccountAccess::Full));
    assert_eq!(target.has("example.com"), Some(false));

    lab.name_leads_to("192.0.2.2").await;
    lab.w
        .sql("UPDATE infrastructure.mail_moves SET clean_at = now() WHERE clean_at IS NOT NULL")
        .await;
    lab.turn(&worker).await;
    assert_eq!(
        (lab.status().await.as_str(), lab.error().await),
        ("opened", None)
    );
    assert!(lab.servers.engine(SOURCE).account(ANNA).is_some());

    // Deleted long before the week is over: no reason to keep a copy.
    lab.w
        .sql("UPDATE infrastructure.mail_moves SET clean_at = now() + interval '5 days'")
        .await;
    // A person ordered it, so it does not wait for the clock either.
    lab.w.clock_jumps().await;
    lab.delete_domain().await;
    lab.until(&worker, "finished").await;
    for engine in lab.servers.engines.values() {
        assert_eq!(engine.has("example.com"), None);
        assert!(engine.accounts.lock().unwrap().is_empty());
    }
    assert!(!lab.servers.is_redirected("example.com"));
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_server_is_emptied_day_by_day() {
    let lab = Lab::new().await;
    for number in 0..4 {
        let domain = format!("d{number}.example");
        sqlx::query(
            "INSERT INTO mail.domains (id, customer_id, name, status, mail_node_id, engine_id,
                 mail_code, verified_at)
             SELECT $1, customer_id, $2, 'active', mail_node_id, 'e' || $2,
                    left(translate($2, '.', '') || 'abcdefghi', 10), now()
             FROM mail.domains WHERE name = 'example.com'",
        )
        .bind(Uuid::now_v7())
        .bind(&domain)
        .execute(&lab.w.root)
        .await
        .unwrap();
    }
    // One of them has no permanent names yet.
    lab.w
        .sql(
            "INSERT INTO mail.domain_dns_records
                 (domain_id, customer_id, purpose, name, value, state)
             SELECT d.id, d.customer_id, p.purpose, d.name,
                    CASE p.purpose WHEN 'mx' THEN '10 ' || d.mail_code || '.names.test'
                         ELSE 'v=spf1 include:_spf.names.test ~all' END, 'verified'
             FROM mail.domains d, (VALUES ('mx'), ('spf')) p(purpose)
             WHERE d.name IN ('d0.example', 'd1.example', 'd2.example')",
        )
        .await;
    let source: Uuid = lab
        .one("SELECT id FROM infrastructure.mail_nodes WHERE name = 'node01'")
        .await;
    let path = format!("/mail-nodes/{source}/drain");
    let body = json!({"mail_nodes": [lab.target], "close_at": after(48), "per_day": 2});
    lab.send("POST", &path, body.clone())
        .await
        .expect_error(409, "CONFLICT");
    lab.w
        .sql("UPDATE infrastructure.mail_nodes SET status = 'draining' WHERE name = 'node01'")
        .await;
    for (field, value) in [("per_day", json!(0)), ("mail_nodes", json!([source]))] {
        let mut wrong = body.clone();
        wrong[field] = value;
        lab.send("POST", &path, wrong)
            .await
            .expect_error(422, "VALIDATION_FAILED");
    }
    let drained = lab.send("POST", &path, body.clone()).await.expect(200);
    assert_eq!(drained.data()["planned"], 4);
    assert_eq!(drained.data()["more"], false);
    assert_eq!(drained.data()["left"][0]["name"], "d3.example");
    let days: Vec<i64> = sqlx::query_scalar(
        "SELECT count(*) FROM infrastructure.mail_moves GROUP BY close_at ORDER BY close_at",
    )
    .fetch_all(&lab.w.root)
    .await
    .unwrap();
    assert_eq!(days, [2, 2]);
    // Again: nothing twice.
    let again = lab.send("POST", &path, body).await.expect(200);
    assert_eq!(again.data()["planned"], 0);
}

/// The process itself, as `apps/move-worker` runs it.
#[tokio::test]
#[ignore = "needs services"]
async fn the_process_ends_by_itself_and_only_one_works() {
    let lab = Lab::new().await;
    lab.w.sql("DELETE FROM infrastructure.move_worker").await;
    let waits = Waits {
        idle: Duration::from_millis(20),
        alive: Duration::from_millis(50),
        retry: Duration::from_millis(50),
    };
    let run = |stay| {
        let worker = lab.w.move_worker(&lab.servers, PATIENT);
        tokio::spawn(resellermail_move_worker::work(worker, waits, stay))
    };
    let minute = Duration::from_secs(60);
    // The mail servers do not answer: nothing begins, and nothing ends.
    let down = MailError::Unavailable("down".into());
    lab.servers.fails.lock().unwrap().insert("tidy", down);
    let first = run(false);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!first.is_finished());
    lab.servers.fails.lock().unwrap().clear();
    // Nothing to do. Now the platform knows which servers it can move between.
    tokio::time::timeout(minute, first)
        .await
        .unwrap()
        .unwrap()
        .unwrap();

    let planned = lab.send("POST", "/mail-moves", lab.request(96)).await;
    let id = id_of(planned.expect(201).data());
    let path = format!("/mail-moves/{id}");
    let waits_for_worker = async || {
        let shown = lab.send("GET", &path, Value::Null).await.expect(200);
        shown.data()["waits_for_worker"].as_bool().unwrap()
    };
    assert!(!waits_for_worker().await, "it begins in two days");
    lab.w
        .sql("UPDATE infrastructure.mail_moves SET next_run_at = now()")
        .await;
    assert!(waits_for_worker().await);

    // Between two copies hours before the time it would end as well.
    lab.w
        .sql("UPDATE infrastructure.mail_moves SET close_at = now() + interval '5 minutes'")
        .await;
    let staying = run(true);
    lab.until_done(&waits_for_worker).await;
    let tidied = lab.servers.count("tidy");
    let second = run(false);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        lab.servers.count("tidy"),
        tidied,
        "the second one took away keys of the first"
    );
    assert!(!staying.is_finished() && !second.is_finished());
    // Killed. The second one takes over after two minutes of silence.
    staying.abort();
    let _ = staying.await;
    lab.w
        .sql(
            "UPDATE infrastructure.move_worker SET seen_at = now() - interval '3 minutes';
             UPDATE infrastructure.mail_moves SET leased_until = NULL",
        )
        .await;
    for _ in 0..600 {
        if lab.status().await == "opened" {
            break;
        }
        lab.w
            .sql(
                "UPDATE infrastructure.mail_moves SET close_at = now(), copied_at = now(),
                     next_run_at = now()
                 WHERE status = 'copying' AND copied_at IS NOT NULL;
                 UPDATE infrastructure.mail_moves SET next_run_at = now() WHERE failures = 0",
            )
            .await;
        lab.provision_gently().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(lab.status().await, "opened");
    // The old copy goes in a week: until then the process is not needed.
    tokio::time::timeout(minute, second)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!waits_for_worker().await);
    lab.name_leads_to("192.0.2.2").await;
    lab.w
        .sql("UPDATE infrastructure.mail_moves SET clean_at = now(), next_run_at = now()")
        .await;
    assert!(waits_for_worker().await);
    let last = run(false);
    tokio::time::timeout(minute, last)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(lab.status().await, "finished");
}

impl Lab {
    async fn until_done(&self, waiting: &impl AsyncFn() -> bool) {
        for _ in 0..200 {
            if !waiting().await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the worker gives no sign of life");
    }

    /// As in real life: leases of others stay.
    async fn provision_gently(&self) {
        // One at a time: together they would wait for the locks of the worker.
        for sql in [
            "UPDATE mail.domains SET next_run_at = now()",
            "UPDATE mail.mailboxes SET next_run_at = now()",
            "UPDATE mail.mail_forwarders SET next_run_at = now()",
        ] {
            self.w.sql(sql).await;
        }
        for (node, engine) in &self.servers.engines {
            self.w.provision_on(node, engine).await;
        }
    }
}
