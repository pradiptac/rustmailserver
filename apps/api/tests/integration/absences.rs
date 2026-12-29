//! Automatic replies: what the mail server gets and when, what the owner decides, and that
//! nothing is lost when something breaks in between.

use std::{collections::BTreeMap, sync::Mutex, time::Duration};

use resellermail_mail_engine::{
    AbsenceError, AbsenceNow, AbsenceReply, Absences, AccountAccess, Filters, MailError,
};
use resellermail_mailboxes::Lane;
use resellermail_rbac::Db;
use resellermail_tenants::{export_customer, forget_old};
use serde_json::{Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::{
    domains::{admin_of, id_of, platform},
    mailboxes::{call, create, ready},
    world::{Reply, World},
};

const ANNA: &str = "anna@example.com";

#[derive(Clone, Default)]
pub struct Owned {
    reply: Option<AbsenceReply>,
    enabled: bool,
    /// Filters by name, and whether they run the reply themselves.
    filters: BTreeMap<String, bool>,
    /// Those of the owner, or "managed".
    active: Option<String>,
    changes: u32,
}

impl Owned {
    fn on(&self) -> bool {
        let active = self.active.as_deref();
        let runs = active == Some("managed")
            || active.is_some_and(|name| self.filters.get(name) == Some(&true));
        self.enabled && runs
    }
}

/// Behaves as the real one, by number of the account.
#[derive(Default)]
pub struct FakeAbsences {
    pub boxes: Mutex<BTreeMap<String, Owned>>,
    /// Filters look as if they ran the reply, and do not.
    pub misleading: Mutex<bool>,
    /// What it says about Exchange, if not 404.
    pub exchange: Mutex<Option<u16>>,
    pub fails: Mutex<Option<MailError>>,
    /// Changes take effect, but the answer never comes.
    pub hangs: Mutex<bool>,
    /// Told when a call begins to hang.
    pub hung: tokio::sync::Notify,
    pub calls: Mutex<Vec<String>>,
}

impl FakeAbsences {
    fn change<T>(&self, account: &str, change: impl FnOnce(&mut Owned) -> T) -> T {
        let mut boxes = self.boxes.lock().unwrap();
        let found = boxes.entry(account.to_owned()).or_default();
        found.changes += 1;
        change(found)
    }
    fn called(&self, call: String) -> Result<(), AbsenceError> {
        if let Some(status) = *self.exchange.lock().unwrap() {
            return Err(AbsenceError::Exchange(status));
        }
        self.calls.lock().unwrap().push(call);
        let fails = self.fails.lock().unwrap().clone();
        Ok(fails.map_or(Ok(()), Err)?)
    }
    async fn answer(&self) {
        let hangs = *self.hangs.lock().unwrap();
        if hangs {
            self.hung.notify_waiters();
            std::future::pending::<()>().await;
        }
    }
}

#[async_trait::async_trait]
impl Absences for FakeAbsences {
    async fn closed(&self) -> Result<(), AbsenceError> {
        self.exchange
            .lock()
            .unwrap()
            .map_or(Ok(()), |status| Err(AbsenceError::Exchange(status)))
    }
    async fn look(&self, account: &str) -> Result<AbsenceNow, AbsenceError> {
        self.called("look".into())?;
        let boxes = self.boxes.lock().unwrap();
        let found = boxes.get(account).cloned().unwrap_or_default();
        let misleading = *self.misleading.lock().unwrap();
        let own = found.active.clone().filter(|name| name != "managed");
        Ok(AbsenceNow {
            state: found.changes.to_string(),
            on: found.on(),
            reply: found.reply.clone().unwrap_or(AbsenceReply {
                subject: String::new(),
                text: String::new(),
                starts_at: None,
                ends_at: None,
            }),
            filters: own.map(|name| Filters {
                with_reply: misleading || found.filters[&name],
                name,
            }),
        })
    }
    async fn put(
        &self,
        account: &str,
        seen: &AbsenceNow,
        reply: &AbsenceReply,
    ) -> Result<(), AbsenceError> {
        self.called("put".into())?;
        self.change(account, |found| {
            if seen.state != (found.changes - 1).to_string() {
                return Err(MailError::Busy);
            }
            found.reply = Some(reply.clone());
            found.enabled = true;
            if !found.on() {
                found.active = Some("managed".into());
            }
            Ok(())
        })?;
        self.answer().await;
        Ok(())
    }
    async fn end(&self, account: &str, filters: Option<&str>) -> Result<(), AbsenceError> {
        self.called(format!("end {}", filters.unwrap_or("-")))?;
        self.change(account, |found| {
            let made = found.active.as_deref().is_none_or(|name| name == "managed");
            if made {
                found.active = filters
                    .filter(|name| found.filters.contains_key(*name))
                    .map(str::to_owned);
            }
            found.enabled = false;
        });
        self.answer().await;
        Ok(())
    }
}

struct Scene {
    w: World,
    customer: Uuid,
    token: String,
    anna: String,
}

fn in_days(days: i64) -> String {
    let time = OffsetDateTime::now_utc() + time::Duration::days(days);
    time.format(&Rfc3339).unwrap()
}

fn away() -> Value {
    json!({"subject": "Away", "text": "Back soon", "ends_at": in_days(7)})
}

/// The same with some fields changed.
fn away_with(change: Value) -> Value {
    let mut body = away();
    for (key, value) in change.as_object().unwrap() {
        body[key] = value.clone();
    }
    body
}

impl Scene {
    async fn new() -> Self {
        let (w, customer, token, _) = ready().await;
        let anna = create(&w, &token, ANNA).await.expect(202);
        w.provision().await;
        let anna = id_of(anna.data());
        Self {
            w,
            customer,
            token,
            anna,
        }
    }
    async fn ask(&self, token: &str, method: &str, body: Value) -> Reply {
        let path = format!("/mailboxes/{}/absence", self.anna);
        call(&self.w, token, method, &path, body).await
    }
    async fn set(&self, body: Value) -> Value {
        let reply = self.ask(&self.token, "PUT", body).await.expect(202);
        reply.data()["absence"].clone()
    }
    async fn read(&self) -> Value {
        let reply = self.ask(&self.token, "GET", Value::Null).await.expect(200);
        reply.data()["absence"].clone()
    }
    /// `state`, and by whom it was ended.
    async fn state(&self) -> String {
        let now = self.read().await;
        let end = now["ended_by"].as_str().map(|by| format!(" by {by}"));
        assert_eq!(now["enabled"], now["state"] != "ended", "{now}");
        now["state"].as_str().unwrap().to_owned() + &end.unwrap_or_default()
    }
    async fn work(&self) {
        while self.w.absence_worker().run_once().await.unwrap() {}
    }
    /// The next visit, whenever it would be.
    async fn later(&self) {
        self.w
            .sql(
                "UPDATE mail.mailbox_absences SET next_run_at = now(), leased_until = NULL
                 WHERE next_run_at IS NOT NULL",
            )
            .await;
        self.work().await;
    }
    fn account(&self) -> String {
        self.w.engine.account(ANNA).unwrap().id
    }
    fn on_server(&self) -> Owned {
        let boxes = self.w.replies.boxes.lock().unwrap();
        boxes.get(&self.account()).cloned().unwrap_or_default()
    }
    fn is_on(&self) -> bool {
        self.on_server().on()
    }
    fn active(&self) -> Option<String> {
        self.on_server().active
    }
    /// What the owner does in the webmail.
    fn owner(&self, change: impl FnOnce(&mut Owned)) {
        self.w.replies.change(&self.account(), change);
    }
    fn has_filters(&self, with_reply: bool) {
        self.owner(|own| {
            own.filters.insert("mine".into(), with_reply);
            own.active = Some("mine".into());
        });
    }
    fn calls(&self, start: &str) -> usize {
        let calls = self.w.replies.calls.lock().unwrap();
        calls.iter().filter(|call| call.starts_with(start)).count()
    }
    /// What the audit log says about the end.
    async fn ends(&self) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT detail ->> 'by' FROM audit.audit_logs
             WHERE action = 'mailbox.absence_ended' ORDER BY id",
        )
        .fetch_all(&self.w.root)
        .await
        .unwrap()
    }
    async fn day_has_passed(&self) {
        self.w
            .sql("UPDATE mail.mailbox_absences SET ends_at = date_trunc('second', now()) - interval '1 minute'")
            .await;
        let ends: OffsetDateTime = sqlx::query_scalar("SELECT ends_at FROM mail.mailbox_absences")
            .fetch_one(&self.w.root)
            .await
            .unwrap();
        self.owner(|own| {
            if let Some(reply) = &mut own.reply {
                reply.ends_at = Some(ends);
            }
        });
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn it_goes_on_and_ends_once_with_the_filters_back() {
    let s = Scene::new().await;
    assert_eq!(s.read().await, Value::Null);
    s.has_filters(false);
    let set = s.set(away_with(json!({"replace_filters": true}))).await;
    assert_eq!(set["state"], "waiting");
    assert_eq!(set["pending"], true);
    s.work().await;
    assert!(s.is_on());
    assert_eq!(s.active().as_deref(), Some("managed"));
    let now = s.read().await;
    assert_eq!(now["state"], "on");
    assert_eq!(now["pending"], false);
    assert_eq!(now["paused"], false);
    assert_eq!(now["filters_resting"], true);
    s.later().await;
    assert_eq!(s.calls("put"), 1, "it is there already");

    s.day_has_passed().await;
    s.later().await;
    assert!(!s.is_on());
    assert_eq!(s.active().as_deref(), Some("mine"));
    assert_eq!(s.state().await, "ended by date");
    assert_eq!(s.read().await["filters_resting"], false);
    s.later().await;
    assert_eq!(s.calls("end"), 1);
    assert_eq!(s.ends().await, ["date"]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn it_waits_for_its_first_day() {
    let s = Scene::new().await;
    let start = in_days(2);
    s.set(away_with(json!({"starts_at": start}))).await;
    s.work().await;
    assert_eq!(s.state().await, "waiting");
    assert_eq!(s.calls("put"), 0);
    // Filters that would be in the way are known before.
    s.has_filters(false);
    s.later().await;
    assert_eq!(s.state().await, "own_filters");
    s.owner(|own| own.active = None);
    s.later().await;
    assert_eq!(s.state().await, "waiting");
    // Within the hour of the start the next visit is at the start.
    s.w.sql("UPDATE mail.mailbox_absences SET starts_at = now() + interval '10 minutes'")
        .await;
    s.later().await;
    let exact: bool =
        sqlx::query_scalar("SELECT next_run_at = starts_at FROM mail.mailbox_absences")
            .fetch_one(&s.w.root)
            .await
            .unwrap();
    assert!(exact);
    s.w.sql("UPDATE mail.mailbox_absences SET starts_at = now() - interval '1 second'")
        .await;
    s.later().await;
    assert_eq!(s.state().await, "on");
    // Moved to a later day while it is on.
    s.set(away_with(json!({"starts_at": start}))).await;
    s.work().await;
    assert!(!s.is_on());
    assert_eq!(s.state().await, "waiting");
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_owner_turns_it_off_and_it_stays_off() {
    let s = Scene::new().await;
    s.has_filters(false);
    s.set(away_with(json!({"replace_filters": true}))).await;
    s.work().await;
    s.owner(|own| {
        own.enabled = false;
        own.active = None;
    });
    s.later().await;
    assert_eq!(s.state().await, "ended by owner");
    assert_eq!(s.active().as_deref(), Some("mine"), "the filters are back");
    assert_eq!(s.ends().await, ["owner"]);
    // Whatever happens to the mailbox afterwards.
    let path = format!("/mailboxes/{}", s.anna);
    let name = json!({"display_name": "Anna"});
    call(&s.w, &s.token, "PATCH", &path, name).await.expect(200);
    s.w.provision().await;
    s.later().await;
    assert!(!s.is_on());
    assert_eq!(s.calls("put"), 1);

    // Another one, and now the owner prefers other filters.
    s.set(away_with(json!({"replace_filters": true}))).await;
    s.work().await;
    s.owner(|own| {
        own.filters.insert("new".into(), false);
        own.active = Some("new".into());
    });
    s.later().await;
    assert_eq!(s.state().await, "ended by owner");
    assert_eq!(s.active().as_deref(), Some("new"));
}

#[tokio::test]
#[ignore = "needs services"]
async fn what_the_owner_writes_holds() {
    let s = Scene::new().await;
    s.set(away()).await;
    s.work().await;
    let later = OffsetDateTime::now_utc().replace_nanosecond(0).unwrap() + time::Duration::days(20);
    s.owner(|own| {
        let reply = own.reply.as_mut().unwrap();
        reply.text = "I stay longer".into();
        reply.ends_at = Some(later);
    });
    s.later().await;
    let now = s.read().await;
    assert_eq!(now["state"], "on");
    assert_eq!(now["text"], "I stay longer");
    assert_eq!(now["ends_at"], later.format(&Rfc3339).unwrap());
    assert_eq!(s.calls("put"), 1, "nobody overwrites it");
}

#[tokio::test]
#[ignore = "needs services"]
async fn filters_rest_only_with_permission() {
    let s = Scene::new().await;
    s.has_filters(false);
    s.set(away()).await;
    s.work().await;
    assert_eq!(s.state().await, "own_filters");
    assert_eq!(s.active().as_deref(), Some("mine"));
    assert_eq!(s.calls("put"), 0);
    // The owner removes them.
    s.owner(|own| own.active = None);
    s.later().await;
    assert_eq!(s.state().await, "on");

    // Given and taken back.
    s.has_filters(false);
    s.set(away_with(json!({"replace_filters": true}))).await;
    s.work().await;
    assert_eq!(s.active().as_deref(), Some("managed"));
    s.set(away()).await;
    s.work().await;
    assert_eq!(s.active().as_deref(), Some("mine"));
    s.later().await;
    assert_eq!(s.state().await, "own_filters");
}

#[tokio::test]
#[ignore = "needs services"]
async fn filters_that_run_the_reply_go_on() {
    let s = Scene::new().await;
    s.has_filters(true);
    s.set(away()).await;
    s.work().await;
    assert_eq!(s.state().await, "on");
    assert!(s.is_on());
    assert_eq!(s.active().as_deref(), Some("mine"));
    assert_eq!(s.read().await["filters_resting"], false);

    // They only look like it: seen afterwards, and taken back.
    let s = Scene::new().await;
    s.has_filters(false);
    *s.w.replies.misleading.lock().unwrap() = true;
    s.set(away()).await;
    s.work().await;
    assert_eq!(s.state().await, "own_filters");
    assert!(!s.is_on());
    assert_eq!(s.active().as_deref(), Some("mine"));
}

#[tokio::test]
#[ignore = "needs services"]
async fn whoever_manages_the_mailbox_ends_it() {
    let s = Scene::new().await;
    s.ask(&s.token, "DELETE", Value::Null).await.expect(202);
    s.has_filters(false);
    s.set(away_with(json!({"replace_filters": true}))).await;
    s.work().await;
    let ended = s.ask(&s.token, "DELETE", Value::Null).await.expect(202);
    assert_eq!(ended.data()["absence"]["ended_by"], "person");
    assert_eq!(ended.data()["absence"]["pending"], true);
    s.ask(&s.token, "DELETE", Value::Null).await.expect(202);
    s.work().await;
    assert!(!s.is_on());
    assert_eq!(s.active().as_deref(), Some("mine"));
    assert_eq!(s.read().await["pending"], false);
    assert_eq!(s.ends().await, ["person"]);
    // Ended before the server had it.
    s.set(away_with(json!({"replace_filters": true}))).await;
    s.ask(&s.token, "DELETE", Value::Null).await.expect(202);
    s.work().await;
    assert_eq!(s.calls("put"), 1);
}

/// Colleagues get the address, so nothing answers for somebody who has left, and nothing begins
/// to when he comes back.
#[tokio::test]
#[ignore = "needs services"]
async fn a_hand_over_ends_it_for_good() {
    let s = Scene::new().await;
    let ben = create(&s.w, &s.token, "ben@example.com").await.expect(202);
    let ben = id_of(ben.data());
    s.w.provision().await;
    s.has_filters(false);
    s.set(away_with(json!({"replace_filters": true}))).await;
    s.work().await;
    assert!(s.is_on());
    let number = s.account();
    let old = || s.w.replies.boxes.lock().unwrap()[&number].clone();

    let path = format!("/mailboxes/{}/handover", s.anna);
    let body = json!({"members": [ben], "old_mail": false});
    call(&s.w, &s.token, "POST", &path, body).await.expect(202);
    assert_eq!(s.state().await, "ended by person");
    assert_eq!(s.ends().await, ["person"]);
    // The mailbox is closed first, so nothing comes in that could be answered.
    let looks = s.calls("look");
    s.work().await;
    assert_eq!(s.calls("look"), looks);
    s.w.provision().await;
    let closed = s.w.engine.accounts.lock().unwrap().clone();
    let closed = closed
        .values()
        .find(|one| one.id == number)
        .unwrap()
        .clone();
    assert_eq!(closed.settings.access, AccountAccess::Refused);
    assert_ne!(s.account(), number, "the address leads to the colleagues");
    s.later().await;
    assert!(!old().on());
    assert_eq!(old().active.as_deref(), Some("mine"));
    assert_eq!(s.read().await["pending"], false);
    // Nor can anybody prepare one for the time after it.
    s.ask(&s.token, "PUT", away())
        .await
        .expect_error(409, "CONFLICT");

    let body = json!({"address_for_shared": "team@example.com"});
    call(&s.w, &s.token, "DELETE", &path, body)
        .await
        .expect(202);
    for _ in 0..2 {
        s.w.sql("UPDATE mail.mailboxes SET next_run_at = now()")
            .await;
        s.w.provision().await;
        s.later().await;
    }
    assert_eq!(s.account(), number, "Anna has it again");
    assert_eq!(s.w.engine.access(ANNA), Some(AccountAccess::Full));
    assert!(!s.is_on());
    assert_eq!(s.state().await, "ended by person");
    assert_eq!(s.calls("put"), 1);
}

/// The worker dies after the server has done something, and another goes on.
#[tokio::test]
#[ignore = "needs services"]
async fn a_dead_worker_loses_nothing() {
    let s = Scene::new().await;
    s.has_filters(false);
    let dies = async || {
        // Waits for the call itself: on a busy machine it takes a while.
        let hung = s.w.replies.hung.notified();
        *s.w.replies.hangs.lock().unwrap() = true;
        let worker = s.w.absence_worker();
        tokio::select! {
            done = worker.run_once() => panic!("the worker finished: {done:?}"),
            () = hung => {}
            () = tokio::time::sleep(Duration::from_secs(30)) => panic!("nothing asked the server"),
        }
        *s.w.replies.hangs.lock().unwrap() = false;
        assert!(!s.w.absence_worker().run_once().await.unwrap(), "held");
    };
    s.set(away_with(json!({"replace_filters": true}))).await;
    dies().await;
    assert!(s.is_on());
    s.later().await;
    assert_eq!(s.state().await, "on");

    s.day_has_passed().await;
    s.w.sql("UPDATE mail.mailbox_absences SET next_run_at = now()")
        .await;
    dies().await;
    assert_eq!(s.state().await, "on", "not written down yet");
    s.later().await;
    assert_eq!(s.state().await, "ended by date");
    assert_eq!(s.active().as_deref(), Some("mine"));
    assert_eq!(s.ends().await, ["date"]);

    // Changed or ended while the server works: the late result does not count.
    s.set(away()).await;
    *s.w.replies.hangs.lock().unwrap() = true;
    s.owner(|own| own.active = None);
    let worker = s.w.absence_worker();
    let running = tokio::spawn(async move { worker.run_once().await });
    for _ in 0..100 {
        if s.is_on() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    s.ask(&s.token, "DELETE", Value::Null).await.expect(202);
    running.abort();
    *s.w.replies.hangs.lock().unwrap() = false;
    s.later().await;
    assert!(!s.is_on());
    assert_eq!(s.state().await, "ended by person");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_suspended_mailbox_pauses_and_a_destroyed_one_forgets() {
    let s = Scene::new().await;
    let act = async |action: &str| {
        let path = format!("/mailboxes/{}/{action}", s.anna);
        let body = if action == "suspend" {
            json!({"reason": "admin"})
        } else {
            Value::Null
        };
        call(&s.w, &s.token, "POST", &path, body).await.expect(200);
        s.w.provision().await;
        s.work().await;
    };
    // Not begun while nothing would be answered.
    act("suspend").await;
    s.set(away()).await;
    s.work().await;
    assert_eq!(s.calls("put"), 0);
    let now = s.read().await;
    assert_eq!(
        (&now["state"], &now["paused"]),
        (&json!("waiting"), &json!(true))
    );
    act("restore").await;
    assert_eq!(s.state().await, "on");
    act("suspend").await;
    let now = s.read().await;
    assert_eq!(
        (&now["state"], &now["paused"]),
        (&json!("on"), &json!(true))
    );
    act("restore").await;
    assert_eq!(s.read().await["paused"], false);
    assert_eq!(s.calls("put"), 1);

    let path = format!("/mailboxes/{}", s.anna);
    let gone = call(&s.w, &s.token, "DELETE", &path, Value::Null).await;
    assert!(gone.status.as_u16() < 300);
    s.w.provision().await;
    s.work().await;
    assert_eq!(s.read().await["paused"], true);
    s.ask(&s.token, "PUT", away())
        .await
        .expect_error(409, "CONFLICT");
    act("restore").await;
    assert_eq!(s.read().await["paused"], false);
    s.w.sql(
        "UPDATE mail.mailboxes SET status = 'purging', purge_at = now()
         WHERE local_part = 'anna'",
    )
    .await;
    assert_eq!(s.read().await, Value::Null);
}

/// The reply belongs to the account, whatever that is called.
#[tokio::test]
#[ignore = "needs services"]
async fn another_address_changes_nothing() {
    let s = Scene::new().await;
    s.has_filters(false);
    s.set(away_with(json!({"replace_filters": true}))).await;
    s.work().await;
    let account = s.account();
    let new = ANNA.replace("anna@", "anna.berg@");
    let path = format!("/mailboxes/{}/address", s.anna);
    let to = json!({"address": new});
    call(&s.w, &s.token, "POST", &path, to).await.expect(202);
    // Between the change here and the one at the server.
    s.later().await;
    assert_eq!(s.state().await, "on");
    s.w.provision().await;
    assert_eq!(s.w.engine.account(&new).unwrap().id, account);
    s.later().await;
    assert_eq!(s.state().await, "on");
    assert_eq!(s.calls("put"), 1);

    // Deleted, and the address given away.
    let path = format!("/mailboxes/{}", s.anna);
    let gone = format!("{path}?release_address=true");
    let gone = call(&s.w, &s.token, "DELETE", &gone, Value::Null).await;
    assert!(gone.status.as_u16() < 300, "{:?}", gone.status);
    s.w.provision().await;
    s.later().await;
    assert_eq!(s.read().await["paused"], true);
    assert_eq!(s.calls("put"), 1);
    let failures: i64 =
        sqlx::query_scalar("SELECT count(*) FROM mail.mailbox_absences WHERE failures > 0")
            .fetch_one(&s.w.root)
            .await
            .unwrap();
    assert_eq!(failures, 0);
    let back = format!("{path}/restore");
    call(&s.w, &s.token, "POST", &back, json!({}))
        .await
        .expect(200);
    s.w.provision().await;
    s.later().await;
    assert_eq!(s.read().await["paused"], false);
    let ended = call(
        &s.w,
        &s.token,
        "DELETE",
        &format!("{path}/absence"),
        Value::Null,
    )
    .await;
    ended.expect(202);
    s.work().await;
    let owned = s.w.replies.boxes.lock().unwrap()[&account].clone();
    assert!(!owned.on());
    assert_eq!(owned.active.as_deref(), Some("mine"));
}

#[tokio::test]
#[ignore = "needs services"]
async fn nothing_is_done_during_a_move_and_it_goes_on_afterwards() {
    let s = Scene::new().await;
    s.has_filters(false);
    s.set(away_with(json!({"replace_filters": true}))).await;
    s.work().await;
    s.w.sql("UPDATE mail.domains SET moving_since = now()")
        .await;
    let looks = s.calls("look");
    s.later().await;
    assert_eq!(s.calls("look"), looks);
    for method in ["PUT", "DELETE"] {
        let body = if method == "PUT" { away() } else { Value::Null };
        s.ask(&s.token, method, body)
            .await
            .expect_error(409, "CONFLICT");
    }
    // The new server has all of it under another number.
    let old = s.account();
    {
        let mut accounts = s.w.engine.accounts.lock().unwrap();
        accounts.get_mut(ANNA).unwrap().id = "moved".into();
        let mut boxes = s.w.replies.boxes.lock().unwrap();
        let all = boxes.remove(&old).unwrap();
        boxes.insert("moved".into(), all);
    }
    s.w.sql(
        "UPDATE mail.mailboxes SET engine_id = 'moved' WHERE local_part = 'anna';
         UPDATE mail.domains SET moving_since = NULL",
    )
    .await;
    s.work().await;
    assert!(s.calls("look") > looks, "looked at once");
    assert_eq!(s.state().await, "on");
    s.day_has_passed().await;
    s.later().await;
    assert_eq!(s.active().as_deref(), Some("mine"));
}

/// What `after-restore` does at its end.
async fn restored(w: &World, server: &str) {
    sqlx::query(
        "WITH new AS (INSERT INTO infrastructure.recoveries (servers)
                      VALUES (jsonb_build_array(jsonb_build_object('server', $1::text))) RETURNING id)
         SELECT id FROM new",
    )
    .bind(server)
    .execute(&w.root)
    .await
    .unwrap();
    w.sql("UPDATE infrastructure.recoveries SET finished_at = now() WHERE finished_at IS NULL")
        .await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn after_a_restore() {
    let s = Scene::new().await;
    s.has_filters(false);
    s.set(away_with(json!({"replace_filters": true}))).await;
    s.work().await;
    let on = s.on_server();
    // The mail server as it was before the reply.
    s.owner(|own| {
        own.reply = None;
        own.enabled = false;
        own.active = Some("mine".into());
    });
    restored(&s.w, "node02").await;
    s.w.sql("UPDATE mail.mailbox_absences SET next_run_at = now() + interval '1 hour'")
        .await;
    restored(&s.w, "node01").await;
    s.work().await;
    assert!(s.is_on(), "put there again");
    assert_eq!(s.state().await, "on");

    // Ended, and the server comes back from the time when it was on.
    s.ask(&s.token, "DELETE", Value::Null).await.expect(202);
    s.work().await;
    s.owner(|own| *own = on.clone());
    restored(&s.w, "node01").await;
    s.work().await;
    assert!(!s.is_on(), "it does not come back to life");
    assert_eq!(s.active().as_deref(), Some("mine"));
    assert_eq!(s.ends().await, ["person"]);

    // The platform has forgotten that the owner turned it off.
    s.set(away_with(json!({"replace_filters": true}))).await;
    s.work().await;
    s.owner(|own| {
        own.enabled = false;
        own.active = None;
    });
    s.w.sql(
        "UPDATE mail.mailbox_absences SET on_server = false, applied_revision = 0,
             rested_filter = NULL, state = 'waiting'",
    )
    .await;
    restored(&s.w, "platform").await;
    s.work().await;
    assert_eq!(s.state().await, "ended by owner");
}

#[tokio::test]
#[ignore = "needs services"]
async fn with_exchange_on_or_without_a_key_nothing_happens() {
    let s = Scene::new().await;
    *s.w.replies.exchange.lock().unwrap() = Some(401);
    assert_eq!(s.w.absence_worker().is_closed().await, Some(false));
    s.set(away()).await;
    for _ in 0..3 {
        s.later().await;
    }
    assert!(s.w.replies.calls.lock().unwrap().is_empty());
    assert_eq!(s.state().await, "failed");
    let reason = async || {
        let error: Option<String> =
            sqlx::query_scalar("SELECT last_error FROM mail.mailbox_absences")
                .fetch_one(&s.w.root)
                .await
                .unwrap();
        error
    };
    assert_eq!(reason().await.as_deref(), Some("exchange_on"));
    *s.w.replies.exchange.lock().unwrap() = None;
    let without = s.w.absence_worker_with(None);
    assert_eq!(without.is_closed().await, None);
    s.w.sql("UPDATE mail.mailbox_absences SET next_run_at = now()")
        .await;
    without.run_once().await.unwrap();
    assert_eq!(reason().await.as_deref(), Some("no_key"));
    // It comes right by itself.
    s.later().await;
    assert_eq!(s.state().await, "on");
    assert_eq!(reason().await, None);
    // A server that is down does not make it look broken.
    *s.w.replies.fails.lock().unwrap() = Some(MailError::Unreached("x".into()));
    for _ in 0..4 {
        s.later().await;
    }
    assert_eq!(s.state().await, "on");
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_mailbox_goes_first() {
    let s = Scene::new().await;
    s.set(away()).await;
    s.w.sql("UPDATE mail.mailboxes SET revision = revision + 1 WHERE local_part = 'anna'")
        .await;
    s.work().await;
    assert_eq!(s.calls("look"), 0);
    // The number belongs to somebody else.
    s.w.provision().await;
    s.w.engine
        .accounts
        .lock()
        .unwrap()
        .get_mut(ANNA)
        .unwrap()
        .id = "other".into();
    s.later().await;
    assert_eq!(s.calls("look"), 0);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_wrong_clock_ends_nothing() {
    let s = Scene::new().await;
    s.set(away()).await;
    s.work().await;
    s.day_has_passed().await;
    s.w.sql("UPDATE infrastructure.clock SET waits_until = now() + interval '1 day'")
        .await;
    s.later().await;
    assert_eq!(s.state().await, "on");
    s.w.sql("UPDATE infrastructure.clock SET waits_until = NULL")
        .await;
    s.later().await;
    assert_eq!(s.state().await, "ended by date");
}

#[tokio::test]
#[ignore = "needs services"]
async fn wrong_ones_are_refused() {
    let s = Scene::new().await;
    for (field, wrong) in [
        ("subject", json!({"subject": " "})),
        ("text", json!({"text": "a".repeat(2048)})),
        ("ends_at", json!({"ends_at": in_days(-1)})),
        ("ends_at", json!({"starts_at": in_days(8)})),
        (
            "starts_at",
            json!({"starts_at": in_days(400), "ends_at": null}),
        ),
    ] {
        let reply = s.ask(&s.token, "PUT", away_with(wrong)).await;
        let reply = reply.expect_error(422, "VALIDATION_FAILED");
        assert!(reply.body["error"]["fields"][field].is_string(), "{field}");
    }
    let body = json!({"address": "support@example.com", "kind": "shared", "members": []});
    let shared = call(&s.w, &s.token, "POST", "/mailboxes", body).await;
    let shared = id_of(shared.expect(202).data());
    let path = format!("/mailboxes/{shared}/absence");
    for (method, body) in [("PUT", away()), ("DELETE", Value::Null)] {
        call(&s.w, &s.token, method, &path, body)
            .await
            .expect_error(409, "CONFLICT");
    }
    let none = call(&s.w, &s.token, "GET", &path, Value::Null).await;
    assert_eq!(none.expect(200).data()["absence"], Value::Null);
}

#[tokio::test]
#[ignore = "needs services"]
async fn others_neither_see_nor_change_it() {
    let s = Scene::new().await;
    s.set(away()).await;
    let other = s.w.customer(None).await;
    let stranger = admin_of(&s.w, other).await;
    for (method, body) in [
        ("GET", Value::Null),
        ("PUT", away()),
        ("DELETE", Value::Null),
    ] {
        s.ask(&stranger, method, body).await.expect(404);
    }
    let list = |token: String, query: &'static str| {
        let w = &s.w;
        async move {
            let path = format!("/mailboxes{query}");
            let reply = call(w, &token, "GET", &path, Value::Null).await.expect(200);
            reply.body["data"].as_array().unwrap().clone()
        }
    };
    assert!(list(stranger.clone(), "?absence=true").await.is_empty());
    create(&s.w, &s.token, "ben@example.com").await.expect(202);
    let found = list(s.token.clone(), "?absence=true").await;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["address"], ANNA);
    assert_eq!(found[0]["absence"]["state"], "waiting");
    assert_eq!(found[0]["absence"]["enabled"], true);
    assert!(found[0]["absence"].get("text").is_none());
    assert_eq!(list(s.token.clone(), "").await.len(), 2);
    let boss = platform(&s.w).await;
    assert_eq!(list(boss.clone(), "?absence=true").await.len(), 1);
    let file = s.w.get("/api/v1/mailboxes/export?absence=true");
    let file = file.token(&s.token).send().await;
    let text = String::from_utf8(file.bytes).unwrap();
    assert!(text.contains("Automatic reply"), "{}", text);
    assert!(text.contains(",waiting"), "{}", text);
    assert!(!text.contains("ben@"), "{}", text);
    s.ask(&s.token, "DELETE", Value::Null).await.expect(202);
    assert!(list(boss, "?absence=true").await.is_empty());

    let export = async |customer| {
        let mut out = Vec::new();
        export_customer(s.w.auth.db(), customer, &mut out)
            .await
            .unwrap();
        serde_json::from_slice::<Value>(&out).unwrap()["automatic_replies"].clone()
    };
    assert_eq!(export(s.customer).await[0]["text"], "Back soon");
    assert_eq!(export(other).await, json!([]));
}

/// The customer hears of it, and neither the log nor the entries say where somebody is.
#[tokio::test]
#[ignore = "needs services"]
async fn the_provider_is_named() {
    let s = Scene::new().await;
    s.w.deliver().await;
    s.set(away_with(json!({"text": "In Goa until May"}))).await;
    s.ask(&s.token, "DELETE", Value::Null).await.expect(202);
    assert!(s.w.deliver().await.is_empty(), "they did it themselves");
    let boss = platform(&s.w).await;
    s.w.deliver().await;
    let body = away_with(json!({"text": "In Goa until May", "replace_filters": true}));
    s.ask(&boss, "PUT", body).await.expect(202);
    let mails = s.w.deliver().await;
    assert_eq!(mails.len(), 1);
    assert!(mails[0].text.contains(ANNA));
    assert!(mails[0].text.contains("the operator of the platform"));
    assert!(mails[0].text.contains(&format!("/mailboxes/{}", s.anna)));
    assert!(!mails[0].text.contains("Goa"));
    // As the portal sends it: whole days in India, and the end is midnight after the last one.
    let days: Vec<String> = sqlx::query_scalar(
        "SELECT to_char(now() AT TIME ZONE 'Asia/Kolkata' + make_interval(days => n),
                        'YYYY-MM-DD\"T00:00:00+05:30\"') FROM generate_series(4, 10, 6) n
         UNION ALL
         SELECT to_char(now() AT TIME ZONE 'Asia/Kolkata' + make_interval(days => n),
                        'FMDD Mon YYYY') FROM generate_series(4, 9, 5) n",
    )
    .fetch_all(&s.w.root)
    .await
    .unwrap();
    let body = json!({"subject": "Away", "text": "x", "starts_at": days[0], "ends_at": days[1]});
    s.ask(&boss, "PUT", body).await.expect(202);
    let mails = s.w.deliver().await;
    let says = format!("First day: {}\nLast day: {}\n", days[2], days[3]);
    assert!(mails[0].text.contains(&says), "{}", mails[0].text);
    s.ask(&boss, "DELETE", Value::Null).await.expect(202);
    assert_eq!(s.w.deliver().await.len(), 1);
    let entries: Vec<String> = sqlx::query_scalar("SELECT t::text FROM audit.audit_logs t")
        .fetch_all(&s.w.root)
        .await
        .unwrap();
    let entries = entries.join("\n");
    assert_eq!(entries.matches("mailbox.absence_set").count(), 3);
    assert!(!entries.contains("Goa") && !entries.contains("\"Away\""));
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_text_goes_after_thirty_days() {
    let s = Scene::new().await;
    let db = Db::new(s.w.app.clone());
    let age = async |days: i32| {
        let sql = format!(
            "UPDATE mail.mailbox_absences SET ended_at = now() - interval '{days} days'
             WHERE NOT enabled"
        );
        s.w.sql_with(sql).await;
        forget_old(&db).await.unwrap();
        s.read().await
    };
    s.set(away()).await;
    s.work().await;
    assert_ne!(age(60).await, Value::Null, "it is on");
    s.ask(&s.token, "DELETE", Value::Null).await.expect(202);
    assert_ne!(age(60).await, Value::Null, "still on the server");
    s.work().await;
    assert_ne!(age(29).await, Value::Null);
    assert_eq!(age(31).await, Value::Null);
}

/// The other lanes do not touch it.
#[tokio::test]
#[ignore = "needs services"]
async fn a_new_account_gets_it_again() {
    let s = Scene::new().await;
    s.set(away()).await;
    s.work().await;
    s.w.replies.boxes.lock().unwrap().clear();
    s.w.sql(
        "UPDATE mail.mailboxes SET status = 'provisioning', engine_id = NULL
         WHERE local_part = 'anna'",
    )
    .await;
    s.later().await;
    let id = s.account();
    sqlx::query(
        "UPDATE mail.mailboxes SET status = 'active', engine_id = $1 WHERE local_part = 'anna'",
    )
    .bind(&id)
    .execute(&s.w.root)
    .await
    .unwrap();
    assert!(!s.w.mailbox_worker().run_once(Lane::Urgent).await.unwrap());
    s.work().await;
    assert!(s.is_on());
}
