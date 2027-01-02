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

/// What was written with a time two years ahead: rows, and what has to be true of them once
/// the clock is right.
const AHEAD: &[(&str, &str)] = &[
    (
        "UPDATE mail.mailboxes SET next_run_at = {t}, leased_until = {t}, checked_at = {t},
             sending_blocked_at = {t}, sending_block_rank = 1, purge_at = {t},
             release_requested_at = {t}, address_free_at = {t}",
        "bool_and(release_requested_at <= now() AND address_free_at <= now()
             AND next_run_at <= now() AND leased_until IS NULL AND checked_at <= now()
             AND sending_blocked_at <= now() AND purge_at > now() + interval '1 year') FROM mail.mailboxes",
    ),
    (
        "INSERT INTO mail.former_names (mailbox_id, domain_id, customer_id, local_part, reason, until)
             SELECT id, domain_id, customer_id, 'before', 'renamed', {t} FROM mail.mailboxes",
        "bool_and(until <= now()) FROM mail.former_names",
    ),
    (
        "INSERT INTO mail.resting_names (mailbox_id, domain_id, customer_id, local_part, revision, rest_seen_at)
             SELECT id, domain_id, customer_id, 'rests', 1, {t} FROM mail.mailboxes",
        "bool_and(rest_seen_at <= now()) FROM mail.resting_names",
    ),
    (
        "INSERT INTO mail.handovers (mailbox_id, shared_id, domain_id, customer_id, folder, old_mail,
             open_there, finished_at, next_run_at, leased_until)
         SELECT id, uuidv7(), domain_id, customer_id, 'Anna', 'copying', true, {t}, {t}, {t}
         FROM mail.mailboxes",
        "bool_and(finished_at <= now() AND next_run_at <= now() AND leased_until IS NULL)
         FROM mail.handovers",
    ),
    (
        "UPDATE mail.domains SET next_run_at = {t}, leased_until = {t}, mailboxes_compared_at = {t}",
        "bool_and(next_run_at <= now() AND leased_until IS NULL AND mailboxes_compared_at <= now()) FROM mail.domains",
    ),
    (
        "UPDATE customer.customers SET full_told_at = {t}, countries_since = {t}, countries_told_at = {t}, networks_told_at = {t}",
        "bool_and(greatest(full_told_at, countries_since, countries_told_at, networks_told_at) <= now()) FROM customer.customers",
    ),
    (
        "UPDATE mail.mailboxes SET countries_told_at = {t}",
        "bool_and(countries_told_at <= now()) FROM mail.mailboxes",
    ),
    (
        "UPDATE identity.users SET countries_told_at = {t}",
        "bool_and(countries_told_at <= now()) FROM identity.users",
    ),
    (
        "INSERT INTO trace.sign_in_countries (mailbox_id, customer_id, country, first_at, last_at, new_at, way)
         SELECT id, customer_id, 'IN', {t}, {t}, {t}, 'imap' FROM mail.mailboxes",
        "bool_and(greatest(first_at, last_at, new_at) <= now()) FROM trace.sign_in_countries",
    ),
    (
        "INSERT INTO trace.wrong_networks (mailbox_id, customer_id, since, last_at, count, way, told_at)
         SELECT id, customer_id, {t}, {t}, 1, 'imap', {t} FROM mail.mailboxes",
        "bool_and(greatest(since, last_at, told_at) <= now()) FROM trace.wrong_networks",
    ),
    (
        "INSERT INTO trace.refused_addresses (hour, address, customer_id, count, networks, last_at, told_at)
         SELECT {t}, '198.51.100.9', id, 1, 0, {t}, {t} FROM customer.customers",
        "count(*) = 0 FROM trace.refused_addresses",
    ),
    (
        "UPDATE mail.domain_dns_records SET checked_at = {t}, failing_since = {t}",
        "bool_and(checked_at <= now() AND failing_since <= now()) FROM mail.domain_dns_records",
    ),
    (
        "INSERT INTO mail.mail_forwarders (id, customer_id, domain_id, local_part, destinations, automatic, next_run_at, leased_until)
         SELECT uuidv7(), customer_id, id, 'x', '{anna@example.com}', false, {t}, {t} FROM mail.domains",
        "bool_and(next_run_at <= now() AND leased_until IS NULL) FROM mail.mail_forwarders",
    ),
    (
        "UPDATE infrastructure.mail_zone SET next_run_at = {t}, leased_until = {t}, compared_at = {t}",
        "next_run_at <= now() AND leased_until IS NULL AND compared_at <= now() FROM infrastructure.mail_zone",
    ),
    (
        "INSERT INTO infrastructure.mail_names (name, type, value, publish_at, next_check_at, changed_at, failing_since)
         VALUES ('x', 'TXT', 'x', {t}, {t}, {t}, {t})",
        "bool_and(publish_at <= now() AND next_check_at <= now() AND changed_at <= now()
             AND failing_since <= now()) FROM infrastructure.mail_names",
    ),
    (
        // The item belongs to the round that has begun: it has to be copied again.
        "INSERT INTO infrastructure.mail_moves (id, domain_id, customer_id, source_node_id, target_node_id,
             status, close_at, closed_at, round_started_at, next_run_at, leased_until)
         SELECT uuidv7(), id, customer_id, mail_node_id, uuidv7(), 'closing', now(), {t}, {t}, {t}, {t} FROM mail.domains;
         INSERT INTO infrastructure.mail_move_items (move_id, kind, item_id, source_engine_id, prepared_at, copied_at)
         SELECT id, 'mailbox', uuidv7(), 'x', {t}, {t} FROM infrastructure.mail_moves",
        "bool_and(m.closed_at <= now() AND m.round_started_at <= now() AND m.next_run_at <= now()
             AND m.leased_until IS NULL AND i.prepared_at IS NULL AND i.copied_at IS NULL)
         FROM infrastructure.mail_moves m JOIN infrastructure.mail_move_items i ON i.move_id = m.id",
    ),
    (
        "INSERT INTO infrastructure.move_worker (instance, seen_at, nodes) VALUES (uuidv7(), {t}, '{}')",
        "bool_and(seen_at <= now()) FROM infrastructure.move_worker",
    ),
    (
        "INSERT INTO billing.subscriptions (id, customer_id, plan_id, interval, status,
             period_start, period_end, anchor_day, next_run_at, leased_until)
         SELECT uuidv7(), CASE v.status WHEN 'active' THEN c.id ELSE uuidv7() END, uuidv7(), 'month', v.status, current_date, current_date + 20, 1, {t}, {t}
         FROM customer.customers c, (VALUES ('active'), ('grace')) v (status)",
        "bool_and(next_run_at <= now() AND leased_until IS NULL) FROM billing.subscriptions",
    ),
    (
        "INSERT INTO billing.document_file_work (document_id, next_run_at) VALUES (uuidv7(), {t})",
        "bool_and(next_run_at <= now()) FROM billing.document_file_work",
    ),
    (
        "INSERT INTO billing.payment_requests (id, buyer_reseller_id, purpose, description, amount_minor, status, expires_at, next_run_at, leased_until)
         VALUES (uuidv7(), uuidv7(), 'top_up', 'x', 100, 'creating', {t}, {t}, {t})",
        "bool_and(next_run_at <= now() AND leased_until IS NULL) FROM billing.payment_requests",
    ),
    (
        "INSERT INTO billing.refunds (id, payment_id, amount_minor, reason, status, provider_refund_id, next_run_at, leased_until)
         VALUES (uuidv7(), uuidv7(), 1, 'request', 'pending', 'x', {t}, {t})",
        "bool_and(next_run_at <= now() AND leased_until IS NULL) FROM billing.refunds",
    ),
    (
        "INSERT INTO billing.payment_webhooks (id, provider, event_id, event, body, next_run_at)
         VALUES (uuidv7(), 'razorpay', 'late', 'x', '{}', {t}), (uuidv7(), 'razorpay', 'given up', 'x', '{}', 'infinity')",
        "bool_and(CASE event_id WHEN 'late' THEN next_run_at <= now() ELSE next_run_at = 'infinity' END)
         FROM billing.payment_webhooks",
    ),
    (
        "INSERT INTO billing.summary_entries (id, reseller_id, kind, subscription_id, customer_name, notice, created_at, sent_at)
         VALUES (uuidv7(), uuidv7(), 'renewed', uuidv7(), 'x', '{}', {t}, {t})",
        "bool_and(created_at <= now() AND sent_at <= now()) FROM billing.summary_entries",
    ),
    (
        "DELETE FROM identity.outgoing_emails;
         INSERT INTO identity.outgoing_emails (id, kind, status, payload, next_attempt_at, created_at, refused_since, finished_at)
         VALUES (uuidv7(), 'message', 'queued', 'x', {t}, {t}, {t}, NULL),
             (uuidv7(), 'message', 'done', NULL, now(), now(), NULL, {t}),
             (uuidv7(), 'message', 'failed', NULL, now(), now(), NULL, {t})",
        "bool_and(next_attempt_at <= now() AND created_at <= now() AND (refused_since <= now()) IS NOT FALSE
             AND (finished_at <= now()) IS NOT FALSE) FROM identity.outgoing_emails",
    ),
    (
        "INSERT INTO infrastructure.backup_jobs (server, kind, result, started_at, finished_at)
         VALUES ('platform', 'full', 'ok', {t} - interval '1 minute', {t})",
        "bool_and(started_at <= now() AND finished_at <= now()) FROM infrastructure.backup_jobs",
    ),
    (
        "INSERT INTO infrastructure.backup_servers (server, reported_at, log_archived_until, newest_restorable)
         VALUES ('platform', {t}, {t}, {t})",
        "bool_and(reported_at <= now() AND log_archived_until <= now() AND newest_restorable <= now())
         FROM infrastructure.backup_servers",
    ),
    (
        "INSERT INTO monitoring.findings (name, found, since, checked_at) VALUES ('wallets_differ', 1, {t}, {t})",
        "bool_and(since <= now() AND checked_at <= now()) FROM monitoring.findings",
    ),
    (
        // One that is on, one that is over, and one that was on already.
        "INSERT INTO monitoring.service_alerts (id, fingerprint, name, severity, summary, action, labels, started_at, seen_at, resolved_at)
         VALUES (uuidv7(), 'on', 'x', 'urgent', 'x', 'x', '{}', {t}, {t}, NULL),
             (uuidv7(), 'on', 'x', 'urgent', 'x', 'x', '{}', {t} - interval '1 day', {t}, {t}),
             (uuidv7(), 'before', 'x', 'urgent', 'x', 'x', '{}', now() - interval '1 day', {t}, NULL)",
        "count(*) = 2 AND bool_and(started_at <= now() AND seen_at <= now() AND resolved_at IS NULL)
         FROM monitoring.service_alerts",
    ),
    (
        "INSERT INTO monitoring.mail_node_checks (mail_node_id, checked_at, reachable, response_ms, queue_length)
         SELECT id, {t}, true, 1, 0 FROM infrastructure.mail_nodes",
        "NOT EXISTS (SELECT FROM monitoring.mail_node_checks WHERE checked_at > now())",
    ),
    (
        "INSERT INTO abuse.sending_counts (mailbox_id, customer_id, hour)
         SELECT id, customer_id, date_trunc('hour', {t}, 'UTC') FROM mail.mailboxes;
         INSERT INTO abuse.sign_in_networks (mailbox_id, customer_id, day, network, last_at)
         SELECT id, customer_id, ({t})::date, '192.0.2.0/24', {t} FROM mail.mailboxes",
        "NOT EXISTS (SELECT FROM abuse.sending_counts) AND NOT EXISTS (SELECT FROM abuse.sign_in_networks)",
    ),
    (
        "INSERT INTO abuse.event_sources (mail_node_id, last_at) SELECT id, {t} FROM infrastructure.mail_nodes",
        "bool_and(last_at <= now()) FROM abuse.event_sources",
    ),
    (
        "INSERT INTO abuse.blocklist_states (id, mail_node_id, address, list, state, since, checked_at)
         SELECT uuidv7(), id, '192.0.2.1', 'x', 'listed', {t}, {t} FROM infrastructure.mail_nodes",
        "bool_and(since <= now() AND checked_at <= now()) FROM abuse.blocklist_states",
    ),
    (
        // What happened before the end of a case must stay before it.
        "INSERT INTO abuse.cases (id, customer_id, kind, severity, state, opened_at, updated_at, closed_at)
         VALUES (uuidv7(), uuidv7(), 'sending', 'high', 'closed', {t}, {t}, {t});
         INSERT INTO abuse.case_events (id, case_id, customer_id, kind, at)
         SELECT uuidv7(), id, customer_id, 'blocked', {t} - interval '1 hour' FROM abuse.cases",
        "bool_and(k.opened_at <= now() AND k.updated_at <= now() AND k.closed_at <= now() AND e.at < k.closed_at)
         FROM abuse.cases k JOIN abuse.case_events e ON e.case_id = k.id",
    ),
];

