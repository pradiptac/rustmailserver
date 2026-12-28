//! Warnings before a mailbox is full.

use resellermail_mailboxes::{tell_administrators_of_full, warn_full};
use resellermail_notifications::Message;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    domains::{admin_of, id_of, platform, world},
    mailboxes::{call, create, publish, ready},
    world::{Home, User, World},
};

const ANNA: &str = "anna@example.com";
const QUOTA: u64 = 1024 * 1024 * 1024;

struct Office {
    w: World,
    customer: Uuid,
    token: String,
    anna: String,
    admin: User,
}

impl Office {
    async fn new() -> Self {
        let (w, customer, token, _) = ready().await;
        let anna = create(&w, &token, ANNA).await.expect(202);
        w.provision().await;
        // `ready` has one administrator already. This one we know.
        w.sql("UPDATE identity.users SET status = 'blocked' WHERE customer_id IS NOT NULL")
            .await;
        let admin = w.user(Home::Customer(customer), "CUSTOMER_ADMIN").await;
        let token = w.sign_in(&admin).await;
        w.deliver().await;
        Self {
            anna: id_of(anna.data()),
            w,
            customer,
            token,
            admin,
        }
    }

    /// The mail server says so at the next look.
    async fn holds(&self, address: &str, percent: u64) {
        self.w
            .engine
            .accounts
            .lock()
            .unwrap()
            .get_mut(address)
            .unwrap()
            .used_bytes = (QUOTA * percent).div_ceil(100);
        self.w.provision_later().await;
    }

    /// What the notification worker does each minute.
    async fn warned(&self) -> Vec<Message> {
        assert!(!warn_full(self.w.auth.emails()).await.unwrap());
        self.w.deliver().await
    }

    async fn told(&self) -> Vec<Message> {
        assert!(
            !tell_administrators_of_full(self.w.auth.emails())
                .await
                .unwrap()
        );
        self.w.deliver().await
    }

    /// The subjects for this address after a look at so many percent.
    async fn at(&self, percent: u64) -> Vec<String> {
        self.holds(ANNA, percent).await;
        let sent = self.warned().await;
        assert!(sent.iter().all(|message| message.to == ANNA));
        sent.into_iter().map(|message| message.subject).collect()
    }

    async fn send(&self, token: &str, method: &str, path: &str, body: Value) -> Value {
        let reply = call(&self.w, token, method, path, body).await;
        assert!(reply.status.is_success(), "{path}: {}", reply.body);
        reply.data().clone()
    }

