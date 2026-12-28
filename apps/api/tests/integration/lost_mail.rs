//! Bringing back the lost mail of one mailbox: who may, for which mailbox, whose mail it
//! was, and what the customer reads about it. The mail servers are played.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use resellermail_mail_engine::{Brought, Lost, LostMailbox, MailError};
use resellermail_rbac::Db;
use resellermail_recovery::{LostMail, RecoveryError, Request};
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::{
    domains::{active, admin_of, world},
    world::{Home, NODE, PASSWORD, User, World},
};

const ANNA: &str = "anna@example.com";
const HOUR: Duration = Duration::HOUR;

/// The copy and the mailbox: three messages are lost.
struct Mailbox {
    domain_then: Option<Uuid>,
    too_much: u64,
    /// Fails after so many messages.
    breaks_after: Option<u64>,
    /// Ends only when told to.
    slow: bool,
    stopped: AtomicBool,
    brought: AtomicU64,
}

impl Mailbox {
    fn of(domain: &str) -> Self {
        Self {
            domain_then: Some(domain.parse().unwrap()),
            too_much: 0,
            breaks_after: None,
            slow: false,
            stopped: AtomicBool::new(false),
            brought: AtomicU64::new(0),
        }
    }
}

#[async_trait::async_trait]
impl LostMailbox for Mailbox {
    async fn domain_then(&self) -> Result<Option<Uuid>, MailError> {
        Ok(self.domain_then)
    }
    async fn find(&self) -> Result<Lost, MailError> {
        Ok(Lost {
            messages: 3,
            bytes: 3000,
            too_much: self.too_much,
        })
    }
    async fn bring_back(&self) -> Result<Brought, MailError> {
        self.brought
            .store(self.breaks_after.unwrap_or(3), Ordering::Relaxed);
        while self.slow && !self.stopped.load(Ordering::Relaxed) {
            tokio::task::yield_now().await;
        }
        if self.breaks_after.is_some() {
            return Err(MailError::Unavailable("gone".into()));
        }
        Ok(Brought {
            messages: 3,
            refused: 0,
        })
    }
    fn brought(&self) -> u64 {
        self.brought.load(Ordering::Relaxed)
    }
    fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }
    async fn end(&self) -> Result<(), MailError> {
        Ok(())
    }
}

struct Case {
    w: World,
    customer: Uuid,
    token: String,
    domain: String,
    anna: String,
    admin: User,
}

impl Case {
    /// Anna's mailbox is two days old.
    async fn new() -> Self {
        let (w, customer, token) = world().await;
        let domain = active(&w, &token, "example.com").await;
        let anna = create(&w, &token, ANNA).await;
        w.sql("UPDATE mail.mailboxes SET created_at = now() - interval '2 days'")
            .await;
        let admin = w.user(Home::Platform, "SUPER_ADMIN").await;
        Self {
            w,
            customer,
            token,
            domain,
            anna,
            admin,
        }
    }
    fn lost_mail(&self) -> LostMail {
        LostMail::new(Db::new(self.w.app.clone()))
    }
    async fn bring_back(
        &self,
        request: &Request,
        mailbox: &dyn LostMailbox,
    ) -> Result<Brought, RecoveryError> {
        let never = std::future::pending();
        self.lost_mail().bring_back(request, mailbox, never).await
    }
    /// An hour ago.
    fn request(&self) -> Request {
        Request {
            address: ANNA.into(),
            moment: Some(OffsetDateTime::now_utc() - HOUR),
            reason: "Deleted by mistake, ticket 4711".into(),
            by: self.admin.email.clone(),
        }
    }
    async fn refused(&self, request: &Request) -> String {
        match self.lost_mail().check(request).await {
            Err(RecoveryError::Refused(text)) => text,
            other => panic!("{other:?}"),
        }
    }
    async fn entries(&self) -> Vec<(String, Option<Uuid>, Option<Uuid>, Value)> {
        sqlx::query_as(
            "SELECT action, actor_user_id, customer_id, detail FROM audit.audit_logs
             WHERE action LIKE 'mailbox.mail_%' ORDER BY id",
        )
        .fetch_all(&self.w.root)
        .await
        .unwrap()
    }
}