/// As a program with a wrong clock would have written them.
async fn write_ahead(w: &World) {
    // The rows name others that do not matter here.
    run(
        w,
        "DO $$ DECLARE f record; BEGIN
             FOR f IN SELECT conrelid::regclass AS place, conname FROM pg_constraint WHERE contype = 'f' AND conparentid = 0 LOOP
                 EXECUTE format('ALTER TABLE %s DROP CONSTRAINT %I', f.place, f.conname);
             END LOOP; END $$"
            .into(),
    )
    .await;
    for (make, _) in AHEAD {
        let make = make.replace("{t}", "now() + interval '2 years'");
        // As with that clock, so without the trigger that knows what a report cannot say.
        run(
            w,
            format!("BEGIN; SET LOCAL session_replication_role = replica; {make}; COMMIT"),
        )
        .await;
    }
}

async fn still_ahead(w: &World) -> Vec<&'static str> {
    let mut wrong = Vec::new();
    for (_, right) in AHEAD {
        if !is(w, right).await {
            wrong.push(*right);
        }
    }
    wrong
}

/// What a worker held or put off with a wrong clock would wait as long as that was ahead. Also
/// what nobody took meanwhile, so long before the last look.
#[tokio::test]
#[ignore = "needs services"]
async fn work_that_was_put_off_goes_on_once_the_clock_is_back() {
    let (w, ..) = with_mailbox().await;
    w.clock_moves("30 days").await;
    assert!(!w.look_at_clock().await);
    // Twenty minutes later, seen from the wrong time. And something that waits on purpose.
    run(
        &w,
        "UPDATE mail.mailboxes SET next_run_at = now() + interval '30 days 20 minutes',
             leased_until = now() + interval '30 days';
         INSERT INTO identity.outgoing_emails (id, kind, payload, next_attempt_at)
         VALUES (uuidv7(), 'message', 'x', now() + interval '28 days');
         UPDATE mail.domains SET next_run_at = now() + interval '100 years'"
            .into(),
    )
    .await;
    w.clock_moves("-30 days").await;
    assert!(w.look_at_clock().await);
    assert!(
        is(
            &w,
            "bool_and(next_run_at <= now() AND leased_until IS NULL) FROM mail.mailboxes"
        )
        .await
    );
    let emails =
        "bool_and(next_attempt_at <= now()) FROM identity.outgoing_emails WHERE status = 'queued'";
    assert!(is(&w, emails).await);
    assert!(
        is(
            &w,
            "bool_and(next_run_at > now() + interval '1 year') FROM mail.domains"
        )
        .await
    );
}

