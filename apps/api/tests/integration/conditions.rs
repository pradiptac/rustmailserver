//! States from the database as figures for the alarms.

use axum::http::StatusCode;
use resellermail_monitoring_worker::conditions::{Conditions, all, collect};
use resellermail_rbac::{Db, SystemTx};
use uuid::Uuid;

use crate::{razorpay::Fault, world::World};

/// The metrics belong to the process, so only one test may look at one part.
pub fn shows(line: &str) -> bool {
    resellermail_metrics::text().lines().any(|l| l == line)
}

/// Reads one part. The others belong to other tests.
async fn read(w: &World, part: &str) {
    let mut parts = all();
    parts.retain(|p| p.part() == part);
    assert_eq!(parts.len(), 1, "{part}");
    assert!(collect(&Db::new(w.app.clone()), &parts).await);
}

fn assert_shows(lines: &[&str]) {
    for line in lines {
        assert!(shows(line), "{line}\n{}", resellermail_metrics::text());
    }
}

/// Everything that a metric says now, without the first part of its name.
fn values(name: &str) -> Vec<String> {
    let text = resellermail_metrics::text();
    let lines = text.lines().filter_map(|line| line.strip_prefix(name));
    lines.map(str::to_owned).collect()
}

async fn node(w: &World, name: &str, status: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO infrastructure.mail_nodes (id, name, hostname, status, storage_bytes, removed_at)
         VALUES (gen_random_uuid(), $1, $1 || '.example', $2, 1000,
             CASE WHEN $2 = 'removed' THEN now() END) RETURNING id",
    )
    .bind(name)
    .bind(status)
    .fetch_one(&w.root)
    .await
    .unwrap()
}

/// `answers`: the latest first, 30 seconds apart.
async fn checked(w: &World, node: Uuid, answers: &[Option<i64>], hashes: Option<bool>, age: f64) {
    for (number, length) in answers.iter().enumerate() {
        sqlx::query(
            "INSERT INTO monitoring.mail_node_checks
                 (mail_node_id, checked_at, reachable, response_ms, queue_length, error, shows_secrets)
             VALUES ($1, now() - make_interval(secs => $2), $3 IS NOT NULL,
                 CASE WHEN $3 IS NOT NULL THEN 1 END, $3,
                 CASE WHEN $3 IS NULL THEN 'unavailable' END, $4)",
        )
        .bind(node)
        .bind(age + 30.0 * f64::from(u32::try_from(number).unwrap()))
        .bind(length)
        .bind(hashes.filter(|_| length.is_some()))
        .execute(&w.root)
        .await
        .unwrap();
    }
}

async fn domain(w: &World, node: Uuid, name: &str) -> (Uuid, Uuid) {
    let customer = w.customer(None).await;
    let id = sqlx::query_scalar(
        "INSERT INTO mail.domains (id, customer_id, name, status, verified_at, mail_node_id,
             engine_id, engine_enabled, next_run_at)
         VALUES (gen_random_uuid(), $1, $2, 'active', now(), $3, 'e' || $2, true, now())
         RETURNING id",
    )
    .bind(customer)
    .bind(name)
    .bind(node)
    .fetch_one(&w.root)
    .await
    .unwrap();
    (id, customer)
}

async fn mailbox(w: &World, (domain, customer): (Uuid, Uuid), name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes, status,
             engine_id, used_bytes)
         VALUES (gen_random_uuid(), $1, $2, $3, 1000, 'active', $3, 300) RETURNING id",
    )
    .bind(customer)
    .bind(domain)
    .bind(name)
    .fetch_one(&w.root)
    .await
    .unwrap()
}

async fn set(w: &World, sql: &'static str, id: Uuid) {
    let done = sqlx::query(sql).bind(id).execute(&w.root).await.unwrap();
    assert_eq!(done.rows_affected(), 1, "{sql}");
}

struct Broken;

#[async_trait::async_trait]
impl Conditions for Broken {
    fn part(&self) -> &'static str {
        "broken"
    }
    async fn collect(&self, tx: &mut SystemTx) -> Result<(), sqlx::Error> {
        sqlx::query("SELECT 1/0").execute(tx.conn()).await.map(drop)
    }
    fn clear(&self) {}
}

