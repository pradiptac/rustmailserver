//! A wrong clock makes everything look old, and every bill due.
//!
//! What a worker destroys on a mail server is tested where its other tests are: mailboxes.rs,
//! moves.rs, and claims of domains in domains.rs. What costs money, in renewals.rs and
//! payments.rs.

use std::{fs, path::Path};

use resellermail_monitoring_worker::conditions::{all, collect};
use resellermail_rbac::Db;
use resellermail_recovery::confirm_clock;
use resellermail_tenants::{forget_old, record_usage};
use serde_json::{Value, json};
use time::format_description::well_known::Rfc3339;

use crate::{
    backups::report,
    mailboxes::with_mailbox,
    world::{Home, World},
};

async fn run(w: &World, sql: String) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.clone()))
        .execute(&w.root)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
}

async fn is(w: &World, sql: &str) -> bool {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT {sql}")))
        .fetch_one(&w.root)
        .await
        .unwrap()
}

/// Whether something may happen because time has passed.
async fn sure(w: &World) -> bool {
    sqlx::query_scalar("SELECT infrastructure.time_is_sure()")
        .fetch_one(&w.app)
        .await
        .unwrap()
}

/// Time goes by as it should, with a look every now and then.
async fn time_passes(w: &World, hours: u32) {
    for _ in 0..hours.div_ceil(12) {
        w.clock_moves("12 hours").await;
        w.look_at_clock().await;
    }
}

const WAITS_THREE_DAYS: &str =
    "waits_until = last_seen + interval '3 days' FROM infrastructure.clock";

#[tokio::test]
#[ignore = "needs services"]
async fn a_jump_of_the_clock_is_noticed_and_so_is_its_end() {
    let w = World::new().await;
    // Before the first look, and as long as somebody looks.
    assert!(sure(&w).await);
    assert!(w.look_at_clock().await);
    time_passes(&w, 24 * 40).await;
    assert!(sure(&w).await);

    // A year ahead. Work that comes before the look must not destroy anything either.
    w.clock_moves("1 year").await;
    assert!(!sure(&w).await);
    assert!(!w.look_at_clock().await);
    assert!(is(&w, WAITS_THREE_DAYS).await);
    assert!(!sure(&w).await);
    time_passes(&w, 24).await;
    // Set right, after a day with the wrong time.
    w.clock_moves("-1 year").await;
    assert!(w.look_at_clock().await);
    assert!(sure(&w).await);
    time_passes(&w, 48).await;
    assert!(sure(&w).await);

    // A year ahead, and then only half of it back.
    w.clock_moves("1 year").await;
    assert!(!w.look_at_clock().await);
    time_passes(&w, 24).await;
    w.clock_moves("-6 months").await;
    assert!(!w.look_at_clock().await);
    assert!(is(&w, WAITS_THREE_DAYS).await);
    w.clock_moves("-6 months").await;
    assert!(w.look_at_clock().await);

    // Nobody has set it right for three days: then this is the time.
    w.clock_moves("1 year").await;
    assert!(!w.look_at_clock().await);
    time_passes(&w, 60).await;
    assert!(!sure(&w).await);
    time_passes(&w, 12).await;
    assert!(sure(&w).await);

    // Behind the real time nothing looks old. The way back is a jump.
    w.clock_moves("-1 year").await;
    assert!(w.look_at_clock().await);
    w.clock_moves("1 year").await;
    assert!(!w.look_at_clock().await);
    assert!(is(&w, WAITS_THREE_DAYS).await);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_long_pause_looks_like_a_jump_and_a_person_can_end_the_wait() {
    let w = World::new().await;
    // Off for most of a day.
    w.clock_moves("23 hours").await;
    assert!(sure(&w).await);
    assert!(w.look_at_clock().await);
    // Off for two days, and in the middle of the wait again.
    w.clock_moves("2 days").await;
    assert!(!sure(&w).await);
    assert!(!w.look_at_clock().await);
    w.clock_moves("2 days").await;
    assert!(!w.look_at_clock().await);
    assert!(is(&w, WAITS_THREE_DAYS).await);

    let changed = sqlx::query("UPDATE infrastructure.clock SET waits_until = NULL");
    let refused = changed.execute(&w.app).await.unwrap_err().to_string();
    assert!(refused.contains("permission denied"), "{refused}");

    let db = Db::new(w.app.clone());
    assert!(confirm_clock(&db, " a ").await.is_err(), "no reason");
    // Whoever comes now has not seen what a worker saw.
    w.clock_moves("6 minutes").await;
    let refused = confirm_clock(&db, "Anna: phone").await.unwrap_err();
    assert!(
        refused.to_string().contains("no worker has looked"),
        "{refused}"
    );
    w.clock_moves("-12 minutes").await;
    assert!(confirm_clock(&db, "Anna: phone").await.is_err());
    assert!(!w.look_at_clock().await);
    let audited = "count(*) = 1 AND bool_and(category = 'admin'
        AND detail->>'reason' = 'Anna: phone') FROM audit.audit_logs
        WHERE action = 'clock.confirmed'";
    assert!(!is(&w, audited).await, "nothing was changed");
    let done = confirm_clock(&db, "Anna: phone").await.unwrap();
    assert!(done.waited_until.is_some());
    assert!(sure(&w).await);
    assert!(is(&w, audited).await);
    let again = confirm_clock(&db, "Anna: phone").await.unwrap();
    assert_eq!(again.waited_until, None);
    assert!(is(&w, audited).await, "only what it changed");
    // From now on this is the time.
    w.clock_moves("2 days").await;
    assert!(!w.look_at_clock().await);
}

