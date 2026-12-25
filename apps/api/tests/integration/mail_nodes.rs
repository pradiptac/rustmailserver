//! Health of the mail server, the monitoring worker and the mail queue.

use std::{sync::Arc, time::Duration};

use resellermail_mail_engine::{
    DeliveryStatus, MailError, MailQueue, QueuedMessage, QueuedMessageId, QueuedRecipient,
};
use resellermail_monitoring_worker::{Pace, work};
use resellermail_nodes::{Node, check, clean_up};
use resellermail_rbac::Db;
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use time::macros::datetime;
use uuid::Uuid;

use crate::world::{Home, NODE, World};

async fn admin(w: &World) -> String {
    let user = w.user(Home::Platform, "SUPER_ADMIN").await;
    w.sign_in(&user).await
}

fn unavailable() -> MailError {
    MailError::Unavailable("connection refused by 10.9.8.7".into())
}

/// The node as the API shows it; list and single node must agree.
async fn shown(w: &World, token: &str, id: Uuid) -> Value {
    let path = format!("/api/v1/mail-nodes/{id}");
    let one = w.get(&path).token(token).send().await.expect(200);
    let all = w.get("/api/v1/mail-nodes").token(token).send().await;
    assert_eq!(all.expect(200).data(), &json!([one.data()]));
    one.data().clone()
}

/// Lets time pass for all stored checks.
async fn age(w: &World, seconds: i32) {
    sqlx::query(
        "UPDATE monitoring.mail_node_checks SET checked_at = checked_at - make_interval(secs => $1)",
    )
    .bind(f64::from(seconds))
    .execute(&w.root)
    .await
    .unwrap();
}

async fn checks(w: &World) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM monitoring.mail_node_checks")
        .fetch_one(&w.root)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "needs services"]
async fn three_failures_in_a_row_mean_down_and_one_success_means_up() {
    let w = World::new().await;
    let token = admin(&w).await;
    *w.queue.waiting.lock().unwrap() = vec![message("a1"), message("a2")];
    let id = w.check_node().await;
    let node = shown(&w, &token, id).await;
    assert_eq!(node["name"], NODE);
    assert_eq!(node["hostname"], "mail.test");
    assert_eq!(node["state"], "up");
    assert_eq!(node["down_since"], Value::Null);
    assert_eq!(node["last_check"]["reachable"], true);
    assert_eq!(node["last_check"]["queue_length"], 2);
    assert!(node["last_check"]["response_ms"].is_number());
    assert_eq!(node["last_check"]["error"], Value::Null);

    *w.queue.fails.lock().unwrap() = Some(unavailable());
    let mut first = Value::Null;
    for (failures, state) in [(1, "up"), (2, "up"), (3, "down"), (4, "down")] {
        age(&w, 20).await;
        w.check_node().await;
        let node = shown(&w, &token, id).await;
        assert_eq!(node["state"], state, "after {failures}");
        let last = &node["last_check"];
        assert_eq!(last["reachable"], false);
        assert_eq!(last["error"], "unavailable");
        assert_eq!(last["response_ms"], Value::Null);
        assert_eq!(last["queue_length"], Value::Null);
        assert!(!node.to_string().contains("10.9.8.7"), "{node}");
        first = node["down_since"].clone();
        assert_eq!(first.is_null(), state == "up");
    }
    let expected: time::OffsetDateTime = sqlx::query_scalar(
        "SELECT min(checked_at) FROM monitoring.mail_node_checks WHERE NOT reachable",
    )
    .fetch_one(&w.root)
    .await
    .unwrap();
    let format = &time::format_description::well_known::Rfc3339;
    let first = time::OffsetDateTime::parse(first.as_str().unwrap(), format).unwrap();
    assert_eq!(first, expected);

    *w.queue.fails.lock().unwrap() = None;
    w.check_node().await;
    let node = shown(&w, &token, id).await;
    assert_eq!(
        (&node["state"], &node["down_since"]),
        (&json!("up"), &Value::Null)
    );

    // Failures that a success interrupts are not in a row.
    *w.queue.fails.lock().unwrap() = Some(MailError::Unauthorized);
    w.check_node().await;
    w.check_node().await;
    let node = shown(&w, &token, id).await;
    assert_eq!(node["state"], "up");
    assert_eq!(node["last_check"]["error"], "unauthorized");
}

