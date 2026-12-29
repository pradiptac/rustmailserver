//! Replacing the keys of what is stored encrypted, so that a leaked one can be destroyed.

use base64::{Engine, engine::general_purpose::STANDARD};
use resellermail_auth::{Auth, MissingKey, MissingKeys, Renewed};
use resellermail_core::Client;
use resellermail_crypto::Sealer;
use resellermail_notifications::{Job, Message, Resealed, Unsent, claim, enqueue, fail};
use secrecy::{ExposeSecret, SecretString};
use serde_json::json;

use crate::world::{
    PASSWORD, User, World, auth_with, code, encryption_keys, link_token, two_step_keys,
};

fn key(id: &str, byte: u8) -> String {
    format!("{id}:{}", STANDARD.encode([byte; 32]))
}

/// The first encrypts.
fn keys(all: &[&str]) -> SecretString {
    all.join(",").into()
}

impl World {
    fn auth_with(&self, two_step: &SecretString, emails: &SecretString) -> Auth {
        auth_with(&self.app, &self.signing_key, two_step, emails)
    }

    fn client(&self) -> Client {
        Client {
            ip: self.ip,
            user_agent: "test".into(),
            request_id: None,
        }
    }

    /// Whether an API with these keys lets the user in.
    async fn lets_in(&self, auth: &Auth, user: &User, code: &str) -> bool {
        let signed_in = auth
            .login(&user.email, &PASSWORD.into(), &self.client())
            .await
            .unwrap();
        let token = &signed_in.tokens.access;
        let identity = auth.authenticate(token, None).await.unwrap().unwrap();
        auth.verify_mfa(&identity, code, &self.client())
            .await
            .is_ok()
    }

    async fn queue(&self, sealer: &SecretString, subject: &str) {
        let mut tx = self.auth.db().begin_system().await.unwrap();
        let job = Job::Message(Message {
            to: "somebody@example.com".into(),
            subject: subject.into(),
            text: "A link that signs in".into(),
            from_name: None,
        });
        let sealer = Sealer::new(sealer).unwrap();
        enqueue(tx.conn(), &sealer, None, &job).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn database_text(&self) -> String {
        sqlx::query_scalar(
            "SELECT concat((SELECT string_agg(m::text, '|' ORDER BY user_id) FROM identity.mfa_settings m),
                 (SELECT string_agg(e::text, '|' ORDER BY id) FROM identity.outgoing_emails e))",
        )
        .fetch_one(&self.root)
        .await
        .unwrap()
    }

    async fn subjects(&self) -> Vec<String> {
        let sent = self.deliver().await;
        sent.into_iter().map(|message| message.subject).collect()
    }
}

