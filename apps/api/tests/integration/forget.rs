//! Old records are deleted, and nothing that is not old enough.

use resellermail_rbac::Db;
use resellermail_tenants::forget_old;

use crate::{
    mailboxes::with_mailbox,
    world::{Home, World},
};

/// Table, column with the time, and how many days it is kept.
const KEPT: [(&str, &str, i32); 4] = [
    ("audit.audit_logs", "created_at", 1096),
    ("identity.login_history", "created_at", 366),
    ("identity.outgoing_emails", "created_at", 366),
    ("identity.api_keys", "revoked_at", 366),
];

async fn count(w: &World, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
        .fetch_one(&w.root)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "needs services"]
async fn old_records_go_and_the_others_stay() {
    let w = World::new().await;
    let user = w.user(Home::Platform, "SUPER_ADMIN").await;
    let db = Db::new(w.app.clone());
    w.sign_in(&user).await;
    w.sign_in(&w.user(Home::Platform, "SUPER_ADMIN").await)
        .await;
    w.deliver().await;
    let rows = format!(
        "INSERT INTO identity.api_keys (id, user_id, name, prefix, secret_hash, permissions,
             revoked_at, expires_at)
         SELECT uuidv7(), '{}', 'a key', 'rm_12345', sha256(n::text::bytea), '{{x}}', now(),
             now() + interval '1 day'
         FROM generate_series(1, 5) n",
        user.id
    );
    sqlx::query(sqlx::AssertSqlSafe(rows))
        .execute(&w.root)
        .await
        .unwrap();
    assert_eq!(forget_old(&db).await.unwrap(), 0, "all is new");

    for (table, time, days) in KEPT {
        let all = count(&w, &format!("SELECT count(*) FROM {table}")).await;
        assert!(all >= 2, "{table}");
        let age = |days: i32| {
            let sql = format!(
                "UPDATE {table} SET {time} = now() - interval '{days} days'
                 WHERE id = (SELECT id FROM {table} ORDER BY id LIMIT 1)"
            );
            sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&w.root)
        };
        age(days - 2).await.unwrap();
        forget_old(&db).await.unwrap();
        assert_eq!(
            count(&w, &format!("SELECT count(*) FROM {table}")).await,
            all,
            "{table}"
        );
        age(days).await.unwrap();
        assert_eq!(forget_old(&db).await.unwrap(), 1, "{table}");
        assert_eq!(
            count(&w, &format!("SELECT count(*) FROM {table}")).await,
            all - 1,
            "{table}"
        );
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn sessions_and_links_go_soon_after_their_end() {
    let w = World::new().await;
    let user = w.user(Home::Platform, "SUPER_ADMIN").await;
    let other = w.user(Home::Platform, "SUPER_ADMIN").await;
    let db = Db::new(w.app.clone());
    let customer = w.customer(None).await;
    let (ended, token) = (w.sign_in(&user).await, w.sign_in(&other).await);
    w.opened(&ended, customer).await;
    w.sql(
        "UPDATE identity.user_sessions SET revoked_at = now() - interval '6 days'
           WHERE id = (SELECT session_id FROM identity.support_grants)",
    )
    .await;
    assert_eq!(forget_old(&db).await.unwrap(), 0);
    let sessions = count(&w, "SELECT count(*) FROM identity.user_sessions").await;
    w.sql(
        "UPDATE identity.user_sessions SET revoked_at = now() - interval '8 days'
           WHERE id = (SELECT session_id FROM identity.support_grants)",
    )
    .await;
    assert_eq!(forget_old(&db).await.unwrap(), 1);
    assert_eq!(
        count(&w, "SELECT count(*) FROM identity.user_sessions").await,
        sessions - 1
    );
    // Why support was there stays as long as the audit log.
    assert_eq!(
        count(
            &w,
            "SELECT count(*) FROM identity.support_grants WHERE session_id IS NULL"
        )
        .await,
        1
    );
    w.sql(
        "UPDATE identity.support_grants SET created_at = now() - interval '3 years 1 day',
               expires_at = now() - interval '3 years 1 day' + interval '1 hour'",
    )
    .await;
    assert_eq!(forget_old(&db).await.unwrap(), 1);
    // The other one still works.
    w.get("/api/v1/me").token(&token).send().await.expect(200);

    w.post(
        "/api/v1/auth/password/forgot",
        serde_json::json!({"email": user.email}),
    )
    .send()
    .await;
    w.deliver().await;
    let links = count(&w, "SELECT count(*) FROM identity.user_tokens").await;
    assert!(links > 0);
    assert_eq!(forget_old(&db).await.unwrap(), 0);
    w.sql("UPDATE identity.user_tokens SET expires_at = now() - interval '8 days'")
        .await;
    assert_eq!(forget_old(&db).await.unwrap(), links);
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_application_deletes_only_what_is_old_enough() {
    let w = World::new().await;
    let user = w.user(Home::Platform, "SUPER_ADMIN").await;
    w.sign_in(&user).await;
    let entries = count(&w, "SELECT count(*) FROM audit.audit_logs").await;
    assert!(entries > 0);
    let app = |sql: &'static str| {
        let app = w.app.clone();
        async move {
            let mut tx = app.begin().await.unwrap();
            sqlx::query("SET LOCAL app.scope = 'system'")
                .execute(&mut *tx)
                .await
                .unwrap();
            let done = sqlx::query(sql).execute(&mut *tx).await;
            tx.commit().await.unwrap();
            done.map(|_| ()).map_err(|error| error.to_string())
        }
    };
    for sql in [
        "DELETE FROM audit.audit_logs WHERE created_at < now() - interval '3 years'",
        "UPDATE audit.audit_logs SET created_at = now() - interval '4 years'",
        "UPDATE identity.login_history SET created_at = now() - interval '4 years'",
        "DELETE FROM identity.login_history",
        "DELETE FROM identity.support_grants",
        "DELETE FROM abuse.cases",
        "DELETE FROM billing.payments",
    ] {
        let error = app(sql).await.unwrap_err();
        assert!(error.contains("permission denied"), "{sql}: {error}");
    }
    app("SELECT audit.forget_entries(2000000000)")
        .await
        .unwrap();
    app("SELECT identity.forget_sign_ins(2000000000)")
        .await
        .unwrap();
    assert_eq!(
        count(&w, "SELECT count(*) FROM audit.audit_logs").await,
        entries
    );
    // An entry cannot be made old either, to have it deleted later: the time is ours.
    w.sql("UPDATE audit.audit_logs SET created_at = now() - interval '4 years'")
        .await;
    let gone: i64 = sqlx::query_scalar("SELECT audit.forget_entries(1)")
        .fetch_one(&w.app)
        .await
        .unwrap();
    assert_eq!(gone, 1, "never more than asked for");
}

