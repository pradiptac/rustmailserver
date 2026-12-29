//! Imports of old mail as people manage them. What the worker does stands in the database.

use base64::{Engine, engine::general_purpose::STANDARD};
use resellermail_api::AppState;
use resellermail_crypto::Sealer;
use resellermail_mail_imports::{
    ImportError, Imports, NewImport, NewRow, Rows, Setup, password_context,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    domains::{admin_of, platform},
    mailboxes::call,
    matrix::active_domain,
    world::{ADMIN_PORTAL, BRANDS, Home, PORTAL, Reply, World, import_sealer},
};

const SECRET: &str = "old-mailbox-secret";

struct Place {
    w: World,
    customer: Uuid,
    domain: Uuid,
    name: String,
    token: String,
}

/// A customer of a reseller, with an active domain and these mailboxes.
async fn place(mailboxes: &[&str]) -> Place {
    let w = World::new().await;
    let node = w.check_node().await;
    let reseller = w.reseller(None).await;
    let customer = w.customer(Some(reseller)).await;
    let (domain, name) = domain(&w, customer, node, mailboxes).await;
    let token = admin_of(&w, customer).await;
    Place {
        w,
        customer,
        domain,
        name,
        token,
    }
}

async fn domain(w: &World, customer: Uuid, node: Uuid, mailboxes: &[&str]) -> (Uuid, String) {
    let domain = active_domain(w, customer, node).await;
    for name in mailboxes {
        sqlx::query(
            "INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes,
                 used_bytes, status, engine_id, applied_revision, next_run_at)
             VALUES (uuidv7(), $1, $2, $3, 1000, 100, 'active', $3, 1, now() + interval '1 day')",
        )
        .bind(customer)
        .bind(domain)
        .bind(name)
        .execute(&w.root)
        .await
        .unwrap();
    }
    let name = sqlx::query_scalar("SELECT name FROM mail.domains WHERE id = $1")
        .bind(domain)
        .fetch_one(&w.root)
        .await
        .unwrap();
    (domain, name)
}

fn rows(names: &[&str]) -> Value {
    let rows = names
        .iter()
        .map(|name| json!({"address": name, "password": SECRET}));
    rows.collect()
}

impl Place {
    async fn call(&self, method: &str, path: &str, body: Value) -> Reply {
        call(&self.w, &self.token, method, path, body).await
    }

    fn body(&self, names: &[&str]) -> Value {
        json!({"domain": self.domain, "provider": "google", "mailboxes": rows(names)})
    }

    async fn create(&self, names: &[&str]) -> Value {
        let reply = self.call("POST", "/imports", self.body(names)).await;
        reply.expect(202).data().clone()
    }

    async fn show(&self, id: &str) -> Value {
        let reply = self
            .call("GET", &format!("/imports/{id}"), Value::Null)
            .await;
        reply.expect(200).data().clone()
    }

    async fn act(&self, id: &str, action: &str, body: Value) -> Reply {
        self.call("POST", &format!("/imports/{id}/{action}"), body)
            .await
    }

    /// As the worker: `$1` is the import.
    async fn sql(&self, sql: &'static str, id: &str) {
        let id: Uuid = id.parse().unwrap();
        sqlx::query(sql)
            .bind(id)
            .execute(&self.w.root)
            .await
            .unwrap();
    }

    /// What the page of the domain knows of an import that still copies.
    async fn copying(&self) -> Value {
        let path = format!("/domains/{}", self.domain);
        let shown = self.call("GET", &path, Value::Null).await.expect(200);
        shown.data()["copying_import"].clone()
    }

    async fn value(&self, sql: &'static str, id: &str) -> Value {
        let id: Uuid = id.parse().unwrap();
        sqlx::query_scalar(sql)
            .bind(id)
            .fetch_one(&self.w.root)
            .await
            .unwrap()
    }

    /// The worker could sign in to all that have no problem.
    async fn checked(&self, id: &str) {
        self.sql(
            "UPDATE imports.mailboxes SET state = 'ready', checked_at = now(), found_messages = 10,
                 found_bytes = 500 WHERE job_id = $1 AND problem IS NULL",
            id,
        )
        .await;
    }
}

fn id(value: &Value) -> &str {
    value["id"].as_str().unwrap()
}

fn fields(reply: &Reply) -> Vec<&str> {
    let fields = reply.body["error"]["fields"].as_object().unwrap();
    fields.keys().map(String::as_str).collect()
}