/// The wrong time was there for seconds, between two looks. So nobody saw a jump.
#[tokio::test]
#[ignore = "needs services"]
async fn what_was_written_with_a_future_time_does_not_stay_in_the_way() {
    let (w, ..) = with_mailbox().await;
    write_ahead(&w).await;
    let before = still_ahead(&w).await;
    assert_eq!(before.len(), AHEAD.len(), "{before:#?}");
    assert!(w.look_at_clock().await);
    let left = still_ahead(&w).await;
    assert!(left.is_empty(), "{left:#?}");
}

/// The clock went back further than it should. Then what the right clock wrote lies ahead.
#[tokio::test]
#[ignore = "needs services"]
async fn a_clock_that_is_behind_destroys_no_records() {
    let (w, ..) = with_mailbox().await;
    write_ahead(&w).await;
    w.clock_moves("-2 years").await;
    // Whoever comes before the look does not know it.
    assert!(!Db::new(w.app.clone()).put_times_right().await.unwrap());
    let kept = "EXISTS (SELECT FROM abuse.sending_counts) AND EXISTS (SELECT FROM abuse.sign_in_networks) AND EXISTS (SELECT FROM infrastructure.backup_jobs
            WHERE finished_at > now() + interval '1 year')";
    assert!(is(&w, kept).await);
    assert!(
        is(
            &w,
            "count(*) = 1 FROM monitoring.mail_node_checks WHERE checked_at > now()"
        )
        .await
    );
    for _ in 0..2 {
        assert!(w.look_at_clock().await);
        assert!(is(&w, kept).await);
        // Work goes on, and the alarm for the mail server sees.
        assert!(is(&w, "bool_and(next_run_at <= now()) FROM mail.mailboxes").await);
        assert!(
            is(
                &w,
                "count(*) = 0 FROM monitoring.mail_node_checks WHERE checked_at > now()"
            )
            .await
        );
        w.clock_moves("12 hours").await;
    }
    // After three days it counts as the right one, or at once if a person says so.
    let done = confirm_clock(&Db::new(w.app.clone()), "Anna: phone").await;
    assert!(done.is_err(), "nobody has looked");
    w.look_at_clock().await;
    let done = confirm_clock(&Db::new(w.app.clone()), "Anna: phone").await;
    assert!(done.unwrap().waited_until.is_some());
    assert!(w.look_at_clock().await);
    let left = still_ahead(&w).await;
    assert!(left.is_empty(), "{left:#?}");

    write_ahead_again(&w).await;
    w.clock_moves("-2 years").await;
    w.look_at_clock().await;
    assert!(is(&w, kept_backup()).await);
    time_passes(&w, 72).await;
    assert!(!is(&w, kept_backup()).await);
}

