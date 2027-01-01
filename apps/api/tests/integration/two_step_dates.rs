//! The date until when an owner sets up two-step sign-in: when it begins again, and that nobody is
//! locked without having heard of it, without a key, or after the rule has ended.

use std::time::Duration;

use resellermail_mail_engine::MailEngine;
use resellermail_mailboxes::{Lane, remind_owners_of_two_step};
use serde_json::{Value, json};
use sqlx::Connection;
use uuid::Uuid;

use crate::{
    domains::id_of,
    internet::Account,
    locked::{LOCKED, account, rule, time_is_over},
    mailboxes::{call, ready, with_anna},
    world::{Home, NODE, PASSWORD, World, random_ip},
};

const OWN: &str = "lantern-orbit-violet-77";
const DAYS: &str = "SELECT ceil(extract(epoch FROM two_step_due_at - now()) / 86400)::bigint
                    FROM mail.mailboxes WHERE id = $1";

async fn with_rule() -> (World, Uuid, String, Uuid) {
    let (w, customer, token, anna) = with_anna().await;
    rule(&w, customer, "mailbox_two_step_days = 14").await;
    (w, customer, token, anna.parse().unwrap())
}

/// The administrator ends the rule at the moment when the worker is locking a mailbox.
#[tokio::test]
#[ignore = "needs services"]
async fn a_rule_that_ends_while_a_mailbox_is_being_locked_leaves_no_lock() {
    let (w, _, _, anna) = with_rule().await;
    time_is_over(&w).await;
    w.sql("UPDATE mail.mailboxes SET next_run_at = now(), leased_until = NULL")
        .await;
    *w.engine.slow.lock().unwrap() = Some(Duration::from_secs(2));
    let worker = w.mailbox_worker();
    let work = async { while worker.run_once(Lane::Mailboxes).await.unwrap() {} };
    let ends = async {
        for _ in 0..200 {
            if account(&w).locked {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(account(&w).locked);
        w.sql("UPDATE customer.sign_in_rules SET mailbox_two_step_days = NULL")
            .await;
    };
    tokio::join!(work, ends);
    *w.engine.slow.lock().unwrap() = None;
    w.provision().await;
    assert!(!account(&w).locked, "locked without a rule");
    assert_eq!(w.count(LOCKED, anna).await, 0);
}

/// Sets the password with a new invitation.
pub async fn opens_an_invitation(w: &World, token: &str, id: &str) {
    let path = format!("/mailboxes/{id}/invitation");
    let link = call(w, token, "POST", &path, json!({"link": true})).await;
    let link = link.expect(202).data()["invitation_link"].clone();
    let link = link.as_str().unwrap().split_once("#token=").unwrap().1;
    let body = json!({"token": link, "password": OWN});
    let set = w.post("/api/v1/mailbox-password/set", body);
    let set = set.from(random_ip()).send();
    w.while_working(set).await.expect(204);
    w.provision_later().await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_days_begin_when_the_owner_first_comes() {
    let (w, customer, token, _) = ready().await;
    rule(&w, customer, "mailbox_two_step_days = 14").await;
    let body = json!({"address": "late@example.com", "invite": {"email": "late@outside.test"}});
    let made = call(&w, &token, "POST", "/mailboxes", body)
        .await
        .expect(202);
    let id = id_of(made.data());
    let late: Uuid = id.parse().unwrap();
    w.provision().await;
    let there = || -> Account { w.engine.account("late@example.com").unwrap() };
    time_is_over(&w).await;
    w.provision_later().await;
    assert!(there().locked);

    opens_an_invitation(&w, &token, &id).await;
    assert!(!there().locked, "locked before the first sign-in");
    assert_eq!(w.count(LOCKED, late).await, 0);
    assert_eq!(w.count(DAYS, late).await, 14);
    assert!(w.audited("mailbox.unlocked", late).await);
    let open = w.post(
        "/api/v1/mailbox-security/open",
        json!({"address": "late@example.com", "password": OWN}),
    );
    let page = w.while_working(open.from(random_ip()).send()).await;
    assert_eq!(page.expect(200).data()["locked"], false);

    // Only the first one. Otherwise invitations would be a way around the rule.
    time_is_over(&w).await;
    w.provision_later().await;
    assert!(there().locked);
    opens_an_invitation(&w, &token, &id).await;
    assert!(there().locked);
    assert_eq!(w.count(DAYS, late).await, 0);
}

/// One who has the password of the administrator and never came.
#[tokio::test]
#[ignore = "needs services"]
async fn whoever_never_came_is_among_the_missing() {
    let (w, _, token, anna) = with_rule().await;
    let list = async |filter: &str| -> usize {
        let path = format!("/mailboxes?two_step={filter}");
        let found = call(&w, &token, "GET", &path, Value::Null).await;
        found.expect(200).data().as_array().unwrap().len()
    };
    w.sql("UPDATE mail.mailboxes SET two_step = NULL, used_bytes = NULL, checked_at = NULL")
        .await;
    assert_eq!(list("missing").await, 1);
    time_is_over(&w).await;
    w.provision_later().await;
    assert_eq!(list("locked").await, 1);
    let path = format!("/mailboxes/{anna}/two-step/link");
    let link = call(&w, &token, "POST", &path, json!({"link": true})).await;
    let link = link.expect(202).data()["security_link"].clone();
    let link = link.as_str().unwrap().split_once("#token=").unwrap().1;
    let body = json!({"token": link, "password": PASSWORD});
    let open = w.post("/api/v1/mailbox-security/open", body);
    let page = w.while_working(open.from(random_ip()).send()).await;
    assert_eq!(page.expect(200).data()["proof"], "none");
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_days_begin_again_once_after_a_suspension() {
    for what in ["mailboxes", "domains", "customers"] {
        let (w, customer, token, anna) = with_rule().await;
        let boss = w.user(Home::Platform, "SUPER_ADMIN").await;
        let boss = w.sign_in(&boss).await;
        let id: Uuid = match what {
            "mailboxes" => anna,
            "customers" => customer,
            _ => sqlx::query_scalar("SELECT domain_id FROM mail.mailboxes WHERE id = $1")
                .bind(anna)
                .fetch_one(&w.root)
                .await
                .unwrap(),
        };
        let act = async |action: &str| {
            let path = format!("/{what}/{id}/{action}");
            let body = if action == "suspend" {
                json!({"reason": "admin"})
            } else {
                json!({})
            };
            let who = if what == "mailboxes" { &token } else { &boss };
            let done = call(&w, who, "POST", &path, body).await;
            assert!(done.status.is_success(), "{what} {action}: {}", done.body);
        };
        let days = async || w.count(DAYS, anna).await;
        let left = |days: i8| {
            format!(
                "UPDATE mail.mailboxes SET two_step_due_at = now() + interval '{days} days',
                         two_step_told_at = now() - interval '2 days'"
            )
        };
        // Nothing is lost, so nothing begins again, and the one time is still there.
        act("suspend").await;
        w.provision_later().await;
        act("restore").await;
        assert_eq!(days().await, 14, "{what}");
        act("suspend").await;
        w.sql_with(left(-3)).await;
        // Nobody can do anything about it, so it is not locked meanwhile.
        w.provision_later().await;
        assert_eq!(w.count(LOCKED, anna).await, 0, "{what}");
        act("restore").await;
        w.provision_later().await;
        assert!(!account(&w).locked, "{what}");
        assert_eq!(days().await, 14, "{what}");
        // Again and again would be a way around the rule.
        act("suspend").await;
        w.sql_with(left(-3)).await;
        act("restore").await;
        assert_eq!(days().await, -3, "{what}");
        w.provision_later().await;
        assert!(account(&w).locked, "{what}");
        // The password alone does not open it again either.
        w.sql("UPDATE mail.mailboxes SET two_step_days_again = false")
            .await;
        act("suspend").await;
        w.provision_later().await;
        act("restore").await;
        w.provision_later().await;
        assert!(account(&w).locked, "{what}");
        // Another rule, another time.
        rule(&w, customer, "mailbox_two_step_days = NULL").await;
        rule(&w, customer, "mailbox_two_step_days = 7").await;
        let again = "SELECT count(*) FROM mail.mailboxes WHERE id = $1 AND two_step_days_again";
        assert_eq!(w.count(again, anna).await, 0);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn nobody_is_locked_who_has_not_heard_of_it() {
    let (w, _, _, anna) = with_rule().await;
    let emails = w.auth.emails();
    let over = "UPDATE mail.mailboxes SET two_step_due_at = now() - interval '1 minute'";
    w.sql(over).await;
    w.provision_later().await;
    assert!(!account(&w).locked, "nobody has told the owner");
    while remind_owners_of_two_step(emails).await.unwrap() {}
    w.provision_later().await;
    let told = "SELECT count(two_step_told_at) FROM mail.mailboxes WHERE id = $1";
    assert_eq!(w.count(told, anna).await, 0, "the email has not left yet");
    assert_eq!(w.deliver().await.len(), 1);
    while remind_owners_of_two_step(emails).await.unwrap() {}
    assert_eq!(w.count(told, anna).await, 1);
    assert!(w.deliver().await.is_empty());
    w.provision_later().await;
    assert!(!account(&w).locked, "only a moment ago");
    w.sql("UPDATE mail.mailboxes SET two_step_told_at = now() - interval '25 hours'")
        .await;
    w.provision_later().await;
    assert!(account(&w).locked);

    // Emails do not leave at all. That is an alarm, but it does not hold the rule up for ever.
    let (w, ..) = with_rule().await;
    for (days, locked) in [(6, false), (8, true)] {
        w.sql_with(format!(
            "UPDATE mail.mailboxes SET two_step_due_at = now() - interval '{days} days'"
        ))
        .await;
        w.provision_later().await;
        assert_eq!(account(&w).locked, locked, "{days} days over");
    }
}

/// However many reasons there are. The reminder of an administrator counts as well.
#[tokio::test]
#[ignore = "needs services"]
async fn nobody_gets_more_than_one_reminder_a_day() {
    let (w, _, token, anna) = with_rule().await;
    let emails = w.auth.emails();
    let path = "/mailboxes/bulk";
    let remind = json!({"mailboxes": [anna], "action": "remind"});
    while remind_owners_of_two_step(emails).await.unwrap() {}
    assert_eq!(w.deliver().await.len(), 1);
    call(&w, &token, "POST", path, remind.clone()).await;
    assert!(w.deliver().await.is_empty(), "the second one in a minute");
    w.sql("UPDATE mail.mailboxes SET two_step_reminded_at = now() - interval '25 hours'")
        .await;
    call(&w, &token, "POST", path, remind).await;
    assert_eq!(w.deliver().await.len(), 1);
    // The next one of the platform waits for its day.
    w.sql("UPDATE mail.mailboxes SET two_step_due_at = now() + interval '6 days'")
        .await;
    while remind_owners_of_two_step(emails).await.unwrap() {}
    assert!(w.deliver().await.is_empty());
    w.sql("UPDATE mail.mailboxes SET two_step_reminded_at = now() - interval '25 hours'")
        .await;
    while remind_owners_of_two_step(emails).await.unwrap() {}
    assert_eq!(w.deliver().await.len(), 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn without_the_right_key_nobody_is_locked() {
    let (w, ..) = with_rule().await;
    time_is_over(&w).await;
    let key = "UPDATE infrastructure.mailbox_key SET readable = ";
    for other in ["false", "NULL"] {
        w.sql_with(format!("{key}{other}")).await;
        w.provision_later().await;
        assert!(!account(&w).locked, "{other}");
    }
    w.sql_with(format!("{key}true")).await;
    let engine = std::sync::Arc::clone(&w.engine) as std::sync::Arc<dyn MailEngine>;
    let worker = resellermail_mailboxes::Worker::new(w.auth.db().clone(), engine, NODE);
    w.sql("UPDATE mail.mailboxes SET next_run_at = now(), leased_until = NULL")
        .await;
    while worker.run_once(Lane::Mailboxes).await.unwrap() {}
    assert!(!account(&w).locked, "a worker without a key");
    w.provision_later().await;
    assert!(account(&w).locked);
    // Whoever is locked stays so: the key may come back any minute.
    w.sql_with(format!("{key}false")).await;
    w.provision_later().await;
    assert!(account(&w).locked);
}

/// As the two programs compare their keys, and what the alarm sees.
#[tokio::test]
#[ignore = "needs services"]
async fn the_worker_finds_out_whether_it_has_the_key_of_the_api() {
    let (w, ..) = with_rule().await;
    let readable = async || -> Option<Option<bool>> {
        sqlx::query_scalar("SELECT readable FROM infrastructure.mailbox_key")
            .fetch_optional(&w.root)
            .await
            .unwrap()
    };
    let own = w.mailbox_worker();
    let page = &w.state.own_page;
    page.show_key().await.unwrap();
    assert_eq!(readable().await, Some(Some(true)), "nothing has changed");
    let engine = std::sync::Arc::clone(&w.engine) as std::sync::Arc<dyn MailEngine>;
    let other = resellermail_mailboxes::Worker::new(w.auth.db().clone(), engine, NODE);
    other.check_key().await.unwrap();
    assert_eq!(readable().await, Some(Some(false)), "it has none");
    let key = "m:BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=".to_owned();
    let other = other.with_sealer(resellermail_crypto::Sealer::new(&key.into()).unwrap());
    own.check_key().await.unwrap();
    assert_eq!(readable().await, Some(Some(true)));
    other.check_key().await.unwrap();
    assert_eq!(
        readable().await,
        Some(Some(false)),
        "another one, same name"
    );
    // The API begins with another key: nobody knows before the worker has looked.
    w.sql("UPDATE infrastructure.mailbox_key SET sealed = 'x', readable = true")
        .await;
    page.show_key().await.unwrap();
    assert_eq!(readable().await, Some(None));
    own.check_key().await.unwrap();
    assert_eq!(readable().await, Some(Some(true)));
    // It has none any more.
    let without = page.clone().with(std::collections::BTreeMap::new(), None);
    without.show_key().await.unwrap();
    assert_eq!(readable().await, None);
    time_is_over(&w).await;
    w.provision_later().await;
    assert!(!account(&w).locked);
}

#[tokio::test]
#[ignore = "needs services"]
async fn without_a_key_there_is_no_rule_that_nobody_can_follow() {
    let (mut w, customer, token, _) = with_anna().await;
    w.without_mailbox_key();
    let path = format!("/customers/{customer}/sign-in-rules/mailboxes");
    let rule = json!({"two_step_days": 14, "networks": []});
    let refused = call(&w, &token, "PUT", &path, rule).await;
    refused.expect_error(409, "CONFLICT");
    let found = call(&w, &token, "GET", &path, Value::Null).await;
    assert_eq!(found.expect(200).data()["two_step_days"], Value::Null);
    // The mail server checks the networks, without any key of ours.
    let networks = json!({"networks": ["203.0.113.0/24"]});
    let set = call(&w, &token, "PUT", &path, networks).await;
    set.expect(200);
}

/// App passwords from before lose the webmail, and that must not wait for the daily visit.
#[tokio::test]
#[ignore = "needs services"]
async fn a_rule_reaches_the_mail_server_at_once() {
    let (w, customer, token, anna) = with_anna().await;
    let programs_only = || account(&w).settings.programs_only;
    let runs = "SELECT count(*) FROM mail.mailboxes WHERE id = $1 AND next_run_at <= now()";
    let id: Uuid = anna.parse().unwrap();
    w.provision().await;
    assert!(!programs_only());
    for (change, asked) in [
        ("mailbox_two_step_days = 14", true),
        ("mailbox_two_step_days = 7", true),
        ("mailbox_two_step_days = NULL", false),
        ("mailbox_two_step_days = 14", true),
    ] {
        assert_eq!(w.count(runs, id).await, 0);
        rule(&w, customer, change).await;
        assert_eq!(w.count(runs, id).await, 1, "{change}");
        w.provision().await;
        assert_eq!(programs_only(), asked, "{change}");
    }
    let path = format!("/mailboxes/{anna}");
    for exempt in [true, false] {
        let body = json!({"two_step_exempt": exempt});
        call(&w, &token, "PATCH", &path, body).await.expect(200);
        w.provision().await;
        assert_eq!(programs_only(), !exempt);
    }
    // A worker that is there just now has read the old state.
    rule(&w, customer, "mailbox_two_step_days = NULL").await;
    w.provision().await;
    w.sql("UPDATE mail.mailboxes SET next_run_at = now()").await;
    *w.engine.slow.lock().unwrap() = Some(Duration::from_secs(1));
    let worker = w.mailbox_worker();
    let begins = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        rule(&w, customer, "mailbox_two_step_days = 14").await;
    };
    let (done, ()) = tokio::join!(worker.run_once(Lane::Mailboxes), begins);
    done.unwrap();
    *w.engine.slow.lock().unwrap() = None;
    w.provision().await;
    assert!(programs_only());
}

/// The version before knows nothing of networks and locks. They would stay on the mail server.
#[tokio::test]
#[ignore = "needs services"]
async fn the_way_back_waits_until_the_mail_server_has_no_rule() {
    let (w, customer, _, anna) = with_anna().await;
    let anna: Uuid = anna.parse().unwrap();
    let waits = "SELECT coalesce(sum(how_many), 0)::bigint FROM infrastructure.unknown_before()
                 WHERE what LIKE 'mailboxes whose last change is not%' AND $1::uuid IS NOT NULL";
    assert_eq!(w.count(waits, anna).await, 0);
    rule(&w, customer, "mailbox_networks = '{203.0.113.0/24}'").await;
    w.provision().await;
    assert_eq!(w.count(waits, anna).await, 0);
    rule(&w, customer, "mailbox_networks = '{}'").await;
    assert_eq!(account(&w).settings.networks.len(), 1);
    assert_eq!(w.count(waits, anna).await, 1);
    w.provision().await;
    assert!(account(&w).settings.networks.is_empty());
    assert_eq!(w.count(waits, anna).await, 0);
}

/// An upgrade with mailboxes that are there, as the owner of the tables and not as a superuser:
/// row-level policies hold for the owner as well, so a statement without a scope changes nothing.
#[tokio::test]
#[ignore = "needs services"]
async fn the_upgrade_changes_the_rows_that_are_there() {
    let url = std::env::var("TEST_ADMIN_DATABASE_URL").unwrap();
    let name = format!("upgrade_{}", Uuid::new_v4().simple());
    let run = async |connection: &mut sqlx::PgConnection, sql: String| {
        let sql = sqlx::AssertSqlSafe(sql);
        if let Err(error) = sqlx::raw_sql(sql).execute(connection).await {
            panic!("{error}");
        }
    };
    let mut admin = sqlx::PgConnection::connect(&url).await.unwrap();
    let create = format!("CREATE DATABASE {name} OWNER platform_owner");
    run(&mut admin, create).await;
    let (server, _) = url.rsplit_once('/').unwrap();
    let mut there = sqlx::PgConnection::connect(&format!("{server}/{name}"))
        .await
        .unwrap();
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../migrations");
    let mut files: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|file| file.unwrap().path())
        .collect();
    files.sort();
    for file in files {
        let number = file.file_name().unwrap().to_str().unwrap()[..4].to_owned();
        if number == "0055" {
            run(
                &mut there,
                "RESET ROLE; BEGIN; SET LOCAL session_replication_role = replica;
                 INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes,
                     status, engine_id, revision, applied_revision, allow_imap, next_run_at)
                 SELECT uuidv7(), uuidv7(), uuidv7(), 'n' || n, 1, 'active', 'x' || n, 1, 1, n = 1,
                     now() + interval '1 day' FROM generate_series(1, 2) n;
                 COMMIT"
                    .into(),
            )
            .await;
        }
        let sql = std::fs::read_to_string(&file).unwrap();
        let sql = format!("SET ROLE platform_owner; BEGIN;\n{sql}\n;COMMIT");
        run(&mut there, sql).await;
    }
    run(&mut there, "RESET ROLE".into()).await;
    let after: Vec<(String, bool, bool)> = sqlx::query_as(
        "SELECT local_part, allow_dav, server_work FROM mail.mailboxes ORDER BY local_part",
    )
    .fetch_all(&mut there)
    .await
    .unwrap();
    assert_eq!(
        after,
        [("n1".into(), true, false), ("n2".into(), false, true)],
        "whoever had no mail program from outside gets no calendar from there"
    );
    there.close().await.unwrap();
    run(&mut admin, format!("DROP DATABASE {name} WITH (FORCE)")).await;
}