/// What a worker held or put off with a wrong clock would wait as long as that was ahead.
#[tokio::test]
#[ignore = "needs services"]
async fn work_that_was_put_off_goes_on_once_the_clock_is_back() {
    let (w, ..) = with_mailbox().await;
    let put_off = async |id: &'static str, sql: &'static str| {
        let sql = format!("UPDATE mail.{id} SET {sql}");
        run(&w, sql).await;
    };
    // Twenty minutes later, seen from the wrong time. And something that waits on purpose.
    put_off(
        "mailboxes",
        "next_run_at = now() + interval '30 days 20 minutes', leased_until = now() + interval '30 days'",
    )
    .await;
    put_off("domains", "next_run_at = now() + interval '100 years'").await;
    w.clock_moves("-30 days").await;
    w.look_at_clock().await;
    assert!(
        is(
            &w,
            "bool_and(next_run_at <= now() AND leased_until IS NULL) FROM mail.mailboxes"
        )
        .await
    );
    assert!(
        is(
            &w,
            "bool_and(next_run_at > now() + interval '1 year') FROM mail.domains"
        )
        .await
    );
}

/// Everything that is destroyed because of its age, without a mail server: what makes one old
/// row, and how many of them are left.
const OLD: &[(&str, &str)] = &[
    (
        "INSERT INTO audit.audit_logs (id, category, action, resource_type, resource_id, created_at)
         VALUES (uuidv7(), 'admin', 'x', 'x', uuidv7(), now() - interval '4 years')",
        "audit.audit_logs WHERE action = 'x'",
    ),
    (
        "INSERT INTO identity.login_history (id, outcome, ip, user_agent, created_at)
         VALUES (uuidv7(interval '-2 years'), 'unknown_address', '192.0.2.1', 'x', now() - interval '2 years')",
        "identity.login_history WHERE user_agent = 'x'",
    ),
    (
        "INSERT INTO identity.outgoing_emails (id, kind, status, finished_at, created_at)
         VALUES (uuidv7(interval '-2 years'), 'message', 'done', now(), now() - interval '2 years')",
        "identity.outgoing_emails WHERE created_at < now() - interval '1 year'",
    ),
    (
        "INSERT INTO identity.user_sessions (id, user_id, stage, ip, user_agent, expires_at)
         SELECT uuidv7(), id, 'active', '192.0.2.1', 'x', now() - interval '8 days'
         FROM identity.users LIMIT 1;
         INSERT INTO identity.refresh_tokens (token_hash, session_id, expires_at)
         SELECT sha256('x'), id, now() FROM identity.user_sessions WHERE user_agent = 'x'",
        "identity.user_sessions s JOIN identity.refresh_tokens t ON t.session_id = s.id
         WHERE s.user_agent = 'x'",
    ),
    (
        "INSERT INTO identity.user_tokens (token_hash, user_id, purpose, expires_at)
         SELECT sha256('x'), id, 'invitation', now() - interval '8 days' FROM identity.users LIMIT 1",
        "identity.user_tokens WHERE token_hash = sha256('x')",
    ),
    (
        "INSERT INTO identity.api_keys (id, user_id, name, prefix, secret_hash, permissions, expires_at, created_at)
         SELECT uuidv7(), id, 'old', 'rm_12345', sha256('x'), '{x}', now() - interval '13 months',
                now() - interval '14 months' FROM identity.users LIMIT 1",
        "identity.api_keys WHERE name = 'old'",
    ),
    (
        "INSERT INTO identity.support_grants (id, user_id, customer_id, reason, created_at, expires_at)
         SELECT uuidv7(), u.id, c.id, 'an old reason', now() - interval '4 years', now() - interval '4 years' + interval '1 hour'
         FROM identity.users u, customer.customers c LIMIT 1",
        "identity.support_grants WHERE reason = 'an old reason'",
    ),
    (
        "INSERT INTO abuse.cases (id, customer_id, kind, severity, state, closed_at)
         SELECT uuidv7(), id, 'sending', 'high', 'closed', now() - interval '4 years' FROM customer.customers LIMIT 1;
         INSERT INTO abuse.case_events (id, case_id, customer_id, kind, text)
         SELECT uuidv7(), id, customer_id, 'note', 'a note' FROM abuse.cases",
        "abuse.cases k JOIN abuse.case_events e ON e.case_id = k.id",
    ),
    (
        "INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes, status, deleted_at)
         SELECT uuidv7(), customer_id, id, 'old', 1000, 'deleted', now() - interval '13 months' FROM mail.domains LIMIT 1",
        "mail.mailboxes WHERE local_part = 'old'",
    ),
    (
        "INSERT INTO mail.mail_forwarders (id, customer_id, domain_id, local_part, destinations, automatic, status, deleted_at)
         SELECT uuidv7(), customer_id, id, 'old', '{anna@example.com}', false, 'deleted', now() - interval '13 months'
         FROM mail.domains LIMIT 1",
        "mail.mail_forwarders WHERE local_part = 'old'",
    ),
    (
        "INSERT INTO billing.payment_webhooks (id, provider, event_id, event, body, processed_at)
         VALUES (uuidv7(), 'razorpay', 'done', 'x', '{\"email\": \"a@b.test\"}', now() - interval '13 months')",
        "billing.payment_webhooks WHERE event_id = 'done' AND body <> '{}'",
    ),
    (
        // One that nobody could process: with it goes what somebody paid.
        "INSERT INTO billing.payment_webhooks (id, provider, event_id, event, body, received_at, next_run_at)
         VALUES (uuidv7(), 'razorpay', 'waits', 'x', '{\"x\": 1}', now() - interval '91 days', 'infinity')",
        "billing.payment_webhooks WHERE event_id = 'waits' AND body IS NOT NULL AND processed_at IS NULL",
    ),
    (
        "INSERT INTO infrastructure.recoveries (id, servers, finished_at)
         VALUES (uuidv7(), '[]', now() - interval '13 months');
         INSERT INTO infrastructure.recovery_steps (recovery_id, step, report)
         SELECT id, 'x', '[1]' FROM infrastructure.recoveries",
        "infrastructure.recovery_steps WHERE report <> '[]'",
    ),
    (
        "INSERT INTO infrastructure.backup_jobs (server, kind, result, started_at, finished_at)
         VALUES ('platform', 'full', 'ok', now() - interval '401 days', now() - interval '401 days')",
        "infrastructure.backup_jobs WHERE finished_at < now() - interval '400 days'",
    ),
    (
        "INSERT INTO abuse.sending_counts (mailbox_id, customer_id, hour)
         SELECT id, customer_id, date_trunc('hour', now() - interval '31 days', 'UTC') FROM mail.mailboxes LIMIT 1",
        "abuse.sending_counts",
    ),
    (
        "INSERT INTO abuse.sign_in_networks (mailbox_id, customer_id, day, network, last_at)
         SELECT id, customer_id, current_date - 31, '192.0.2.0/24', now() - interval '31 days' FROM mail.mailboxes LIMIT 1",
        "abuse.sign_in_networks",
    ),
    (
        "INSERT INTO abuse.seen (mail_node_id, id, forget_at)
         SELECT id, 'x', now() FROM infrastructure.mail_nodes LIMIT 1",
        "abuse.seen",
    ),
    (
        "INSERT INTO abuse.queued (mail_node_id, queue_id, mailbox_id, forget_at)
         SELECT n.id, 'x', m.id, now() FROM infrastructure.mail_nodes n, mail.mailboxes m LIMIT 1",
        "abuse.queued",
    ),
    (
        "INSERT INTO abuse.connections (mail_node_id, span_id, mailbox_id, forget_at)
         SELECT n.id, 1, m.id, now() FROM infrastructure.mail_nodes n, mail.mailboxes m LIMIT 1",
        "abuse.connections",
    ),
    (
        "INSERT INTO abuse.dmarc_days (domain_id, customer_id, day)
         SELECT id, customer_id, current_date - 92 FROM mail.domains LIMIT 1",
        "abuse.dmarc_days",
    ),
    (
        "INSERT INTO abuse.blocklist_states (id, mail_node_id, address, list, state, ended_at)
         SELECT uuidv7(), id, '192.0.2.1', 'x', 'listed', now() - interval '13 months' FROM infrastructure.mail_nodes LIMIT 1",
        "abuse.blocklist_states",
    ),
    (
        "INSERT INTO monitoring.mail_node_checks (mail_node_id, checked_at, reachable, error)
         SELECT id, now() - interval '31 days', false, 'busy' FROM infrastructure.mail_nodes LIMIT 1",
        "monitoring.mail_node_checks WHERE checked_at < now() - interval '30 days'",
    ),
    (
        "INSERT INTO monitoring.service_alerts (id, fingerprint, name, severity, summary, action, labels, started_at, seen_at, resolved_at)
         VALUES (uuidv7(), 'x', 'x', 'urgent', 'x', 'x', '{}', now() - interval '2 years', now() - interval '2 years', now() - interval '2 years')",
        "monitoring.service_alerts",
    ),
    (
        "INSERT INTO tenant.usage_daily (customer_id, day, domains, mailboxes, storage_used_bytes, storage_booked_bytes)
         SELECT id, current_date - 1100, 0, 0, 0, 0 FROM customer.customers LIMIT 1",
        "tenant.usage_daily WHERE day < current_date - 1000",
    ),
    (
        "INSERT INTO mail.mailbox_usage_snapshots (mailbox_id, customer_id, day, used_bytes, quota_bytes)
         SELECT id, customer_id, current_date - 1100, 0, 1 FROM mail.mailboxes WHERE status = 'active' LIMIT 1",
        "mail.mailbox_usage_snapshots WHERE day < current_date - 1000",
    ),
];