const fn kept_backup() -> &'static str {
    "EXISTS (SELECT FROM infrastructure.backup_jobs WHERE finished_at > now() + interval '1 year')"
}

async fn write_ahead_again(w: &World) {
    run(
        w,
        "BEGIN; SET LOCAL session_replication_role = replica;
         UPDATE infrastructure.backup_jobs SET finished_at = now() + interval '2 years'; COMMIT"
            .into(),
    )
    .await;
}

/// What a person or a rule has put off waits on, however long.
#[tokio::test]
#[ignore = "needs services"]
async fn what_waits_on_purpose_goes_on_waiting() {
    let (w, ..) = with_mailbox().await;
    // As after a restore: one is held for a decision, one is deleted in seven days.
    run(
        &w,
        "BEGIN; SET LOCAL session_replication_role = replica;
         INSERT INTO mail.domains (id, customer_id, name, status, verified_at, mail_node_id, next_run_at)
         SELECT uuidv7(), customer_id, v.name, v.status, now(), mail_node_id, now() + v.pause
         FROM mail.domains, (VALUES ('held.test', 'verified', interval '100 years'),
             ('gone.test', 'deleting', interval '7 days 1 hour'),
             ('wrong.test', 'deleting', interval '2 years')) v (name, status, pause);
         INSERT INTO infrastructure.mail_moves (id, domain_id, customer_id, source_node_id, target_node_id,
             status, close_at, opened_at, clean_at, next_run_at)
         SELECT uuidv7(), id, customer_id, mail_node_id, uuidv7(), v.status, v.close, v.opened, v.clean, v.next
         FROM mail.domains JOIN (VALUES
             ('held.test', 'planned', now() + interval '90 days', NULL, NULL, now() + interval '88 days'),
             ('gone.test', 'opened', now(), now(), now() + interval '7 days', now() + interval '7 days'))
             v (name, status, close, opened, clean, next) USING (name);
         INSERT INTO billing.subscriptions (id, customer_id, plan_id, interval, status,
             period_start, period_end, anchor_day, next_run_at)
         SELECT uuidv7(), customer_id, uuidv7(), 'year', 'active', current_date, current_date + 365, 1,
             now() + interval '358 days' FROM mail.domains WHERE name = 'held.test';
         UPDATE mail.mailboxes SET purge_at = now() + interval '30 days', next_run_at = now() + interval '1 day';
         COMMIT"
            .into(),
    )
    .await;
    let times = "SELECT array_agg(t ORDER BY t) FROM (
        SELECT next_run_at FROM mail.domains WHERE name IN ('held.test', 'gone.test')
        UNION ALL SELECT next_run_at FROM infrastructure.mail_moves
        UNION ALL SELECT clean_at FROM infrastructure.mail_moves WHERE clean_at IS NOT NULL
        UNION ALL SELECT next_run_at FROM billing.subscriptions
        UNION ALL SELECT purge_at FROM mail.mailboxes
        UNION ALL SELECT next_run_at FROM mail.mailboxes) x (t)";
    let read = async || -> Vec<time::OffsetDateTime> {
        sqlx::query_scalar(times).fetch_one(&w.root).await.unwrap()
    };
    let before = read().await;
    assert_eq!(before.len(), 8);
    // Also the slow part, which a step back brings about.
    w.clock_moves("-1 minute").await;
    w.look_at_clock().await;
    assert_eq!(read().await, before);
    // Nobody knows whether it was held after a restore, so it is not destroyed at once.
    assert!(
        is(
            &w,
            "next_run_at BETWEEN now() + interval '6 days' AND now() + interval '7 days'
             FROM mail.domains WHERE name = 'wrong.test'"
        )
        .await
    );
}