/// Whoever looks at the figures about emails holds this.
pub static EMAIL_FIGURES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
#[ignore = "needs services"]
async fn emails_that_do_not_leave_are_counted() {
    let w = World::new().await;
    let _one = EMAIL_FIGURES.lock().await;
    sqlx::query(
        "INSERT INTO identity.outgoing_emails (id, kind, status, payload, created_at, finished_at)
         VALUES (gen_random_uuid(), 'message', 'queued', 'x', now(), NULL),
                (gen_random_uuid(), 'message', 'queued', 'x', now() - interval '6 minutes', NULL),
                (gen_random_uuid(), 'message', 'done', NULL, now() - interval '1 hour', now()),
                (gen_random_uuid(), 'message', 'failed', NULL, now() - interval '3 days', now()),
                (gen_random_uuid(), 'message', 'failed', NULL, now(), now()),
                (gen_random_uuid(), 'message', 'failed', NULL, now(), now() - interval '2 days')",
    )
    .execute(&w.root)
    .await
    .unwrap();
    // A part that fails does not hide the others.
    let mut parts: Vec<Box<dyn Conditions>> = vec![Box::new(Broken)];
    // The others belong to other tests.
    parts.extend(all().into_iter().filter(|part| part.part() == "emails"));
    assert!(!collect(&Db::new(w.app.clone()), &parts).await);
    assert!(shows(
        "resellermail_conditions_collected{part=\"broken\"} 0"
    ));
    assert!(shows(
        "resellermail_conditions_collected{part=\"emails\"} 1"
    ));
    assert!(
        shows("resellermail_emails{state=\"late\"} 1"),
        "{}",
        resellermail_metrics::text()
    );
    assert!(shows("resellermail_emails{state=\"failed\"} 2"));
}

#[tokio::test]
#[ignore = "needs services"]
async fn mail_servers_show_what_their_checks_found() {
    let w = World::new().await;
    let works = node(&w, "works", "active").await;
    let shaky = node(&w, "shaky", "draining").await;
    let down = node(&w, "down", "active").await;
    let fixed = node(&w, "fixed", "maintenance").await;
    let silent = node(&w, "silent", "active").await;
    node(&w, "fresh", "new").await;
    let gone = node(&w, "gone", "removed").await;
    checked(&w, works, &[Some(7), None, None, None], Some(false), 5.0).await;
    checked(&w, shaky, &[None, None, Some(3)], Some(false), 5.0).await;
    checked(
        &w,
        down,
        &[None, None, None, Some(3), Some(3)],
        Some(true),
        5.0,
    )
    .await;
    checked(&w, fixed, &[None, None, None], None, 5.0).await;
    checked(&w, silent, &[Some(9), Some(9)], Some(true), 150.0).await;
    checked(&w, gone, &[Some(9), Some(9)], Some(true), 5.0).await;
    mailbox(&w, domain(&w, works, "works.test").await, "anna").await;
    read(&w, "servers").await;
    let prefix = "resellermail_mail_server_";
    let all = |name: &str| values(&format!("{prefix}{name}"));
    let node = |list: &[(&str, &str)]| -> Vec<String> {
        let line = |(node, value): &(&str, &str)| format!("{{node=\"{node}\"}} {value}");
        list.iter().map(line).collect()
    };
    assert_eq!(
        all("watched"),
        node(&[
            ("down", "1"),
            ("fixed", "0"),
            ("fresh", "0"),
            ("shaky", "1"),
            ("silent", "1"),
            ("works", "1"),
        ])
    );
    let up = [
        ("down", "0"),
        ("fixed", "0"),
        ("shaky", "1"),
        ("works", "1"),
    ];
    assert_eq!(all("up"), node(&up));
    // Nobody can look at `down` now, and the alarm must not end because of that.
    let hashes = [("down", "1"), ("silent", "1"), ("works", "0")];
    assert_eq!(all("shows_password_hashes"), node(&hashes));
    assert_eq!(
        values("resellermail_mail_queue_length"),
        node(&[("works", "7")])
    );
    assert!(shows(
        "resellermail_mail_server_storage_used_ratio{node=\"works\"} 0.3"
    ));

    // One that is no longer there must not stand in the metrics for ever.
    set(
        &w,
        "UPDATE infrastructure.mail_nodes SET status = 'removed', removed_at = now() WHERE id = $1",
        down,
    )
    .await;
    read(&w, "servers").await;
    assert_eq!(all("up"), node(&up[1..]));
}