async fn create(w: &World, token: &str, address: &str) -> String {
    let body = json!({"address": address, "password": PASSWORD});
    let reply = w.post("/api/v1/mailboxes", body).token(token).send().await;
    let id = reply.expect(202).data()["id"].as_str().unwrap().to_owned();
    w.provision_later().await;
    id
}

async fn destroy(case: &Case, id: &str) {
    let path = format!("/api/v1/mailboxes/{id}?permanent=true");
    let reply = case.w.call("DELETE", &path).token(&case.token).send().await;
    reply.expect(202);
    case.w.provision_later().await;
    case.w.names_have_rested().await;
    case.w.provision().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL and Redis"]
async fn an_administrator_brings_mail_back_and_the_customer_can_read_it() {
    let case = Case::new().await;
    let request = case.request();
    let place = case.lost_mail().check(&request).await.unwrap();
    assert_eq!((place.now.as_str(), place.then.as_str()), (NODE, NODE));
    assert_eq!(place.mailbox.address, ANNA);
    assert_eq!(place.domain.owner_ref.to_string(), case.domain);
    // Looking leaves no entry.
    assert!(case.entries().await.is_empty());

    let mailbox = Mailbox::of(&case.domain);
    let done = case.bring_back(&request, &mailbox).await;
    assert_eq!(done.unwrap().messages, 3);

    let entries = case.entries().await;
    let actions: Vec<&str> = entries.iter().map(|entry| entry.0.as_str()).collect();
    assert_eq!(
        actions,
        ["mailbox.mail_restore_started", "mailbox.mail_restored"]
    );
    for (_, actor, customer, detail) in &entries {
        assert_eq!(*actor, Some(case.admin.id));
        assert_eq!(*customer, Some(case.customer));
        assert_eq!(detail["reason"], "Deleted by mistake, ticket 4711");
        assert_eq!(detail["address"], ANNA);
        assert!(detail["moment"].is_string());
        // A customer never learns the names of servers.
        assert!(!detail.to_string().contains(NODE), "{detail}");
    }
    assert_eq!(entries[1].3["messages"], 3);
    let path = "/api/v1/audit-logs?action=mailbox.mail_restored";
    let reply = case.w.get(path).token(&case.token).send().await;
    let read = reply.expect(200).data().clone();
    assert_eq!(read[0]["detail"]["messages"], 3);
    assert!(!read.to_string().contains(&case.admin.email));
}

#[tokio::test]
#[ignore = "needs PostgreSQL and Redis"]
async fn a_failure_half_way_is_written_down_with_what_was_added() {
    let case = Case::new().await;
    let mut mailbox = Mailbox::of(&case.domain);
    mailbox.breaks_after = Some(2);
    let done = case.bring_back(&case.request(), &mailbox).await;
    assert!(matches!(done, Err(RecoveryError::Mail { .. })));
    let entries = case.entries().await;
    assert_eq!(entries[1].0, "mailbox.mail_restore_failed");
    assert_eq!(entries[1].3["messages"], 2);

    // The same if a person ends it.
    let mut mailbox = Mailbox::of(&case.domain);
    (mailbox.breaks_after, mailbox.slow) = (Some(1), true);
    let request = case.request();
    let lost_mail = case.lost_mail();
    let done = lost_mail.bring_back(&request, &mailbox, std::future::ready(()));
    assert!(done.await.is_err());
    let entries = case.entries().await;
    assert_eq!(entries[3].0, "mailbox.mail_restore_failed");
    assert_eq!(entries[3].3["messages"], 1);

    // Without room nothing is added.
    let mut mailbox = Mailbox::of(&case.domain);
    mailbox.too_much = 5_000_000;
    let done = case.bring_back(&case.request(), &mailbox).await;
    let Err(RecoveryError::Refused(text)) = done else {
        panic!("{done:?}");
    };
    assert!(text.contains("5.0 MB"), "{text}");
    assert_eq!(mailbox.brought(), 0);
    assert_eq!(case.entries().await[5].3["messages"], 0);
}

#[tokio::test]
#[ignore = "needs PostgreSQL and Redis"]
async fn only_an_active_administrator_of_the_platform_may_do_it() {
    let case = Case::new().await;
    let w = &case.w;
    let blocked = w.user(Home::Platform, "SUPER_ADMIN").await;
    sqlx::query("UPDATE identity.users SET status = 'blocked' WHERE id = $1")
        .bind(blocked.id)
        .execute(&w.root)
        .await
        .unwrap();
    for by in [
        blocked.email,
        w.user(Home::Platform, "SUPPORT_AGENT").await.email,
        w.user(Home::Customer(case.customer), "CUSTOMER_ADMIN")
            .await
            .email,
        "nobody@example.com".into(),
    ] {
        let request = Request {
            by,
            ..case.request()
        };
        assert!(case.refused(&request).await.contains("administrator"));
        // Nor if the script asks for the copy at once.
        let mailbox = Mailbox::of(&case.domain);
        let done = case.bring_back(&request, &mailbox).await;
        assert!(matches!(done, Err(RecoveryError::Refused(_))));
        assert_eq!(mailbox.brought(), 0);
    }
    for reason in ["too short", &"x".repeat(501), "          a b          "] {
        let request = Request {
            reason: reason.into(),
            ..case.request()
        };
        assert!(case.refused(&request).await.contains("reason"));
    }
    assert!(case.entries().await.is_empty());
}

#[tokio::test]
#[ignore = "needs PostgreSQL and Redis"]
async fn only_a_mailbox_that_works_gets_mail_back() {
    let case = Case::new().await;
    let request = case.request();
    let other = Request {
        address: "nobody@example.com".into(),
        ..case.request()
    };
    assert!(case.refused(&other).await.contains("no mailbox"));

    let path = format!("/api/v1/mailboxes/{}/aliases", case.anna);
    let body = json!({"aliases": ["info"]});
    let call = case.w.call("PUT", &path).token(&case.token).json(body);
    call.send().await.expect(200);
    case.w.provision_later().await;
    let alias = Request {
        address: "Info@Example.com".into(),
        ..case.request()
    };
    assert!(case.refused(&alias).await.contains(ANNA));
    case.lost_mail().check(&request).await.unwrap();

    for (change, back) in [
        (
            "UPDATE mail.mailboxes SET suspension_reason = 'admin', suspension_rank = 100",
            "UPDATE mail.mailboxes SET suspension_reason = NULL, suspension_rank = NULL",
        ),
        (
            "UPDATE mail.mailboxes SET purge_at = now() + interval '1 day'",
            "UPDATE mail.mailboxes SET purge_at = NULL",
        ),
        (
            "UPDATE mail.mailboxes SET missing_since = now()",
            "UPDATE mail.mailboxes SET missing_since = NULL",
        ),
        (
            "UPDATE mail.mailboxes SET revision = revision + 1",
            "UPDATE mail.mailboxes SET revision = applied_revision",
        ),
        (
            "UPDATE mail.domains SET suspension_reason = 'admin', suspension_rank = 100",
            "UPDATE mail.domains SET suspension_reason = NULL, suspension_rank = NULL",
        ),
        (
            "UPDATE mail.domains SET moving_since = now()",
            "UPDATE mail.domains SET moving_since = NULL",
        ),
        (
            "UPDATE infrastructure.recovery_state SET timeline = '0000000A'",
            "UPDATE infrastructure.recovery_state SET timeline = infrastructure.own_timeline()",
        ),
    ] {
        case.w.sql(change).await;
        case.refused(&request).await;
        case.w.sql(back).await;
        case.w.provision_later().await;
        let checked = case.lost_mail().check(&request).await;
        assert!(checked.is_ok(), "{back}: {checked:?}");
    }
}

/// A second server, and a move of the domain to it.
async fn move_domain(case: &Case, status: &str, opened: Option<Duration>) {
    let source: Uuid = sqlx::query_scalar("SELECT mail_node_id FROM mail.domains")
        .fetch_one(&case.w.root)
        .await
        .unwrap();
    let target = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO infrastructure.mail_nodes (id, name, hostname, status)
         SELECT $1, 'node02', 'node02.example.net', status FROM infrastructure.mail_nodes",
    )
    .bind(target)
    .execute(&case.w.root)
    .await
    .unwrap();
    let opened = opened.map(|ago| OffsetDateTime::now_utc() - ago);
    sqlx::query(
        "INSERT INTO infrastructure.mail_moves (id, domain_id, customer_id, source_node_id,
             target_node_id, status, close_at, opened_at, clean_at)
         SELECT $1, id, customer_id, $2, $3, $4, now(), $5, $5 FROM mail.domains",
    )
    .bind(Uuid::now_v7())
    .bind(source)
    .bind(target)
    .bind(status)
    .bind(opened)
    .execute(&case.w.root)
    .await
    .unwrap();
    if opened.is_some() {
        sqlx::query("UPDATE mail.domains SET mail_node_id = $1")
            .bind(target)
            .execute(&case.w.root)
            .await
            .unwrap();
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL and Redis"]
async fn a_domain_that_was_moved_has_its_old_mail_on_the_old_server() {
    let case = Case::new().await;
    move_domain(&case, "opened", Some(Duration::hours(3))).await;
    let mut request = case.request();
    let place = case.lost_mail().check(&request).await.unwrap();
    assert_eq!(
        (place.now.as_str(), place.then.as_str()),
        ("node02", "node02")
    );
    request.moment = Some(OffsetDateTime::now_utc() - Duration::hours(5));
    let place = case.lost_mail().check(&request).await.unwrap();
    assert_eq!((place.now.as_str(), place.then.as_str()), ("node02", NODE));
    request.moment = None;
    let place = case.lost_mail().check(&request).await.unwrap();
    assert_eq!(place.then, "node02");
}

#[tokio::test]
#[ignore = "needs PostgreSQL and Redis"]
async fn nothing_is_added_while_a_domain_moves() {
    let case = Case::new().await;
    move_domain(&case, "planned", None).await;
    for status in ["planned", "copying", "closing", "redirecting"] {
        sqlx::query("UPDATE infrastructure.mail_moves SET status = $1")
            .bind(status)
            .execute(&case.w.root)
            .await
            .unwrap();
        assert!(case.refused(&case.request()).await.contains("moved"));
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL and Redis"]
async fn mail_from_before_the_customer_had_the_address_stays_where_it_is() {
    let case = Case::new().await;
    let mut request = case.request();
    request.moment = Some(OffsetDateTime::now_utc() - Duration::days(3));
    case.refused(&request).await;

    // Destroyed and made again: the same customer, so it is allowed.
    destroy(&case, &case.anna).await;
    let again = create(&case.w, &case.token, ANNA).await;
    assert_ne!(again, case.anna);
    let request = case.request();
    case.lost_mail().check(&request).await.unwrap();
    let mailbox = Mailbox::of(&case.domain);
    case.bring_back(&request, &mailbox).await.unwrap();

    // A shared mailbox has the address now: its members never saw the mail of the person.
    destroy(&case, &again).await;
    let body = json!({"address": ANNA, "kind": "shared", "members": []});
    let call = case.w.post("/api/v1/mailboxes", body).token(&case.token);
    let shared = call.send().await.expect(202).data()["id"].clone();
    case.w.provision_later().await;
    assert!(case.refused(&request).await.contains("did not have"));
    destroy(&case, shared.as_str().unwrap()).await;
    let again = create(&case.w, &case.token, ANNA).await;

    // Now the domain belongs to somebody else.
    destroy(&case, &again).await;
    let path = format!("/api/v1/domains/{}", case.domain);
    let call = case.w.call("DELETE", &path).token(&case.token);
    let reply = call.send().await;
    assert!(reply.status.is_success(), "{}", reply.code());
    case.w.provision_later().await;
    let other = case.w.customer(None).await;
    let token = admin_of(&case.w, other).await;
    let domain = active(&case.w, &token, "example.com").await;
    create(&case.w, &token, ANNA).await;
    case.refused(&request).await;
    // Even if the platform thought that the new one had it then, the copy says who had it.
    case.w
        .sql("UPDATE mail.mailboxes SET created_at = now() - interval '2 days' WHERE status = 'active'")
        .await;
    case.lost_mail().check(&request).await.unwrap();
    for then in [
        Some(case.domain.parse().unwrap()),
        Some(Uuid::now_v7()),
        None,
    ] {
        let mut mailbox = Mailbox::of(&domain);
        mailbox.domain_then = then;
        let done = case.bring_back(&request, &mailbox).await;
        assert!(matches!(done, Err(RecoveryError::Refused(_))), "{done:?}");
        assert_eq!(mailbox.brought(), 0);
    }
    let mailbox: Arc<dyn LostMailbox> = Arc::new(Mailbox::of(&domain));
    let done = case.bring_back(&request, &*mailbox).await;
    assert_eq!(done.unwrap().messages, 3);
}

#[tokio::test]
#[ignore = "needs PostgreSQL and Redis"]
async fn old_mail_is_looked_for_under_the_address_of_that_time() {
    let case = Case::new().await;
    let call = async |method: &str, path: &str, body: Value| {
        let path = format!("/api/v1/mailboxes/{path}");
        let call = case.w.call(method, &path).token(&case.token).json(body);
        let reply = call.send().await;
        assert!(reply.status.is_success(), "{path}: {}", reply.body);
        case.w.provision_later().await;
    };
    let anna: Uuid = case.anna.parse().unwrap();
    let path = format!("{anna}/address");
    call("POST", &path, json!({"address": "berg@example.com"})).await;
    call("PUT", &format!("{anna}/aliases"), json!({"aliases": []})).await;
    case.w.provision_and_rest().await;
    let new = create(&case.w, &case.token, ANNA).await;
    case.w
        .sql("UPDATE mail.former_names SET until = now() - interval '30 minutes'")
        .await;

    // An hour ago it was anna, ten minutes ago berg.
    let mut request = case.request();
    request.address = "berg@example.com".into();
    let place = case.lost_mail().check(&request).await.unwrap();
    assert_eq!(place.mailbox.address, "berg@example.com");
    assert_eq!(place.mailbox_then.address, ANNA);
    assert_eq!(place.mailbox_then.mailbox, Some(anna));
    request.moment = Some(OffsetDateTime::now_utc() - Duration::minutes(10));
    let place = case.lost_mail().check(&request).await.unwrap();
    assert_eq!(place.mailbox_then.address, "berg@example.com");
    // Whoever has the address since never gets the mail from before.
    let request = case.request();
    assert!(case.refused(&request).await.contains("did not have"));

    // The address of a colleague that was given away, also after his mailbox is destroyed.
    call(
        "DELETE",
        &format!("{new}?release_address=true"),
        Value::Null,
    )
    .await;
    case.w.provision_and_rest().await;
    let newest = create(&case.w, &case.token, ANNA).await;
    assert_ne!(newest, new);
    let released = case.refused(&request).await;
    assert!(released.contains("did not have"), "{released}");
    destroy(&case, &new).await;
    let sql = "UPDATE mail.mailboxes SET created_at = now() - interval '2 days',
                   deleted_at = now() - interval '5 minutes' WHERE id = $1::uuid";
    let change = sqlx::query(sql).bind(&new).execute(&case.w.root);
    change.await.unwrap();
    let destroyed = case.refused(&request).await;
    assert!(destroyed.contains("did not have"), "{destroyed}");
}