/// After months with a wrong clock there is more than one transaction should do.
#[tokio::test]
#[ignore = "needs services"]
async fn many_rows_are_put_right_in_parts_and_locked_ones_later() {
    let (w, ..) = with_mailbox().await;
    run(
        &w,
        "INSERT INTO monitoring.mail_node_checks (mail_node_id, checked_at, reachable, error)
         SELECT id, now() + n * interval '1 day', false, 'busy'
         FROM infrastructure.mail_nodes, generate_series(1, 1001) n;
         UPDATE mail.mailboxes SET next_run_at = now() + interval '1 year';
         UPDATE mail.domains SET next_run_at = now() + interval '1 year'"
            .into(),
    )
    .await;
    let db = Db::new(w.app.clone());
    let mut other = w.root.begin().await.unwrap();
    sqlx::query("SELECT id FROM mail.mailboxes FOR UPDATE")
        .execute(&mut *other)
        .await
        .unwrap();
    assert!(db.put_times_right().await.unwrap(), "there is more");
    assert!(
        is(
            &w,
            "count(*) = 1 FROM monitoring.mail_node_checks WHERE checked_at > now()"
        )
        .await
    );
    assert!(is(&w, "bool_and(next_run_at <= now()) FROM mail.domains").await);
    assert!(!db.put_times_right().await.unwrap());
    assert!(
        is(
            &w,
            "count(*) = 0 FROM monitoring.mail_node_checks WHERE checked_at > now()"
        )
        .await
    );
    assert!(is(&w, "bool_and(next_run_at > now()) FROM mail.mailboxes").await);
    other.rollback().await.unwrap();
    assert!(!db.put_times_right().await.unwrap());
    assert!(is(&w, "bool_and(next_run_at <= now()) FROM mail.mailboxes").await);
}