const fn done(renewed: u64, unreadable: u64) -> Resealed {
    Resealed {
        renewed,
        unreadable,
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_key_of_two_step_sign_in_can_be_replaced_and_destroyed() {
    let w = World::new().await;
    let mut people = Vec::new();
    let tree = w.tree().await;
    for user in [tree.reseller_admin, tree.sibling_admin] {
        let token = w.sign_in(&user).await;
        let (token, secret) = w.enable_mfa(&token).await;
        people.push((user, token, secret));
    }
    // The second is in the middle of changing to another phone.
    let (user, token, secret) = &people[1];
    let body = json!({"password": PASSWORD, "code": code(secret, 0)});
    let pending = w.begin_mfa(token, body).await;

    let old = two_step_keys();
    let new = key("two2", 9);
    let both = w.auth_with(&keys(&[&new, old.expose_secret()]), &encryption_keys());
    let only_new = w.auth_with(&keys(&[&new]), &encryption_keys());
    // Without the old key it would be too early.
    let early = only_new.renew_encryption().await.unwrap();
    assert_eq!(early.two_step, done(0, 3));

    // Both at once, as two processes might.
    let (one, two) = tokio::join!(both.renew_encryption(), both.renew_encryption());
    let (one, two) = (one.unwrap().two_step, two.unwrap().two_step);
    assert_eq!((one.renewed + two.renewed, one.unreadable), (3, 0));
    assert_eq!(both.renew_encryption().await.unwrap(), Renewed::default());
    assert_eq!(
        only_new.renew_encryption().await.unwrap(),
        Renewed::default()
    );

    let (user_first, _, secret_first) = &people[0];
    assert!(
        w.lets_in(&only_new, user_first, &code(secret_first, 0))
            .await
    );
    assert!(w.lets_in(&only_new, user, &code(secret, 1)).await);
    // The setup that had begun goes on.
    let identity = both.authenticate(token, None).await.unwrap().unwrap();
    let finished = only_new
        .confirm_mfa_setup(&identity, &code(&pending, 0), &w.client())
        .await;
    assert!(finished.is_ok(), "{:?}", finished.err());
}

#[tokio::test]
#[ignore = "needs services"]
async fn emails_from_before_the_upgrade_are_sent() {
    let w = World::new().await;
    // Version 0.9 had one key for both.
    w.queue(&two_step_keys(), "before").await;
    w.queue(&encryption_keys(), "after").await;
    // The worker does not have that key. It leaves the email alone and does not count this
    // as a failed attempt.
    assert_eq!(w.subjects().await, ["after"]);
    let waiting = "SELECT count(*) FROM identity.outgoing_emails
                   WHERE status = 'queued' AND attempts = 0 AND $1::uuid IS NOT NULL";
    assert_eq!(w.count(waiting, uuid::Uuid::nil()).await, 1);

    let renewed = w.auth.renew_encryption().await.unwrap();
    assert_eq!(renewed.emails, done(1, 0));
    assert_eq!(w.subjects().await, ["before"]);
    assert_eq!(w.auth.renew_encryption().await.unwrap(), Renewed::default());
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_key_of_emails_can_be_replaced_while_they_wait() {
    let w = World::new().await;
    let user = w.tree().await.reseller_admin;
    w.auth.request_password_reset(&user.email).await.unwrap();
    // One is on its way: the worker has it and will try again.
    w.queue(&encryption_keys(), "on its way").await;
    w.sql(
        "UPDATE identity.outgoing_emails SET next_attempt_at = now() - interval '1 hour'
         WHERE kind = 'message'",
    )
    .await;
    let old = Sealer::new(&encryption_keys()).unwrap();
    let claimed = claim(w.auth.db(), &old).await.unwrap().unwrap();

    let new = key("mail2", 9);
    let both = keys(&[&new, encryption_keys().expose_secret()]);
    let auth = w.auth_with(&two_step_keys(), &both);
    assert_eq!(auth.renew_encryption().await.unwrap().emails, done(2, 0));
    let busy = Unsent::Later("busy".into());
    assert!(!fail(w.auth.db(), &claimed, &busy).await.unwrap());
    w.sql("UPDATE identity.outgoing_emails SET next_attempt_at = now()")
        .await;

    // Whoever has the old key only gets nothing any more.
    assert!(claim(w.auth.db(), &old).await.unwrap().is_none());
    let mut sent = Vec::new();
    let only_new = w.auth_with(&two_step_keys(), &keys(&[&new]));
    for _ in 0..2 {
        let claimed = claim(only_new.db(), only_new.email_sealer()).await;
        let claimed = claimed.unwrap().unwrap();
        match claimed.job.unwrap() {
            Job::Message(message) => sent.push(message.subject),
            Job::ResetRequest { email } => sent.push(email),
            _ => panic!("another job"),
        }
    }
    sent.sort();
    assert_eq!(sent, ["on its way", &user.email]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn damaged_values_are_counted_and_stay() {
    let w = World::new().await;
    // Another key with the name of ours.
    w.queue(&key("t1", 99).into(), "wrong key").await;
    w.queue(&key("gone", 99).into(), "unknown key").await;
    // More than one round.
    for number in 0..205 {
        w.queue(&two_step_keys(), &format!("{number}")).await;
    }
    let renewed = w.auth.renew_encryption().await.unwrap();
    assert_eq!(renewed.emails, done(205, 1));
    let queued = "SELECT count(*) FROM identity.outgoing_emails
                  WHERE status = 'queued' AND $1::uuid IS NOT NULL";
    assert_eq!(w.count(queued, uuid::Uuid::nil()).await, 207);
}

#[tokio::test]
#[ignore = "needs services"]
async fn links_are_sealed_with_the_key_of_emails() {
    let w = World::new().await;
    let user = w.tree().await.reseller_admin;
    w.auth.request_password_reset(&user.email).await.unwrap();
    let two_step = Sealer::new(&two_step_keys()).unwrap();
    assert!(claim(w.auth.db(), &two_step).await.unwrap().is_none());
    let sent = w.deliver().await;
    assert!(!link_token(&sent[0], "reset-password").is_empty());
}

/// The platform went back to before a change of the keys, and the settings did not. Whoever
/// restores has to hear which key is missing, before people cannot sign in.
#[tokio::test]
#[ignore = "needs services"]
async fn a_database_from_before_a_change_names_the_keys_that_it_needs() {
    let w = World::new().await;
    let tree = w.tree().await;
    for user in [tree.reseller_admin, tree.sibling_admin] {
        let token = w.sign_in(&user).await;
        let (token, secret) = w.enable_mfa(&token).await;
        let body = json!({"password": PASSWORD, "code": code(&secret, 0)});
        w.begin_mfa(&token, body).await;
    }
    w.deliver().await;
    w.queue(&encryption_keys(), "waits").await;
    w.queue(&two_step_keys(), "from an older version").await;
    let id = |keys: &SecretString| keys.expose_secret().split_once(':').unwrap().0.to_owned();
    let (two_step, emails) = (two_step_keys(), encryption_keys());

    let right = w.auth_with(&two_step, &emails).missing_keys().await;
    assert_eq!(right.unwrap(), MissingKeys::default());
    let behind = w.auth_with(
        &keys(&[&key("two2", 9), two_step.expose_secret()]),
        &keys(&[&key("emails2", 8), emails.expose_secret()]),
    );
    assert_eq!(behind.missing_keys().await.unwrap(), MissingKeys::default());

    // Each user has a secret and one that is not confirmed yet.
    let before = w.database_text().await;
    let missing = |id: String, wrong| MissingKey {
        id: Some(id),
        wrong,
    };
    let new = w.auth_with(&keys(&[&key("two2", 9)]), &keys(&[&key("emails2", 8)]));
    let found = new.missing_keys().await.unwrap();
    assert_eq!(found.two_step, [(missing(id(&two_step), false), 4)].into());
    let expected = [
        (missing(id(&two_step), false), 1),
        (missing(id(&emails), false), 1),
    ];
    assert_eq!(found.emails, expected.into());
    // The same name for another key helps nobody.
    let wrong = w.auth_with(&keys(&[&key(&id(&two_step), 9)]), &emails);
    let found = wrong.missing_keys().await.unwrap();
    assert_eq!(found.two_step, [(missing(id(&two_step), true), 4)].into());
    assert_eq!(w.database_text().await, before, "it changes nothing");
}
