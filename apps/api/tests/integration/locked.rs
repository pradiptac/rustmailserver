//! A company asks for two-step sign-in, and the time for it is over: what the worker does with
//! the mailboxes on the mail server, and that nothing else opens them again.

use resellermail_mail_engine::{AccountCredential, CredentialKind};
use resellermail_mailboxes::Lane;
use serde_json::json;
use uuid::Uuid;

use crate::{
    internet::Account,
    mailboxes::{call, create, dies_and_is_replaced, with_anna},
    world::{World, mailbox_sealer},
};

const ANNA: &str = "anna@example.com";
pub const LOCKED: &str = "SELECT count(*) FROM mail.mailboxes WHERE id = $1 AND two_step_locked";
const HOURS: &str = "SELECT ceil(extract(epoch FROM next_run_at - now()) / 3600)::bigint
                     FROM mail.mailboxes WHERE id = $1";

pub async fn rule(w: &World, customer: Uuid, set: &str) {
    w.sql_with(format!(
        "INSERT INTO customer.sign_in_rules (customer_id) VALUES ('{customer}') ON CONFLICT DO NOTHING;
         UPDATE customer.sign_in_rules SET {set} WHERE customer_id = '{customer}'"
    ))
    .await;
}

pub fn account(w: &World) -> Account {
    w.engine.account(ANNA).unwrap()
}

/// The owner was told of it in time.
pub async fn time_is_over(w: &World) {
    w.sql(
        "UPDATE mail.mailboxes SET two_step_due_at = now() - interval '1 minute',
             two_step_told_at = now() - interval '2 days'",
    )
    .await;
}

/// Her company asks for it, she did nothing, and the time is over.
pub async fn with_locked() -> (World, Uuid, String, Uuid) {
    let (w, customer, token, anna) = with_anna().await;
    rule(&w, customer, "mailbox_two_step_days = 14").await;
    time_is_over(&w).await;
    w.provision_later().await;
    assert!(account(&w).locked);
    w.engine.open.lock().unwrap().clear();
    (w, customer, token, anna.parse().unwrap())
}

fn was_open(w: &World) -> bool {
    w.engine.open.lock().unwrap().contains(ANNA)
}

fn app_password(id: &str) -> AccountCredential {
    AccountCredential {
        id: id.into(),
        kind: CredentialKind::AppPassword,
        description: id.into(),
        created_at: None,
        expires_at: None,
        active_sync: false,
    }
}

fn add_app_password(w: &World, id: &str) {
    let mut accounts = w.engine.accounts.lock().unwrap();
    let account = accounts.get_mut(ANNA).unwrap();
    account.credentials.push(app_password(id));
}