/// Times that nobody puts right, and why that is well.
const LEFT_ALONE: &[(&str, &str)] = &[
    // On purpose: a person or a rule says when something ends or begins.
    ("mail.mailboxes", "purge_at"),
    ("infrastructure.mail_moves", "close_at clean_at"),
    (
        "infrastructure.backup_servers",
        "next_backup_at restored_to",
    ),
    (
        "infrastructure.clock",
        "last_seen expected waits_until rows_wait_until",
    ),
    ("billing.payment_requests", "expires_at"),
    ("billing.subscriptions", "period_start period_end"),
    ("billing.charges", "period_start period_end"),
    ("billing.tax_settings", "valid_from"),
    ("identity.api_keys", "expires_at"),
    (
        "identity.mfa_settings",
        "pending_expires_at email_code_expires_at",
    ),
    ("identity.outgoing_emails", "valid_until"),
    ("identity.refresh_tokens", "expires_at"),
    ("identity.support_grants", "expires_at"),
    ("identity.user_sessions", "expires_at"),
    ("identity.user_tokens", "expires_at"),
    ("mail.mailbox_links", "expires_at"),
    // Only shown. The link has its own.
    ("mail.mailboxes", "invitation_expires_at"),
    // Seven days after a change, and only while the time is sure. If it was ahead, the owner
    // confirms the address again.
    ("mail.mailbox_recovery", "usable_from"),
    ("imports.microsoft_consents", "expires_at"),
    // Until when something is remembered. Longer does no harm.
    ("abuse.connections", "forget_at"),
    ("abuse.queued", "forget_at"),
    ("abuse.seen", "forget_at"),
    // The program that reads it knows about the clock.
    ("identity.attempt_delays", "blocked_until updated_at"),
    // Records of what happened. They are never changed, and only shown or kept too long.
    ("abuse.dmarc_days", "day"),
    ("infrastructure.webhook_receiver", "created_at"),
    ("infrastructure.webhook_messages", "at"),
    ("audit.audit_logs", "created_at"),
    ("billing.charges", "created_at"),
    ("billing.disputes", "created_at updated_at"),
    ("billing.document_files", "created_at"),
    ("billing.documents", "issued_on month created_at"),
    ("billing.payment_reversals", "settled_at"),
    ("billing.payments", "created_at"),
    ("billing.prices", "created_at ended_at"),
    ("billing.profile_versions", "created_at"),
    ("billing.tax_settings", "created_at"),
    ("identity.login_history", "created_at"),
    ("infrastructure.planned_upgrades", "announced_at ended_at"),
    ("infrastructure.recoveries", "started_at finished_at"),
    ("infrastructure.recovery_state", "known_since"),
    ("infrastructure.recovery_steps", "done_at"),
    ("reseller.wallet_ledger", "created_at"),
    // The row goes because of its other time.
    ("abuse.sign_in_networks", "day"),
    // Written again when that day comes.
    ("mail.mailbox_usage_snapshots", "day"),
    ("tenant.usage_daily", "day"),
    // Compared with today, so another day begins a new count.
    ("imports.mailboxes", "day"),
    // Only shown, or only asked whether there is one.
    ("imports.failures", "sent_at created_at"),
    ("imports.jobs", "created_at ended_at told_switch_at"),
    (
        "imports.mailboxes",
        "told_at password_told_at checked_at created_at ended_at",
    ),
    ("imports.microsoft_consents", "created_at"),
    ("imports.microsoft_tenants", "consented_at"),
    ("imports.switch", "stopped_at"),
    ("billing.document_file_work", "done_at"),
    // Blocked or not is all that counts, and a given plan has no end.
    ("billing.given_plans", "created_at updated_at"),
    (
        "billing.reseller_totals",
        "blocked_at created_at updated_at",
    ),
    ("billing.payment_requests", "created_at paid_at"),
    ("billing.payment_webhooks", "received_at"),
    ("billing.plans", "created_at updated_at"),
    ("billing.profiles", "updated_at"),
    ("billing.refunds", "created_at finished_at"),
    ("billing.subscriptions", "created_at ended_at"),
    (
        "customer.customers",
        "created_at updated_at billing_blocked_at sending_blocked_at erase_requested_at erased_at recovered_told_at",
    ),
    ("identity.api_keys", "created_at last_used_at revoked_at"),
    ("identity.mfa_recovery_codes", "used_at"),
    ("identity.mfa_settings", "confirmed_at"),
    ("identity.refresh_tokens", "created_at used_at"),
    ("identity.support_grants", "created_at ended_at"),
    ("identity.user_permissions", "granted_at"),
    ("identity.user_roles", "granted_at"),
    // One ahead does not count as a confirmation.
    (
        "identity.user_sessions",
        "created_at last_seen_at revoked_at confirmed_at",
    ),
    ("identity.user_tokens", "created_at used_at"),
    (
        "identity.users",
        "password_changed_at created_at updated_at last_sign_in_at",
    ),
    ("infrastructure.mail_move_items", "compared_at finished_at"),
    (
        "infrastructure.mail_moves",
        "cancel_requested_at created_at ended_at",
    ),
    (
        "infrastructure.mail_nodes",
        "created_at updated_at removed_at",
    ),
    (
        "mail.domains",
        "created_at verified_at deleted_at sending_since moving_since",
    ),
    ("mail.mail_forwarders", "created_at deleted_at"),
    // The last is when an old message arrived.
    (
        "mail.handovers",
        "requested_at address_moved_at undone_at reached_at",
    ),
    ("mail.mailbox_links", "created_at used_at"),
    // The rules of a company have no end, and what is due goes by its number.
    ("mail.rules", "changed_at"),
    ("mail.rule_senders", "created_at"),
    ("mail.rule_copies", "created_at"),
    ("mail.rules_due", "created_at"),
    // Used or not is all that counts.
    ("mail.mailbox_recovery_codes", "used_at"),
    ("mail.mailbox_sessions", "created_at"),
    ("mail.mailbox_members", "created_at"),
    // A person says when, and the end asks whether the time is sure. The rest is only shown, or
    // the row stays for longer.
    ("mail.mailbox_absences", "starts_at ends_at set_at ended_at"),
    // Later than now counts as young: such an address goes with the next new password.
    ("mail.mailbox_recovery", "confirmed_at former_confirmed_at"),
    ("mail.list_members", "created_at"),
    ("mail.mailbox_imports", "created_at"),
    (
        "mail.mailboxes",
        "created_at deleted_at missing_since revoke_requested_at cancel_mail_requested_at password_lost_at password_lost_told_at password_recovered_at",
    ),
    ("mail.program_dns_records", "checked_at"),
    ("reseller.brand_blocks", "blocked_at"),
    ("reseller.brands", "updated_at"),
    ("reseller.sign_in_rules", "updated_at"),
    ("customer.sign_in_rules", "updated_at"),
    ("reseller.reseller_wallets", "updated_at"),
    ("reseller.resellers", "created_at updated_at"),
    ("reseller.subdomains", "created_at"),
    ("reseller.support_contacts", "updated_at"),
    ("public._sqlx_migrations", "installed_on"),
    // The mail log. Its days go by the clock of the mail servers, and only while the time is
    // sure; a test in `mail_log` looks. The next report puts the times of a server right.
    ("trace.deliveries", "day changed_at next_try"),
    ("trace.sign_ins", "day first_at last_at"),
    ("trace.last_sign_ins", "at before_at"),
    ("trace.unknown_recipients", "day last_at"),
    ("trace.lists_written_to", "at"),
    ("trace.unproven", "at"),
    ("trace.batches", "at"),
    ("trace.cancelled", "at"),
    ("trace.servers", "since last_at"),
    ("trace.gaps", "from_at to_at"),
];

