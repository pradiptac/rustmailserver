//! The import worker with two servers in memory: what comes, what waits, what never comes
//! twice, and what ends it.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use resellermail_crypto::Sealer;
use resellermail_mail_engine::MailError;
use resellermail_mail_imports::{Pace, Parts, Worker, password_context};
use resellermail_mail_source::{
    AddressProblem, Fetched, Folder, Label, Limit, Listed, Mailbox, MessageId, MessageProblem,
    Opened, Role, Server, SignIn, SignInProblem, SourceError, Sources,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    domains::{active, world},
    old_mail::{Both, NewServer, OldServer},
    world::{NODE, PASSWORD, World, encryption_keys, portals},
};

const ANNA: &str = "anna@example.com";
const OLD_PASSWORD: &str = "old-Horse-Battery-41";
const DAY: i64 = 86_400;

const PATIENT: Pace = Pace {
    turn: Duration::from_secs(60),
    longest: Duration::from_secs(600),
    heartbeat: Duration::from_secs(45),
    lease: Duration::from_secs(180),
    often: Duration::from_secs(3 * 3600),
    seldom: Duration::from_secs(24 * 3600),
    retry: Duration::from_secs(60),
};
/// Each turn does as little as possible.
const SHORT_TURNS: Pace = Pace {
    turn: Duration::ZERO,
    ..PATIENT
};

pub(crate) fn sealer() -> Sealer {
    Sealer::new(&encryption_keys()).unwrap()
}

/// One import of one mailbox.
pub(crate) struct Lab {
    pub(crate) w: World,
    pub(crate) both: Arc<Both>,
    customer: Uuid,
    domain: String,
    job: Uuid,
    pub(crate) id: Uuid,
    pub(crate) now: i64,
}

impl Lab {
    pub(crate) async fn new() -> Self {
        Self::at("example.com").await
    }

    /// With anna@ this domain.
    pub(crate) async fn at(name: &str) -> Self {
        let (w, customer, token) = world().await;
        let domain = active(&w, &token, name).await;
        let body = json!({"address": format!("anna@{name}"), "password": PASSWORD});
        let call = w.post("/api/v1/mailboxes", body).token(&token);
        call.send().await.expect(202);
        w.provision_later().await;
        let both = Arc::new(Both::default());
        {
            let mut old = both.old.lock().unwrap();
            old.password = OLD_PASSWORD.into();
            old.folder("INBOX", Some(Role::Inbox));
            old.folder("Projects", None);
        }
        both.new.lock().unwrap().address = format!("anna@{name}");
        let mut lab = Self {
            w,
            both,
            customer,
            domain,
            job: Uuid::nil(),
            id: Uuid::nil(),
            now: time::OffsetDateTime::now_utc().unix_timestamp(),
        };
        lab.import("imap", "running").await;
        lab
    }

    /// A new import of the mailbox, as the API makes it.
    pub(crate) async fn import(&mut self, protocol: &str, state: &str) {
        self.import_from("anna", protocol, state).await;
    }

    async fn import_of(&mut self, user: &str) {
        self.import_from(user, "imap", "running").await;
    }

    async fn import_from(&mut self, user: &str, protocol: &str, state: &str) {
        self.job = Uuid::now_v7();
        self.id = Uuid::now_v7();
        let sealed = sealer().seal(&password_context(self.id), OLD_PASSWORD.as_bytes());
        // The trigger looks at earlier imports, and sees nothing without a scope.
        let mut tx = self.w.root.begin().await.unwrap();
        sqlx::query("SELECT set_config('app.scope', 'system', true)")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO imports.jobs (id, customer_id, domain_id, provider, protocol, host, port,
                 state, started_at)
             VALUES ($1, $2, $3::uuid, 'imap', $4, 'mail.old.example',
                     CASE $4 WHEN 'imap' THEN 993 ELSE 995 END, $5, now())",
        )
        .bind(self.job)
        .bind(self.customer)
        .bind(&self.domain)
        .bind(protocol)
        .bind(state)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO imports.mailboxes (id, job_id, customer_id, mailbox_id, source_user,
                 password_sealed, password_at, state)
             SELECT $1, $2, $3, m.id, $6, $4, now(),
                 CASE $5 WHEN 'checking' THEN 'checking' ELSE 'running' END
             FROM mail.mailboxes m WHERE m.local_part = 'anna'",
        )
        .bind(self.id)
        .bind(self.job)
        .bind(self.customer)
        .bind(sealed.unwrap())
        .bind(state)
        .bind(user)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    /// The customer enters the password in the portal.
    pub(crate) async fn password_again(&self) {
        let token = crate::domains::admin_of(&self.w, self.customer).await;
        let path = format!("/api/v1/imports/{}/mailboxes/{}", self.job, self.id);
        let body = json!({"password": OLD_PASSWORD});
        let call = self.w.call("PATCH", &path).token(&token).json(body);
        call.send().await.expect(202);
        // The API here has another key than the worker.
        let sealed = sealer().seal(&password_context(self.id), OLD_PASSWORD.as_bytes());
        sqlx::query("UPDATE imports.mailboxes SET password_sealed = $2 WHERE id = $1")
            .bind(self.id)
            .bind(sealed.unwrap())
            .execute(&self.w.root)
            .await
            .unwrap();
    }

    fn worker(&self, pace: Pace) -> Worker {
        let parts = Parts {
            importers: Arc::new(NewServer(self.both.clone())),
            sources: Arc::new(OldServer(self.both.clone())),
            tokens: None,
            passwords: sealer(),
            emails: sealer(),
            portals: portals(),
            nodes: vec![NODE.into(), "node02".into()],
        };
        Worker::new(self.w.auth.db().clone(), parts, pace)
    }

    /// Everything that is due now.
    async fn work(&self, pace: Pace) {
        let worker = self.worker(pace);
        while worker.run_once().await.unwrap() {}
        worker.look_after().await.unwrap();
    }

    async fn look(&self) {
        self.worker(PATIENT).look_after().await.unwrap();
    }

    /// The next round, or the next attempt.
    pub(crate) async fn later(&self) {
        self.w
            .sql("UPDATE imports.mailboxes SET next_run_at = now(), leased_until = NULL")
            .await;
        self.work(PATIENT).await;
    }

    pub(crate) async fn all(&self) {
        self.w.sql("UPDATE imports.jobs SET hold_days = 0").await;
        self.work(PATIENT).await;
    }

    async fn mx_seen(&self) {
        self.w
            .sql("UPDATE mail.domain_dns_records SET state = 'verified' WHERE purpose = 'mx'")
            .await;
        self.look().await;
    }

    async fn job(&self) -> String {
        let state = sqlx::query_scalar("SELECT state FROM imports.jobs WHERE id = $1");
        state.bind(self.job).fetch_one(&self.w.root).await.unwrap()
    }

    /// State and problem.
    pub(crate) async fn state(&self) -> (String, Option<String>) {
        let row = sqlx::query_as("SELECT state, problem FROM imports.mailboxes WHERE id = $1");
        row.bind(self.id).fetch_one(&self.w.root).await.unwrap()
    }

    pub(crate) async fn is(&self, state: &str, problem: Option<&str>) {
        let expected = (state.to_owned(), problem.map(str::to_owned));
        assert_eq!(self.state().await, expected);
    }

    pub(crate) async fn number(&self, column: &str) -> i64 {
        let sql = format!("SELECT {column}::bigint FROM imports.mailboxes WHERE id = $1");
        let row = sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).bind(self.id);
        row.fetch_one(&self.w.root).await.unwrap()
    }

    pub(crate) fn old<T>(&self, change: impl FnOnce(&mut crate::old_mail::Old) -> T) -> T {
        change(&mut self.both.old.lock().unwrap())
    }

    /// How often each text is there.
    pub(crate) fn texts(&self) -> BTreeMap<String, usize> {
        let mut texts = BTreeMap::new();
        for mail in &self.both.new.lock().unwrap().mails {
            *texts.entry(mail.text.clone()).or_default() += 1;
        }
        texts
    }

    pub(crate) fn assert_same(&self) {
        let old = self.old(|old| old.texts());
        assert_eq!(self.texts(), old);
    }

    pub(crate) async fn emails(&self) -> Vec<String> {
        let rows: Vec<(Uuid, Vec<u8>)> = sqlx::query_as(
            "SELECT id, payload FROM identity.outgoing_emails WHERE payload IS NOT NULL
             ORDER BY created_at, id",
        )
        .fetch_all(&self.w.root)
        .await
        .unwrap();
        let open = |(id, sealed): (Uuid, Vec<u8>)| {
            let opened = sealer()
                .open(&format!("outgoing_email:{id}"), &sealed)
                .unwrap();
            let job: Value = serde_json::from_slice(&opened).unwrap();
            let of = |part: &str| job["Message"][part].as_str().unwrap_or_default().to_owned();
            format!("{}\n{}", of("subject"), of("text"))
        };
        let all = rows.into_iter().map(open);
        // Not those about signing in.
        all.filter(|text| text.contains("old mail")).collect()
    }
}

pub(crate) fn mail(n: usize) -> String {
    // The same size for all: time and size alone say nothing about which one it is.
    format!("Subject: old {n:04}\r\n\r\nbody")
}