#[tokio::test]
#[ignore = "needs services"]
async fn deleted_addresses_payers_and_cases_are_forgotten() {
    let (w, customer, mailbox) = with_mailbox().await;
    let db = Db::new(w.app.clone());
    sqlx::query(
        "INSERT INTO abuse.cases (id, customer_id, mailbox_id, kind, severity, state, signs)
         VALUES (uuidv7(), $1, $2, 'sending', 'high', 'open', '{}')",
    )
    .bind(customer)
    .bind(mailbox)
    .execute(&w.root)
    .await
    .unwrap();
    w.sql(
        "INSERT INTO abuse.case_events (id, case_id, customer_id, kind, text)
         SELECT uuidv7(), id, customer_id, 'note', 'a note' FROM abuse.cases;
         INSERT INTO billing.payment_webhooks (id, provider, event_id, event, body, processed_at)
         VALUES (uuidv7(), 'razorpay', 'old', 'x', '{\"email\": \"a@b.test\"}', now() - interval '13 months'),
                (uuidv7(), 'razorpay', 'new', 'x', '{\"email\": \"a@b.test\"}', now() - interval '11 months'),
                (uuidv7(), 'razorpay', 'waits', 'x', '{\"email\": \"a@b.test\"}', NULL);
         UPDATE mail.mailboxes SET status = 'deleted', password_hash = NULL,
             deleted_at = now() - interval '13 months';",
    )
    .await;
    sqlx::query(
        "INSERT INTO mail.mail_forwarders (id, customer_id, domain_id, local_part, destinations,
             automatic, status, deleted_at)
         SELECT uuidv7(), customer_id, id, 'abuse', '{anna@example.com}', true, 'deleted',
                now() - interval '13 months'
         FROM mail.domains WHERE customer_id = $1",
    )
    .bind(customer)
    .execute(&w.root)
    .await
    .unwrap();
    assert_eq!(
        forget_old(&db).await.unwrap(),
        2,
        "the payer and the address"
    );
    let known = "SELECT count(*) FROM billing.payment_webhooks WHERE body <> '{}'";
    assert_eq!(count(&w, known).await, 2);
    // The address is needed while somebody works on the case.
    let named = "SELECT count(*) FROM mail.mailboxes WHERE local_part = 'anna'";
    assert_eq!(count(&w, named).await, 1);
    w.sql("UPDATE abuse.cases SET state = 'closed', closed_at = now()")
        .await;
    assert_eq!(forget_old(&db).await.unwrap(), 1);
    assert_eq!(count(&w, named).await, 0);
    assert_eq!(forget_old(&db).await.unwrap(), 0, "only once");
    w.sql("UPDATE abuse.cases SET closed_at = now() - interval '3 years 1 day'")
        .await;
    assert_eq!(forget_old(&db).await.unwrap(), 1);
    assert_eq!(count(&w, "SELECT count(*) FROM abuse.case_events").await, 0);
}