/// A new column with a time belongs into the list of 0037 or into the one above.
#[tokio::test]
#[ignore = "needs services"]
async fn somebody_has_thought_about_every_time_in_the_database() {
    let w = World::new().await;
    let mut known: Vec<(String, String)> =
        sqlx::query_as("SELECT DISTINCT place, unnest(columns) FROM infrastructure.times_ahead()")
            .fetch_all(&w.root)
            .await
            .unwrap();
    for (table, columns) in LEFT_ALONE {
        let columns = columns.split(' ');
        known.extend(columns.map(|column| ((*table).to_owned(), column.to_owned())));
    }
    known.sort();
    let all: Vec<(String, String)> = sqlx::query_as(
        "SELECT format('%I.%I', n.nspname, c.relname), a.attname::text
         FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE c.relkind IN ('r', 'p') AND NOT c.relispartition AND a.attnum > 0 AND NOT a.attisdropped
           AND a.atttypid IN ('timestamptz'::regtype, 'timestamp'::regtype, 'date'::regtype)
           AND n.nspname !~ '^(pg_|information_schema)'",
    )
    .fetch_all(&w.root)
    .await
    .unwrap();
    let new: Vec<_> = all.iter().filter(|one| !known.contains(one)).collect();
    assert!(new.is_empty(), "in neither list: {new:#?}");
    let gone: Vec<_> = known.iter().filter(|one| !all.contains(one)).collect();
    assert!(gone.is_empty(), "no such column: {gone:#?}");
    let twice: Vec<_> = known.windows(2).filter(|two| two[0] == two[1]).collect();
    assert!(twice.is_empty(), "in both lists: {twice:#?}");
}