    async fn run_after(&self, address: &str) -> f64 {
        sqlx::query_scalar(
            "SELECT extract(epoch FROM next_run_at - now())::float8 FROM mail.mailboxes
             WHERE local_part || '@example.com' = $1",
        )
        .bind(address)
        .fetch_one(&self.w.root)
        .await
        .unwrap()
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_warning_comes_once_for_each_level() {
    let o = Office::new().await;
    let none: Vec<String> = Vec::new();
    let subject = |percent: u64| vec![format!("Your mailbox is {percent}% full")];
    assert_eq!(o.at(79).await, none);
    assert_eq!(o.at(80).await, subject(80));
    assert_eq!(o.at(94).await, none);
    assert_eq!(o.at(96).await, subject(96));
    assert_eq!(o.at(100).await, none);
    // Around the mark nothing comes again, 5 points below it does.
    assert_eq!(o.at(91).await, none);
    assert_eq!(o.at(95).await, none);
    assert_eq!(o.at(89).await, none);
    assert_eq!(o.at(95).await, subject(95));
    assert_eq!(o.at(76).await, none);
    assert_eq!(o.at(81).await, none);
    assert_eq!(o.at(74).await, none);
    assert_eq!(o.at(82).await, subject(82));
    assert_eq!(o.at(10).await, none);
    // From nothing to full there is only the last one.
    assert_eq!(o.at(100).await, ["Your mailbox is full"]);

    // More room ends it, and less room counts like more mail.
    let path = format!("/mailboxes/{}", o.anna);
    let size = async |gib: u64| {
        let body = json!({"quota_bytes": gib * QUOTA});
        o.send(&o.token, "PATCH", &path, body).await;
    };
    size(2).await;
    assert_eq!(o.at(100).await, none);
    size(1).await;
    assert_eq!(o.at(100).await, ["Your mailbox is full"]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_text_helps_and_goes_with_the_customer() {
    let o = Office::new().await;
    o.holds(ANNA, 96).await;
    assert!(!warn_full(o.w.auth.emails()).await.unwrap());
    let whose: Vec<(Option<Uuid>, Option<Uuid>, bool)> = sqlx::query_as(
        "SELECT customer_id, user_id, valid_until > now() + interval '47 hours'
         FROM identity.outgoing_emails WHERE status = 'queued'",
    )
    .fetch_all(&o.w.root)
    .await
    .unwrap();
    // So the erasure of the customer finds it.
    assert_eq!(whose, [(Some(o.customer), None, true)]);
    let sent = o.w.deliver().await;
    let text = &sent[0].text;
    for part in ["96% full", "deleted messages", "for more room", "no link"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.contains("http") && !text.contains(&o.admin.email));
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_filling_mailbox_is_measured_each_hour() {
    let o = Office::new().await;
    let near = |seconds: f64, wanted: f64| (seconds - wanted).abs() < 60.0;
    for (percent, wanted) in [(74, 86400.0), (75, 3600.0), (100, 3600.0), (20, 86400.0)] {
        o.holds(ANNA, percent).await;
        let next = o.run_after(ANNA).await;
        assert!(near(next, wanted), "{percent} %: {next}");
    }
    // Nobody is warned of one that is closed.
    o.holds(ANNA, 90).await;
    let path = format!("/mailboxes/{}/suspend", o.anna);
    o.send(&o.token, "POST", &path, json!({"reason": "admin"}))
        .await;
    o.w.provision().await;
    let next = o.run_after(ANNA).await;
    assert!(near(next, 86400.0), "{next}");
}

#[tokio::test]
#[ignore = "needs services"]
async fn whoever_cannot_read_it_is_not_warned() {
    let o = Office::new().await;
    let boss = platform(&o.w).await;
    // About their own sign-in.
    o.w.deliver().await;
    let path = format!("/mailboxes/{}", o.anna);
    let suspend = format!("{path}/suspend");
    let restore = format!("{path}/restore");
    let because = || json!({"reason": "admin"});
    let quiet = async |why: &str| {
        let mut sent = o.warned().await;
        sent.extend(o.told().await);
        let sent: Vec<_> = sent.iter().map(|m| (&m.to, &m.subject)).collect();
        assert!(sent.is_empty(), "{why}: {sent:?}");
    };
    o.send(&boss, "POST", &suspend, because()).await;
    o.holds(ANNA, 97).await;
    quiet("suspended").await;
    o.send(&boss, "POST", &restore, Value::Null).await;
    o.send(&o.token, "DELETE", &path, Value::Null).await;
    quiet("deleted").await;
    o.send(&o.token, "POST", &restore, Value::Null).await;
    let customer = format!("/customers/{}", o.customer);
    o.send(&boss, "POST", &format!("{customer}/suspend"), because())
        .await;
    quiet("the customer is suspended").await;
    o.send(&boss, "POST", &format!("{customer}/restore"), Value::Null)
        .await;
    for (stop, go_on) in [
        (
            "UPDATE mail.domains SET moving_since = now()",
            "UPDATE mail.domains SET moving_since = NULL",
        ),
        (
            "UPDATE mail.domains SET suspension_reason = 'admin', suspension_rank = 1",
            "UPDATE mail.domains SET suspension_reason = NULL, suspension_rank = NULL",
        ),
        (
            "UPDATE mail.mailboxes SET missing_since = now()",
            "UPDATE mail.mailboxes SET missing_since = NULL",
        ),
        (
            "UPDATE mail.mailboxes SET password_lost_at = now()",
            "UPDATE mail.mailboxes SET password_lost_at = NULL",
        ),
        // The database came back from a backup, or the worker rested: the figure is old.
        (
            "UPDATE mail.mailboxes SET checked_at = now() - interval '27 hours'",
            "UPDATE mail.mailboxes SET checked_at = now()",
        ),
    ] {
        o.w.sql(stop).await;
        quiet(stop).await;
        o.w.sql(go_on).await;
    }
    o.w.clock_jumps().await;
    quiet("nobody has looked at the clock").await;
    assert!(!o.w.look_at_clock().await);
    quiet("the clock may be wrong").await;
    o.w.waiting_is_over().await;
    // Nothing of it is lost.
    assert_eq!(o.warned().await.len(), 1);
    assert_eq!(o.told().await.len(), 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn members_are_warned_of_a_shared_mailbox() {
    let o = Office::new().await;
    let mut ids = vec![o.anna.clone()];
    for name in ["ben", "carla", "dora"] {
        let reply = create(&o.w, &o.token, &format!("{name}@example.com")).await;
        ids.push(id_of(reply.expect(202).data()));
    }
    let team = json!({"address": "team@example.com", "kind": "shared", "members": ids[..3]});
    let team = id_of(&o.send(&o.token, "POST", "/mailboxes", team).await);
    o.w.provision().await;
    let path = format!("/mailboxes/{}/suspend", ids[2]);
    o.send(&o.token, "POST", &path, json!({"reason": "admin"}))
        .await;
    o.holds("team@example.com", 85).await;
    let sent = o.warned().await;
    let to: Vec<&str> = sent.iter().map(|message| message.to.as_str()).collect();
    assert_eq!(to, [ANNA, "ben@example.com"]);
    assert_eq!(sent[0].subject, "The shared mailbox is 85% full");
    assert!(
        sent[0].text.contains("team@example.com") && sent[0].text.contains("gone for all"),
        "{}",
        sent[0].text
    );

    // Without members the administrators are the only ones who hear of it.
    let path = format!("/mailboxes/{team}/members");
    o.send(&o.token, "PUT", &path, json!({"members": []})).await;
    o.holds("team@example.com", 97).await;
    assert!(o.warned().await.is_empty());
    let told = o.told().await;
    assert!(
        told[0]
            .text
            .contains("team@example.com: 97% full (1 GB, shared)"),
        "{}",
        told[0].text
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn administrators_get_one_email_a_day() {
    let o = Office::new().await;
    create(&o.w, &o.token, "ben@example.com").await.expect(202);
    // Another customer, whose administrators hear nothing of these.
    let other = o.w.customer(None).await;
    admin_of(&o.w, other).await;
    o.w.provision().await;
    o.holds(ANNA, 82).await;
    o.warned().await;
    let told = o.told().await;
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].to, o.admin.email);
    assert_eq!(told[0].subject, "A mailbox is nearly full");
    assert!(told[0].text.contains("anna@example.com: 82% full (1 GB)"));
    assert!(told[0].text.trim_end().ends_with("/mailboxes"));

    // The next one waits for tomorrow, and then all stand in it, the fullest first.
    o.holds("ben@example.com", 96).await;
    assert_eq!(o.warned().await.len(), 1);
    assert!(o.told().await.is_empty());
    let day = "UPDATE customer.customers SET full_told_at = full_told_at - interval '1 day'";
    o.w.sql(day).await;
    let told = o.told().await;
    assert_eq!(told[0].subject, "2 mailboxes are nearly full");
    let at = |part: &str| told[0].text.find(part).unwrap();
    assert!(at("ben@") < at("anna@"));
    // Without anything new there is none, however full they stay.
    o.w.sql(day).await;
    assert!(o.told().await.is_empty());
}

#[tokio::test]
#[ignore = "needs services"]
async fn neither_the_upgrade_nor_a_long_pause_brings_a_flood() {
    let o = Office::new().await;
    o.w.sql(
        "BEGIN; SET LOCAL session_replication_role = replica;
         INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes, status,
             engine_id, revision, applied_revision, used_bytes, checked_at, next_run_at)
         SELECT uuidv7(), customer_id, domain_id, 'n' || n, 100000000, 'active', 'x' || n, 1, 1,
             97000000, now(), now() + interval '1 day'
         FROM mail.mailboxes, generate_series(1, 45) n;
         COMMIT",
    )
    .await;
    // The statement of the migration, for mailboxes that were full before it.
    let migration = include_str!("../../../../migrations/0050_bulk_and_warnings.sql");
    let begin = migration
        .find("UPDATE mail.mailboxes SET full_level")
        .unwrap();
    let statement = migration[begin..].split(';').next().unwrap();
    let marked = sqlx::raw_sql(sqlx::AssertSqlSafe(statement.to_owned()));
    let marked = marked.execute(&o.w.root).await.unwrap();
    assert_eq!(marked.rows_affected(), 45);
    assert!(o.warned().await.is_empty());
    assert!(o.told().await.is_empty());

    // If they are due at once for another reason, they come in parts.
    o.w.sql("UPDATE mail.mailboxes SET full_level = 0").await;
    for wanted in [20, 20, 5, 0] {
        assert_eq!(o.warned().await.len(), wanted);
    }
    let told = o.told().await;
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].subject, "45 mailboxes are nearly full");
}

#[tokio::test]
#[ignore = "needs services"]
async fn two_workers_warn_once() {
    let o = Office::new().await;
    o.holds(ANNA, 90).await;
    let emails = o.w.auth.emails();
    let (a, b) = tokio::join!(warn_full(emails), warn_full(emails));
    a.unwrap();
    b.unwrap();
    let (a, b) = tokio::join!(
        tell_administrators_of_full(emails),
        tell_administrators_of_full(emails)
    );
    a.unwrap();
    b.unwrap();
    assert_eq!(o.w.deliver().await.len(), 2);
}

/// Before the DNS records are right nobody can send, but everybody can read.
#[tokio::test]
#[ignore = "needs services"]
async fn a_mailbox_that_cannot_send_yet_is_warned() {
    let (w, _, token) = world().await;
    let domain = crate::domains::active(&w, &token, "example.com").await;
    create(&w, &token, ANNA).await.expect(202);
    w.provision().await;
    w.sql("UPDATE mail.mailboxes SET used_bytes = quota_bytes")
        .await;
    warn_full(w.auth.emails()).await.unwrap();
    assert_eq!(w.deliver().await.len(), 1);
    publish(&w, &token, &domain).await;
}