#[tokio::test]
#[ignore = "needs services"]
async fn passwords_are_sealed_and_never_come_back() {
    let p = place(&["anna", "bob", "carl"]).await;
    let mut made = p.create(&["anna"]).await;
    assert_eq!(made["state"], "checking");
    assert_eq!(made["host"], "imap.gmail.com");
    assert_eq!(made["recent_mail"], "after_switch");
    assert_eq!(made["counts"]["checking"], 1);
    let anna = made["mailboxes"][0].take();
    assert_eq!(anna["address"], format!("anna@{}", p.name));
    assert_eq!(anna["source_user"], format!("anna@{}", p.name));
    assert_eq!(anna["has_password"], true);

    let csv = format!("Address;User;Password\nbob@{};bob.old;{SECRET}\n", p.name);
    let path = format!("/imports/{}/mailboxes", id(&made));
    let reply = p.call("POST", &path, json!({"csv": csv})).await.expect(202);
    assert_eq!(reply.data()["mailboxes"][1]["source_user"], "bob.old");
    let changed = json!({"password": format!("{SECRET}-new")});
    let one = format!("{path}/{}", id(&anna));
    let patched = p.call("PATCH", &one, changed).await.expect(202);

    let sealed: Vec<(Uuid, Vec<u8>)> =
        sqlx::query_as("SELECT id, password_sealed FROM imports.mailboxes ORDER BY id")
            .fetch_all(&p.w.root)
            .await
            .unwrap();
    let sealer = import_sealer();
    let open = |at: usize, of: usize| sealer.open(&password_context(sealed[of].0), &sealed[at].1);
    assert_eq!(open(0, 0).unwrap(), format!("{SECRET}-new").as_bytes());
    assert_eq!(open(1, 1).unwrap(), SECRET.as_bytes());
    // Not even somebody who can write to the database reads it in another place.
    assert!(open(0, 1).is_err());

    let shown = [
        reply.body.to_string(),
        patched.body.to_string(),
        p.show(id(&made)).await.to_string(),
        p.call("GET", "/audit-logs", Value::Null)
            .await
            .body
            .to_string(),
    ];
    for text in shown {
        assert!(!text.contains(SECRET), "{text}");
    }
    let audit = p.value(
        "SELECT jsonb_agg(action ORDER BY id) FROM audit.audit_logs
         WHERE resource_type = 'mail_import' AND resource_id = $1",
        id(&made),
    );
    assert_eq!(
        audit.await,
        json!([
            "mail_import.created",
            "mail_import.mailboxes_added",
            "mail_import.mailbox_changed"
        ])
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn all_rows_with_errors_are_named_and_nothing_is_stored() {
    let p = place(&["anna", "bob"]).await;
    let running = p.create(&["bob"]).await;
    let body = json!({"domain": p.domain, "provider": "imap",
    "server": {"protocol": "imap", "host": "mail.old.example", "port": 993},
    "mailboxes": [
        {"address": "anna", "password": "x"},
        {"address": "nobody", "password": "x"},
        {"address": "bob", "password": "x"},
        {"address": "anna", "password": "x"},
        {"address": "anna@other.example", "password": "x"},
        {"address": "carl"},
    ]});
    let reply = p.call("POST", "/imports", body.clone()).await;
    let reply = reply.expect_error(422, "VALIDATION_FAILED");
    assert_eq!(
        fields(&reply),
        [
            "2.address",
            "3.address",
            "4.address",
            "5.address",
            "6.password"
        ]
    );
    assert_eq!(
        p.w.count(
            "SELECT count(*) FROM imports.jobs WHERE customer_id = $1",
            p.customer
        )
        .await,
        1
    );

    // Everything else about the request.
    let with = |key: &str, value: Value| {
        let mut body = body.clone();
        body["mailboxes"] = rows(&["anna"]);
        body[key] = value;
        body
    };
    for (body, field) in [
        (with("provider", json!("nobody")), "provider"),
        (with("server", Value::Null), "server.host"),
        (
            with(
                "server",
                json!({"protocol": "imap", "host": "10.0.0.1", "port": 993}),
            ),
            "server.host",
        ),
        (
            with(
                "server",
                json!({"protocol": "imap", "host": "localhost", "port": 993}),
            ),
            "server.host",
        ),
        (
            with(
                "server",
                json!({"protocol": "imap", "host": "a.example", "port": 25}),
            ),
            "server.port",
        ),
        (
            with(
                "server",
                json!({"protocol": "pop3", "host": "a.example", "port": 995}),
            ),
            "server.protocol",
        ),
        (with("mailboxes", json!([])), "mailboxes"),
        (with("mailboxes", Value::Null), "mailboxes"),
        (with("csv", json!("address,password\nanna,x")), "csv"),
        (
            with("microsoft_tenant", json!(Uuid::nil())),
            "microsoft_tenant",
        ),
    ] {
        let reply = p.call("POST", "/imports", body).await;
        assert_eq!(fields(&reply.expect(422)), [field]);
    }
    // Whoever chose Google sends no password elsewhere.
    let mut body = p.body(&["anna"]);
    body["server"] = json!({"protocol": "imap", "host": "imap.evil.example", "port": 993});
    let reply = p.call("POST", "/imports", body).await;
    assert_eq!(fields(&reply.expect(422)), ["server.host"]);

    // A mailbox can have another import after the first, which looks twice.
    p.act(id(&running), "stop", Value::Null).await.expect(200);
    let second = p.create(&["bob"]).await;
    let careful = p.value(
        "SELECT to_jsonb(careful) FROM imports.mailboxes WHERE job_id = $1",
        id(&second),
    );
    assert_eq!(careful.await, true);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_repeated_request_makes_one_import() {
    let p = place(&["anna"]).await;
    let send = async |body: Value| {
        p.w.post("/api/v1/imports", body)
            .token(&p.token)
            .header("idempotency-key", "k1")
            .send()
            .await
            .expect(202)
            .data()["id"]
            .clone()
    };
    let (one, two) = tokio::join!(send(p.body(&["anna"])), send(p.body(&["anna"])));
    assert_eq!(one, two);
    assert_eq!(send(p.body(&["anna"])).await, one);
}

#[tokio::test]
#[ignore = "needs services"]
async fn domains_that_are_not_ready() {
    let p = place(&["anna"]).await;
    for (change, back) in [
        (
            "UPDATE mail.domains SET status = 'verified'",
            "UPDATE mail.domains SET status = 'active'",
        ),
        (
            "UPDATE mail.domains SET suspension_reason = 'abuse', suspension_rank = 0",
            "UPDATE mail.domains SET suspension_reason = NULL, suspension_rank = NULL",
        ),
        (
            "UPDATE mail.domains SET moving_since = now()",
            "UPDATE mail.domains SET moving_since = NULL",
        ),
    ] {
        p.w.sql(change).await;
        let reply = p.call("POST", "/imports", p.body(&["anna"])).await;
        reply.expect_error(409, "CONFLICT");
        p.w.sql(back).await;
    }
    // Its people cannot sign in then, but those of the reseller can.
    let platform = platform(&p.w).await;
    p.w.sql("UPDATE customer.customers SET status = 'suspended'")
        .await;
    call(&p.w, &platform, "POST", "/imports", p.body(&["anna"]))
        .await
        .expect_error(409, "CONFLICT");
}

#[tokio::test]
#[ignore = "needs services"]
async fn from_the_check_to_the_end() {
    let p = place(&["anna", "bob"]).await;
    assert_eq!(p.copying().await, Value::Null);
    let made = p.create(&["anna", "bob"]).await;
    let import = id(&made);
    let bob = id(&made["mailboxes"][1]);
    assert_eq!(p.copying().await, *import);
    let wrong = |reply: Reply| reply.expect_error(409, "CONFLICT");
    wrong(p.act(import, "start", json!({})).await);
    wrong(p.act(import, "finish", Value::Null).await);

    // Bob's password was refused.
    p.sql(
        "UPDATE imports.mailboxes SET problem = 'sign_in_refused', refused_at = now(), failures = 3,
             told_at = now(), next_run_at = 'infinity'
         WHERE job_id = $1 AND source_user LIKE 'bob@%'",
        import,
    )
    .await;
    p.checked(import).await;
    let shown = p.show(import).await;
    assert_eq!(shown["counts"]["ready"], 1);
    assert_eq!(shown["counts"]["problems"], 1);
    assert_eq!(shown["mailboxes"][0]["fits"], true);
    assert_eq!(shown["mailboxes"][1]["problem"], "sign_in_refused");
    p.sql(
        "UPDATE imports.mailboxes SET found_bytes = 5000 WHERE job_id = $1",
        import,
    )
    .await;
    assert_eq!(p.show(import).await["mailboxes"][0]["fits"], false);

    wrong(p.act(import, "start", json!({"mailboxes": "all"})).await);
    let started = p.act(import, "start", json!({})).await.expect(202);
    assert_eq!(started.data()["state"], "running");
    assert_eq!(started.data()["counts"]["running"], 1);
    assert_eq!(p.copying().await, *import);
    p.act(import, "start", json!({})).await.expect(202);
    // They did it themselves: no email.
    let emails = p.w.deliver().await;
    assert!(
        emails
            .iter()
            .all(|email| !email.subject.contains("Old mail"))
    );

    // Everything of the others is here; then Bob's new password comes.
    p.sql(
        "UPDATE imports.jobs SET state = 'waiting_for_mx' WHERE id = $1",
        import,
    )
    .await;
    // Now the MX record is to be changed.
    assert_eq!(p.copying().await, Value::Null);
    let path = format!("/imports/{import}/mailboxes/{bob}");
    p.call("PATCH", &path, json!({})).await.expect(422);
    let new = json!({"password": "right", "source_user": "bob.old"});
    let changed = p.call("PATCH", &path, new).await.expect(202);
    // Never seen before: looked at first, although the import has started.
    assert_eq!(changed.data()["state"], "checking");
    assert_eq!(changed.data()["problem"], Value::Null);
    assert_eq!(p.show(import).await["state"], "running");
    let row = p.value(
        "SELECT jsonb_build_array(failures, told_at, refused_at, next_run_at <= now())
         FROM imports.mailboxes WHERE id = $1",
        bob,
    );
    assert_eq!(row.await, json!([0, null, null, true]));

    // The noted messages are those of this old mailbox.
    p.sql(
        "INSERT INTO imports.folders (import_mailbox_id, customer_id, name, path, generation)
         SELECT id, customer_id, 'INBOX', '{Inbox}', 1 FROM imports.mailboxes WHERE id = $1",
        bob,
    )
    .await;
    wrong(
        p.call("PATCH", &path, json!({"source_user": "other"}))
            .await,
    );
    p.sql(
        "UPDATE imports.mailboxes SET checked_at = now() WHERE id = $1",
        bob,
    )
    .await;
    let same = json!({"source_user": "bob.old", "password": "x"});
    let changed = p.call("PATCH", &path, same).await.expect(202);
    assert_eq!(changed.data()["state"], "running");

    // Our MX record was seen: two weeks more.
    p.sql(
        "UPDATE imports.jobs SET switched_at = now() WHERE id = $1",
        import,
    )
    .await;
    assert!(p.show(import).await["ends_at"].is_string());
    assert_eq!(p.copying().await, Value::Null);
    let last = p.act(import, "finish", Value::Null).await.expect(202);
    assert_eq!(last.data()["state"], "finishing");
    p.act(import, "finish", Value::Null).await.expect(202);
    let more = json!({"mailboxes": rows(&["anna"])});
    wrong(p.act(import, "mailboxes", more.clone()).await);

    let stopped = p.act(import, "stop", Value::Null).await.expect(200);
    assert_eq!(stopped.data()["state"], "stopped");
    assert_eq!(stopped.data()["ends_at"], Value::Null);
    p.act(import, "stop", Value::Null).await.expect(200);
    let left = p.value(
        "SELECT to_jsonb(count(*)) FROM imports.mailboxes
         WHERE job_id = $1 AND (password_sealed IS NOT NULL OR ended_at IS NULL)",
        import,
    );
    assert_eq!(left.await, 0);
    for (action, body) in [
        ("start", json!({})),
        ("finish", Value::Null),
        ("check", Value::Null),
        ("mailboxes", more),
    ] {
        wrong(p.act(import, action, body).await);
    }
    wrong(p.call("PATCH", &path, json!({"password": "x"})).await);
}

#[tokio::test]
#[ignore = "needs services"]
async fn checking_again_and_taking_mailboxes_out() {
    let p = place(&["anna", "bob"]).await;
    let made = p.create(&["anna", "bob"]).await;
    let import = id(&made);
    // Without a password nothing can be tried.
    p.sql(
        "UPDATE imports.mailboxes SET problem = 'unreachable', next_run_at = 'infinity',
             password_sealed = CASE WHEN source_user LIKE 'anna@%' THEN password_sealed END
         WHERE job_id = $1",
        import,
    )
    .await;
    p.act(import, "check", Value::Null).await.expect(202);
    let shown = p.show(import).await;
    assert_eq!(shown["mailboxes"][0]["problem"], Value::Null);
    assert_eq!(shown["mailboxes"][1]["problem"], "unreachable");
    assert_eq!(shown["mailboxes"][1]["has_password"], false);

    // Somebody else's import does not lead to the mailboxes of this one.
    let other = p.create_in_other_domain().await;
    let foreign = format!("/imports/{other}/mailboxes/{}", id(&made["mailboxes"][0]));
    p.call("DELETE", &foreign, Value::Null)
        .await
        .expect_error(404, "NOT_FOUND");
    p.call("PATCH", &foreign, json!({"password": "x"}))
        .await
        .expect_error(404, "NOT_FOUND");

    for (at, state) in [(0, "checking"), (1, "stopped")] {
        let path = format!("/imports/{import}/mailboxes/{}", id(&made["mailboxes"][at]));
        let gone = p.call("DELETE", &path, Value::Null).await.expect(200);
        assert_eq!(gone.data()["state"], "stopped");
        assert_eq!(gone.data()["has_password"], false);
        assert_eq!(p.show(import).await["state"], state);
        p.call("DELETE", &path, Value::Null).await.expect(200);
    }
}

/// However often it is changed: 60 days after the first one all of them are over, unless we asked
/// for a new one.
#[tokio::test]
#[ignore = "needs services"]
async fn a_new_password_does_not_make_the_time_longer() {
    let p = place(&["anna"]).await;
    let made = p.create(&["anna"]).await;
    let import = id(&made);
    let one = format!("/imports/{import}/mailboxes/{}", id(&made["mailboxes"][0]));
    p.sql(
        "UPDATE imports.mailboxes SET password_at = now() - interval '52 days' WHERE job_id = $1",
        import,
    )
    .await;
    let change = json!({"password": "another"});
    p.call("PATCH", &one, change.clone()).await.expect(202);
    let old = "SELECT count(*) FROM imports.mailboxes
               WHERE customer_id = $1 AND password_at < now() - interval '51 days'";
    assert_eq!(p.w.count(old, p.customer).await, 1);
    p.sql(
        "UPDATE imports.mailboxes SET password_at = now() - interval '61 days' WHERE job_id = $1",
        import,
    )
    .await;
    // Then we ask for it, and the import goes on with a new one.
    let changed = p.call("PATCH", &one, change).await.expect(202);
    let until = changed.data()["password_until"].as_str().unwrap();
    let format = &time::format_description::well_known::Rfc3339;
    let until = time::OffsetDateTime::parse(until, format).unwrap();
    let days = (until - time::OffsetDateTime::now_utc()).whole_hours();
    assert!((59 * 24..=60 * 24).contains(&days), "{days}");
}

impl Place {
    async fn create_in_other_domain(&self) -> String {
        let node = self.w.check_node().await;
        let (domain, _) = domain(&self.w, self.customer, node, &["anna"]).await;
        let mut body = self.body(&["anna"]);
        body["domain"] = json!(domain);
        let reply = self.call("POST", "/imports", body).await.expect(202);
        id(reply.data()).to_owned()
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn customers_are_told_when_somebody_else_starts() {
    let p = place(&["anna"]).await;
    let platform = platform(&p.w).await;
    let made = call(&p.w, &platform, "POST", "/imports", p.body(&["anna"])).await;
    let made = made.expect(202).data().clone();
    p.checked(id(&made)).await;
    p.w.deliver().await;
    let start = format!("/imports/{}/start", id(&made));
    call(&p.w, &platform, "POST", &start, json!({}))
        .await
        .expect(202);
    let emails = p.w.deliver().await;
    let told: Vec<_> = emails
        .iter()
        .filter(|email| email.subject == format!("Old mail for {} is being brought along", p.name))
        .collect();
    assert_eq!(told.len(), 1);
    // And whoever is told sees who it was.
    let log = p.call("GET", "/audit-logs", Value::Null).await.expect(200);
    assert!(log.body.to_string().contains("mail_import.started"));
}

#[tokio::test]
#[ignore = "needs services"]
async fn failures_page_by_page_without_subjects() {
    let p = place(&["anna", "bob"]).await;
    let made = p.create(&["anna", "bob"]).await;
    let import = id(&made);
    p.sql(
        "WITH f AS (INSERT INTO imports.folders
                 (import_mailbox_id, customer_id, name, path, generation)
             SELECT id, customer_id, 'P/2024', '{Projects,2024}', 1 FROM imports.mailboxes
             WHERE job_id = $1 RETURNING *)
         INSERT INTO imports.failures (folder_id, message, import_mailbox_id, customer_id, sent_at,
             bytes, kind)
         SELECT f.id, n, f.import_mailbox_id, f.customer_id, now(), n,
                CASE n WHEN 1 THEN 'refused' ELSE 'unreadable' END
         FROM f CROSS JOIN generate_series(1, 2) n",
        import,
    )
    .await;
    let path = format!("/imports/{import}/failures");
    let first = p
        .call("GET", &format!("{path}?limit=3"), Value::Null)
        .await
        .expect(200);
    assert_eq!(first.data().as_array().unwrap().len(), 3);
    assert_eq!(first.data()[0]["folder"], json!(["Projects", "2024"]));
    let shown = first.data().to_string();
    assert!(shown.contains("unreadable") && shown.contains("refused"));
    let next = first.body["page"]["next_cursor"].as_str().unwrap();
    let last = p
        .call("GET", &format!("{path}?limit=3&cursor={next}"), Value::Null)
        .await
        .expect(200);
    assert_eq!(last.data().as_array().unwrap().len(), 1);
    assert_eq!(last.body["page"]["next_cursor"], Value::Null);
    let bob = made["mailboxes"][1]["mailbox"].as_str().unwrap();
    let of_bob = p
        .call("GET", &format!("{path}?mailbox={bob}"), Value::Null)
        .await
        .expect(200);
    assert_eq!(of_bob.data().as_array().unwrap().len(), 2);
    assert!(
        of_bob
            .data()
            .as_array()
            .unwrap()
            .iter()
            .all(|one| one["mailbox"] == bob)
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_platform_pauses_all_imports() {
    let p = place(&["anna"]).await;
    let platform = platform(&p.w).await;
    let made = p.create(&["anna"]).await;
    let import = id(&made);
    assert_eq!(made["platform_stopped"], false);
    for (method, body) in [
        ("GET", Value::Null),
        ("PUT", json!({"stopped": true, "reason": "R"})),
    ] {
        p.call(method, "/import-switch", body)
            .await
            .expect_error(403, "FORBIDDEN");
    }
    let switch = async |body| call(&p.w, &platform, "PUT", "/import-switch", body).await;
    switch(json!({"stopped": true})).await.expect(422);
    let reason = "Somebody searches through us";
    let stopped = switch(json!({"stopped": true, "reason": reason}))
        .await
        .expect(200);
    assert_eq!(stopped.data()["reason"], reason);
    assert_eq!(stopped.data()["worker_runs"], false);
    let shown = p.show(import).await;
    assert_eq!(shown["platform_stopped"], true);
    assert!(!shown.to_string().contains(reason));
    let log = p.call("GET", "/audit-logs", Value::Null).await;
    assert!(!log.body.to_string().contains(reason));

    p.w.sql("INSERT INTO imports.worker (instance, seen_at, nodes) VALUES (uuidv7(), now(), '{}')")
        .await;
    let going = switch(json!({"stopped": false})).await.expect(200);
    assert_eq!(going.data()["stopped"], false);
    assert_eq!(going.data()["reason"], Value::Null);
    assert_eq!(going.data()["worker_runs"], true);
    let entries = p.value(
        "SELECT jsonb_agg(action ORDER BY id) FROM audit.audit_logs
         WHERE action LIKE 'mail_imports.%' AND $1::uuid IS NOT NULL",
        import,
    );
    assert_eq!(
        entries.await,
        json!(["mail_imports.halted", "mail_imports.resumed"])
    );

    // The page of a mail server shows what is open there.
    let node = p.w.check_node().await;
    let path = format!("/mail-nodes/{node}/imports");
    let open = async || {
        call(&p.w, &platform, "GET", &path, Value::Null)
            .await
            .expect(200)
            .data()
            .clone()
    };
    assert_eq!(open().await[0]["id"], import);
    p.act(import, "stop", Value::Null).await.expect(200);
    assert_eq!(open().await, json!([]));
}

fn state_in(url: &Value) -> String {
    let url = url.as_str().unwrap();
    let state = url.split("state=").nth(1).unwrap();
    state.split('&').next().unwrap().to_owned()
}

async fn came_back(w: &World, query: &str) -> String {
    let path = format!("/api/v1/microsoft/consented?{query}");
    let reply = w.get(&path).send().await.expect(303);
    reply.headers["location"].to_str().unwrap().to_owned()
}

#[tokio::test]
#[ignore = "needs services"]
async fn microsoft_is_asked_once_and_only_own_domains_are_read() {
    let p = place(&["anna"]).await;
    let company = Uuid::now_v7();
    let mut body = p.body(&["anna"]);
    body["provider"] = json!("microsoft");
    body["mailboxes"] = json!([{"address": "anna"}]);
    let first = p
        .call("POST", "/imports", body.clone())
        .await
        .expect_error(409, "CONFLICT");
    assert!(
        first
            .body
            .to_string()
            .contains("Accept the app at Microsoft first")
    );

    let ask = async || {
        p.call("POST", "/microsoft-tenants/consent", json!({}))
            .await
            .expect(201)
            .data()["url"]
            .clone()
    };
    let url = ask().await;
    let text = url.as_str().unwrap();
    assert!(text.starts_with("https://login.microsoftonline.com/organizations/v2.0/adminconsent?"));
    assert!(
        text.contains("https%3A%2F%2Fportal.test%2Fapi%2Fv1%2Fmicrosoft%2Fconsented"),
        "{text}"
    );

    // Refused there; then the same link again.
    let state = state_in(&url);
    let refused = format!("state={state}&error=access_denied&tenant={company}&admin_consent=True");
    assert_eq!(
        came_back(&p.w, &refused).await,
        format!("{PORTAL}/imports?microsoft=refused")
    );
    let accepted = |state: &str| format!("state={state}&tenant={company}&admin_consent=True");
    assert_eq!(
        came_back(&p.w, &accepted(&state)).await,
        format!("{PORTAL}/imports?microsoft=expired")
    );
    for query in ["", "state=x", "tenant=1&admin_consent=True"] {
        assert_eq!(
            came_back(&p.w, query).await,
            format!("{PORTAL}/imports?microsoft=expired")
        );
    }
    // Too late.
    let state = state_in(&ask().await);
    p.w.sql("UPDATE imports.microsoft_consents SET expires_at = now()")
        .await;
    assert_eq!(
        came_back(&p.w, &accepted(&state)).await,
        format!("{PORTAL}/imports?microsoft=expired")
    );
    // No number of a company.
    let state = state_in(&ask().await);
    let odd = format!("state={state}&tenant=https://evil.example&admin_consent=True");
    assert_eq!(
        came_back(&p.w, &odd).await,
        format!("{PORTAL}/imports?microsoft=refused")
    );
    assert_eq!(
        p.w.count(
            "SELECT count(*) FROM imports.microsoft_tenants WHERE customer_id = $1",
            p.customer
        )
        .await,
        0
    );

    let state = state_in(&ask().await);
    let stored =
        p.w.count(
            "SELECT count(*) FROM imports.microsoft_consents WHERE customer_id = $1",
            p.customer,
        )
        .await;
    assert_eq!(stored, 1);
    assert_eq!(
        came_back(&p.w, &accepted(&state)).await,
        format!("{PORTAL}/imports?microsoft=connected")
    );
    let tenants = p
        .call("GET", "/microsoft-tenants", Value::Null)
        .await
        .expect(200);
    assert_eq!(tenants.data()[0]["tenant"], json!(company));

    // The number could be that of a foreign company, so its addresses are refused.
    for user in [
        "boss@victim.example",
        "boss@victim.example@d.example",
        "boss",
    ] {
        let mut foreign = body.clone();
        foreign["mailboxes"][0]["source_user"] = json!(user);
        let reply = p.call("POST", "/imports", foreign).await.expect(422);
        assert_eq!(fields(&reply), ["1.source_user"], "{user}");
    }
    let mut with_password = body.clone();
    with_password["mailboxes"] = rows(&["anna"]);
    let reply = p.call("POST", "/imports", with_password).await.expect(422);
    assert_eq!(fields(&reply), ["1.password"]);

    let made = p
        .call("POST", "/imports", body)
        .await
        .expect(202)
        .data()
        .clone();
    assert_eq!(made["microsoft_tenant"], tenants.data()[0]["id"]);
    let anna = format!(
        "/imports/{}/mailboxes/{}",
        id(&made),
        id(&made["mailboxes"][0])
    );
    let reply = p
        .call(
            "PATCH",
            &anna,
            json!({"source_user": "boss@victim.example"}),
        )
        .await;
    assert_eq!(fields(&reply.expect(422)), ["source_user"]);

    let tenant = format!("/microsoft-tenants/{}", id(&tenants.data()[0]));
    let commands = p
        .call(
            "GET",
            &format!("{tenant}/commands?import={}", id(&made)),
            Value::Null,
        )
        .await;
    let commands = commands.expect(200).data()["commands"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(commands.contains(&format!("anna@{}", p.name)), "{commands}");
    let other = p.create_in_other_domain().await;
    p.call(
        "GET",
        &format!("{tenant}/commands?import={other}"),
        Value::Null,
    )
    .await
    .expect(404);

    p.call("DELETE", &tenant, Value::Null)
        .await
        .expect_error(409, "CONFLICT");
    p.act(id(&made), "stop", Value::Null).await.expect(200);
    p.call("DELETE", &tenant, Value::Null).await.expect(204);
    assert_eq!(p.show(id(&made)).await["microsoft_tenant"], Value::Null);
}

#[tokio::test]
#[ignore = "needs services"]
async fn microsoft_leads_back_to_the_portal_of_whoever_asked() {
    let p = place(&["anna"]).await;
    let platform = platform(&p.w).await;
    let ask = async |token: &str, body: Value| {
        call(&p.w, token, "POST", "/microsoft-tenants/consent", body).await
    };
    ask(&platform, json!({})).await.expect(422);
    let asked = ask(&platform, json!({"customer": p.customer}))
        .await
        .expect(201);
    let state = state_in(&asked.data()["url"]);
    let query = format!("state={state}&tenant={}&admin_consent=True", Uuid::now_v7());
    assert_eq!(
        came_back(&p.w, &query).await,
        format!("{ADMIN_PORTAL}/imports?microsoft=connected")
    );
    // The brand of the customer's reseller.
    p.w.sql(
        "WITH home AS (SELECT DISTINCT reseller_id FROM customer.customers
                       WHERE reseller_id IS NOT NULL),
              brand AS (INSERT INTO reseller.brands (reseller_id, name, name_key, color)
                        SELECT reseller_id, 'Brand', 'brand', '#123456' FROM home)
         INSERT INTO reseller.subdomains (name, name_key, reseller_id, current)
         SELECT 'brand', 'brand', reseller_id, true FROM home",
    )
    .await;
    let state = state_in(&ask(&p.token, json!({})).await.expect(201).data()["url"]);
    let query = format!("state={state}&tenant={}&admin_consent=true", Uuid::now_v7());
    assert_eq!(
        came_back(&p.w, &query).await,
        format!("https://brand.{BRANDS}/imports?microsoft=connected")
    );
    // Two companies: which one?
    let mut body = p.body(&["anna"]);
    body["provider"] = json!("microsoft");
    body["mailboxes"] = json!([{"address": "anna"}]);
    let reply = p.call("POST", "/imports", body.clone()).await.expect(422);
    assert_eq!(fields(&reply), ["microsoft_tenant"]);
    let tenants = p
        .call("GET", "/microsoft-tenants", Value::Null)
        .await
        .expect(200);
    body["microsoft_tenant"] = tenants.data()[1]["id"].clone();
    p.call("POST", "/imports", body).await.expect(202);
}

#[tokio::test]
#[ignore = "needs services"]
async fn providers_say_what_to_do() {
    let p = place(&[]).await;
    let list = p
        .call("GET", "/import-providers", Value::Null)
        .await
        .expect(200);
    let list = list.data().as_array().unwrap();
    let one = |id: &str| list.iter().find(|one| one["id"] == id).unwrap();
    assert_eq!(list.len(), 17);
    assert_eq!(one("google")["sign_in"], "app_password");
    assert_eq!(one("google")["servers"][0]["host"], "imap.gmail.com");
    assert_eq!(one("microsoft")["available"], true);
    let ports = |id: &str| -> Vec<u64> {
        assert_eq!(one(id)["enter_server"], true);
        let servers = one(id)["servers"].as_array().unwrap();
        assert!(servers.iter().all(|server| server["host"].is_null()));
        servers
            .iter()
            .map(|server| server["port"].as_u64().unwrap())
            .collect()
    };
    assert_eq!(ports("imap"), [993, 143]);
    assert_eq!(ports("pop3"), [995, 110]);
    assert_eq!(ports("cpanel"), [993, 143, 995, 110]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_new_key_seals_old_passwords_again() {
    let p = place(&["anna"]).await;
    let made = p.create(&["anna"]).await;
    let AppState { auth, .. } = &p.w.state;
    let with = |keys: &str| {
        let sealer = Sealer::new(&keys.into()).unwrap();
        let setup = Setup {
            sealer,
            microsoft: None,
        };
        Imports::new(std::sync::Arc::clone(auth), Some(setup))
    };
    // As in `world::import_sealer`, and a new one in front.
    let old = format!("i:{}", STANDARD.encode([5; 32]));
    let new = format!("n:{}", STANDARD.encode([9; 32]));
    let lost = with(&new);
    assert_eq!(lost.renew_encryption().await.unwrap().unreadable, 1);
    let missing = lost.missing_keys().await.unwrap();
    assert_eq!(
        missing.into_iter().collect::<Vec<_>>(),
        [(Some("i".to_owned()), 1)]
    );
    let both = with(&format!("{new},{old}"));
    assert_eq!(both.renew_encryption().await.unwrap().renewed, 1);
    assert_eq!(both.renew_encryption().await.unwrap().renewed, 0);
    assert!(with(&new).missing_keys().await.unwrap().is_empty());
    let id: Uuid = id(&made["mailboxes"][0]).parse().unwrap();
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT password_sealed FROM imports.mailboxes")
        .fetch_one(&p.w.root)
        .await
        .unwrap();
    let opened = Sealer::new(&new.into())
        .unwrap()
        .open(&password_context(id), &sealed);
    assert_eq!(opened.unwrap(), SECRET.as_bytes());
}

#[tokio::test]
#[ignore = "needs services"]
async fn without_keys_old_imports_can_be_read_and_stopped() {
    let p = place(&["anna"]).await;
    let made = p.create(&["anna"]).await;
    let user = p.w.user(Home::Customer(p.customer), "CUSTOMER_ADMIN").await;
    let token = p.w.sign_in(&user).await;
    let auth = &p.w.state.auth;
    let actor = auth.authenticate(&token, None).await.unwrap().unwrap();
    let imports = Imports::new(std::sync::Arc::clone(auth), None);
    let client = resellermail_core::Client {
        ip: p.w.ip,
        request_id: None,
        user_agent: String::new(),
    };
    let new = NewImport {
        domain: p.domain,
        provider: "google".into(),
        server: None,
        microsoft_tenant: None,
        recent_mail: Default::default(),
        include_junk: false,
        include_trash: false,
        pop3_read: true,
        rows: Rows::List(vec![NewRow {
            address: "anna".into(),
            source_user: None,
            password: Some(SECRET.into()),
        }]),
    };
    let refused = imports.create(&actor, new, None, &client).await;
    assert!(matches!(refused, Err(ImportError::Off(_))));
    let id = id(&made).parse().unwrap();
    imports.get(&actor, id).await.unwrap();
    imports.stop(&actor, id, &client).await.unwrap();
}

fn own_server(host: &str, port: u16, protocol: &str) -> Value {
    json!({"server": {"protocol": protocol, "host": host, "port": port}})
}

/// Found in the review of use: a wrong name meant to make the import anew.
#[tokio::test]
#[ignore = "needs services"]
async fn the_server_can_be_corrected_until_a_sign_in_worked() {
    let p = place(&["anna", "bob"]).await;
    let mut body = p.body(&["anna"]);
    body["provider"] = json!("imap");
    body["server"] = own_server("imap.wrong.example", 993, "imap")["server"].clone();
    let made = p.call("POST", "/imports", body).await.expect(202);
    let made = made.data().clone();
    let import = id(&made);
    // A colleague adds another one.
    let colleague = admin_of(&p.w, p.customer).await;
    let more = json!({"mailboxes": rows(&["bob"])});
    let path = format!("/imports/{import}");
    let added = format!("{path}/mailboxes");
    let added = call(&p.w, &colleague, "POST", &added, more).await;
    added.expect(202);
    p.sql(
        "UPDATE imports.mailboxes SET problem = 'sign_in_refused', refused_at = now(), failures = 3,
             next_run_at = now() + interval '1 day' WHERE job_id = $1",
        import,
    )
    .await;

    for (body, field) in [
        (own_server("10.0.0.1", 993, "imap"), "server.host"),
        (own_server("imap.right.example", 25, "imap"), "server.port"),
        (own_server("imap.right.example", 995, "imap"), "server.port"),
    ] {
        assert_eq!(
            fields(&p.call("PATCH", &path, body).await.expect(422)),
            [field]
        );
    }
    // Another port of the same server: everybody's password stays.
    let same = own_server("imap.wrong.example", 143, "imap");
    let changed = p.call("PATCH", &path, same).await.expect(202);
    assert_eq!(changed.data()["port"], 143);
    for one in changed.data()["mailboxes"].as_array().unwrap() {
        assert_eq!(one["has_password"], true);
        assert_eq!(one["state"], "checking");
        assert_eq!(one["problem"], Value::Null);
    }
    // Another server and kind: only the own password goes there.
    let other = own_server("https://pop.right.example:995/", 110, "pop3");
    let changed = p.call("PATCH", &path, other.clone()).await.expect(202);
    let shown = changed.data();
    assert_eq!(shown["host"], "pop.right.example");
    assert_eq!(shown["port"], 995);
    assert_eq!(shown["provider"], "pop3");
    assert_eq!(shown["mailboxes"][0]["has_password"], true);
    assert_eq!(shown["mailboxes"][0]["problem"], Value::Null);
    assert_eq!(shown["mailboxes"][1]["has_password"], false);
    assert_eq!(shown["mailboxes"][1]["problem"], "password_other_server");
    let audit = p.value(
        "SELECT detail FROM audit.audit_logs WHERE action = 'mail_import.server_changed'
           AND resource_id = $1 ORDER BY id DESC LIMIT 1",
        import,
    );
    let audit = audit.await;
    assert_eq!(audit["after"], "pop3 pop.right.example:995");
    assert_eq!(audit["passwords_to_enter"], 1);
    // The same once more changes nothing.
    p.call("PATCH", &path, other).await.expect(202);

    // Now it is known to be the right one.
    p.sql(
        "UPDATE imports.mailboxes SET state = 'ready', checked_at = now() WHERE job_id = $1",
        import,
    )
    .await;
    let elsewhere = own_server("imap.evil.example", 993, "imap");
    let reply = p.call("PATCH", &path, elsewhere).await;
    reply.expect_error(409, "CONFLICT");
}

#[tokio::test]
#[ignore = "needs services"]
async fn servers_of_a_provider_stay_with_it() {
    let p = place(&["anna"]).await;
    let made = p.create(&["anna"]).await;
    let path = format!("/imports/{}", id(&made));
    let evil = own_server("imap.evil.example", 993, "imap");
    let reply = p.call("PATCH", &path, evil).await;
    assert_eq!(fields(&reply.expect(422)), ["server.host"]);
    let pop3 = own_server("pop.gmail.com", 995, "pop3");
    let changed = p.call("PATCH", &path, pop3).await.expect(202);
    assert_eq!(changed.data()["provider"], "google");
    assert_eq!(changed.data()["protocol"], "pop3");
    // A second import says what to do.
    let reply = p.call("POST", "/imports", p.body(&["anna"])).await;
    let text = reply.expect(422).body.to_string();
    assert!(text.contains("Open that one"), "{text}");
}