/// Everything that is destroyed because of its age, without a mail server: what makes one old
/// row, and how many of them are left.
const OLD: &[(&str, &str)] = &[
    (
        "INSERT INTO infrastructure.webhook_messages
             (receiver_id, kind, at, resource_kind, resource_id, state, finished_at)
         VALUES (uuidv7(), 'x', now(), 'x', uuidv7(), 'delivered', now() - interval '31 days')",
        "infrastructure.webhook_messages",
    ),
    (
        "INSERT INTO infrastructure.webhook_receiver
             (id, url, events, secret, former_secret, former_until)
         VALUES (uuidv7(), 'x', '{x}', 'x', 'x', now() - interval '1 day')",
        "infrastructure.webhook_receiver WHERE former_secret IS NOT NULL",
    ),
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
        "INSERT INTO mail.mailbox_links (token_hash, mailbox_id, customer_id, purpose, email, expires_at)
         SELECT sha256('x'), id, customer_id, 'invite', 'a@b.test', now() - interval '8 days' FROM mail.mailboxes LIMIT 1",
        "mail.mailbox_links",
    ),
    (
        "INSERT INTO mail.mailbox_sessions (token_hash, mailbox_id, customer_id, created_at, expires_at)
         SELECT sha256('x'), id, customer_id, now() - interval '2 days', now() - interval '2 days' FROM mail.mailboxes LIMIT 1",
        "mail.mailbox_sessions",
    ),
    (
        "INSERT INTO mail.mailbox_recovery (mailbox_id, customer_id, email, confirmed_at, usable_from,
             former_email, former_confirmed_at)
         SELECT id, customer_id, 'a@b.test', now() - interval '15 days', now() - interval '8 days',
             'old@b.test', now() - interval '1 year' FROM mail.mailboxes LIMIT 1",
        "mail.mailbox_recovery WHERE former_email IS NOT NULL",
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
const HARMLESS: [&str; 4] = [
    // How often somebody guessed a password within the last day.
    "identity.attempt_delays",
    // Tokens of one session that have ended. The one in use is newer.
    "identity.refresh_tokens WHERE session_id = $1",
    // One request to Microsoft, by its secret. It works once, and not after its time.
    "imports.microsoft_consents WHERE state_hash = $1",
    // Visits of one owner to the own page, while the owner signs in anew.
    "mail.mailbox_sessions\n             WHERE mailbox_id = $1",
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