fn app_passwords(w: &World) -> Vec<String> {
    let found = account(w).credentials;
    found.into_iter().map(|one| one.id).collect()
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_mailbox_is_locked_when_the_time_is_over_and_opens_with_the_rule() {
    let (w, customer, _, anna) = with_anna().await;
    let anna: Uuid = anna.parse().unwrap();
    add_app_password(&w, "phone");
    rule(&w, customer, "mailbox_two_step_days = 14").await;
    w.provision_later().await;
    assert!(!account(&w).locked);
    // The worker comes back in time, not only at the visit of the next day.
    w.sql("UPDATE mail.mailboxes SET two_step_due_at = now() + interval '150 minutes'")
        .await;
    w.provision_later().await;
    assert_eq!(w.count(HOURS, anna).await, 3);
    assert!(!account(&w).locked);
    time_is_over(&w).await;
    w.provision_later().await;
    let there = account(&w);
    assert!(there.locked);
    // Mail arrives, and what was there before goes on.
    assert_eq!(
        there.settings.access,
        resellermail_mail_engine::AccountAccess::Full
    );
    assert_eq!(app_passwords(&w), ["phone"]);
    assert_eq!(w.count(LOCKED, anna).await, 1);
    assert!(w.audited("mailbox.locked", anna).await);

    // A visit without any reason, and with another rule.
    w.engine.open.lock().unwrap().clear();
    w.provision_later().await;
    rule(&w, customer, "mailbox_two_step_days = 30").await;
    w.provision_later().await;
    assert!(!was_open(&w));

    assert!(!w.audited("mailbox.unlocked", anna).await);
    rule(&w, customer, "mailbox_two_step_days = NULL").await;
    w.provision().await;
    assert!(!account(&w).locked);
    assert_eq!(w.count(LOCKED, anna).await, 0);
    assert!(w.audited("mailbox.unlocked", anna).await);
}

#[tokio::test]
#[ignore = "needs services"]
async fn whoever_has_it_or_is_exempt_is_not_locked() {
    let (w, customer, _, anna) = with_anna().await;
    let anna: Uuid = anna.parse().unwrap();
    rule(&w, customer, "mailbox_two_step_days = 14").await;
    time_is_over(&w).await;
    // The platform does not know it yet: the worker has to look before it locks.
    w.engine
        .accounts
        .lock()
        .unwrap()
        .get_mut(ANNA)
        .unwrap()
        .two_step = true;
    w.provision_later().await;
    assert!(!account(&w).locked && account(&w).two_step);
    assert_eq!(w.count(LOCKED, anna).await, 0);
    // She turned it off in some other way.
    w.engine
        .accounts
        .lock()
        .unwrap()
        .get_mut(ANNA)
        .unwrap()
        .two_step = false;
    w.provision_later().await;
    assert!(account(&w).locked);
    w.sql("UPDATE mail.mailboxes SET two_step_exempt = true")
        .await;
    w.provision_later().await;
    assert!(!account(&w).locked);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_wrong_clock_locks_nobody_and_opens_nothing() {
    let (w, customer, _, anna) = with_anna().await;
    let anna: Uuid = anna.parse().unwrap();
    rule(&w, customer, "mailbox_two_step_days = 14").await;
    time_is_over(&w).await;
    w.clock_jumps().await;
    assert!(!w.look_at_clock().await);
    w.provision_later().await;
    assert!(!account(&w).locked);
    assert_eq!(w.count(HOURS, anna).await, 1, "looks again soon");
    w.waiting_is_over().await;
    w.provision_later().await;
    assert!(account(&w).locked);
    w.engine.open.lock().unwrap().clear();
    w.clock_jumps().await;
    assert!(!w.look_at_clock().await);
    w.provision_later().await;
    assert!(account(&w).locked && !was_open(&w));
}

#[tokio::test]
#[ignore = "needs services"]
async fn neither_a_new_password_nor_a_killed_worker_opens_a_locked_mailbox() {
    let (w, _, token, anna) = with_locked().await;
    for remove in [false, true] {
        let body = json!({"password": "violet-lantern-orbit-78", "remove_two_step": remove});
        call(
            &w,
            &token,
            "POST",
            &format!("/mailboxes/{anna}/password"),
            body,
        )
        .await
        .expect(202);
        dies_and_is_replaced(&w, Lane::Urgent).await;
        w.provision().await;
        assert!(account(&w).locked);
    }
    for action in ["suspend", "restore"] {
        // Only closing is urgent.
        let (body, lane) = if action == "suspend" {
            (json!({"reason": "abuse"}), Lane::Urgent)
        } else {
            (serde_json::Value::Null, Lane::Mailboxes)
        };
        call(
            &w,
            &token,
            "POST",
            &format!("/mailboxes/{anna}/{action}"),
            body,
        )
        .await
        .expect(200);
        dies_and_is_replaced(&w, lane).await;
        w.provision().await;
    }
    // Deleted and brought back.
    call(
        &w,
        &token,
        "DELETE",
        &format!("/mailboxes/{anna}"),
        serde_json::Value::Null,
    )
    .await
    .expect(202);
    w.provision().await;
    call(
        &w,
        &token,
        "POST",
        &format!("/mailboxes/{anna}/restore"),
        serde_json::Value::Null,
    )
    .await
    .expect(200);
    w.provision().await;
    assert!(account(&w).locked);
    assert_eq!(w.count(LOCKED, anna).await, 1);
    assert!(!was_open(&w), "for a moment the password was enough");
}

#[tokio::test]
#[ignore = "needs services"]
async fn networks_reach_the_mail_server() {
    let (w, customer, _, _) = with_anna().await;
    assert!(account(&w).settings.networks.is_empty());
    rule(
        &w,
        customer,
        "mailbox_networks = '{203.0.113.0/24,2001:db8::/32}'",
    )
    .await;
    w.provision().await;
    assert_eq!(
        account(&w).settings.networks,
        ["203.0.113.0/24", "2001:db8::/32"]
    );
    w.sql(
        "UPDATE mail.mailboxes SET networks_exempt = true, revision = revision + 1,
         next_run_at = now()",
    )
    .await;
    w.provision().await;
    assert!(account(&w).settings.networks.is_empty());
}

/// As the page of owners leaves it for the worker.
async fn sets_up(w: &World, anna: Uuid, customer: Uuid, new_password: bool) {
    let attempt = Uuid::new_v4();
    let place = format!("mailbox-two-step:{anna}:{attempt}");
    let sealed = mailbox_sealer().seal(&place, b"JBSWY3DPEHPK3PXP").unwrap();
    sqlx::query(
        "INSERT INTO mail.mailbox_security (mailbox_id, customer_id, step, step_id, sealed_secret,
             password_hash, new_password, step_until)
         VALUES ($1, $2, 'confirmed', $3, $4, '$argon2id$v=19$m=1,t=1,p=1$b3duZXI$b3duZXI', $5,
             now() + interval '15 minutes')",
    )
    .bind(anna)
    .bind(customer)
    .bind(attempt)
    .bind(sealed)
    .bind(new_password)
    .execute(&w.root)
    .await
    .unwrap();
    w.sql("UPDATE mail.mailboxes SET urgent = true, next_run_at = now()")
        .await;
}

const SECRETS: &str = "SELECT count(*) FROM mail.mailbox_security
     WHERE mailbox_id = $1 AND (sealed_secret IS NOT NULL OR password_hash IS NOT NULL)";

#[tokio::test]
#[ignore = "needs services"]
async fn the_code_of_the_owner_opens_it_and_the_secret_is_forgotten() {
    for new_password in [false, true] {
        let (w, customer, _, anna) = with_locked().await;
        add_app_password(&w, "phone");
        sets_up(&w, anna, customer, new_password).await;
        dies_and_is_replaced(&w, Lane::Urgent).await;
        assert_eq!(
            w.count(SECRETS, anna).await,
            1,
            "needed until it is written"
        );
        w.provision().await;
        let there = account(&w);
        assert!(there.two_step && !there.locked);
        assert_eq!(there.two_step_secret.unwrap(), "JBSWY3DPEHPK3PXP");
        assert_eq!(there.credentials.is_empty(), new_password);
        assert_eq!(w.count(SECRETS, anna).await, 0);
        assert_eq!(w.count(LOCKED, anna).await, 0);
        assert!(w.audited("mailbox.unlocked", anna).await);
        assert!(!was_open(&w));
        // It stays, whoever visits.
        w.provision_later().await;
        assert!(account(&w).two_step);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_new_password_from_above_ends_what_the_one_before_has_begun() {
    let (w, customer, token, anna) = with_locked().await;
    sets_up(&w, anna, customer, false).await;
    let body = json!({"password": "violet-lantern-orbit-78"});
    call(
        &w,
        &token,
        "POST",
        &format!("/mailboxes/{anna}/password"),
        body,
    )
    .await
    .expect(202);
    assert_eq!(w.count(SECRETS, anna).await, 0);
    w.provision().await;
    assert!(account(&w).locked && !account(&w).two_step);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_blocked_mailbox_keeps_its_block_when_the_owner_is_done() {
    let (w, customer, token, anna) = with_locked().await;
    let path = format!("/mailboxes/{anna}/suspend");
    call(&w, &token, "POST", &path, json!({"reason": "abuse"}))
        .await
        .expect(200);
    sets_up(&w, anna, customer, false).await;
    w.provision().await;
    let there = account(&w);
    assert!(there.two_step);
    assert_eq!(
        there.settings.access,
        resellermail_mail_engine::AccountAccess::Refused
    );
}

/// There is room for one app password for a moment, and only the one that was asked for stays.
#[tokio::test]
#[ignore = "needs services"]
async fn a_place_for_an_app_password_closes_again() {
    let (w, customer, _, anna) = with_anna().await;
    let anna: Uuid = anna.parse().unwrap();
    add_app_password(&w, "old");
    let asks = format!(
        "INSERT INTO mail.mailbox_security (mailbox_id, customer_id, place_until)
         VALUES ('{anna}', '{customer}', now() + interval '2 minutes')
         ON CONFLICT (mailbox_id) DO UPDATE SET place_until = excluded.place_until;
         UPDATE mail.mailboxes SET urgent = true, next_run_at = now()"
    );
    let open = "SELECT count(*) FROM mail.mailbox_security WHERE mailbox_id = $1 AND place_open";
    let waits = "SELECT count(*) FROM mail.mailbox_security
                 WHERE mailbox_id = $1 AND place_until IS NOT NULL";
    // The API says which one it made.
    w.sql_with(asks.clone()).await;
    w.provision().await;
    assert_eq!((account(&w).places, w.count(open, anna).await), (1, 1));
    add_app_password(&w, "new");
    add_app_password(&w, "of somebody else");
    w.sql(
        "UPDATE mail.mailbox_security SET made = 'new';
         UPDATE mail.mailboxes SET urgent = true, next_run_at = now()",
    )
    .await;
    w.provision().await;
    assert_eq!((account(&w).places, w.count(waits, anna).await), (0, 0));
    assert_eq!(app_passwords(&w), ["old", "new"]);

    // The API died before it could: whatever came goes, by itself.
    w.sql_with(asks).await;
    w.provision().await;
    assert_eq!(account(&w).places, 1);
    add_app_password(&w, "lost");
    let minutes = "SELECT ceil(extract(epoch FROM next_run_at - now()) / 60)::bigint
                   FROM mail.mailboxes WHERE id = $1";
    assert_eq!(w.count(minutes, anna).await, 2);
    w.sql("UPDATE mail.mailboxes SET next_run_at = now()").await;
    dies_and_is_replaced(&w, Lane::Mailboxes).await;
    w.provision().await;
    assert_eq!((account(&w).places, w.count(waits, anna).await), (0, 0));
    assert_eq!(app_passwords(&w), ["old", "new"]);

    // One that goes.
    w.sql(
        "UPDATE mail.mailbox_security SET removing = '{old}';
         UPDATE mail.mailboxes SET urgent = true, next_run_at = now()",
    )
    .await;
    w.provision().await;
    assert_eq!(app_passwords(&w), ["new"]);
}

/// Handed over with the old mail, which opens the account for the copy, and taken back.
#[tokio::test]
#[ignore = "needs services"]
async fn a_hand_over_does_not_open_a_locked_mailbox() {
    let (w, _, token, anna) = with_locked().await;
    let number = account(&w).id;
    let ben = create(&w, &token, "ben@example.com").await.expect(202);
    let ben = ben.data()["id"].clone();
    w.provision().await;
    let path = format!("/mailboxes/{anna}/handover");
    let body = json!({"members": [ben], "old_mail": true, "reason": "Open orders of customers"});
    call(&w, &token, "POST", &path, body).await.expect(202);
    for _ in 0..3 {
        w.provision_later().await;
    }
    let body = json!({"address_for_shared": "team@example.com"});
    call(&w, &token, "DELETE", &path, body).await.expect(202);
    for _ in 0..3 {
        w.provision_later().await;
    }
    // The hand-over has replaced the password, so the owner needs a new one.
    let path = format!("/mailboxes/{anna}/password");
    let body = json!({"password": "violet-lantern-orbit-78"});
    call(&w, &token, "POST", &path, body).await.expect(202);
    w.provision().await;
    let there = account(&w);
    assert!(there.locked);
    assert_eq!(
        there.settings.access,
        resellermail_mail_engine::AccountAccess::Full
    );
    assert_eq!(there.id, number);
    // Her account has another name in between.
    let open = w.engine.open.lock().unwrap().clone();
    assert!(
        !open.contains(&number),
        "for a moment a password was enough"
    );
    assert!(!was_open(&w), "for a moment a password was enough");
}

/// Whoever comes new under the rule has the whole time, and an import is no way around it.
#[tokio::test]
#[ignore = "needs services"]
async fn new_mailboxes_get_their_time_however_they_are_made() {
    let (w, _, token, _) = with_locked().await;
    create(&w, &token, "ben@example.com").await.expect(202);
    let csv = "address,password\ncarl@example.com,violet-lantern-orbit-78";
    call(&w, &token, "POST", "/mailboxes/import", json!({"csv": csv}))
        .await
        .expect(202);
    w.provision().await;
    let days: Vec<f64> = sqlx::query_scalar(
        "SELECT (extract(epoch FROM two_step_due_at - now()) / 86400)::float8
         FROM mail.mailboxes WHERE local_part IN ('ben', 'carl')",
    )
    .fetch_all(&w.root)
    .await
    .unwrap();
    assert_eq!(days.len(), 2);
    assert!(
        days.iter().all(|days| (13.9..=14.0).contains(days)),
        "{days:?}"
    );
    time_is_over(&w).await;
    w.provision_later().await;
    for name in ["ben@example.com", "carl@example.com"] {
        assert!(w.engine.account(name).unwrap().locked, "{name}");
    }
}
