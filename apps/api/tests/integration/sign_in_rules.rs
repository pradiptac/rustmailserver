//! Rules of a company for signing in: what they do to its mailboxes in the database.

use uuid::Uuid;

use crate::{mailboxes::with_mailbox, world::World};

async fn one(w: &World, sql: &'static str, id: Uuid) -> String {
    let found: Option<String> = sqlx::query_scalar(sql)
        .bind(id)
        .fetch_one(&w.root)
        .await
        .unwrap();
    found.unwrap_or_default()
}

async fn rule(w: &World, customer: Uuid, set: &str) {
    let sql = format!(
        "INSERT INTO customer.sign_in_rules (customer_id) VALUES ('{customer}')
         ON CONFLICT DO NOTHING"
    );
    w.sql_with(sql).await;
    w.sql_with(format!(
        "UPDATE customer.sign_in_rules SET {set} WHERE customer_id = '{customer}'"
    ))
    .await;
}

/// Whole days that are left, or nothing.
const DAYS: &str = "SELECT ceil(extract(epoch FROM two_step_due_at - now()) / 86400)::text
                    FROM mail.mailboxes WHERE id = $1";

#[tokio::test]
#[ignore = "needs services"]
async fn a_rule_gives_each_mailbox_its_date() {
    let (w, customer, anna) = with_mailbox().await;
    assert_eq!(one(&w, DAYS, anna).await, "");
    rule(&w, customer, "mailbox_two_step_days = 14").await;
    assert_eq!(one(&w, DAYS, anna).await, "14");
    // Something else about the rule does not begin the time again.
    w.sql("UPDATE mail.mailboxes SET two_step_due_at = now() + interval '5 days'")
        .await;
    rule(&w, customer, "active_sync = true").await;
    assert_eq!(one(&w, DAYS, anna).await, "5");
    // Whose time is over keeps no new time from a longer rule.
    w.sql("UPDATE mail.mailboxes SET two_step_due_at = now() - interval '1 day', two_step_locked = true")
        .await;
    rule(&w, customer, "mailbox_two_step_days = 30").await;
    assert_eq!(one(&w, DAYS, anna).await, "-1");
    rule(&w, customer, "mailbox_two_step_days = NULL").await;
    assert_eq!(one(&w, DAYS, anna).await, "");
    let due = "SELECT (urgent AND next_run_at <= now())::text FROM mail.mailboxes WHERE id = $1";
    assert_eq!(
        one(&w, due, anna).await,
        "true",
        "the worker opens it at once"
    );

    // An exempt one gets no date.
    w.sql("UPDATE mail.mailboxes SET two_step_exempt = true")
        .await;
    rule(&w, customer, "mailbox_two_step_days = 7").await;
    assert_eq!(one(&w, DAYS, anna).await, "");
}

#[tokio::test]
#[ignore = "needs services"]
async fn new_networks_are_work_for_the_mail_server() {
    let (w, customer, anna) = with_mailbox().await;
    let revision = "SELECT revision::text FROM mail.mailboxes WHERE id = $1";
    let networks = "SELECT mail.networks_of(customer_id, networks_exempt)::text
                    FROM mail.mailboxes WHERE id = $1";
    let without = one(&w, revision, anna).await;
    // App passwords from before have fewer rights from now on.
    rule(&w, customer, "mailbox_two_step_days = 14").await;
    let before = one(&w, revision, anna).await;
    assert_ne!(before, without);
    // Another date changes nothing there.
    rule(&w, customer, "mailbox_two_step_days = 7").await;
    assert_eq!(one(&w, revision, anna).await, before);
    assert_eq!(one(&w, networks, anna).await, "{}");
    rule(&w, customer, "mailbox_networks = '{203.0.113.0/24}'").await;
    assert_ne!(one(&w, revision, anna).await, before);
    assert_eq!(one(&w, networks, anna).await, "{203.0.113.0/24}");
    let limited = "SELECT networks_limited::text FROM mail.mailbox_details WHERE id = $1";
    assert_eq!(one(&w, limited, anna).await, "true");
    w.sql("UPDATE mail.mailboxes SET networks_exempt = true")
        .await;
    assert_eq!(one(&w, limited, anna).await, "false");
    assert_eq!(one(&w, networks, anna).await, "{}");
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_version_before_hears_of_the_rules() {
    let (w, customer, _) = with_mailbox().await;
    let unknown =
        "SELECT string_agg(what || ':' || how_many, ',') FROM infrastructure.unknown_before()
                   WHERE $1::uuid IS NOT NULL";
    let rules = "companies and resellers with rules for signing in";
    // Only what is there is named.
    rule(&w, customer, "active_sync = false").await;
    assert!(!one(&w, unknown, customer).await.contains(rules));
    rule(&w, customer, "portal_networks = '{203.0.113.7/32}'").await;
    assert!(
        one(&w, unknown, customer)
            .await
            .contains(&format!("{rules}:1"))
    );
}