// What comes ---------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn old_mail_comes_and_recent_mail_waits_for_the_mx_record() {
    let lab = Lab::new().await;
    lab.old(|old| {
        for n in 0..120 {
            old.mail("INBOX", &mail(n), lab.now - 30 * DAY + n as i64);
        }
        old.last("INBOX").flags.seen = true;
        old.mail("Projects", &mail(200), lab.now - 20 * DAY);
        old.mail("INBOX", &mail(300), lab.now - 2 * DAY);
        old.mail("INBOX", &mail(301), lab.now - 40 * DAY);
        old.last("INBOX").flags.deleted = true;
    });
    lab.work(PATIENT).await;
    assert_eq!(lab.job().await, "waiting_for_mx");
    lab.is("running", None).await;
    assert_eq!(lab.number("copied_messages").await, 121);
    assert_eq!(lab.number("held_messages").await, 1);
    assert_eq!(lab.number("rounds").await, 1);
    {
        let new = lab.both.new.lock().unwrap();
        let read: Vec<_> = new
            .mails
            .iter()
            .filter(|m| !m.keywords.is_empty())
            .collect();
        assert_eq!(read.len(), 1);
        assert_eq!(
            (&*read[0].text, &*read[0].keywords[0]),
            (&*mail(119), "$seen")
        );
        let project = new.mails.iter().find(|m| m.text == mail(200)).unwrap();
        assert_eq!(project.folders, ["Projects"]);
        assert_eq!(project.at, lab.now - 20 * DAY);
    }
    let emails = lab.emails().await;
    assert_eq!(emails.len(), 1, "{emails:?}");
    assert!(emails[0].contains("you can change the MX record now"));
    // Nothing happens until then, and nobody is told twice.
    lab.work(PATIENT).await;
    lab.later().await;
    assert_eq!(lab.number("copied_messages").await, 121);
    assert_eq!(lab.emails().await.len(), 1);

    lab.mx_seen().await;
    assert_eq!(lab.job().await, "running");
    lab.work(PATIENT).await;
    assert_eq!(lab.number("held_messages").await, 0);
    // The one that is marked as deleted stays there.
    lab.old(|old| old.find("INBOX").mails.retain(|mail| !mail.flags.deleted));
    lab.assert_same();
    // Later rounds bring what still arrives there.
    let hours: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM next_run_at - now())::float8 / 3600 FROM imports.mailboxes",
    )
    .fetch_one(&lab.w.root)
    .await
    .unwrap();
    assert!((2.9..3.1).contains(&hours), "{hours}");
    lab.old(|old| old.mail("INBOX", &mail(400), lab.now));
    lab.later().await;
    lab.assert_same();

    // Fourteen days later it ends by itself, after one more round.
    lab.w
        .sql("UPDATE imports.jobs SET switched_at = now() - interval '15 days'")
        .await;
    lab.old(|old| old.mail("INBOX", &mail(401), lab.now));
    lab.look().await;
    assert_eq!(lab.job().await, "finishing");
    lab.work(PATIENT).await;
    assert_eq!(lab.job().await, "ended");
    lab.is("ended", None).await;
    lab.assert_same();
    assert_eq!(lab.number("(password_sealed IS NULL)::int").await, 1);
    let emails = lab.emails().await;
    assert_eq!(emails.len(), 2);
    assert!(
        emails[1].contains("124 messages came along"),
        "{}",
        emails[1]
    );
    let ended: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit.audit_logs WHERE action = 'mail_import.ended'",
    )
    .fetch_one(&lab.w.root)
    .await
    .unwrap();
    assert_eq!(ended, 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_check_counts_and_copies_nothing() {
    let mut lab = Lab::new().await;
    lab.w.sql("DELETE FROM imports.jobs").await;
    lab.import("imap", "checking").await;
    lab.old(|old| {
        old.folder("Trash", Some(Role::Trash));
        old.mail("INBOX", &mail(1), lab.now - 30 * DAY);
        old.mail("Projects", &mail(2), lab.now);
        old.mail("Trash", &mail(3), lab.now);
    });
    lab.work(PATIENT).await;
    lab.is("ready", None).await;
    assert_eq!(lab.number("found_messages").await, 2);
    assert_eq!(lab.number("found_bytes").await, 2 * mail(1).len() as i64);
    lab.later().await;
    assert!(lab.texts().is_empty());
    assert_eq!(lab.old(|old| (old.sign_ins, old.fetched)), (1, 0));
}

#[tokio::test]
#[ignore = "needs services"]
async fn google_says_with_labels_where_a_message_belongs() {
    let lab = Lab::new().await;
    lab.old(|old| {
        old.folders.clear();
        old.folder("[Gmail]/All Mail", Some(Role::AllMail));
        for (n, labels) in [
            vec![
                Label::Role(Role::Inbox),
                Label::Own(vec!["Work".into(), "2024".into()].into()),
            ],
            vec![Label::Starred],
            vec![],
        ]
        .into_iter()
        .enumerate()
        {
            old.mail("[Gmail]/All Mail", &mail(n), lab.now - 30 * DAY);
            old.last("[Gmail]/All Mail").labels = labels;
        }
    });
    lab.all().await;
    let new = lab.both.new.lock().unwrap();
    let found: Vec<_> = new.mails.iter().map(|m| m.folders.join("+")).collect();
    assert_eq!(found, ["Inbox+Work/2024", "Archive", "Archive"]);
    assert_eq!(new.mails[1].keywords, ["$flagged"]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn pop3_brings_the_inbox_in_short_turns() {
    let mut lab = Lab::new().await;
    lab.w.sql("DELETE FROM imports.jobs").await;
    lab.import("pop3", "running").await;
    lab.old(|old| {
        old.folders.truncate(1);
        for n in 0..430 {
            old.mail("INBOX", &mail(n), lab.now - 30 * DAY + n as i64);
        }
        // Without a date.
        old.mail("INBOX", &mail(500), 0);
        old.mail("INBOX", &mail(501), lab.now - DAY);
    });
    lab.work(SHORT_TURNS).await;
    // One without a date is as old as the import, so both wait.
    assert_eq!(lab.number("copied_messages").await, 430);
    assert_eq!(lab.number("held_messages").await, 2);
    assert_eq!(lab.number("rounds").await, 1);
    lab.mx_seen().await;
    lab.work(SHORT_TURNS).await;
    lab.assert_same();
    let new = lab.both.new.lock().unwrap();
    assert!(new.mails.iter().all(|mail| mail.keywords == ["$seen"]));
    // Each message was read once.
    assert_eq!(lab.old(|old| old.fetched), 432);
    assert!(lab.old(|old| old.fetched_at_once) <= 50);
}

#[tokio::test]
#[ignore = "needs services"]
async fn what_cannot_come_is_named_once() {
    let lab = Lab::new().await;
    lab.both.new.lock().unwrap().refuses = vec![mail(1)];
    lab.old(|old| {
        old.mail("INBOX", &mail(1), lab.now - 30 * DAY);
        old.mail("INBOX", &mail(2), lab.now - 30 * DAY);
        old.last("INBOX").bytes = Some(80 * 1024 * 1024);
        old.mail("INBOX", &mail(3), lab.now - 30 * DAY);
        old.last("INBOX").problem = Some(MessageProblem::TooBig);
        old.mail("INBOX", &mail(4), lab.now - 30 * DAY);
        old.last("INBOX").problem = Some(MessageProblem::Unreadable);
        old.mail("INBOX", &mail(5), lab.now - 30 * DAY);
        old.last("INBOX").problem = Some(MessageProblem::Gone);
        old.mail("INBOX", &mail(6), lab.now - 30 * DAY);
    });
    lab.all().await;
    lab.later().await;
    assert_eq!(lab.texts(), BTreeMap::from([(mail(6), 1)]));
    assert_eq!(lab.number("failed_messages").await, 4);
    let kinds = async || -> Vec<String> {
        sqlx::query_scalar("SELECT kind FROM imports.failures ORDER BY message")
            .fetch_all(&lab.w.root)
            .await
            .unwrap()
    };
    assert_eq!(
        kinds().await,
        ["refused", "too_big", "too_big", "unreadable"]
    );
    // What the old server hands out later comes after all.
    lab.old(|old| old.find("INBOX").mails[3].problem = None);
    lab.later().await;
    assert_eq!(lab.number("failed_messages").await, 3);
    assert_eq!(kinds().await, ["refused", "too_big", "too_big"]);
    assert_eq!(lab.texts().len(), 2);
    // Other numbers: each is named once still.
    lab.old(|old| old.made_anew("INBOX"));
    lab.later().await;
    assert_eq!(lab.number("failed_messages").await, 3);
    assert_eq!(kinds().await, ["refused", "too_big", "too_big"]);
    assert_eq!(lab.texts().len(), 2);
}

// What never comes twice ------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn moved_messages_and_folders_made_anew_bring_nothing_twice() {
    let lab = Lab::new().await;
    lab.old(|old| {
        for n in 0..10 {
            old.mail("INBOX", &mail(n), lab.now - 30 * DAY);
        }
        // The same message in two folders stays two.
        old.mail("Projects", &mail(0), lab.now - 30 * DAY);
    });
    lab.all().await;
    lab.assert_same();
    lab.old(|old| {
        old.moves("INBOX", 1, "Projects");
        old.made_anew("INBOX");
    });
    lab.later().await;
    lab.assert_same();
    assert_eq!(lab.number("known_messages").await, 10);
    lab.old(|old| {
        // Renamed: another name and other numbers.
        let mails = std::mem::take(&mut old.find("Projects").mails);
        old.folders.pop();
        old.folder("Projects 2", None);
        old.find("Projects 2").mails = mails;
        old.made_anew("Projects 2");
    });
    lab.later().await;
    lab.assert_same();
    // Read or deleted here: stays so.
    lab.both.new.lock().unwrap().mails.clear();
    lab.later().await;
    assert!(lab.texts().is_empty());
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_second_import_finds_what_the_first_one_brought() {
    let mut lab = Lab::new().await;
    lab.old(|old| {
        for n in 0..70 {
            // Many of the same second and size.
            old.mail("INBOX", &mail(n), lab.now - 30 * DAY + n as i64 / 20);
        }
    });
    lab.all().await;
    lab.w
        .sql("UPDATE imports.mailboxes SET state = 'stopped', ended_at = now(), password_sealed = NULL;
              UPDATE imports.jobs SET state = 'stopped', ended_at = now()")
        .await;
    lab.old(|old| old.mail("INBOX", &mail(99), lab.now - 29 * DAY));
    lab.import("imap", "running").await;
    lab.all().await;
    lab.assert_same();
    assert_eq!(lab.number("copied_messages").await, 1);
    assert_eq!(lab.number("known_messages").await, 70);
    assert_eq!(lab.number("careful::int").await, 0);
}

/// Dies at every point once, then goes on. The server goes on taking messages in its order.
#[tokio::test]
#[ignore = "needs services"]
async fn killed_at_every_point_nothing_is_lost_or_double() {
    let lab = Lab::new().await;
    lab.w.sql("UPDATE imports.jobs SET hold_days = 0").await;
    lab.old(|old| {
        for n in 0..12 {
            old.mail("INBOX", &mail(n), lab.now - 30 * DAY + n as i64 / 5);
        }
        old.mail("Projects", &mail(3), lab.now - 30 * DAY);
        old.mail("Projects", &mail(3), lab.now - 30 * DAY);
    });
    let mut kills = 0;
    for point in 1.. {
        // From the beginning, each time a little further.
        lab.w
            .sql(
                "DELETE FROM imports.folders;
                  UPDATE imports.mailboxes SET rounds = 0, round_started_at = NULL,
                      round_done_at = NULL, next_run_at = now(), copied_messages = 0;
                  UPDATE imports.jobs SET state = 'running'",
            )
            .await;
        lab.both.new.lock().unwrap().mails.clear();
        lab.both.points.die_after(point);
        let worker = lab.worker(PATIENT);
        let died = tokio::select! {
            () = lab.both.points.stopped.notified() => true,
            () = async { while worker.run_once().await.unwrap() {} } => false,
        };
        lab.both.points.live();
        if !died {
            break;
        }
        kills += 1;
        // The process is gone, and its lease ends.
        drop(worker);
        lab.work(PATIENT).await;
        lab.later().await;
        lab.assert_same();
        assert_eq!(lab.number("copied_messages").await, 14, "killed at {point}");
    }
    println!("killed {kills} times");
    assert!(kills > 25, "{kills}");
}

/// The domain moves to another mail server while an import is under way, also with a batch that
/// nobody knows the answer of. Its counts fit the copy, which has the same times and sizes.
#[tokio::test]
#[ignore = "needs services"]
async fn an_import_goes_on_at_the_new_server_wherever_it_was() {
    let lab = Lab::new().await;
    lab.w.sql("UPDATE imports.jobs SET hold_days = 0").await;
    lab.w
        .sql(
            "INSERT INTO infrastructure.mail_nodes (id, name, hostname, status)
             VALUES (uuidv7(), 'node02', 'mail2.test', 'active')",
        )
        .await;
    lab.old(|old| {
        for n in 0..12 {
            old.mail("INBOX", &mail(n), lab.now - 30 * DAY + n as i64 / 5);
        }
    });
    let mut batches = 0;
    for point in 1.. {
        lab.w
            .sql(
                "DELETE FROM imports.folders;
                 UPDATE imports.mailboxes SET rounds = 0, round_started_at = NULL,
                     round_done_at = NULL, next_run_at = now(), copied_messages = 0;
                 UPDATE imports.jobs SET state = 'running'",
            )
            .await;
        lab.both.new.lock().unwrap().mails.clear();
        lab.both.points.die_after(point);
        let worker = lab.worker(PATIENT);
        let died = tokio::select! {
            () = lab.both.points.stopped.notified() => true,
            () = async { while worker.run_once().await.unwrap() {} } => false,
        };
        lab.both.points.live();
        if !died {
            break;
        }
        drop(worker);
        let open: i64 =
            sqlx::query_scalar("SELECT count(*) FROM imports.batches WHERE done_at IS NULL")
                .fetch_one(&lab.w.root)
                .await
                .unwrap();
        batches += open;

        // Closed: nobody brings anything.
        lab.w
            .sql("UPDATE mail.domains SET moving_since = now()")
            .await;
        let before = lab.texts();
        lab.later().await;
        lab.is("running", Some("domain_moving")).await;
        assert_eq!(lab.texts(), before);
        // The last copy, and the domain opens there, with other numbers.
        let (node, account) = if point % 2 == 1 {
            ("node02", format!("moved{point}"))
        } else {
            (NODE, format!("moved{point}"))
        };
        lab.both.new.lock().unwrap().mails.reverse();
        lab.both.new.lock().unwrap().place = Some((node.into(), account.clone()));
        lab.w
            .sql_with(format!(
                "UPDATE mail.mailboxes SET engine_id = '{account}';
                 UPDATE mail.domains SET moving_since = NULL, engine_id = 'd{point}',
                     mail_node_id = (SELECT id FROM infrastructure.mail_nodes
                                     WHERE name = '{node}')"
            ))
            .await;
        lab.later().await;
        lab.later().await;
        lab.assert_same();
        assert_eq!(lab.number("copied_messages").await, 12, "moved at {point}");
    }
    assert!(batches > 3, "{batches}");
}

/// Everything at once, at random.
#[tokio::test]
#[ignore = "needs services"]
async fn a_storm_of_kills_and_changes_loses_nothing() {
    let seed = std::env::var("SEED").map_or_else(
        |_| u64::from(Uuid::new_v4().as_fields().0),
        |s| s.parse().unwrap(),
    );
    println!("SEED={seed}");
    let mut state = seed | 1;
    let mut random = move |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % below as u64) as usize
    };
    let lab = Lab::new().await;
    lab.w.sql("UPDATE imports.jobs SET hold_days = 0").await;
    // The most copies of a text that were ever there at the same time.
    let mut most: BTreeMap<String, usize> = BTreeMap::new();
    let (mut kills, mut next) = (0, 0);
    for step in 0..120 {
        lab.old(|old| {
            let names: Vec<_> = old.folders.iter().map(|f| f.folder.name.clone()).collect();
            let (from, to) = (&names[random(names.len())], &names[random(names.len())]);
            let here = old.find(from).mails.len();
            match random(6) {
                0 | 1 => {
                    for _ in 0..random(8) {
                        next += 1;
                        old.mail(from, &mail(next), lab.now - 30 * DAY + random(4) as i64);
                    }
                }
                2 if here > 0 => old.moves(from, random(here), to),
                3 if here > 0 => {
                    // A copy in another folder.
                    let one = old.find(from).mails[random(here)].clone();
                    old.mail(to, &one.text, one.at);
                }
                4 => old.made_anew(from),
                5 if here > 0 && random(3) == 0 => {
                    old.find(from).mails.remove(random(here));
                }
                _ => {}
            }
            for (text, count) in old.texts() {
                let most = most.entry(text).or_default();
                *most = count.max(*most);
            }
        });
        lab.w
            .sql("UPDATE imports.mailboxes SET next_run_at = now(), leased_until = NULL")
            .await;
        let worker = lab.worker(if random(2) == 0 { SHORT_TURNS } else { PATIENT });
        if random(3) > 0 {
            lab.both.points.die_after(1 + random(25));
        }
        tokio::select! {
            () = lab.both.points.stopped.notified() => kills += 1,
            () = async { while worker.run_once().await.unwrap() {} } => {}
        }
        lab.both.points.live();
        drop(worker);
        // What a restored or repeated import does as well.
        if step % 40 == 39 {
            lab.w
                .sql("UPDATE imports.mailboxes SET careful = true")
                .await;
        }
    }
    lab.later().await;
    lab.later().await;
    let here = lab.texts();
    for (text, count) in lab.old(|old| old.texts()) {
        let here = here.get(&text).copied().unwrap_or_default();
        assert!(here >= count, "lost: {text} {here} of {count}");
    }
    for (text, here) in here {
        assert!(
            here <= most[&text],
            "double: {text} {here}, at most {}",
            most[&text]
        );
    }
    println!("killed {kills} times, {next} messages");
}

// What keeps it from coming ----------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn a_wrong_password_is_tried_once_and_the_customer_hears_of_it() {
    let lab = Lab::new().await;
    lab.old(|old| old.password = "another".into());
    lab.work(PATIENT).await;
    lab.is("running", Some("sign_in_refused")).await;
    lab.later().await;
    assert_eq!(lab.old(|old| old.sign_ins), 1);
    let emails = lab.emails().await;
    assert_eq!(emails.len(), 1);
    assert!(emails[0].contains("needs your help") && emails[0].contains(ANNA));
    assert!(!emails[0].contains(OLD_PASSWORD));
    // Seven days later the password is gone.
    lab.w
        .sql("UPDATE imports.mailboxes SET refused_at = now() - interval '8 days'")
        .await;
    lab.look().await;
    lab.is("running", Some("password_gone")).await;
    assert_eq!(lab.number("(password_sealed IS NULL)::int").await, 1);
    // The last round cannot help it.
    lab.w
        .sql("UPDATE imports.jobs SET state = 'finishing', finish_requested_at = now()")
        .await;
    lab.look().await;
    assert_eq!(lab.job().await, "ended");
    let emails = lab.emails().await;
    assert!(
        emails.last().unwrap().contains("not complete"),
        "{emails:?}"
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn nobody_guesses_passwords_through_us() {
    let lab = Lab::new().await;
    lab.old(|old| old.password = "another".into());
    for _ in 0..7 {
        lab.w
            .sql("UPDATE imports.mailboxes SET refused_at = NULL")
            .await;
        lab.later().await;
    }
    assert_eq!(lab.old(|old| old.sign_ins), 5);
    lab.is("running", Some("too_many_sign_ins")).await;
    lab.w
        .sql("UPDATE imports.failed_sign_ins SET at = at - interval '61 minutes'")
        .await;
    lab.later().await;
    assert_eq!(lab.old(|old| old.sign_ins), 6);
}

#[tokio::test]
#[ignore = "needs services"]
async fn trouble_at_the_old_server_goes_by() {
    let lab = Lab::new().await;
    lab.old(|old| {
        old.mail("INBOX", &mail(1), lab.now - 30 * DAY);
        old.fails = Some(SourceError::Throttled);
    });
    let pause = async || -> f64 {
        sqlx::query_scalar(
            "SELECT extract(epoch FROM next_run_at - now())::float8 / 60 FROM imports.mailboxes",
        )
        .fetch_one(&lab.w.root)
        .await
        .unwrap()
    };
    lab.work(PATIENT).await;
    lab.is("running", Some("throttled")).await;
    assert!((14.0..15.1).contains(&pause().await));
    for _ in 0..8 {
        lab.later().await;
    }
    assert!((359.0..360.1).contains(&pause().await));
    assert!(lab.emails().await.is_empty());
    lab.old(|old| old.fails = None);
    lab.later().await;
    lab.is("running", None).await;
    lab.assert_same();
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_full_mailbox_waits_and_goes_on_where_it_was() {
    let lab = Lab::new().await;
    let size = mail(0).len() as u64;
    lab.old(|old| {
        for n in 0..100 {
            old.mail("INBOX", &mail(n), lab.now - 30 * DAY + n as i64);
        }
    });
    lab.both.new.lock().unwrap().limit = Some(80 * size);
    lab.all().await;
    lab.is("running", Some("mailbox_full")).await;
    assert_eq!(lab.texts().len(), 50);
    // Its owner gets mail while a batch is under way.
    lab.both.new.lock().unwrap().limit = Some(130 * size);
    let both = lab.both.clone();
    *lab.both.on_send.lock().unwrap() = Some(Box::new(move || {
        both.new.lock().unwrap().used = 60 * size;
    }));
    lab.later().await;
    lab.is("running", Some("mailbox_full")).await;
    assert_eq!(lab.texts().len(), 70);
    let emails = lab.emails().await;
    assert_eq!(emails.len(), 1);
    assert!(emails[0].contains("nearly full"));
    lab.both.new.lock().unwrap().limit = None;
    lab.later().await;
    lab.assert_same();
    assert_eq!(lab.number("copied_messages").await, 100);
}

#[tokio::test]
#[ignore = "needs services"]
async fn suspended_moving_and_halted_imports_wait() {
    let lab = Lab::new().await;
    lab.old(|old| old.mail("INBOX", &mail(1), lab.now - 30 * DAY));
    for (closes, opens, problem) in [
        (
            "UPDATE mail.mailboxes SET suspension_reason = 'admin', suspension_rank = 1",
            "UPDATE mail.mailboxes SET suspension_reason = NULL, suspension_rank = NULL",
            Some("suspended"),
        ),
        (
            "UPDATE customer.customers SET status = 'suspended', suspension_reason = 'billing'",
            "UPDATE customer.customers SET status = 'active', suspension_reason = NULL",
            Some("suspended"),
        ),
        (
            "UPDATE mail.domains SET moving_since = now()",
            "UPDATE mail.domains SET moving_since = NULL",
            Some("domain_moving"),
        ),
        (
            "UPDATE imports.switch SET stopped_at = now(), reason = 'x'",
            "UPDATE imports.switch SET stopped_at = NULL, reason = NULL",
            // As it was.
            None,
        ),
    ] {
        lab.w.sql(closes).await;
        lab.later().await;
        if problem.is_some() {
            lab.is("running", problem).await;
        }
        assert_eq!(lab.old(|old| old.sign_ins), 0, "{closes}");
        lab.w.sql(opens).await;
    }
    // Closed while a batch is under way: it is counted afterwards.
    let root = lab.w.root.clone();
    let closed = Arc::new(Mutex::new(None));
    let handle = closed.clone();
    *lab.both.on_send.lock().unwrap() = Some(Box::new(move || {
        let close = sqlx::query("UPDATE mail.domains SET moving_since = now()");
        *handle.lock().unwrap() = Some(tokio::spawn(async move { close.execute(&root).await }));
        std::thread::sleep(Duration::from_millis(1));
    }));
    lab.w.sql("UPDATE imports.jobs SET hold_days = 0").await;
    lab.later().await;
    let closing = closed.lock().unwrap().take().unwrap();
    closing.await.unwrap().unwrap();
    lab.later().await;
    lab.is("running", Some("domain_moving")).await;
    lab.w
        .sql("UPDATE mail.domains SET moving_since = NULL")
        .await;
    lab.later().await;
    lab.assert_same();
    assert_eq!(lab.number("copied_messages").await, 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn blocked_and_deleted_mailboxes_stop_and_lose_the_password() {
    for (sql, problem) in [
        (
            "UPDATE mail.mailboxes SET suspension_reason = 'abuse', suspension_rank = 1",
            "blocked",
        ),
        (
            "UPDATE mail.mailboxes SET purge_at = now() + interval '30 days'",
            "mailbox_deleted",
        ),
    ] {
        let lab = Lab::new().await;
        lab.old(|old| old.mail("INBOX", &mail(1), lab.now - 30 * DAY));
        lab.w.sql(sql).await;
        lab.work(PATIENT).await;
        lab.is("stopped", Some(problem)).await;
        assert_eq!(lab.number("(password_sealed IS NULL)::int").await, 1);
        assert_eq!(lab.job().await, "ended");
        assert_eq!(lab.old(|old| old.sign_ins), 0);
        // Whoever did it knows it.
        assert!(lab.emails().await.is_empty());
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn stopping_ends_a_turn_that_is_under_way() {
    let lab = Lab::new().await;
    lab.old(|old| {
        for n in 0..100 {
            old.mail("INBOX", &mail(n), lab.now - 30 * DAY + n as i64);
        }
    });
    lab.both.points.die_after(8);
    let worker = lab.worker(Pace {
        heartbeat: Duration::from_millis(100),
        ..PATIENT
    });
    let working = tokio::spawn(async move { worker.run_once().await.unwrap() });
    lab.both.points.stopped.notified().await;
    lab.w
        .sql("UPDATE imports.mailboxes SET state = 'stopped', ended_at = now(), password_sealed = NULL")
        .await;
    let ended = tokio::time::timeout(Duration::from_secs(5), working).await;
    assert!(ended.unwrap().unwrap());
    lab.is("stopped", None).await;
    assert!(lab.texts().len() < 100);
}

#[tokio::test]
#[ignore = "needs services"]
async fn our_mail_server_can_be_away_or_encrypt() {
    let lab = Lab::new().await;
    lab.old(|old| old.mail("INBOX", &mail(1), lab.now - 30 * DAY));
    lab.both.new.lock().unwrap().fails = Some(MailError::Unavailable("x".into()));
    lab.work(PATIENT).await;
    lab.is("running", Some("mail_server")).await;
    lab.both.new.lock().unwrap().fails = None;
    // The number belongs to somebody else now.
    lab.both.new.lock().unwrap().address = "bert@example.com".into();
    lab.later().await;
    lab.is("running", Some("mail_server")).await;
    lab.both.new.lock().unwrap().address = ANNA.into();
    lab.both.new.lock().unwrap().encrypts = true;
    lab.later().await;
    lab.is("running", Some("encrypted_mailbox")).await;
    assert_eq!(lab.old(|old| old.sign_ins), 0);
    lab.both.new.lock().unwrap().encrypts = false;
    lab.later().await;
    lab.assert_same();
}

#[tokio::test]
#[ignore = "needs services"]
async fn limits_of_a_day_hold() {
    let lab = Lab::new().await;
    lab.old(|old| old.mail("INBOX", &mail(1), lab.now - 30 * DAY));
    lab.w
        .sql("UPDATE imports.jobs SET provider = 'google';
              UPDATE imports.mailboxes SET day = (now() AT TIME ZONE 'UTC')::date, day_bytes = 3000000000")
        .await;
    lab.work(PATIENT).await;
    lab.is("running", Some("provider_limit")).await;
    // Another provider has no limit, but our mail server has one.
    lab.w.sql("UPDATE imports.jobs SET provider = 'imap'").await;
    lab.w
        .sql("UPDATE imports.mailboxes SET day_bytes = 51000000000")
        .await;
    lab.later().await;
    lab.is("running", Some("provider_limit")).await;
    lab.w
        .sql("UPDATE imports.mailboxes SET day = day - 1")
        .await;
    // Nor does it get fuller than 80 %.
    lab.w
        .sql(
            "UPDATE infrastructure.mail_nodes SET storage_bytes = 1000;
              UPDATE mail.mailboxes SET used_bytes = 801",
        )
        .await;
    lab.later().await;
    lab.is("running", Some("mail_server")).await;
    lab.w
        .sql("UPDATE mail.mailboxes SET used_bytes = 799")
        .await;
    lab.later().await;
    lab.assert_same();
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_customer_gets_two_places_and_a_server_three() {
    let lab = Lab::new().await;
    // Six mailboxes of this customer and six of another one, all at one server.
    lab.w
        .sql("INSERT INTO customer.customers (id, name) VALUES ('00000000-0000-7000-8000-000000000001', 'B');
              INSERT INTO mail.domains (id, customer_id, name, status, verified_at, mail_node_id, engine_id)
              SELECT '00000000-0000-7000-8000-000000000002', '00000000-0000-7000-8000-000000000001',
                     'b.example', status, verified_at, mail_node_id, 'x' FROM mail.domains;
              INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes, status, engine_id)
              SELECT gen_random_uuid(), d.customer_id, d.id, 'm' || n, 1000, 'active', 'e' || n
              FROM mail.domains d, generate_series(1, 6) n;
              INSERT INTO imports.jobs (id, customer_id, domain_id, provider, protocol, host, port, state)
              SELECT gen_random_uuid(), customer_id, id, 'imap', 'imap', 'mail.old.example', 993, 'running'
              FROM mail.domains WHERE name = 'b.example';
              DELETE FROM imports.mailboxes;
              INSERT INTO imports.mailboxes (id, job_id, customer_id, mailbox_id, source_user, password_sealed,
                  password_at, state)
              SELECT gen_random_uuid(), j.id, m.customer_id, m.id, 'x', 'x', now(), 'running'
              FROM mail.mailboxes m JOIN imports.jobs j ON j.domain_id = m.domain_id
              WHERE m.local_part LIKE 'm%'")
        .await;
    let leased =
        "SELECT count(*) FILTER (WHERE customer_id <> '00000000-0000-7000-8000-000000000001'),
                         count(*) FROM imports.mailboxes WHERE leased_until > now()";
    let lease = |customer: &str, count: i64| {
        format!(
            "UPDATE imports.mailboxes SET leased_until = now() + interval '1 hour', lease_id = gen_random_uuid()
             WHERE id IN (SELECT id FROM imports.mailboxes WHERE customer_id {customer} '00000000-0000-7000-8000-000000000001'
                          AND leased_until IS NULL LIMIT {count})"
        )
    };
    let run = async |sql: String| {
        let done = sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&lab.w.root)
            .await;
        done.unwrap();
    };
    let next = async || -> bool {
        // The next one that a worker takes ends with an answer of this kind and is given back.
        lab.w.sql("UPDATE imports.mailboxes SET next_run_at = now(), problem = NULL WHERE leased_until IS NULL").await;
        let worker = lab.worker(PATIENT);
        worker.run_once().await.unwrap()
    };
    run(lease("<>", 2)).await;
    // The other customer gets the next place.
    assert!(next().await);
    let (ours, all): (i64, i64) = sqlx::query_as(leased).fetch_one(&lab.w.root).await.unwrap();
    assert_eq!((ours, all), (2, 2));
    let taken: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT customer_id FROM imports.mailboxes WHERE problem IS NOT NULL",
    )
    .fetch_all(&lab.w.root)
    .await
    .unwrap();
    assert_eq!(taken.len(), 1);
    assert_ne!(taken[0], lab.customer);
    // Three at one server are enough.
    run(lease("=", 1)).await;
    assert!(!next().await);
    lab.w.sql("UPDATE imports.jobs SET host = 'other.example' WHERE domain_id = '00000000-0000-7000-8000-000000000002'").await;
    // The fourth place is for a customer that has none.
    assert!(!next().await);
    run(format!("UPDATE imports.mailboxes SET leased_until = NULL WHERE id IN (
                     SELECT id FROM imports.mailboxes WHERE customer_id = '{}' AND leased_until IS NOT NULL LIMIT 1)",
        lab.customer)).await;
    assert!(next().await);
}

#[tokio::test]
#[ignore = "needs services"]
async fn one_process_at_a_time() {
    let lab = Lab::new().await;
    let (first, second) = (lab.worker(PATIENT), lab.worker(PATIENT));
    assert!(first.hold().await.unwrap());
    assert!(first.hold().await.unwrap());
    assert!(!second.hold().await.unwrap());
    first.leave().await.unwrap();
    assert!(second.hold().await.unwrap());
    lab.w
        .sql("UPDATE imports.worker SET seen_at = now() - interval '3 minutes'")
        .await;
    assert!(first.hold().await.unwrap());
}

/// Eight empty folders, and this long for each answer. The real limits allow a server 1,000
/// folders and two minutes for each answer.
#[derive(Clone, Copy)]
struct Slow(Duration);

#[async_trait::async_trait]
impl Sources for Slow {
    async fn connect(&self, _: &Server, _: &SignIn) -> Result<Box<dyn Mailbox>, SourceError> {
        Ok(Box::new(*self))
    }
}

#[async_trait::async_trait]
impl Mailbox for Slow {
    async fn folders(&mut self) -> Result<Vec<Folder>, SourceError> {
        let folder = |n: usize| Folder {
            name: format!("f{n}"),
            path: vec![format!("f{n}")],
            role: (n == 0).then_some(Role::Inbox),
        };
        Ok((0..8).map(folder).collect())
    }
    async fn open(&mut self, _: &Folder) -> Result<Opened, SourceError> {
        tokio::time::sleep(self.0).await;
        Ok(Opened {
            generation: 1,
            messages: 0,
        })
    }
    async fn list(&mut self, _: Option<&MessageId>, _: usize) -> Result<Vec<Listed>, SourceError> {
        Ok(Vec::new())
    }
    async fn dates(
        &mut self,
        _: &[MessageId],
    ) -> Result<Vec<(MessageId, Option<time::OffsetDateTime>)>, SourceError> {
        Ok(Vec::new())
    }
    async fn fetch(&mut self, _: &[MessageId]) -> Result<Vec<Fetched>, SourceError> {
        Ok(Vec::new())
    }
    async fn close(self: Box<Self>) {}
}

/// Found in the security review of phase 12: the worker has four places for all customers, and
/// two customers with two slow servers each keep them for days.
#[tokio::test]
#[ignore = "needs services"]
async fn a_slow_server_gives_its_place_back() {
    let mut lab = Lab::new().await;
    for state in ["running", "checking"] {
        lab.w.sql("DELETE FROM imports.jobs").await;
        lab.import("imap", state).await;
        let parts = Parts {
            importers: Arc::new(NewServer(lab.both.clone())),
            sources: Arc::new(Slow(Duration::from_secs(3))),
            tokens: None,
            passwords: sealer(),
            emails: sealer(),
            portals: portals(),
            nodes: vec![NODE.into()],
        };
        let pace = Pace {
            turn: Duration::from_secs(1),
            ..PATIENT
        };
        let worker = Worker::new(lab.w.auth.db().clone(), parts, pace);
        let began = std::time::Instant::now();
        assert!(worker.run_once().await.unwrap());
        let took = began.elapsed();
        // All folders take 24 s. The rest is for a busy machine.
        assert!(
            took < Duration::from_secs(12),
            "{state}: a turn of 1 s took {took:?}"
        );
    }
}

/// How often one that is wrong was written down, for this mailbox by somebody.
async fn failed(lab: &Lab, customer: Uuid, user: &str, times: i32) {
    sqlx::query(
        "INSERT INTO imports.failed_sign_ins (customer_id, source)
         SELECT $1, sha256(convert_to(E'mail.old.example\n' || $2, 'UTF8')) FROM generate_series(1, $3)",
    )
    .bind(customer)
    .bind(user)
    .bind(times)
    .execute(&lab.w.root)
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "needs services"]
async fn many_customers_together_guess_no_more_than_one() {
    let lab = Lab::new().await;
    lab.old(|old| old.mail("INBOX", &mail(1), lab.now - 30 * DAY));
    let waits = async |expected: bool| {
        lab.w
            .sql("UPDATE imports.mailboxes SET problem = NULL, next_run_at = now()")
            .await;
        lab.work(PATIENT).await;
        let (_, problem) = lab.state().await;
        assert_eq!(problem.as_deref() == Some("too_many_sign_ins"), expected);
        lab.w.sql("DELETE FROM imports.failed_sign_ins").await;
    };
    // The same old mailbox, by four others.
    for times in [3, 4] {
        for _ in 0..4 {
            let other = lab.w.customer(None).await;
            failed(&lab, other, "anna", times).await;
        }
        waits(times == 4).await;
    }
    // Different ones, by customers of the same reseller and of one below it.
    let top = lab.w.reseller(None).await;
    let below = lab.w.reseller(Some(top)).await;
    sqlx::query("UPDATE customer.customers SET reseller_id = $1 WHERE id = $2")
        .bind(below)
        .bind(lab.customer)
        .execute(&lab.w.root)
        .await
        .unwrap();
    let stranger = lab.w.reseller(None).await;
    for (reseller, expected) in [(stranger, false), (top, true)] {
        for n in 0..6 {
            let other = lab.w.customer(Some(reseller)).await;
            failed(&lab, other, &format!("somebody{n}"), 19).await;
        }
        waits(expected).await;
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn after_wrong_sizes_messages_come_one_by_one() {
    let lab = Lab::new().await;
    lab.old(|old| {
        for n in 0..4 {
            old.mail("INBOX", &mail(n), lab.now - 30 * DAY);
        }
        old.together_fails = Some(SourceError::TooMuch(Limit::Bytes));
    });
    lab.work(PATIENT).await;
    lab.is("running", Some("wrong_sizes")).await;
    // Not at once, because it costs us the most.
    let minutes = "ceil(extract(epoch FROM next_run_at - now()) / 60)";
    assert_eq!(lab.number(minutes).await, 15);
    lab.later().await;
    lab.is("running", None).await;
    lab.assert_same();
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_message_that_never_comes_does_not_keep_the_others() {
    for protocol in ["imap", "pop3"] {
        for (error, attempts, kind) in [
            (SourceError::Timeout, 6, "refused"),
            (SourceError::Lost, 6, "refused"),
            (SourceError::TooMuch(Limit::Bytes), 2, "too_big"),
        ] {
            let mut lab = Lab::new().await;
            lab.w.sql("DELETE FROM imports.jobs").await;
            lab.import(protocol, "running").await;
            lab.old(|old| {
                for n in 0..3 {
                    old.mail("INBOX", &mail(n), lab.now - 30 * DAY);
                }
                let bad = old.find("INBOX").mails[1].id;
                old.breaks = Some((bad, error.clone()));
            });
            lab.work(PATIENT).await;
            for _ in 1..attempts {
                assert_eq!(lab.number("rounds").await, 0);
                lab.later().await;
            }
            lab.is("running", None).await;
            assert_eq!(lab.number("rounds").await, 1);
            assert_eq!(lab.number("copied_messages").await, 2);
            let kinds: Vec<String> = sqlx::query_scalar("SELECT kind FROM imports.failures")
                .fetch_all(&lab.w.root)
                .await
                .unwrap();
            assert_eq!(kinds, [kind], "{protocol} {error:?}");
            // And it is not tried in every round.
            let before = lab.old(|old| old.fetched);
            lab.later().await;
            assert_eq!(lab.old(|old| old.fetched), before);
        }
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_server_that_never_answers_loses_its_place() {
    let mut lab = Lab::new().await;
    for state in ["running", "checking"] {
        lab.w.sql("DELETE FROM imports.jobs").await;
        lab.import("imap", state).await;
        let parts = Parts {
            importers: Arc::new(NewServer(lab.both.clone())),
            sources: Arc::new(Slow(Duration::from_secs(60))),
            tokens: None,
            passwords: sealer(),
            emails: sealer(),
            portals: portals(),
            nodes: vec![NODE.into()],
        };
        // Shorter than its first answer.
        let pace = Pace {
            longest: Duration::from_millis(500),
            ..PATIENT
        };
        let worker = Worker::new(lab.w.auth.db().clone(), parts, pace);
        let began = std::time::Instant::now();
        assert!(worker.run_once().await.unwrap());
        assert!(began.elapsed() < Duration::from_secs(30));
        assert_eq!(lab.state().await.1.as_deref(), Some("timeout"));
        if state == "checking" {
            // It signs in and only cannot be counted.
            for _ in 0..2 {
                lab.is("checking", Some("timeout")).await;
                lab.w
                    .sql("UPDATE imports.mailboxes SET next_run_at = now(), leased_until = NULL")
                    .await;
                assert!(worker.run_once().await.unwrap());
            }
            lab.is("ready", None).await;
        }
    }
}

/// Two customers with many slow mailboxes each, and one that comes later.
#[tokio::test]
#[ignore = "needs services"]
async fn customers_without_a_place_come_first() {
    let lab = Lab::new().await;
    lab.w
        .sql("INSERT INTO customer.customers (id, name)
              SELECT ('00000000-0000-7000-8000-00000000000' || n)::uuid, 'C' FROM generate_series(1, 2) n;
              INSERT INTO mail.domains (id, customer_id, name, status, verified_at, mail_node_id, engine_id)
              SELECT c.id, c.id, 'c' || right(c.id::text, 1) || '.example', d.status, d.verified_at,
                     d.mail_node_id, 'x' || right(c.id::text, 1)
              FROM mail.domains d, customer.customers c WHERE c.name = 'C' AND c.id::text LIKE '00000000-%';
              INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes, status, engine_id)
              SELECT gen_random_uuid(), d.customer_id, d.id, 'm' || n, 1000, 'active', d.name || n
              FROM mail.domains d, generate_series(1, 4) n WHERE d.name LIKE 'c_.example';
              INSERT INTO imports.jobs (id, customer_id, domain_id, provider, protocol, host, port, state)
              SELECT gen_random_uuid(), customer_id, id, 'imap', 'imap', name, 993, 'running'
              FROM mail.domains WHERE name LIKE 'c_.example';
              INSERT INTO imports.mailboxes (id, job_id, customer_id, mailbox_id, source_user, password_sealed,
                  password_at, state, next_run_at)
              SELECT gen_random_uuid(), j.id, m.customer_id, m.id, 'x', 'x', now(), 'running', now() - interval '1 hour'
              FROM mail.mailboxes m JOIN imports.jobs j ON j.domain_id = m.domain_id
              WHERE m.local_part LIKE 'm%'")
        .await;
    let lease = async |customer: &str, count: i64| {
        sqlx::query(
            "UPDATE imports.mailboxes SET leased_until = now() + interval '1 hour', lease_id = gen_random_uuid()
             WHERE id IN (SELECT id FROM imports.mailboxes WHERE customer_id = $1::uuid LIMIT $2)",
        )
        .bind(customer)
        .bind(count)
        .execute(&lab.w.root)
        .await
        .unwrap();
    };
    lease("00000000-0000-7000-8000-000000000001", 2).await;
    lease("00000000-0000-7000-8000-000000000002", 1).await;
    // The last place is not for a customer that has one already, although it waits longer.
    assert!(lab.worker(PATIENT).run_once().await.unwrap());
    assert_eq!(lab.number("rounds").await, 1);
    assert!(!lab.worker(PATIENT).run_once().await.unwrap());
}

/// The app of the platform can read whole companies. What a customer had proven is gone with
/// the domain, and the next owner of it may be somebody else.
#[tokio::test]
#[ignore = "needs services"]
async fn mailboxes_at_microsoft_are_read_only_in_domains_that_are_still_here() {
    let lab = Lab::new().await;
    lab.w
        .sql("INSERT INTO mail.domains (id, customer_id, name, status, verified_at, mail_node_id, engine_id)
              SELECT gen_random_uuid(), customer_id, 'second.example', status, verified_at, mail_node_id, 'y'
              FROM mail.domains;
              INSERT INTO imports.microsoft_tenants (customer_id, tenant)
              SELECT customer_id, gen_random_uuid() FROM imports.jobs;
              UPDATE imports.jobs j SET provider = 'microsoft', microsoft_tenant = t.tenant
              FROM imports.microsoft_tenants t;
              UPDATE imports.mailboxes SET password_sealed = NULL, source_user = 'Anna@Second.example'")
        .await;
    // As far as the token, for which there is no app in this test.
    lab.work(PATIENT).await;
    lab.is("running", Some("microsoft_app")).await;
    lab.w
        .sql(
            "UPDATE mail.domains SET status = 'deleted', deleted_at = now()
              WHERE name = 'second.example'",
        )
        .await;
    lab.later().await;
    lab.is("running", Some("microsoft_domain")).await;
}

// Review for loss of mail in phase 12: each of these fails ----------------------------------

/// The old server cannot open one folder, for example because it is damaged there. The import
/// must not end as if everything had come.
#[tokio::test]
#[ignore = "needs services"]
async fn review_a_folder_that_cannot_be_opened_is_told() {
    let lab = Lab::new().await;
    lab.old(|old| {
        old.mail("INBOX", &mail(1), lab.now - 30 * DAY);
        for n in 10..60 {
            old.mail("Projects", &mail(n), lab.now - 30 * DAY + n as i64);
        }
        old.cannot_open = vec!["Projects".into()];
    });
    lab.work(PATIENT).await;
    lab.mx_seen().await;
    lab.w
        .sql("UPDATE imports.jobs SET switched_at = now() - interval '15 days'")
        .await;
    lab.look().await;
    lab.work(PATIENT).await;
    assert_eq!(lab.job().await, "ended");
    let told = lab.number("failed_messages").await > 0 || lab.state().await.1.is_some();
    assert!(
        told || lab.texts().len() == 51,
        "{} of 51 came, nothing failed, no problem: {:#?}",
        lab.texts().len(),
        lab.emails().await
    );
}

/// The customer presses "finish" while a turn is signing in at the old server.
#[tokio::test]
#[ignore = "needs services"]
async fn review_finishing_during_a_sign_in_still_brings_the_last_days() {
    let lab = Lab::new().await;
    lab.old(|old| {
        old.mail("INBOX", &mail(1), lab.now - 30 * DAY);
        old.mail("INBOX", &mail(2), lab.now - 2 * DAY);
        old.mail("INBOX", &mail(3), lab.now - DAY);
    });
    let (began, goes_on) = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    *lab.both.slow_sign_in.lock().unwrap() = Some((began.clone(), goes_on.clone()));
    let worker = lab.worker(PATIENT);
    let working = tokio::spawn(async move { worker.run_once().await.unwrap() });
    began.notified().await;
    let token = crate::domains::admin_of(&lab.w, lab.customer).await;
    let path = format!("/api/v1/imports/{}/finish", lab.job);
    let call = lab.w.post(&path, json!({})).token(&token);
    call.send().await.expect(202);
    goes_on.notify_one();
    working.await.unwrap();
    lab.work(PATIENT).await;
    assert_eq!(lab.job().await, "ended");
    assert!(
        lab.texts().len() == 3,
        "{} of 3 came, {} held: {:#?}",
        lab.texts().len(),
        lab.number("held_messages").await,
        lab.emails().await
    );
}

/// The MX record was changed first, and the mailbox is so large that its first round takes
/// longer than the 15 days, because the old server hands out only so much in a day.
#[tokio::test]
#[ignore = "needs services"]
async fn review_the_time_does_not_end_a_first_round_that_goes_on() {
    let lab = Lab::new().await;
    lab.old(|old| {
        for n in 0..200 {
            old.mail("INBOX", &mail(n), lab.now - 30 * DAY + n as i64);
        }
    });
    lab.mx_seen().await;
    let worker = lab.worker(SHORT_TURNS);
    worker.run_once().await.unwrap();
    let before = lab.texts().len();
    lab.w
        .sql("UPDATE imports.jobs SET switched_at = now() - interval '15 days'")
        .await;
    lab.look().await;
    worker.run_once().await.unwrap();
    assert!(lab.texts().len() > before, "it goes on");
    lab.w
        .sql("UPDATE imports.jobs SET finish_requested_at = now() - interval '25 hours'")
        .await;
    lab.look().await;
    assert!(
        lab.state().await.0 != "ended",
        "{} of 200 came, and the password is gone: {:#?}",
        lab.texts().len(),
        lab.emails().await
    );
}

/// Two old mailboxes into one, one after the other. The same circular went to both at the same
/// second, with another name in it.
#[tokio::test]
#[ignore = "needs services"]
async fn review_a_second_old_mailbox_loses_nothing() {
    let mut lab = Lab::new().await;
    lab.old(|old| old.mail("INBOX", "Subject: x\r\n\r\nDear Anna", lab.now - 30 * DAY));
    lab.all().await;
    lab.w
        .sql("UPDATE imports.mailboxes SET state = 'stopped', ended_at = now(), password_sealed = NULL;
              UPDATE imports.jobs SET state = 'stopped', ended_at = now()")
        .await;
    lab.old(|old| {
        old.find("INBOX").mails.clear();
        old.mail("INBOX", "Subject: x\r\n\r\nDear Info", lab.now - 30 * DAY);
    });
    lab.import("imap", "running").await;
    lab.all().await;
    let texts = lab.texts();
    assert_eq!(texts.len(), 2, "{texts:?}");
}

async fn hours_until_the_next(lab: &Lab) -> i64 {
    lab.number("(extract(epoch FROM next_run_at - now()) / 3600)")
        .await
}

/// The other folders come first, and the one that never opens is named, not forgotten.
#[tokio::test]
#[ignore = "needs services"]
async fn an_unread_folder_is_named_until_it_opens() {
    let lab = Lab::new().await;
    lab.old(|old| {
        old.folder("Zoo", None);
        old.mail("Projects", &mail(1), lab.now - 30 * DAY);
        old.mail("Zoo", &mail(2), lab.now - 30 * DAY);
        old.cannot_open = vec!["Projects".into()];
    });
    lab.work(PATIENT).await;
    lab.is("running", Some("folder_refused")).await;
    assert_eq!(lab.texts().len(), 1);
    assert_eq!(lab.number("rounds").await, 0);
    // Not forgotten after a few more attempts, and told once.
    for _ in 0..4 {
        lab.later().await;
    }
    lab.is("running", Some("folders_unread")).await;
    assert_eq!(lab.number("rounds").await, 1);
    let emails = lab.emails().await;
    assert_eq!(emails.len(), 2, "{emails:#?}");
    let all = emails.join("\n");
    assert!(all.contains("Something could not be copied"), "{all}");
    assert!(all.contains("does not let us read some folders"), "{all}");
    // An error in between and further rounds are no reason to tell it again.
    lab.old(|old| old.fails = Some(SourceError::Timeout));
    lab.later().await;
    lab.old(|old| old.fails = None);
    lab.later().await;
    lab.is("running", Some("folders_unread")).await;
    assert_eq!(lab.emails().await.len(), 2);

    let token = crate::domains::admin_of(&lab.w, lab.customer).await;
    let path = format!("/api/v1/imports/{}", lab.job);
    let shown = lab.w.get(&path).token(&token).send().await.expect(200);
    let one = &shown.data()["mailboxes"][0];
    assert_eq!(one["unread_folders"], json!([["Projects"]]));

    // The end says it as well.
    lab.w
        .sql("UPDATE imports.jobs SET finish_requested_at = now(), state = 'finishing'")
        .await;
    lab.later().await;
    assert_eq!(lab.job().await, "ended");
    lab.is("ended", Some("folders_unread")).await;
    let last = lab.emails().await.pop().unwrap();
    assert!(last.contains("not complete") && last.contains("some folders"));
    let shown = lab.w.get(&path).token(&token).send().await.expect(200);
    assert_eq!(shown.data()["counts"]["problems"], 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_folder_that_opens_again_is_read() {
    let lab = Lab::new().await;
    lab.old(|old| {
        old.mail("Projects", &mail(1), lab.now - 30 * DAY);
        old.cannot_open = vec!["Projects".into()];
    });
    for _ in 0..5 {
        lab.later().await;
    }
    lab.is("running", Some("folders_unread")).await;
    lab.old(|old| old.cannot_open.clear());
    lab.later().await;
    lab.is("running", None).await;
    lab.assert_same();
    // One that is really gone is no loss of ours.
    lab.old(|old| old.cannot_open = vec!["Projects".into()]);
    for _ in 0..5 {
        lab.later().await;
    }
    lab.is("running", Some("folders_unread")).await;
    lab.old(|old| old.folders.retain(|f| f.folder.name == "INBOX"));
    lab.later().await;
    lab.is("running", None).await;
}

/// Each connection begins at the start again, and a turn is too short for the folder.
#[tokio::test]
#[ignore = "needs services"]
async fn a_server_that_always_renumbers_is_named() {
    let lab = Lab::new().await;
    lab.old(|old| {
        for n in 0..600 {
            old.mail("INBOX", &mail(n), lab.now - 30 * DAY + n as i64);
        }
        old.mail("Projects", &mail(700), lab.now - 30 * DAY);
        old.renumbers = true;
    });
    lab.w.sql("UPDATE imports.jobs SET hold_days = 0").await;
    let worker = lab.worker(SHORT_TURNS);
    let mut turns = 0;
    while lab.number("rounds").await == 0 {
        assert!(worker.run_once().await.unwrap());
        turns += 1;
        assert!(turns < 40);
    }
    lab.is("running", Some("folders_unread")).await;
    assert!(lab.texts().contains_key(&mail(700)));
    // With enough time in one connection nothing is wrong with it.
    lab.later().await;
    lab.is("running", None).await;
    lab.assert_same();
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_mx_change_during_a_sign_in_brings_the_last_days_at_once() {
    let lab = Lab::new().await;
    lab.old(|old| old.mail("INBOX", &mail(1), lab.now - DAY));
    let (began, goes_on) = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    *lab.both.slow_sign_in.lock().unwrap() = Some((began.clone(), goes_on.clone()));
    let worker = lab.worker(PATIENT);
    let working = tokio::spawn(async move { worker.run_once().await.unwrap() });
    began.notified().await;
    lab.mx_seen().await;
    goes_on.notify_one();
    working.await.unwrap();
    lab.assert_same();
    assert_eq!(lab.number("held_messages").await, 0);
    assert_eq!(hours_until_the_next(&lab).await, 3);
}

/// Asked for the end in the middle of a round that holds mail back.
#[tokio::test]
#[ignore = "needs services"]
async fn a_round_that_held_mail_back_is_not_the_last_one() {
    let lab = Lab::new().await;
    lab.old(|old| {
        old.mail("INBOX", &mail(1), lab.now - DAY);
        old.mail("Projects", &mail(2), lab.now - DAY);
    });
    let worker = lab.worker(SHORT_TURNS);
    worker.run_once().await.unwrap();
    assert!(lab.texts().is_empty());
    lab.w
        .sql("UPDATE imports.jobs SET finish_requested_at = now(), state = 'finishing'")
        .await;
    while worker.run_once().await.unwrap() {
        let held = lab.number("held_messages").await;
        assert!(lab.state().await.0 != "ended" || held == 0);
    }
    lab.look().await;
    assert_eq!(lab.job().await, "ended");
    lab.assert_same();
}

async fn stopped(lab: &Lab) {
    lab.w
        .sql("UPDATE imports.mailboxes SET state = 'stopped', ended_at = now(), password_sealed = NULL
              WHERE ended_at IS NULL;
              UPDATE imports.jobs SET state = 'stopped', ended_at = now()")
        .await;
}

/// POP3 takes the time from the message, IMAP from the server.
#[tokio::test]
#[ignore = "needs services"]
async fn imap_after_pop3_brings_nothing_twice() {
    let mut lab = Lab::new().await;
    lab.w.sql("DELETE FROM imports.jobs").await;
    lab.import("pop3", "running").await;
    lab.old(|old| {
        for n in 0..5 {
            old.mail("INBOX", &mail(n), lab.now - 30 * DAY + n as i64);
        }
    });
    lab.all().await;
    lab.assert_same();
    stopped(&lab).await;
    lab.old(|old| {
        for mail in &mut old.find("INBOX").mails {
            mail.at += 100;
        }
        old.mail("Projects", &mail(9), lab.now - 30 * DAY);
    });
    lab.import("imap", "running").await;
    lab.w
        .sql("UPDATE imports.mailboxes SET source_user = 'anna@old.example' WHERE ended_at IS NULL")
        .await;
    lab.all().await;
    lab.assert_same();
}

/// Thirty days after its end the notes of an import are gone.
#[tokio::test]
#[ignore = "needs services"]
async fn without_notes_a_doubled_message_is_better_than_a_missing_one() {
    for user in ["anna", "info"] {
        let mut lab = Lab::new().await;
        lab.old(|old| old.mail("INBOX", &mail(1), lab.now - 30 * DAY));
        lab.all().await;
        stopped(&lab).await;
        lab.w.sql("DELETE FROM imports.folders").await;
        lab.w
            .sql("UPDATE imports.mailboxes SET source_user = 'anna'")
            .await;
        if user == "info" {
            lab.old(|old| old.find("INBOX").mails[0].text = mail(2));
        }
        lab.import_of(user).await;
        lab.all().await;
        lab.is("running", None).await;
        // The same mailbox: nothing twice. Another one: nothing is missing.
        let expected = if user == "anna" { 1 } else { 2 };
        assert_eq!(lab.texts().values().sum::<usize>(), expected, "{user}");
    }
}

/// The process is stopped with a batch on its way, and the customer begins again at once.
#[tokio::test]
#[ignore = "needs services"]
async fn a_new_import_waits_for_the_batch_of_the_one_before() {
    let mut open_batches = 0;
    for point in 1..40 {
        let mut lab = Lab::new().await;
        lab.w.sql("UPDATE imports.jobs SET hold_days = 0").await;
        lab.old(|old| {
            for n in 0..12 {
                old.mail("INBOX", &mail(n), lab.now - 30 * DAY + n as i64 / 5);
            }
        });
        lab.both.points.die_after(point);
        let worker = lab.worker(PATIENT);
        let died = tokio::select! {
            () = lab.both.points.stopped.notified() => true,
            () = async { while worker.run_once().await.unwrap() {} } => false,
        };
        lab.both.points.live();
        if !died {
            break;
        }
        drop(worker);
        let open: i64 =
            sqlx::query_scalar("SELECT count(*) FROM imports.batches WHERE done_at IS NULL")
                .fetch_one(&lab.w.root)
                .await
                .unwrap();
        stopped(&lab).await;
        lab.import("imap", "running").await;
        let before = lab.texts();
        lab.all().await;
        if open > 0 {
            open_batches += 1;
            lab.is("running", Some("earlier_import")).await;
            assert_eq!(lab.texts(), before, "its last request may still run");
        }
        lab.later().await;
        lab.assert_same();
    }
    assert!(open_batches > 5, "{open_batches}");
}

/// A turn that is broken off leaves its last request behind, and for a few seconds the mail server
/// does not say what that brought. Whoever counts at once would send the batch a second time.
#[tokio::test]
#[ignore = "needs services"]
async fn a_batch_without_an_answer_is_not_counted_at_once() {
    for (breaks_off, goes_on) in [
        (
            "UPDATE imports.switch SET stopped_at = now(), reason = 'x'",
            "UPDATE imports.switch SET stopped_at = NULL, reason = NULL",
        ),
        // Entered anew by a person: due at once.
        (
            "UPDATE mail.mailboxes SET suspension_reason = 'admin', suspension_rank = 1;
             UPDATE imports.mailboxes SET password_sealed = password_sealed || ''::bytea,
                 server_changes = server_changes + 1, next_run_at = now()",
            "UPDATE mail.mailboxes SET suspension_reason = NULL, suspension_rank = NULL",
        ),
    ] {
        let mut open_batches = 0;
        for point in 1..40 {
            let lab = Lab::new().await;
            lab.w.sql("UPDATE imports.jobs SET hold_days = 0").await;
            lab.old(|old| {
                for n in 0..6 {
                    old.mail("INBOX", &mail(n), lab.now - 30 * DAY + n as i64 / 5);
                }
            });
            lab.both.points.die_after(point);
            let worker = lab.worker(Pace {
                heartbeat: Duration::from_millis(50),
                ..PATIENT
            });
            let working = tokio::spawn(async move { while worker.run_once().await.unwrap() {} });
            tokio::select! {
                () = lab.both.points.stopped.notified() => {}
                () = tokio::time::sleep(Duration::from_secs(3)) => {}
            }
            if working.is_finished() {
                break;
            }
            lab.w.sql(breaks_off).await;
            let ended = tokio::time::timeout(Duration::from_secs(5), working).await;
            ended.unwrap().unwrap();
            lab.both.points.live();
            let open = "SELECT EXISTS (SELECT 1 FROM imports.batches WHERE done_at IS NULL)";
            let open: bool = sqlx::query_scalar(open)
                .fetch_one(&lab.w.root)
                .await
                .unwrap();
            lab.w.sql(goes_on).await;
            let before = lab.texts();
            lab.w
                .sql("UPDATE imports.mailboxes SET next_run_at = now()")
                .await;
            lab.work(PATIENT).await;
            if open {
                open_batches += 1;
                assert_eq!(
                    lab.texts(),
                    before,
                    "{point}: its last request may still run"
                );
            }
            lab.later().await;
            lab.assert_same();
        }
        assert!(open_batches > 3, "{open_batches}");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn passwords_are_asked_for_again_in_good_time() {
    let lab = Lab::new().await;
    lab.old(|old| {
        for n in 0..200 {
            old.mail("INBOX", &mail(n), lab.now - 30 * DAY + n as i64);
        }
    });
    lab.mx_seen().await;
    let worker = lab.worker(SHORT_TURNS);
    worker.run_once().await.unwrap();
    lab.w
        .sql(
            "UPDATE imports.jobs SET switched_at = now() - interval '54 days';
              UPDATE imports.mailboxes SET password_at = now() - interval '54 days'",
        )
        .await;
    lab.look().await;
    lab.look().await;
    let emails = lab.emails().await;
    assert_eq!(emails.len(), 1, "{emails:#?}");
    assert!(emails[0].contains(ANNA) && emails[0].contains("enter these passwords again"));
    // Nobody did: it stands still, and does not end before there was time to do so.
    let before = lab.texts().len();
    lab.w
        .sql("UPDATE imports.mailboxes SET password_at = now() - interval '61 days'")
        .await;
    lab.look().await;
    lab.is("running", Some("password_gone")).await;
    assert_eq!(lab.job().await, "running");
    let sealed = sealer().seal(&password_context(lab.id), OLD_PASSWORD.as_bytes());
    sqlx::query(
        "UPDATE imports.mailboxes SET password_sealed = $1, password_at = now(), problem = NULL",
    )
    .bind(sealed.unwrap())
    .execute(&lab.w.root)
    .await
    .unwrap();
    let copied = lab.number("copied_messages").await;
    assert_eq!(copied, i64::try_from(before).unwrap());
    lab.later().await;
    lab.assert_same();
    assert_eq!(
        lab.number("copied_messages").await,
        200,
        "from where it was"
    );
}

/// The last round of a large mailbox takes days as well, but not for ever.
#[tokio::test]
#[ignore = "needs services"]
async fn a_last_round_has_time_as_long_as_something_comes() {
    let lab = Lab::new().await;
    lab.old(|old| old.mail("INBOX", &mail(1), lab.now - 30 * DAY));
    lab.all().await;
    let ask = |finish: &'static str, problem: &'static str, batch: &'static str| {
        let sql = format!(
            "UPDATE imports.jobs SET state = 'finishing', ended_at = NULL,
                 finish_requested_at = now() - interval '{finish}';
             UPDATE imports.mailboxes SET problem = {problem}, leased_until = NULL;
             UPDATE imports.batches SET done_at = now() - interval '{batch}'"
        );
        let lab = &lab;
        async move {
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
                .execute(&lab.w.root)
                .await
                .unwrap();
            lab.look().await;
            lab.state().await.0
        }
    };
    assert_eq!(ask("10 days", "NULL", "2 hours").await, "running");
    assert_eq!(ask("2 days", "'provider_limit'", "2 days").await, "running");
    assert_eq!(ask("10 days", "'provider_limit'", "4 days").await, "ended");
    assert_eq!(lab.job().await, "ended");
    lab.is("ended", Some("provider_limit")).await;
}

/// Found in the review of use: with a wrong server the page said that the sign-in works.
#[tokio::test]
#[ignore = "needs services"]
async fn a_check_that_never_signed_in_is_no_success() {
    let mut lab = Lab::new().await;
    let token = crate::domains::admin_of(&lab.w, lab.customer).await;
    for error in [
        SourceError::Address(AddressProblem::Unknown),
        SourceError::Address(AddressProblem::Internal),
        SourceError::Unreachable,
        SourceError::Timeout,
        SourceError::Lost,
        SourceError::Certificate { names: Vec::new() },
        SourceError::NoEncryption,
        SourceError::SignIn(SignInProblem::NoWay),
        SourceError::Throttled,
        SourceError::Protocol,
    ] {
        lab.w
            .sql("DELETE FROM imports.jobs; DELETE FROM imports.failed_sign_ins")
            .await;
        lab.import("imap", "checking").await;
        lab.old(|old| old.fails = Some(error.clone()));
        for _ in 0..6 {
            lab.later().await;
        }
        lab.is("checking", Some(error.as_str())).await;
        assert_eq!(lab.number("(checked_at IS NOT NULL)::int").await, 0);
        let path = format!("/api/v1/imports/{}", lab.job);
        let shown = lab.w.get(&path).token(&token).send().await.expect(200);
        assert_eq!(shown.data()["counts"]["ready"], 0, "{error}");
        assert_eq!(shown.data()["counts"]["problems"], 1, "{error}");
        let start = lab.w.post(&format!("{path}/start"), json!({}));
        start.token(&token).send().await.expect(409);
        // Whatever was wrong there: it is seen when it is right again.
        lab.old(|old| old.fails = None);
        lab.later().await;
        lab.is("ready", None).await;
    }
}

/// The sign-in works, and only the number of messages stays unknown.
#[tokio::test]
#[ignore = "needs services"]
async fn a_check_that_cannot_count_everything_is_a_success() {
    let mut lab = Lab::new().await;
    lab.w.sql("DELETE FROM imports.jobs").await;
    lab.import("imap", "checking").await;
    lab.old(|old| {
        old.mail("INBOX", &mail(1), lab.now - 30 * DAY);
        old.cannot_open = vec!["Projects".into()];
    });
    lab.work(PATIENT).await;
    lab.is("ready", None).await;
    assert_eq!(lab.number("(found_messages IS NULL)::int").await, 1);
}

/// One wrong mailbox that joined later does not keep the others from the MX change.
#[tokio::test]
#[ignore = "needs services"]
async fn a_mailbox_that_never_signed_in_does_not_keep_the_others_waiting() {
    let lab = Lab::new().await;
    lab.old(|old| old.mail("INBOX", &mail(1), lab.now - 30 * DAY));
    lab.all().await;
    let unknown = |failures: i32| {
        let sql = format!(
            "DELETE FROM imports.mailboxes WHERE source_user = 'late';
             UPDATE imports.jobs SET state = 'running', told_switch_at = NULL;
             INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes)
             SELECT uuidv7(), customer_id, domain_id, 'late', 1 FROM imports.jobs
             ON CONFLICT DO NOTHING;
             INSERT INTO imports.mailboxes (id, job_id, customer_id, mailbox_id, source_user,
                 problem, failures, next_run_at)
             SELECT uuidv7(), j.id, j.customer_id, m.id, 'late', 'address_unknown', {failures},
                 now() + interval '1 day'
             FROM imports.jobs j, mail.mailboxes m WHERE m.local_part = 'late'"
        );
        let lab = &lab;
        async move {
            let sql = sqlx::raw_sql(sqlx::AssertSqlSafe(sql));
            sql.execute(&lab.w.root).await.unwrap();
            lab.look().await;
            lab.job().await
        }
    };
    assert_eq!(
        unknown(1).await,
        "running",
        "it is tried once more in a moment"
    );
    assert_eq!(unknown(3).await, "waiting_for_mx");
}

/// A name that does not exist is no guess at a password, and one mistake does not close the way
/// for all other imports.
#[tokio::test]
#[ignore = "needs services"]
async fn a_wrong_name_keeps_its_cause_and_blocks_nothing_else() {
    let mut lab = Lab::new().await;
    lab.w.sql("DELETE FROM imports.jobs").await;
    lab.import("imap", "checking").await;
    lab.old(|old| old.fails = Some(SourceError::Address(AddressProblem::Unknown)));
    for _ in 0..35 {
        lab.later().await;
        lab.is("checking", Some("address_unknown")).await;
    }
    // The same name is not asked for again and again.
    assert_eq!(lab.old(|old| old.sign_ins), 30);
    lab.old(|old| old.fails = None);
    lab.w
        .sql("UPDATE imports.jobs SET host = 'right.old.example'")
        .await;
    lab.later().await;
    lab.is("ready", None).await;
}

/// How many other servers somebody tried in vain.
async fn servers(lab: &Lab, customer: Uuid, name: &str, count: i32) {
    sqlx::query(
        "INSERT INTO imports.failed_sign_ins (customer_id, source, unreached)
         SELECT $1, sha256(convert_to($2 || n || '.example:993', 'UTF8')), 'unreachable'
         FROM generate_series(1, $3) n",
    )
    .bind(customer)
    .bind(name)
    .bind(count)
    .execute(&lab.w.root)
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "needs services"]
async fn nobody_searches_networks_through_us() {
    let mut lab = Lab::new().await;
    lab.w.sql("DELETE FROM imports.jobs").await;
    let top = lab.w.reseller(None).await;
    sqlx::query("UPDATE customer.customers SET reseller_id = $1 WHERE id = $2")
        .bind(top)
        .bind(lab.customer)
        .execute(&lab.w.root)
        .await
        .unwrap();
    lab.old(|old| old.fails = Some(SourceError::Unreachable));
    for (own, others, expected) in [
        (19, 0, "unreachable"),
        (20, 0, "too_many_servers"),
        (0, 5, "too_many_servers"),
    ] {
        lab.w
            .sql("DELETE FROM imports.failed_sign_ins; DELETE FROM imports.jobs")
            .await;
        servers(&lab, lab.customer, "own", own).await;
        for n in 0..others {
            let other = lab.w.customer(Some(top)).await;
            servers(&lab, other, &format!("s{n}-"), 20).await;
        }
        lab.import("imap", "checking").await;
        let before = lab.old(|old| old.sign_ins);
        lab.work(PATIENT).await;
        lab.is("checking", Some(expected)).await;
        let contacted = lab.old(|old| old.sign_ins) > before;
        assert_eq!(contacted, expected == "unreachable");
    }
    // An import that runs already is not slowed down by it.
    lab.old(|old| old.fails = None);
    lab.w.sql("DELETE FROM imports.jobs").await;
    lab.import("imap", "running").await;
    lab.later().await;
    lab.is("running", None).await;
}

/// What the worker finds out at the former server does not count any more.
#[tokio::test]
#[ignore = "needs services"]
async fn a_server_that_is_corrected_during_a_sign_in_is_checked_anew() {
    for good in [true, false] {
        let mut lab = Lab::new().await;
        lab.w.sql("DELETE FROM imports.jobs").await;
        lab.import("imap", "checking").await;
        lab.old(|old| {
            if !good {
                old.password = "another".into();
            }
        });
        let (began, goes_on) = (
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(tokio::sync::Notify::new()),
        );
        *lab.both.slow_sign_in.lock().unwrap() = Some((began.clone(), goes_on.clone()));
        let worker = lab.worker(PATIENT);
        let working = tokio::spawn(async move {
            worker.run_once().await.unwrap();
            worker
        });
        began.notified().await;
        let token = crate::domains::admin_of(&lab.w, lab.customer).await;
        let path = format!("/api/v1/imports/{}", lab.job);
        let body = json!({"server": {"protocol": "imap", "host": "new.old.example", "port": 993}});
        let call = lab.w.call("PATCH", &path).token(&token).json(body);
        call.send().await.expect(202);
        goes_on.notify_one();
        let worker = working.await.unwrap();
        assert_eq!(lab.state().await.0, "checking", "{good}");
        assert_eq!(lab.number("(refused_at IS NULL)::int").await, 1);
        // The password was entered by nobody that we know here, so it does not go elsewhere.
        lab.is("checking", Some("password_other_server")).await;
        assert!(!worker.run_once().await.unwrap());
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_mx_email_names_who_is_missing_and_leads_to_the_import() {
    let lab = Lab::new().await;
    lab.old(|old| old.mail("INBOX", &mail(1), lab.now - 30 * DAY));
    lab.all().await;
    lab.w
        .sql(
            "UPDATE imports.jobs SET state = 'running', told_switch_at = NULL;
             INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes)
             SELECT uuidv7(), customer_id, domain_id, 'bob', 1 FROM imports.jobs;
             INSERT INTO imports.mailboxes (id, job_id, customer_id, mailbox_id, source_user,
                 problem, refused_at, told_at, next_run_at)
             SELECT uuidv7(), j.id, j.customer_id, m.id, 'bob', 'sign_in_refused', now(), now(),
                 now() + interval '1 day'
             FROM imports.jobs j, mail.mailboxes m WHERE m.local_part = 'bob'",
        )
        .await;
    lab.look().await;
    assert_eq!(lab.job().await, "waiting_for_mx");
    let last = lab.emails().await.pop().unwrap();
    assert!(
        last.contains("Nothing came yet from these mailboxes"),
        "{last}"
    );
    assert!(
        last.contains("- bob@") && !last.contains("- anna@"),
        "{last}"
    );
    assert!(last.contains(&format!("/imports/{}", lab.job)), "{last}");
}
