//! Emails of the platform while the email provider is away, slow, or refuses something.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use resellermail_config::{SmtpSettings, SmtpTls};
use resellermail_core::{CustomerId, UserId};
use resellermail_monitoring_worker::conditions::{all, collect};
use resellermail_notification_worker::send_next;
use resellermail_notifications::{Envelope, Job, Mailer, Validity, enqueue_for_customer};
use resellermail_rbac::Db;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};
use uuid::Uuid;

use crate::{
    conditions::EMAIL_FIGURES,
    mailboxes::with_mailbox,
    world::{World, link_token},
};

#[derive(Clone, Default)]
enum Mood {
    #[default]
    Works,
    /// Closes the connection.
    Away,
    /// Takes every connection and says nothing.
    Hangs,
    /// The answer to every sender.
    Refuses(&'static str),
    /// Takes the email, and the connection breaks before it says so.
    Forgets,
}

#[derive(Default)]
struct Provider {
    mood: Mutex<Mood>,
    /// The answer to a recipient.
    wrong: Mutex<HashMap<String, &'static str>>,
    /// Recipient and whole text.
    taken: Mutex<Vec<(String, String)>>,
}

impl Provider {
    async fn start() -> (Arc<Self>, Mailer) {
        let provider = Arc::new(Self::default());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let all = Arc::clone(&provider);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let one = Arc::clone(&all);
                tokio::spawn(async move { drop(one.talk(stream).await) });
            }
        });
        let mailer = Mailer::new(&SmtpSettings {
            host: "127.0.0.1".into(),
            port,
            tls: SmtpTls::None,
            username: None,
            password: None,
            from: "Platform <no-reply@platform.test>".into(),
        });
        (provider, mailer.unwrap())
    }

    fn is(&self, mood: Mood) {
        *self.mood.lock().unwrap() = mood;
    }

    fn mood(&self) -> Mood {
        self.mood.lock().unwrap().clone()
    }

    fn got(&self) -> Vec<String> {
        let taken = self.taken.lock().unwrap();
        taken.iter().map(|(to, _)| to.clone()).collect()
    }

    async fn talk(&self, stream: TcpStream) -> std::io::Result<()> {
        let mut stream = BufReader::new(stream);
        match self.mood() {
            Mood::Away => return Ok(()),
            Mood::Hangs => tokio::time::sleep(Duration::from_secs(600)).await,
            _ => stream.write_all(b"220 provider\r\n").await?,
        }
        let mut to = String::new();
        let mut line = String::new();
        while {
            line.clear();
            stream.read_line(&mut line).await? > 0
        } {
            // The connection may have stayed open from before.
            if matches!(self.mood(), Mood::Away) {
                return Ok(());
            }
            let answer = match line.get(..4).unwrap_or_default() {
                "MAIL" => match self.mood() {
                    Mood::Refuses(answer) => answer,
                    _ => "250 ok",
                },
                "RCPT" => {
                    let address = line.split(['<', '>']).nth(1).unwrap_or_default();
                    address.clone_into(&mut to);
                    let wrong = self.wrong.lock().unwrap();
                    wrong.get(&to).copied().unwrap_or("250 ok")
                }
                "DATA" => {
                    stream.write_all(b"354 go on\r\n").await?;
                    let mut text = String::new();
                    while !text.ends_with("\r\n.\r\n") {
                        stream.read_line(&mut text).await?;
                    }
                    self.taken.lock().unwrap().push((to.clone(), text));
                    if matches!(self.mood(), Mood::Forgets) {
                        return Ok(());
                    }
                    "250 taken"
                }
                _ => "250 provider",
            };
            stream.write_all(format!("{answer}\r\n").as_bytes()).await?;
        }
        Ok(())
    }
}

impl World {
    /// As if so much time had passed for the emails.
    async fn later(&self, minutes: i32) {
        for statement in [
            "UPDATE identity.outgoing_emails SET
                 created_at = created_at - make_interval(mins => $1),
                 next_attempt_at = next_attempt_at - make_interval(mins => $1),
                 valid_until = valid_until - make_interval(mins => $1),
                 refused_since = refused_since - make_interval(mins => $1),
                 finished_at = finished_at - make_interval(mins => $1)",
            "UPDATE identity.user_tokens SET
                 expires_at = expires_at - make_interval(mins => $1),
                 used_at = used_at - make_interval(mins => $1)",
        ] {
            let done = sqlx::query(statement).bind(minutes).execute(&self.root);
            done.await.unwrap();
        }
    }