#[tokio::test]
#[ignore = "needs services"]
async fn missing_mailboxes_are_counted_by_mail_server() {
    let w = World::new().await;
    let first = node(&w, "one", "active").await;
    node(&w, "two", "active").await;
    let domain = domain(&w, first, "one.test").await;
    for (name, sql) in [
        (
            "there",
            "UPDATE mail.mailboxes SET missing_since = NULL WHERE id = $1",
        ),
        (
            "away",
            "UPDATE mail.mailboxes SET missing_since = now() WHERE id = $1",
        ),
        (
            "deleted",
            "UPDATE mail.mailboxes SET missing_since = now(), status = 'deleted', deleted_at = now() WHERE id = $1",
        ),
    ] {
        set(&w, sql, mailbox(&w, domain, name).await).await;
    }
    read(&w, "mailboxes").await;
    assert_eq!(
        values("resellermail_mailboxes_missing"),
        ["{node=\"one\"} 1", "{node=\"two\"} 0"]
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn work_that_keeps_failing_is_counted_by_kind() {
    let w = World::new().await;
    let node = node(&w, "one", "active").await;
    let domain = domain(&w, node, "one.test").await;
    for (name, failures, error) in [
        ("fine", 0, None),
        ("trying", 7, Some("unavailable")),
        ("stuck", 8, Some("unavailable")),
        ("worse", 300, Some("protocol")),
        ("missing", 300, Some("missing")),
        ("waits", 300, Some("password_missing")),
    ] {
        let id = mailbox(&w, domain, name).await;
        sqlx::query("UPDATE mail.mailboxes SET failures = $2, last_error = $3 WHERE id = $1")
            .bind(id)
            .bind(failures)
            .bind(error)
            .execute(&w.root)
            .await
            .unwrap();
    }
    w.sql("INSERT INTO mail.mail_forwarders (id, customer_id, domain_id, local_part, destinations, failures, last_error)
           SELECT gen_random_uuid(), customer_id, id, 'fwd', '{x@y.test}', 9, 'timeout' FROM mail.domains")
        .await;
    w.sql("INSERT INTO billing.payment_webhooks (id, provider, event_id, event, body, failures, last_error, processed_at)
           VALUES (gen_random_uuid(), 'razorpay', 'e1', 'x', '{}', 9, 'internal', NULL),
                  (gen_random_uuid(), 'razorpay', 'e2', 'x', '{}', 12, 'internal', now())")
        .await;
    w.sql("UPDATE infrastructure.mail_zone SET failures = 20")
        .await;
    set(
        &w,
        "UPDATE mail.domains SET failures = 8 WHERE id = $1",
        domain.0,
    )
    .await;
    read(&w, "work").await;
    let expected = [
        "{kind=\"dns_entries\",node=\"\"} 1",
        "{kind=\"domain\",node=\"one\"} 1",
        "{kind=\"forwarder\",node=\"one\"} 1",
        "{kind=\"mailbox\",node=\"one\"} 2",
        "{kind=\"payment_notification\",node=\"\"} 1",
    ];
    assert_eq!(values("resellermail_work_failing"), expected);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_move_after_the_redirection_needs_somebody_to_end_it() {
    let w = World::new().await;
    let (one, two) = (
        node(&w, "one", "active").await,
        node(&w, "two", "active").await,
    );
    for (name, status, since) in [
        ("a.test", "copying", None),
        ("b.test", "redirecting", Some(1)),
        ("c.test", "redirecting", Some(11)),
    ] {
        let (domain, customer) = domain(&w, one, name).await;
        sqlx::query(
            "INSERT INTO infrastructure.mail_moves (id, domain_id, customer_id, source_node_id,
                 target_node_id, status, close_at, redirected_at)
             VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, now(), now() - make_interval(mins => $6))",
        )
        .bind(domain)
        .bind(customer)
        .bind(one)
        .bind(two)
        .bind(status)
        .bind(since)
        .execute(&w.root)
        .await
        .unwrap();
    }
    read(&w, "moves").await;
    let name = "resellermail_moves_stuck";
    assert_eq!(
        values(name),
        ["{reason=\"fails\"} 0", "{reason=\"no_worker\"} 2"]
    );
    w.sql(
        "INSERT INTO infrastructure.move_worker (instance, seen_at, nodes)
           VALUES (gen_random_uuid(), now(), '{}')",
    )
    .await;
    read(&w, "moves").await;
    assert_eq!(
        values(name),
        ["{reason=\"fails\"} 1", "{reason=\"no_worker\"} 0"]
    );
    w.sql("UPDATE infrastructure.move_worker SET seen_at = now() - interval '3 minutes'")
        .await;
    read(&w, "moves").await;
    assert_eq!(
        values(name),
        ["{reason=\"fails\"} 0", "{reason=\"no_worker\"} 2"]
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn wrong_books_and_a_refused_key_are_states() {
    let w = World::new().await;
    let payments = w.payment_worker();
    let billing = w.billing_worker();
    read(&w, "billing").await;
    // Nobody has looked yet.
    assert_eq!(values("resellermail_wallets_differing"), [""; 0]);
    assert_eq!(values("resellermail_payment_key_refused"), [""; 0]);
    assert_shows(&["resellermail_payment_notifications_given_up 0"]);

    let reseller = w.reseller(None).await;
    assert!(billing.compare_books().await.unwrap());
    payments.check_key().await.unwrap();
    read(&w, "billing").await;
    assert_shows(&[
        "resellermail_wallets_differing 0",
        "resellermail_payment_key_refused 0",
    ]);

    set(
        &w,
        "UPDATE reseller.reseller_wallets SET balance_minor = 5 WHERE reseller_id = $1",
        reseller,
    )
    .await;
    assert!(!billing.compare_books().await.unwrap());
    let call = "GET /payment_links/";
    w.razorpay
        .next(call, Fault::Status(StatusCode::UNAUTHORIZED));
    payments.check_key().await.unwrap();
    w.sql("INSERT INTO billing.payment_webhooks (id, provider, event_id, event, failures, last_error, processed_at)
           VALUES (gen_random_uuid(), 'razorpay', 'e1', 'x', 12, 'internal', now()),
                  (gen_random_uuid(), 'razorpay', 'e2', 'x', 3, NULL, now()),
                  (gen_random_uuid(), 'razorpay', 'e3', 'x', 12, 'internal', now() - interval '2 days')")
        .await;
    read(&w, "billing").await;
    let wrong = [
        "resellermail_wallets_differing 1",
        "resellermail_payment_key_refused 1",
        "resellermail_payment_notifications_given_up 1",
    ];
    assert_shows(&wrong);
    // Neither an outage nor too many requests say anything about the key.
    for status in [StatusCode::BAD_GATEWAY, StatusCode::TOO_MANY_REQUESTS] {
        w.razorpay.next(call, Fault::Status(status));
        payments.check_key().await.unwrap();
    }
    read(&w, "billing").await;
    assert_shows(&wrong);

    set(
        &w,
        "UPDATE reseller.reseller_wallets SET balance_minor = 0 WHERE reseller_id = $1",
        reseller,
    )
    .await;
    assert!(billing.compare_books().await.unwrap());
    payments.check_key().await.unwrap();
    read(&w, "billing").await;
    assert_shows(&[
        "resellermail_wallets_differing 0",
        "resellermail_payment_key_refused 0",
    ]);
    // Online payment was switched off: the last answer is nobody's problem.
    w.sql("UPDATE monitoring.findings SET checked_at = now() - interval '2 hours'")
        .await;
    read(&w, "billing").await;
    assert_eq!(values("resellermail_payment_key_refused"), [""; 0]);
    assert_shows(&["resellermail_wallets_differing 0"]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn imports_that_stand_still_are_counted_by_reason() {
    let lab = crate::imports_work::Lab::new().await;
    let w = &lab.w;
    let shown = async |idle: u8, server: u8, microsoft: u8| {
        read(w, "imports").await;
        assert_shows(&[
            &format!("resellermail_imports_standing{{reason=\"idle\"}} {idle}"),
            &format!("resellermail_imports_standing{{reason=\"mail_server\"}} {server}"),
            &format!("resellermail_imports_standing{{reason=\"microsoft\"}} {microsoft}"),
        ]);
    };
    shown(0, 0, 0).await;
    w.sql("UPDATE imports.mailboxes SET next_run_at = now() - interval '2 hours'")
        .await;
    shown(1, 0, 0).await;
    // The switch of the platform is off: that is on purpose.
    w.sql("UPDATE imports.switch SET stopped_at = now()").await;
    shown(0, 0, 0).await;
    w.sql("UPDATE imports.switch SET stopped_at = NULL").await;
    // Trouble at the old provider is not ours.
    w.sql(
        "UPDATE imports.mailboxes SET next_run_at = now(), problem = 'unreachable', failures = 9",
    )
    .await;
    shown(0, 0, 0).await;
    w.sql("UPDATE imports.mailboxes SET problem = 'mail_server'")
        .await;
    shown(0, 1, 0).await;
    w.sql("UPDATE imports.mailboxes SET problem = 'microsoft_app'")
        .await;
    shown(0, 0, 1).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn automatic_replies_that_stand_still_are_counted_by_reason() {
    let (w, _, _) = crate::mailboxes::with_mailbox().await;
    let shown = async |no_key: u8, server: u8| {
        read(&w, "absences").await;
        assert_shows(&[
            &format!("resellermail_absences_standing{{reason=\"no_key\"}} {no_key}"),
            &format!("resellermail_absences_standing{{reason=\"mail_server\"}} {server}"),
        ]);
    };
    w.sql(
        "INSERT INTO mail.mailbox_absences (mailbox_id, customer_id, subject, body)
         SELECT id, customer_id, 'x', 'x' FROM mail.mailboxes",
    )
    .await;
    shown(0, 0).await;
    w.sql("UPDATE mail.mailbox_absences SET last_error = 'no_key', failures = 1")
        .await;
    shown(1, 0).await;
    w.sql("UPDATE mail.mailbox_absences SET last_error = 'unavailable', failures = 2")
        .await;
    shown(0, 0).await;
    w.sql("UPDATE mail.mailbox_absences SET failures = 9").await;
    shown(0, 1).await;
    // The provisioning worker raises that one.
    w.sql("UPDATE mail.mailbox_absences SET last_error = 'exchange_on'")
        .await;
    shown(0, 0).await;
}