/// A clock that was ahead for a while: what was checked with it stayed the last check for years.
#[tokio::test]
#[ignore = "needs services"]
async fn checks_from_the_future_do_not_hide_that_a_server_is_down() {
    let w = World::new().await;
    let token = admin(&w).await;
    let id = w.check_node().await;
    w.sql("UPDATE monitoring.mail_node_checks SET checked_at = now() + interval '2 years'")
        .await;
    w.sql("INSERT INTO monitoring.mail_node_checks (mail_node_id, checked_at, reachable, response_ms, queue_length)
           SELECT mail_node_id, checked_at - n * interval '30 seconds', true, 1, 0
           FROM monitoring.mail_node_checks, generate_series(1, 5) n")
        .await;
    *w.queue.fails.lock().unwrap() = Some(unavailable());
    for _ in 0..3 {
        age(&w, 20).await;
        w.check_node().await;
    }
    assert!(w.look_at_clock().await);
    let node = shown(&w, &token, id).await;
    assert_eq!(node["state"], "down");
    assert_eq!(node["last_check"]["reachable"], false);
    let failing = "SELECT count(*) FROM infrastructure.mail_node_usage WHERE id = $1 AND failing";
    assert_eq!(w.count(failing, id).await, 1, "what the alarm reads");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_node_that_nobody_checks_is_unknown() {
    let w = World::new().await;
    let token = admin(&w).await;
    let empty = w.get("/api/v1/mail-nodes").token(&token).send().await;
    assert_eq!(empty.expect(200).data(), &json!([]));

    let id = w.check_node().await;
    age(&w, 100).await;
    assert_eq!(shown(&w, &token, id).await["state"], "up");
    age(&w, 30).await;
    let node = shown(&w, &token, id).await;
    assert_eq!(node["state"], "unknown");
    assert_eq!(node["last_check"]["reachable"], true);

    // Also when it was down before.
    *w.queue.fails.lock().unwrap() = Some(unavailable());
    for _ in 0..3 {
        w.check_node().await;
    }
    assert_eq!(shown(&w, &token, id).await["state"], "down");
    age(&w, 130).await;
    let node = shown(&w, &token, id).await;
    assert_eq!(
        (&node["state"], &node["down_since"]),
        (&json!("unknown"), &Value::Null)
    );

    w.sql("DELETE FROM monitoring.mail_node_checks").await;
    let node = shown(&w, &token, id).await;
    assert_eq!(
        (&node["state"], &node["last_check"]),
        (&json!("unknown"), &Value::Null)
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_node_that_never_answered_is_not_up() {
    let w = World::new().await;
    let token = admin(&w).await;
    *w.queue.fails.lock().unwrap() = Some(unavailable());
    for state in ["unknown", "unknown", "down"] {
        age(&w, 20).await;
        let id = w.check_node().await;
        assert_eq!(shown(&w, &token, id).await["state"], state);
    }
}

/// What happened while nobody looked is not known.
#[tokio::test]
#[ignore = "needs services"]
async fn failures_before_a_gap_do_not_count() {
    let w = World::new().await;
    let token = admin(&w).await;
    let id = w.check_node().await;
    age(&w, 20).await;
    *w.queue.fails.lock().unwrap() = Some(unavailable());
    w.check_node().await;
    age(&w, 20).await;
    w.check_node().await;
    assert_eq!(shown(&w, &token, id).await["state"], "up");
    age(&w, 5 * 86400).await;
    for state in ["unknown", "unknown", "down"] {
        age(&w, 20).await;
        w.check_node().await;
        assert_eq!(shown(&w, &token, id).await["state"], state);
    }
    let since = shown(&w, &token, id).await["down_since"].clone();
    let format = &time::format_description::well_known::Rfc3339;
    let since = time::OffsetDateTime::parse(since.as_str().unwrap(), format).unwrap();
    assert!(time::OffsetDateTime::now_utc() - since < time::Duration::minutes(2));

    // The gap may also follow a success.
    *w.queue.fails.lock().unwrap() = None;
    w.check_node().await;
    age(&w, 600).await;
    *w.queue.fails.lock().unwrap() = Some(unavailable());
    w.check_node().await;
    assert_eq!(shown(&w, &token, id).await["state"], "unknown");
}

#[tokio::test]
#[ignore = "needs services"]
async fn registering_again_changes_only_the_host_name() {
    let w = World::new().await;
    let token = admin(&w).await;
    let id = w.check_node().await;
    assert_eq!(w.check_node().await, id);
    let moved = Node {
        name: NODE.into(),
        hostname: "mx2.test".into(),
    };
    check(w.auth.db(), &*w.queue, &moved, Duration::from_secs(1))
        .await
        .unwrap();
    assert_eq!(shown(&w, &token, id).await["hostname"], "mx2.test");
    assert_eq!(checks(&w).await, 3);
}

#[tokio::test]
#[ignore = "needs services"]
async fn clean_up_deletes_only_checks_older_than_thirty_days() {
    let w = World::new().await;
    w.check_node().await;
    sqlx::query(
        "INSERT INTO monitoring.mail_node_checks (mail_node_id, checked_at, reachable, error)
         SELECT id, now() - age, false, 'busy' FROM infrastructure.mail_nodes,
             unnest(ARRAY['29 days 23 hours', '30 days 1 hour', '90 days']::interval[]) AS age",
    )
    .execute(&w.root)
    .await
    .unwrap();
    assert_eq!(clean_up(w.auth.db()).await.unwrap(), 2);
    assert_eq!(checks(&w).await, 2);
    assert_eq!(clean_up(w.auth.db()).await.unwrap(), 0);
}

const FAST: Pace = Pace {
    interval: Duration::from_millis(50),
    timeout: Duration::from_millis(100),
};

fn node() -> Node {
    Node {
        name: NODE.into(),
        hostname: "mail.test".into(),
    }
}

/// Waits until `sql` returns true.
async fn until(w: &World, sql: &'static str) {
    for _ in 0..100 {
        let done: bool = sqlx::query_scalar(sql).fetch_one(&w.root).await.unwrap();
        if done {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("never true: {sql}");
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_worker_survives_a_hanging_mail_server_and_a_failing_database() {
    let w = World::new().await;
    *w.queue.hangs.lock().unwrap() = true;
    let queue = Arc::clone(&w.queue) as Arc<dyn MailQueue>;
    let worker = tokio::spawn(work(Db::new(w.app.clone()), vec![(node(), queue)], FAST));
    until(
        &w,
        "SELECT count(*) >= 3 AND bool_and(error = 'unavailable') FROM monitoring.mail_node_checks",
    )
    .await;

    // Every statement of the worker now fails.
    w.sql("REVOKE INSERT, SELECT, DELETE ON monitoring.mail_node_checks FROM platform_app")
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    w.sql("TRUNCATE monitoring.mail_node_checks").await;
    *w.queue.hangs.lock().unwrap() = false;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(checks(&w).await, 0);
    assert!(!worker.is_finished());

    w.sql("GRANT INSERT, SELECT, DELETE ON monitoring.mail_node_checks TO platform_app")
        .await;
    until(
        &w,
        "SELECT count(*) >= 2 AND bool_or(reachable) FROM monitoring.mail_node_checks",
    )
    .await;
    // Lost connections are replaced.
    w.sql(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
         WHERE datname = current_database() AND usename = 'platform_app'",
    )
    .await;
    w.sql("TRUNCATE monitoring.mail_node_checks").await;
    until(&w, "SELECT count(*) >= 2 FROM monitoring.mail_node_checks").await;
    assert!(!worker.is_finished());
    worker.abort();
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_worker_survives_a_database_that_is_not_there() {
    let w = World::new().await;
    let nowhere = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy("postgres://nobody@127.0.0.1:1/none")
        .unwrap();
    let queue = Arc::clone(&w.queue) as Arc<dyn MailQueue>;
    let worker = tokio::spawn(work(Db::new(nowhere), vec![(node(), queue)], FAST));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!worker.is_finished());
    worker.abort();
}

#[tokio::test]
#[ignore = "needs services"]
async fn policies_alone_hide_mail_nodes_from_tenants() {
    let w = World::new().await;
    let tree = w.tree().await;
    let id = w.check_node().await;
    let scoped = async |scope: &str| {
        let mut tx = w.app.begin().await.unwrap();
        sqlx::query("SELECT set_config('app.scope', $1, true)")
            .bind(scope)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx
    };
    let counts = "SELECT (SELECT count(*) FROM infrastructure.mail_nodes)
                       + (SELECT count(*) FROM monitoring.mail_node_checks)";
    let add_node = "INSERT INTO infrastructure.mail_nodes (id, name, hostname)
                    VALUES (gen_random_uuid(), 'x', $1::text)";
    let add_check = "INSERT INTO monitoring.mail_node_checks
                         (mail_node_id, checked_at, reachable, error)
                     VALUES ($1::uuid, now() - interval '1 hour', false, 'busy')";
    for scope in [
        format!("reseller:{}", tree.master),
        format!("reseller:{}", tree.reseller),
        format!("customer:{}", tree.customer),
        String::new(),
    ] {
        let mut tx = scoped(&scope).await;
        let seen: i64 = sqlx::query_scalar(counts)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(seen, 0, "{scope}");
        for sql in [
            "UPDATE infrastructure.mail_nodes SET hostname = 'x'",
            "DELETE FROM monitoring.mail_node_checks",
        ] {
            let changed = sqlx::query(sql).execute(&mut *tx).await.unwrap();
            assert_eq!(changed.rows_affected(), 0, "{scope}: {sql}");
        }
        for sql in [add_node, add_check] {
            let mut tx = scoped(&scope).await;
            let error = sqlx::query(sql)
                .bind(id.to_string())
                .execute(&mut *tx)
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains("row-level security"), "{scope}: {error}");
        }
    }
    for scope in ["platform", "system"] {
        let mut tx = scoped(scope).await;
        let seen: i64 = sqlx::query_scalar(counts)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(seen, 2, "{scope}");
        for sql in [add_node, add_check] {
            let added = sqlx::query(sql)
                .bind(id.to_string())
                .execute(&mut *tx)
                .await;
            assert_eq!(added.unwrap().rows_affected(), 1, "{scope}");
        }
    }
    let forced: Vec<bool> = sqlx::query_scalar(
        "SELECT relrowsecurity AND relforcerowsecurity FROM pg_class
         WHERE oid IN ('infrastructure.mail_nodes'::regclass,
                       'monitoring.mail_node_checks'::regclass)",
    )
    .fetch_all(&w.root)
    .await
    .unwrap();
    assert_eq!(forced, [true, true]);
}

fn message(id: &str) -> QueuedMessage {
    QueuedMessage {
        id: QueuedMessageId::parse(id).unwrap(),
        sender: "a@example.com".into(),
        size: 1234,
        created_at: datetime!(2026-01-02 03:04:05 UTC),
        next_attempt_at: Some(datetime!(2026-01-02 04:00:00 UTC)),
        recipients: vec![
            QueuedRecipient {
                address: "b@example.net".into(),
                status: DeliveryStatus::Delayed,
                attempts: 2,
                last_error: Some("451 try later".into()),
            },
            QueuedRecipient {
                address: "c@example.net".into(),
                status: DeliveryStatus::Waiting,
                attempts: 0,
                last_error: None,
            },
        ],
    }
}

/// Audit entries about the queue, oldest first, as (action, detail).
async fn entries(w: &World, node: Uuid) -> Vec<(String, Value)> {
    let rows: Vec<(String, sqlx::types::Json<Value>)> = sqlx::query_as(
        "SELECT action, detail FROM audit.audit_logs
         WHERE resource_type = 'mail_node' AND resource_id = $1
           AND actor_user_id IS NOT NULL AND ip IS NOT NULL
           AND reseller_id IS NULL AND customer_id IS NULL ORDER BY id",
    )
    .bind(node)
    .fetch_all(&w.root)
    .await
    .unwrap();
    rows.into_iter()
        .map(|(action, detail)| (action, detail.0))
        .collect()
}

fn calls(w: &World) -> Vec<(String, i64)> {
    std::mem::take(&mut *w.queue.calls.lock().unwrap())
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_queue_is_shown_and_the_look_is_recorded() {
    let w = World::new().await;
    let token = admin(&w).await;
    let id = w.check_node().await;
    let path = format!("/api/v1/mail-nodes/{id}/queue");
    *w.queue.waiting.lock().unwrap() = vec![message("a1")];

    let reply = w.get(&path).token(&token).send().await.expect(200);
    assert_eq!(
        reply.data(),
        &json!({"total": 1, "complete": true, "messages": [{
            "id": "a1", "sender": "a@example.com", "size": 1234,
            "created_at": "2026-01-02T03:04:05Z", "next_attempt_at": "2026-01-02T04:00:00Z",
            "recipients": [
                {"address": "b@example.net", "status": "delayed", "attempts": 2,
                 "last_error": "451 try later"},
                {"address": "c@example.net", "status": "waiting", "attempts": 0,
                 "last_error": null}]}]})
    );
    for query in ["?address=%20b%40example.net%20&limit=200", "?address="] {
        let path = format!("{path}{query}");
        w.get(&path).token(&token).send().await.expect(200);
    }
    // The entry was there before the mail server was asked.
    assert_eq!(
        calls(&w),
        [
            ("list None 50".into(), 1),
            ("list Some(\"b@example.net\") 200".into(), 2),
            ("list None 50".into(), 3)
        ]
    );
    let viewed = |filtered: bool| {
        (
            "mail_queue.viewed".into(),
            json!({"filtered": filtered, "name": NODE}),
        )
    };
    assert_eq!(
        entries(&w, id).await,
        [viewed(false), viewed(true), viewed(false)]
    );

    for query in [
        "limit=0".to_owned(),
        "limit=201".into(),
        "limit=x".into(),
        "address=a%0Ab".into(),
        "address=%00".into(),
        format!("address={}", "a".repeat(255)),
    ] {
        w.get(&format!("{path}?{query}"))
            .token(&token)
            .send()
            .await
            .expect_error(422, "VALIDATION_FAILED");
    }
    assert_eq!(calls(&w), []);
    assert_eq!(entries(&w, id).await.len(), 3);
}

/// The two requests that change the queue: method, end of the path, name in the
/// audit log.
const CHANGES: [(&str, &str, &str); 2] = [("POST", "/retry", "retry"), ("DELETE", "", "cancel")];

#[tokio::test]
#[ignore = "needs services"]
async fn retry_and_cancel_are_recorded_before_they_happen() {
    let w = World::new().await;
    let token = admin(&w).await;
    let id = w.check_node().await;
    let mut expected = Vec::new();
    for (method, end, what) in CHANGES {
        let path = format!("/api/v1/mail-nodes/{id}/queue/a1{end}");
        w.call(method, &path).token(&token).send().await.expect(204);
        expected.push((
            format!("mail_queue.{what}_requested"),
            json!({"message": "a1", "name": NODE}),
        ));
        assert_eq!(entries(&w, id).await, expected);
        assert_eq!(calls(&w), [(format!("{what} a1"), expected.len() as i64)]);
        for wrong in ["A1", "a-1", "%20", "a%2Fb", "%FF", &"a".repeat(33)] {
            let path = format!("/api/v1/mail-nodes/{id}/queue/{wrong}{end}");
            w.call(method, &path)
                .token(&token)
                .send()
                .await
                .expect_error(404, "NOT_FOUND");
        }
    }
    assert_eq!(calls(&w), []);
    assert_eq!(entries(&w, id).await, expected);
}

#[tokio::test]
#[ignore = "needs services"]
async fn errors_of_the_mail_server_are_recorded_and_not_revealed() {
    let w = World::new().await;
    let token = admin(&w).await;
    let id = w.check_node().await;
    let secret = || "secret of the server".to_owned();
    let cases = [
        (MailError::NotFound, 404, "NOT_FOUND", "not_found"),
        (MailError::Busy, 409, "CONFLICT", "busy"),
        (
            MailError::Unavailable(secret()),
            503,
            "SERVICE_UNAVAILABLE",
            "unavailable",
        ),
        (MailError::Unauthorized, 500, "INTERNAL", "unauthorized"),
        (MailError::Forbidden(secret()), 500, "INTERNAL", "forbidden"),
        (MailError::Protocol(secret()), 500, "INTERNAL", "protocol"),
        (
            MailError::InvalidInput {
                message: secret(),
                properties: vec![secret()],
            },
            500,
            "INTERNAL",
            "invalid_input",
        ),
    ];
    for (error, status, code, class) in cases {
        *w.queue.fails.lock().unwrap() = Some(error);
        for (method, end, what) in CHANGES {
            let path = format!("/api/v1/mail-nodes/{id}/queue/a1{end}");
            let reply = w.call(method, &path).token(&token).send().await;
            let reply = reply.expect_error(status, code);
            assert!(!reply.body.to_string().contains("secret"), "{}", reply.body);
            assert_eq!(
                entries(&w, id).await.last().unwrap(),
                &(
                    "mail_queue.request_failed".into(),
                    json!({"request": what, "message": "a1", "error": class, "name": NODE})
                )
            );
        }
        let path = format!("/api/v1/mail-nodes/{id}/queue");
        let reply = w.get(&path).token(&token).send().await;
        let reply = reply.expect_error(status, code);
        assert!(!reply.body.to_string().contains("secret"), "{}", reply.body);
    }

    // No answer at all.
    *w.queue.hangs.lock().unwrap() = true;
    let before = entries(&w, id).await.len();
    let path = format!("/api/v1/mail-nodes/{id}/queue/a1");
    w.call("DELETE", &path)
        .token(&token)
        .send()
        .await
        .expect_error(503, "SERVICE_UNAVAILABLE");
    assert_eq!(entries(&w, id).await.len(), before + 2);
}

#[tokio::test]
#[ignore = "needs services"]
async fn without_an_audit_entry_the_mail_server_is_not_asked() {
    let w = World::new().await;
    let token = admin(&w).await;
    let id = w.check_node().await;
    w.sql("REVOKE INSERT ON audit.audit_logs FROM platform_app")
        .await;
    for (method, end) in [("GET", ""), ("POST", "/a1/retry"), ("DELETE", "/a1")] {
        let path = format!("/api/v1/mail-nodes/{id}/queue{end}");
        w.call(method, &path)
            .token(&token)
            .send()
            .await
            .expect_error(500, "INTERNAL");
    }
    assert_eq!(calls(&w), []);
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_queue_of_another_node_is_out_of_reach() {
    let w = World::new().await;
    let token = admin(&w).await;
    let id = w.check_node().await;
    w.sql("UPDATE infrastructure.mail_nodes SET name = 'retired'")
        .await;
    for (method, end) in [("GET", ""), ("POST", "/a1/retry"), ("DELETE", "/a1")] {
        let path = format!("/api/v1/mail-nodes/{id}/queue{end}");
        w.call(method, &path)
            .token(&token)
            .send()
            .await
            .expect_error(409, "CONFLICT");
    }
    assert_eq!(calls(&w), []);
    assert_eq!(entries(&w, id).await, []);
}

#[tokio::test]
#[ignore = "needs services"]
async fn every_role_gets_what_the_plan_says() {
    let w = World::new().await;
    let tree = w.tree().await;
    let id = w.check_node().await;
    let platform = [
        (w.user(Home::Platform, "SUPER_ADMIN").await, true, true),
        (w.user(Home::Platform, "SUPPORT_AGENT").await, true, false),
    ];
    let tenants = tree.users().into_iter().map(|user| (user, false, false));
    let everyone = platform.iter().map(|(user, a, b)| (user, *a, *b));
    let node = format!("/api/v1/mail-nodes/{id}");
    for (user, sees, manages) in everyone.chain(tenants) {
        let token = w.sign_in(user).await;
        for (method, path, allowed, success) in [
            ("GET", "/api/v1/mail-nodes".to_owned(), sees, 200),
            ("GET", node.clone(), sees, 200),
            ("GET", format!("{node}/queue"), manages, 200),
            ("POST", format!("{node}/queue/a1/retry"), manages, 204),
            ("DELETE", format!("{node}/queue/a1"), manages, 204),
        ] {
            let reply = w.call(method, &path).token(&token).send().await;
            if allowed {
                reply.expect(success);
            } else {
                reply.expect_error(403, "FORBIDDEN");
            }
        }
    }
    assert_eq!(calls(&w).len(), 3);
}

#[tokio::test]
#[ignore = "needs services"]
async fn queue_requests_are_limited_per_user() {
    let w = World::new().await;
    let (token, other) = (admin(&w).await, admin(&w).await);
    let id = w.check_node().await;
    let path = format!("/api/v1/mail-nodes/{id}/queue");
    let retry = format!("{path}/a1/retry");
    for _ in 0..30 {
        w.get(&path).token(&token).send().await.expect(200);
        w.call("POST", &retry)
            .token(&token)
            .send()
            .await
            .expect(204);
    }
    calls(&w);
    let refused = w.get(&path).token(&token).send().await;
    let refused = refused.expect_error(429, "RATE_LIMITED");
    assert!(refused.headers.contains_key("retry-after"));
    for (method, path) in [("POST", &retry), ("DELETE", &format!("{path}/a1"))] {
        w.call(method, path)
            .token(&token)
            .send()
            .await
            .expect_error(429, "RATE_LIMITED");
    }
    assert_eq!(calls(&w), []);
    w.get(&path).token(&other).send().await.expect(200);
}

/// The first mail server is there to be used; people look at every further one.
#[tokio::test]
#[ignore = "needs services"]
async fn a_further_mail_server_waits_for_a_person() {
    let w = World::new().await;
    w.check_node().await;
    let second = Node {
        name: "second".into(),
        hostname: "mail2.test".into(),
    };
    for _ in 0..2 {
        check(&Db::new(w.app.clone()), &*w.queue, &second, FAST.timeout)
            .await
            .unwrap();
        let found: Vec<(String, String)> = sqlx::query_as(
            "SELECT name, status FROM infrastructure.mail_nodes ORDER BY created_at",
        )
        .fetch_all(&w.root)
        .await
        .unwrap();
        let expected = [(NODE, "active"), ("second", "new")];
        assert_eq!(found, expected.map(|(a, b)| (a.to_owned(), b.to_owned())));
    }
}

/// Of the alarm about password hashes, the oldest first.
async fn alarms(w: &World) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT action || ' ' || (detail->>'name') || ' ' || category FROM audit.audit_logs
         WHERE action LIKE 'mail_node.%_secrets' AND reseller_id IS NULL AND customer_id IS NULL
         ORDER BY id",
    )
    .fetch_all(&w.root)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_server_that_goes_on_showing_password_hashes_is_an_alarm() {
    let w = World::new().await;
    let token = admin(&w).await;
    let id = w.check_node().await;
    let count = async || {
        let reply = w.get("/api/v1/summary").token(&token).send().await;
        reply.expect(200).data()["mail_nodes"]["shows_secrets"].clone()
    };
    let answers = |answers: Vec<Result<bool, MailError>>| {
        *w.queue.secrets.lock().unwrap() = answers;
    };
    let next = async || {
        age(&w, 30).await;
        w.check_node().await;
        shown(&w, &token, id).await["shows_secrets"].clone()
    };
    assert_eq!(shown(&w, &token, id).await["shows_secrets"], false);

    // A move reads hashes at the moment of the check: masked at the next look.
    answers(vec![Ok(true), Ok(true), Ok(false)]);
    assert_eq!(next().await, false);
    assert_eq!(next().await, false);
    // Once is no alarm yet, also if it happens again later.
    answers(vec![Ok(true)]);
    assert_eq!(next().await, false);
    answers(vec![]);
    assert_eq!(next().await, false);
    answers(vec![Ok(true)]);
    assert_eq!(next().await, false);
    assert_eq!((count().await, alarms(&w).await), (json!(0), vec![]));

    assert_eq!(next().await, true);
    assert_eq!(next().await, true);
    assert_eq!(count().await, 1);
    // It does not end because nobody can look.
    *w.queue.fails.lock().unwrap() = Some(unavailable());
    assert_eq!(next().await, true);
    *w.queue.fails.lock().unwrap() = None;
    answers(vec![Err(MailError::Forbidden("no".into()))]);
    assert_eq!(next().await, true);
    let on = "mail_node.shows_secrets node01 security";
    assert_eq!(alarms(&w).await, [on]);

    answers(vec![]);
    assert_eq!(next().await, false);
    assert_eq!(count().await, 0);
    let off = "mail_node.masks_secrets node01 security";
    assert_eq!(alarms(&w).await, [on, off]);

    // A key without the right: unknown, and the server is up all the same.
    answers(vec![Err(MailError::Forbidden("no".into()))]);
    assert_eq!(next().await, Value::Null);
    assert_eq!(shown(&w, &token, id).await["state"], "up");
    assert_eq!(alarms(&w).await.len(), 2);
}