    /// Everything that is due, once.
    async fn send_due(&self, mailer: &Mailer) {
        let emails = self.auth.emails();
        for _ in 0..100 {
            if !send_next(emails, mailer).await.unwrap() {
                return;
            }
        }
        panic!("the queue never gets empty");
    }

    async fn queue_notice(&self, to: &str) {
        let mut tx = self.auth.db().begin_system().await.unwrap();
        let job = resellermail_notifications::Job::Message(resellermail_notifications::Message {
            to: to.into(),
            subject: "News".into(),
            text: "Something happened.\n".into(),
            from_name: None,
        });
        let sealer = self.auth.email_sealer();
        resellermail_notifications::enqueue(tx.conn(), sealer, None, &job)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    async fn invite(&self, user: Uuid, email: &str) {
        let mut tx = self.auth.db().begin_system().await.unwrap();
        let user = UserId::from_uuid(user);
        let sent = self.auth.send_invitation(tx.conn(), user, email).await;
        sent.unwrap();
        tx.commit().await.unwrap();
    }

    /// `status given_up` of every email, the oldest first.
    async fn emails(&self) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT concat_ws(' ', status, given_up) FROM identity.outgoing_emails ORDER BY id",
        )
        .fetch_all(&self.root)
        .await
        .unwrap()
    }

    async fn text(&self, sql: &'static str) -> String {
        sqlx::query_scalar(sql).fetch_one(&self.root).await.unwrap()
    }

    async fn attempts(&self) -> i16 {
        sqlx::query_scalar("SELECT max(attempts) FROM identity.outgoing_emails")
            .fetch_one(&self.root)
            .await
            .unwrap()
    }
}

async fn figure(w: &World, state: &str) -> f64 {
    let _one = EMAIL_FIGURES.lock().await;
    let mut parts = all();
    parts.retain(|part| part.part() == "emails");
    assert!(collect(&Db::new(w.app.clone()), &parts).await);
    let text = resellermail_metrics::text();
    let name = format!("resellermail_emails{{state=\"{state}\"}} ");
    let line = text.lines().find_map(|line| line.strip_prefix(&name));
    line.unwrap().parse().unwrap()
}

#[tokio::test]
#[ignore = "needs services"]
async fn emails_wait_for_hours_while_the_provider_is_away() {
    let w = World::new().await;
    let (provider, mailer) = Provider::start().await;
    provider.is(Mood::Away);
    w.queue_notice("ann@example.com").await;
    let mut minutes = 0;
    while minutes < 23 * 60 {
        w.send_due(&mailer).await;
        w.later(10).await;
        minutes += 10;
    }
    assert_eq!(w.emails().await, ["queued"]);
    // Often enough, and not for ever.
    let attempts = w.attempts().await;
    assert!((60..200).contains(&attempts), "{attempts}");
    provider.is(Mood::Works);
    w.later(15).await;
    w.send_due(&mailer).await;
    assert_eq!(provider.got(), ["ann@example.com"]);
    assert_eq!(w.emails().await, ["done"]);

    provider.is(Mood::Away);
    w.queue_notice("ben@example.com").await;
    for _ in 0..25 {
        w.send_due(&mailer).await;
        w.later(60).await;
    }
    w.send_due(&mailer).await;
    assert_eq!(w.emails().await, ["done", "failed provider"]);
    assert_eq!(
        w.text("SELECT count(payload)::text FROM identity.outgoing_emails")
            .await,
        "0"
    );
}

/// The worker did not run for two days.
#[tokio::test]
#[ignore = "needs services"]
async fn an_old_email_gets_its_chance_too() {
    let w = World::new().await;
    let (provider, mailer) = Provider::start().await;
    provider.is(Mood::Away);
    w.queue_notice("ann@example.com").await;
    w.later(48 * 60).await;
    w.send_due(&mailer).await;
    provider.is(Mood::Works);
    w.later(1).await;
    w.send_due(&mailer).await;
    assert_eq!(w.emails().await, ["done"]);
}