/// What the workers do every hour or day.
async fn all_work(w: &World) {
    let db = Db::new(w.app.clone());
    forget_old(&db).await.unwrap();
    resellermail_abuse::clean_up(&db).await.unwrap();
    resellermail_nodes::clean_up(&db).await.unwrap();
    resellermail_monitoring::clean_up(&db).await.unwrap();
    record_usage(&db).await.unwrap();
    let payments = w.payment_worker();
    payments.erase_old_notifications().await.unwrap();
    let now = time::OffsetDateTime::now_utc().format(&Rfc3339).unwrap();
    let job = json!({"kind": "full", "result": "ok", "started_at": now, "finished_at": now});
    report(&w.root, "platform", Value::Null, job).await.unwrap();
    w.provision_later().await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn nothing_old_is_destroyed_while_the_clock_may_be_wrong() {
    let (w, ..) = with_mailbox().await;
    w.user(Home::Platform, "SUPER_ADMIN").await;
    for (make, _) in OLD {
        run(&w, (*make).to_owned()).await;
    }
    let left = async |when: &str, expected: i64| {
        let mut wrong = Vec::new();
        for (_, rows) in OLD {
            let sql = format!("SELECT count(*) FROM {rows}");
            let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .fetch_one(&w.root)
                .await
                .unwrap();
            if count != expected {
                wrong.push(format!("{count} of {rows}"));
            }
        }
        assert!(wrong.is_empty(), "{when}: {wrong:#?}");
    };
    left("made", 1).await;
    w.clock_jumps().await;
    all_work(&w).await;
    left("before the first look", 1).await;
    assert!(!w.look_at_clock().await);
    all_work(&w).await;
    left("while it waits", 1).await;
    w.waiting_is_over().await;
    all_work(&w).await;
    left("afterwards", 0).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn erasing_a_customer_does_not_wait_for_the_clock() {
    let w = World::new().await;
    let customer = w.customer(None).await;
    w.clock_jumps().await;
    w.look_at_clock().await;
    sqlx::query(
        "UPDATE customer.customers SET status = 'closed', erase_requested_at = now() WHERE id = $1",
    )
    .bind(customer)
    .execute(&w.root)
    .await
    .unwrap();
    let db = Db::new(w.app.clone());
    while resellermail_tenants::erase_customers(&db).await.unwrap() {}
    let erased = "SELECT count(*) FROM customer.customers WHERE id = $1 AND erased_at IS NOT NULL";
    assert_eq!(w.count(erased, customer).await, 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_monitoring_worker_looks_at_the_clock_and_says_so() {
    let w = World::new().await;
    let mut parts = all();
    parts.retain(|part| part.part() == "clock");
    assert_eq!(parts.len(), 1);
    let db = Db::new(w.app.clone());
    let shown = || {
        let text = resellermail_metrics::text();
        let name = "resellermail_clock_waits_until_timestamp_seconds ";
        let value = text.lines().find_map(|line| line.strip_prefix(name));
        value.map(|value| value.parse::<f64>().unwrap())
    };
    w.clock_moves("12 hours").await;
    assert!(collect(&db, &parts).await);
    assert_eq!(shown(), Some(0.0));
    assert!(
        is(
            &w,
            "last_seen > now() - interval '1 minute' FROM infrastructure.clock"
        )
        .await
    );
    w.clock_jumps().await;
    assert!(collect(&db, &parts).await);
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    #[expect(clippy::cast_precision_loss, reason = "seconds")]
    let days = (shown().unwrap() - now as f64) / 86400.0;
    assert!((2.9..3.1).contains(&days), "{days}");
}

/// A new statement that destroys something because of its age has to ask as well.
#[tokio::test]
#[ignore = "needs services"]
async fn every_function_that_deletes_by_age_asks_for_the_clock() {
    let w = World::new().await;
    let found: Vec<(String, bool)> = sqlx::query_as(
        r"SELECT f.oid::regproc::text, body.text ~ 'time_is_sure|at_most_old'
          FROM pg_proc f JOIN pg_namespace n ON n.oid = f.pronamespace
          CROSS JOIN LATERAL (SELECT pg_get_functiondef(f.oid)) body(text)
          WHERE f.prokind = 'f' AND n.nspname !~ '^(pg_|information_schema)'
            AND body.text ~* '\m(delete from|truncate|forget)' AND body.text ~* '<=? *\(*(now|current_date|billing\.today)'",
    )
    .fetch_all(&w.root)
    .await
    .unwrap();
    assert!(found.len() >= 9, "{found:?}");
    let without: Vec<_> = found.iter().filter(|(_, asks)| !asks).collect();
    assert!(without.is_empty(), "{without:?}");
}

/// Statements of the programs that delete by time and may do so with a wrong clock.
const HARMLESS: [&str; 2] = [
    // How often somebody guessed a password within the last day.
    "identity.attempt_delays",
    // Tokens of one session that have ended. The one in use is newer.
    "identity.refresh_tokens WHERE session_id = $1",
];

fn sources(folder: &Path, found: &mut Vec<String>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if !path.ends_with("tests") && !path.ends_with("target") {
                sources(&path, found);
            }
        } else if path.extension().is_some_and(|end| end == "rs") {
            found.push(fs::read_to_string(&path).unwrap());
        }
    }
}

#[test]
fn every_statement_that_deletes_by_age_asks_for_the_clock() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    sources(&root.join("crates"), &mut files);
    sources(&root.join("apps"), &mut files);
    let (mut seen, mut without) = (0, Vec::new());
    for file in &files {
        // Up to the call that sends it. What follows in the same string belongs to it.
        for part in file.split("DELETE FROM").skip(1) {
            let end = [".execute(", ".fetch_"].map(|call| part.find(call).unwrap_or(part.len()));
            // Without the times that it only writes down.
            let statement = part[..end[0].min(end[1])].replace(" = now()", "");
            if !["now()", "today()", "current_date"]
                .iter()
                .any(|time| statement.contains(time))
            {
                continue;
            }
            seen += 1;
            let harmless = HARMLESS
                .iter()
                .any(|words| statement.trim_start().starts_with(words));
            if !harmless && !statement.contains("infrastructure.time_is_sure()") {
                without.push(statement);
            }
        }
    }
    assert!(seen >= 9, "only {seen} found");
    assert!(without.is_empty(), "{without:#?}");
}