/// With a wrong clock every link looks outdated, and every email too old to go on.
#[tokio::test]
#[ignore = "needs services"]
async fn a_clock_that_is_ahead_gives_no_email_up() {
    const MONTH: i32 = 31 * 24 * 60;
    let w = World::new().await;
    let (provider, mailer) = Provider::start().await;
    let user = w.tree().await.customer_admin;
    provider.is(Mood::Away);
    w.auth.request_password_reset(&user.email).await.unwrap();
    w.queue_notice("ann@example.com").await;
    w.send_due(&mailer).await;
    let waiting = ["done", "queued", "queued"];
    assert_eq!(w.emails().await, waiting);

    w.look_at_clock().await;
    w.clock_moves("31 days").await;
    w.later(MONTH).await;
    // Also before the first look.
    w.send_due(&mailer).await;
    assert!(!w.look_at_clock().await);
    for _ in 0..12 {
        w.send_due(&mailer).await;
        w.later(11).await;
        w.clock_moves("11 minutes").await;
        assert!(!w.look_at_clock().await);
    }
    assert_eq!(w.emails().await, waiting);

    w.clock_moves("-31 days -132 minutes").await;
    w.later(-MONTH - 12 * 11).await;
    provider.is(Mood::Works);
    assert!(w.look_at_clock().await);
    // The longest regular pause.
    w.later(15).await;
    w.send_due(&mailer).await;
    assert_eq!(w.emails().await, ["done"; 3]);
    assert_eq!(provider.got().len(), 2);
}

#[tokio::test]
#[ignore = "needs services"]
async fn no_link_is_sent_that_no_longer_works() {
    let w = World::new().await;
    let (provider, mailer) = Provider::start().await;
    let user = w.tree().await.customer_admin;
    provider.is(Mood::Away);
    w.auth.request_password_reset(&user.email).await.unwrap();
    w.send_due(&mailer).await;
    // The request is done, and its link waits. It works for 30 minutes.
    assert_eq!(w.emails().await, ["done", "queued"]);
    w.later(29).await;
    w.send_due(&mailer).await;
    assert_eq!(w.emails().await, ["done", "queued"]);
    w.later(2).await;
    provider.is(Mood::Works);
    w.later(15).await;
    w.send_due(&mailer).await;
    assert_eq!(provider.got(), Vec::<String>::new());
    assert_eq!(w.emails().await, ["done", "failed outdated"]);

    // Whoever asks again gets a link that works.
    w.auth.request_password_reset(&user.email).await.unwrap();
    w.send_due(&mailer).await;
    assert_eq!(provider.got(), [user.email]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_invitation_that_was_replaced_is_not_sent() {
    let w = World::new().await;
    let (provider, mailer) = Provider::start().await;
    let user = w.tree().await.customer_staff;
    provider.is(Mood::Away);
    w.invite(user.id, &user.email).await;
    w.send_due(&mailer).await;
    w.later(10).await;
    w.invite(user.id, &user.email).await;
    provider.is(Mood::Works);
    w.send_due(&mailer).await;
    assert_eq!(w.emails().await, ["failed replaced", "done"]);
    assert_eq!(provider.got().len(), 1);
    // Three days, so it waits as long as every email.
    let left = w
        .text(
            "SELECT (valid_until > now() + interval '71 hours')::text FROM identity.outgoing_emails
              WHERE status = 'done'",
        )
        .await;
    assert_eq!(left, "true");
}

/// Owners of mailboxes have no account in a portal, and their links are in another table.
#[tokio::test]
#[ignore = "needs services"]
async fn a_link_for_the_owner_of_a_mailbox_is_sent_while_it_works() {
    let (w, customer, mailbox) = with_mailbox().await;
    let (provider, mailer) = Provider::start().await;
    let mut wanted = Vec::new();
    for (hash, used) in [([1_u8; 32], false), ([2; 32], true)] {
        sqlx::query(
            "INSERT INTO mail.mailbox_links (token_hash, mailbox_id, customer_id, purpose, expires_at, used_at)
             VALUES ($1, $2, $3, 'invite', now() + interval '3 days', CASE WHEN $4 THEN now() END)",
        )
        .bind(&hash[..])
        .bind(mailbox)
        .bind(customer)
        .bind(used)
        .execute(&w.root)
        .await
        .unwrap();
        let mut tx = Db::new(w.app.clone()).begin_system().await.unwrap();
        let customer = CustomerId::from_uuid(customer);
        let envelope = Envelope::of_customer(tx.conn(), w.auth.portals(), customer)
            .await
            .unwrap();
        let to = format!("person{}@example.org", hash[0]);
        let job = Job::Message(envelope.message(&to, "Choose a password", String::new()));
        let validity = Validity {
            minutes: 60,
            link: Some(hash),
        };
        enqueue_for_customer(
            tx.conn(),
            w.auth.email_sealer(),
            customer,
            &job,
            Some(validity),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        wanted.push(to);
    }
    w.send_due(&mailer).await;
    assert_eq!(provider.got(), wanted[..1]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn one_wrong_address_is_given_up_soon() {
    let w = World::new().await;
    let (provider, mailer) = Provider::start().await;
    {
        let mut wrong = provider.wrong.lock().unwrap();
        wrong.insert("gone@example.com".into(), "550 5.1.1 No such user");
        wrong.insert("odd@example.com".into(), "550 Not here");
        wrong.insert("lone@example.com".into(), "550 Not here");
    }
    // The provider says what is wrong.
    w.queue_notice("gone@example.com").await;
    w.send_due(&mailer).await;
    assert_eq!(w.emails().await, ["failed address"]);
    // It does not, but it takes others.
    w.queue_notice("odd@example.com").await;
    w.queue_notice("ann@example.com").await;
    w.send_due(&mailer).await;
    assert_eq!(w.emails().await[1..], ["queued", "done"]);
    w.later(1).await;
    w.send_due(&mailer).await;
    assert_eq!(w.emails().await[1..], ["failed address", "done"]);
    // It is the only one.
    w.queue_notice("lone@example.com").await;
    for _ in 0..3 {
        w.send_due(&mailer).await;
        w.later(1).await;
    }
    assert_eq!(w.emails().await[3..], ["failed address"]);
    assert_eq!(figure(&w, "wrong_address").await, 3.0);
    assert_eq!(figure(&w, "failed").await, 0.0);
    assert_eq!(figure(&w, "refused").await, 0.0);
}

/// Our account is blocked, or the sender is not known there.
#[tokio::test]
#[ignore = "needs services"]
async fn a_provider_that_refuses_everything_loses_nothing() {
    for answer in [
        "550 5.7.1 Account suspended",
        "554 Sender refused",
        "535 5.7.8 Authentication failed",
    ] {
        let w = World::new().await;
        let (provider, mailer) = Provider::start().await;
        provider.is(Mood::Refuses(answer));
        let all: Vec<String> = (0..4).map(|n| format!("p{n}@example.com")).collect();
        for to in &all {
            w.queue_notice(to).await;
        }
        for _ in 0..6 * 6 {
            w.send_due(&mailer).await;
            w.later(10).await;
        }
        assert_eq!(w.emails().await, ["queued"; 4], "{answer}");
        assert_eq!(figure(&w, "late").await, 4.0);
        let refused = if answer.starts_with("535") { 0.0 } else { 4.0 };
        assert_eq!(figure(&w, "refused").await, refused, "{answer}");
        provider.is(Mood::Works);
        w.later(15).await;
        w.send_due(&mailer).await;
        let mut got = provider.got();
        got.sort();
        assert_eq!(got, all);
        assert_eq!(figure(&w, "refused").await, 0.0);
    }
}

/// The provider took it, but nobody knows. It goes out twice, and mail programs see that
/// both are the same.
#[tokio::test]
#[ignore = "needs services"]
async fn a_second_copy_can_be_recognized() {
    let w = World::new().await;
    let (provider, mailer) = Provider::start().await;
    provider.is(Mood::Forgets);
    w.queue_notice("ann@example.com").await;
    w.send_due(&mailer).await;
    provider.is(Mood::Works);
    w.later(1).await;
    w.send_due(&mailer).await;
    let taken = provider.taken.lock().unwrap();
    let ids: Vec<&str> = taken
        .iter()
        .map(|(_, text)| {
            let mut lines = text.lines();
            lines.find(|line| line.starts_with("Message-ID:")).unwrap()
        })
        .collect();
    assert_eq!(ids.len(), 2);
    assert_eq!(ids[0], ids[1]);
}

#[tokio::test]
#[ignore = "needs services; about 30 seconds"]
async fn a_provider_that_says_nothing_does_not_hold_the_worker() {
    let w = World::new().await;
    let (provider, mailer) = Provider::start().await;
    provider.is(Mood::Hangs);
    w.queue_notice("ann@example.com").await;
    let began = Instant::now();
    w.send_due(&mailer).await;
    // Less than the two minutes for which nobody else takes it.
    assert!(began.elapsed() < Duration::from_secs(110));
    assert_eq!(w.emails().await, ["queued"]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn links_of_emails_work() {
    let w = World::new().await;
    let user = w.tree().await.customer_staff;
    w.invite(user.id, &user.email).await;
    let sent = w.deliver().await;
    assert!(!link_token(&sent[0], "accept-invitation").is_empty());
}
