//! Brings the automatic replies onto the mail server and off it again. Every step can be
//! repeated: what is about to happen is written down before the server is asked.

use std::{sync::Arc, time::Duration};

use resellermail_audit::{Action, Event};
use resellermail_core::CustomerId;
use resellermail_mail_engine::{
    AbsenceError, AbsenceNow, AbsenceReply, Absences, AccountRef, MailEngine, MailError,
};
use resellermail_nodes::Failure;
use resellermail_rbac::{Db, SystemTx, Tenant};
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use super::{AbsenceEnd, AbsenceState};

/// Another worker takes over after this time. Longer than any step.
const LEASE_SECONDS: f64 = 120.0;
const STEP_TIMEOUT: Duration = Duration::from_secs(90);
/// How soon it is noticed that the owner has turned the reply off, or a filter.
const LOOK_AGAIN: f64 = 600.0;
/// Before the first day only filters can change.
const LOOK_BEFORE: f64 = 3600.0;
/// So often in a row it goes wrong before it is called failed. A restart of the server is not.
const FAILURES: i32 = 3;

/// What the platform wants, and what it knows from the last visits.
#[derive(Clone, Debug)]
struct Wanted {
    enabled: bool,
    reply: AbsenceReply,
    replace_filters: bool,
    /// The server had this version of it.
    applied: bool,
    on_server: bool,
    careful: bool,
    rested: Option<String>,
    /// The mailbox may send, and nobody has suspended it.
    answers: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Step {
    /// The server has what it should have.
    Leave(AbsenceState),
    /// Not now: the time may be wrong, or the mailbox is suspended.
    Wait,
    /// It is over, and nothing of it is on the server.
    Ended(Option<AbsenceEnd>),
    /// Take it off the server and give filters back. Then it is over, or it goes on without.
    TakeOff(Then),
    /// The owner has written something else in the webmail.
    Adopt,
    /// Filters with this name are switched off by it.
    Put { over: Option<String> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Then {
    /// By whom; `None` if that is written down already.
    Ended(Option<AbsenceEnd>),
    Still(AbsenceState),
}

/// Whether there is anything to ask the server about.
const fn is_over(row: &Wanted) -> bool {
    !row.enabled && !row.on_server
}

fn decide(row: &Wanted, now: OffsetDateTime, time_is_sure: bool, seen: &AbsenceNow) -> Step {
    let same = seen.reply == row.reply;
    if !row.enabled {
        // After a restore there may be something newer. That is not ours to take off.
        return if is_over(row) || (row.careful && !(seen.on && same)) {
            Step::Ended(None)
        } else {
            Step::TakeOff(Then::Ended(None))
        };
    }
    let had_it = row.on_server && (row.applied || row.careful);
    // Before the end: the owner may have chosen a later one.
    if had_it && seen.on && !same {
        return Step::Adopt;
    }
    if row.reply.ends_at.is_some_and(|end| end <= now) {
        // The server knows the last day itself, so nobody is answered meanwhile.
        return if !time_is_sure {
            Step::Wait
        } else if row.on_server {
            Step::TakeOff(Then::Ended(Some(AbsenceEnd::Date)))
        } else {
            Step::Ended(Some(AbsenceEnd::Date))
        };
    }
    let foreign = seen.filters.as_ref().filter(|own| !own.with_reply);
    if row.reply.starts_at.is_some_and(|start| start > now) {
        return if row.on_server {
            Step::TakeOff(Then::Still(AbsenceState::Waiting))
        } else if foreign.is_some() && !row.replace_filters {
            Step::Leave(AbsenceState::OwnFilters)
        } else {
            Step::Leave(AbsenceState::Waiting)
        };
    }
    if !seen.on && (had_it || (row.careful && same)) {
        return Step::TakeOff(Then::Ended(Some(AbsenceEnd::Owner)));
    }
    // It was put there with a permission that has been taken back since.
    if row.on_server && row.rested.is_some() && !row.replace_filters {
        return Step::TakeOff(Then::Still(AbsenceState::OwnFilters));
    }
    if seen.on && same {
        return Step::Leave(AbsenceState::On);
    }
    if foreign.is_some() && !row.replace_filters {
        return Step::Leave(AbsenceState::OwnFilters);
    }
    if !row.answers {
        return Step::Wait;
    }
    Step::Put {
        over: seen.filters.as_ref().map(|own| own.name.clone()),
    }
}

/// The automatic replies of one mail server.
#[derive(Clone)]
pub struct AbsenceWorker {
    db: Db,
    engine: Arc<dyn MailEngine>,
    /// `None`: the server was set up before there were automatic replies.
    replies: Option<Arc<dyn Absences>>,
    node: Arc<str>,
}

#[derive(Debug, thiserror::Error)]
enum StepError {
    #[error(transparent)]
    Server(#[from] AbsenceError),
    #[error("there is no key for automatic replies on this mail server (docs/10)")]
    NoKey,
    #[error("the mail server did not keep the reply")]
    NotKept,
    /// Somebody has changed it meanwhile, or the domain has moved. The next visit sees that.
    #[error("overtaken by a change")]
    Overtaken,
    #[error("no result in time")]
    Timeout,
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
}

impl From<MailError> for StepError {
    fn from(error: MailError) -> Self {
        Self::Server(error.into())
    }
}

impl StepError {
    fn kind(&self) -> &'static str {
        match self {
            Self::Server(AbsenceError::Exchange(_)) => "exchange_on",
            Self::Server(AbsenceError::Mail(error)) => Failure::from(error).as_str(),
            Self::NoKey => "no_key",
            Self::NotKept => "not_kept",
            Self::Overtaken => "overtaken",
            Self::Timeout => "timeout",
            Self::Database(_) => "internal",
        }
    }
}

struct Claimed {
    id: Uuid,
    customer: Uuid,
    account: AccountRef,
    wanted: Wanted,
    state: String,
    revision: i64,
    failures: i16,
    /// By the clock of the database, which has checked it.
    now: OffsetDateTime,
    time_is_sure: bool,
    next_run_at: Option<OffsetDateTime>,
    leased_until: OffsetDateTime,
}

/// What is written down at the end of a visit.
struct Done {
    state: AbsenceState,
    ended_by: Option<AbsenceEnd>,
    on_server: bool,
    rested: Option<String>,
    /// `None`: nothing is left to do.
    next: Option<f64>,
}

impl AbsenceWorker {
    pub fn new(
        db: Db,
        engine: Arc<dyn MailEngine>,
        replies: Option<Arc<dyn Absences>>,
        node: &str,
    ) -> Self {
        Self {
            db,
            engine,
            replies,
            node: node.into(),
        }
    }

    /// Whether Exchange is off at the server, as it has to be. `None`: no key, or no answer.
    pub async fn is_closed(&self) -> Option<bool> {
        match self.replies.as_ref()?.closed().await {
            Ok(()) => Some(true),
            Err(error @ AbsenceError::Exchange(_)) => {
                tracing::error!(mail_node = &*self.node, %error, "automatic replies stand still");
                Some(false)
            }
            Err(AbsenceError::Mail(_)) => None,
        }
    }

    /// Does what is due first. `false` if there is nothing. `Err` means that the result could
    /// not be stored; the work comes back.
    pub async fn run_once(&self) -> Result<bool, sqlx::Error> {
        let Some(claimed) = self.claim().await? else {
            return Ok(false);
        };
        let step = tokio::time::timeout(STEP_TIMEOUT, self.step(&claimed));
        let result = step.await.unwrap_or(Err(StepError::Timeout));
        let error = match result {
            Ok(()) => return Ok(true),
            Err(StepError::Overtaken) => {
                self.release(&claimed).await?;
                return Ok(true);
            }
            Err(error) => error,
        };
        tracing::warn!(mailbox_id = %claimed.id, %error, failures = claimed.failures + 1,
            "an automatic reply could not be brought into order");
        self.failed(&claimed, &error).await?;
        Ok(true)
    }

    async fn claim(&self) -> Result<Option<Claimed>, sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        // Not while the mailbox itself is worked on: it may be about to get another address or
        // account, or to be blocked.
        let row = sqlx::query!(
            r#"WITH due AS (
                 SELECT a.mailbox_id FROM mail.mailbox_absences a
                 JOIN mail.mailboxes m ON m.id = a.mailbox_id
                 JOIN mail.domains d ON d.id = m.domain_id
                 JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
                 WHERE n.name = $1 AND a.next_run_at <= now()
                   AND (a.leased_until IS NULL OR a.leased_until <= now())
                   AND m.status = 'active' AND m.engine_id IS NOT NULL AND NOT m.server_work
                   AND (m.leased_until IS NULL OR m.leased_until <= now())
                   AND d.status = 'active' AND d.moving_since IS NULL
                 ORDER BY a.next_run_at LIMIT 1 FOR UPDATE OF a SKIP LOCKED
             ), claimed AS (
                 UPDATE mail.mailbox_absences a
                 SET leased_until = now() + make_interval(secs => $2)
                 FROM due WHERE a.mailbox_id = due.mailbox_id RETURNING a.*
             )
             SELECT a.mailbox_id AS "mailbox_id!", a.customer_id AS "customer_id!",
                 a.enabled AS "enabled!", a.subject AS "subject!", a.body AS "body!", a.starts_at,
                 a.ends_at, a.replace_filters AS "replace_filters!", a.state AS "state!",
                 a.revision AS "revision!", a.applied_revision = a.revision AS "applied!",
                 a.on_server AS "on_server!", a.careful AS "careful!", a.rested_filter,
                 a.failures AS "failures!", a.next_run_at, a.leased_until AS "leased_until!",
                 v.address AS "address!", m.engine_id AS "engine_id!",
                 ARRAY(SELECT DISTINCT n.local_part || '@' || d.name FROM mail.former_names n
                       JOIN mail.domains d ON d.id = m.domain_id
                       WHERE n.mailbox_id = m.id AND NOT n.alias) AS "former!",
                 v.access = 'full' AND m.allow_sending AND m.state = 'active'
                     AND NOT v.domain_suspended AS "answers!",
                 now() AS "now!", infrastructure.time_is_sure() AS "time_is_sure!"
             FROM claimed a JOIN mail.mailboxes m ON m.id = a.mailbox_id
             JOIN mail.mailbox_details v ON v.id = m.id"#,
            &*self.node,
            LEASE_SECONDS
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(row.map(|row| Claimed {
            id: row.mailbox_id,
            customer: row.customer_id,
            account: AccountRef {
                id: row.engine_id,
                address: row.address,
                mailbox: Some(row.mailbox_id),
                former: row.former,
            },
            wanted: Wanted {
                enabled: row.enabled,
                reply: AbsenceReply {
                    subject: row.subject,
                    text: row.body,
                    starts_at: row.starts_at,
                    ends_at: row.ends_at,
                },
                replace_filters: row.replace_filters,
                applied: row.applied,
                on_server: row.on_server,
                careful: row.careful,
                rested: row.rested_filter,
                answers: row.answers,
            },
            state: row.state,
            revision: row.revision,
            failures: row.failures,
            now: row.now,
            time_is_sure: row.time_is_sure,
            next_run_at: row.next_run_at,
            leased_until: row.leased_until,
        }))
    }

    async fn step(&self, claimed: &Claimed) -> Result<(), StepError> {
        let row = &claimed.wanted;
        if is_over(row) {
            return self.settle(claimed, None).await;
        }
        let replies = self.replies.as_ref().ok_or(StepError::NoKey)?;
        // That key cannot see whose mailbox a number is.
        self.engine.check_account(&claimed.account).await?;
        let id = claimed.account.id.as_str();
        let seen = replies.look(id).await?;
        match decide(row, claimed.now, claimed.time_is_sure, &seen) {
            Step::Leave(state) => {
                let on = state == AbsenceState::On;
                let rested = row.rested.clone().filter(|_| on);
                self.keep(claimed, state, on, rested).await
            }
            Step::Wait => self.wait(claimed).await,
            Step::Ended(by) => self.settle(claimed, by).await,
            Step::Adopt => self.adopt(claimed, &seen.reply).await,
            Step::TakeOff(then) => {
                replies.end(id, row.rested.as_deref()).await?;
                match then {
                    Then::Ended(by) => self.settle(claimed, by).await,
                    Then::Still(state) => self.keep(claimed, state, false, None).await,
                }
            }
            Step::Put { over } => {
                let rested = over.clone().or_else(|| row.rested.clone());
                self.before(claimed, rested.as_deref()).await?;
                replies.put(id, &seen, &row.reply).await?;
                self.after(claimed, &**replies, &seen, rested).await
            }
        }
    }

    /// Looks at what the server has made of it.
    async fn after(
        &self,
        claimed: &Claimed,
        replies: &dyn Absences,
        before: &AbsenceNow,
        rested: Option<String>,
    ) -> Result<(), StepError> {
        let id = claimed.account.id.as_str();
        let seen = replies.look(id).await?;
        if !seen.on || seen.reply != claimed.wanted.reply {
            return Err(StepError::NotKept);
        }
        // Filters that run it themselves go on, and are not to be switched on again at the end.
        if seen.filters.is_some() {
            return self.keep(claimed, AbsenceState::On, true, None).await;
        }
        if before.filters.is_some() && !claimed.wanted.replace_filters {
            replies.end(id, rested.as_deref()).await?;
            return self
                .keep(claimed, AbsenceState::OwnFilters, false, None)
                .await;
        }
        self.keep(claimed, AbsenceState::On, true, rested).await
    }

    /// A transaction for a result, if the domain is still on this server. Until its end nobody
    /// can move it.
    async fn here(&self, claimed: &Claimed) -> Result<SystemTx, StepError> {
        let mut tx = self.db.begin_system().await?;
        let found = sqlx::query_scalar!(
            "SELECT d.id FROM mail.domains d
             JOIN mail.mailboxes m ON m.domain_id = d.id
             JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
             WHERE m.id = $1 AND n.name = $2 AND m.engine_id = $3 FOR SHARE OF d",
            claimed.id,
            &*self.node,
            claimed.account.id
        )
        .fetch_optional(tx.conn())
        .await?;
        found.map(|_| tx).ok_or(StepError::Overtaken)
    }

    /// Written before the server gets it: whoever goes on after a crash then knows that it may
    /// be there, and which filters to give back.
    async fn before(&self, claimed: &Claimed, rested: Option<&str>) -> Result<(), StepError> {
        let mut tx = self.here(claimed).await?;
        let stored = sqlx::query!(
            "UPDATE mail.mailbox_absences
             SET on_server = true, applied_revision = 0, rested_filter = $4, careful = false
             WHERE mailbox_id = $1 AND leased_until = $2 AND revision = $3 AND enabled",
            claimed.id,
            claimed.leased_until,
            claimed.revision,
            rested
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
        if stored == 0 {
            return Err(StepError::Overtaken);
        }
        Ok(tx.commit().await?)
    }

    async fn keep(
        &self,
        claimed: &Claimed,
        state: AbsenceState,
        on_server: bool,
        rested: Option<String>,
    ) -> Result<(), StepError> {
        let pause = if state == AbsenceState::Waiting {
            LOOK_BEFORE
        } else {
            LOOK_AGAIN
        };
        let done = Done {
            state,
            ended_by: None,
            on_server,
            rested,
            next: Some(pause),
        };
        self.store(claimed, done).await
    }

    /// The name of the filters stays: a restored server may need it once more.
    async fn settle(&self, claimed: &Claimed, by: Option<AbsenceEnd>) -> Result<(), StepError> {
        let done = Done {
            state: AbsenceState::Ended,
            ended_by: by,
            on_server: false,
            rested: claimed.wanted.rested.clone(),
            next: None,
        };
        self.store(claimed, done).await
    }

    async fn store(&self, claimed: &Claimed, done: Done) -> Result<(), StepError> {
        let mut tx = self.here(claimed).await?;
        // Not later than the next thing that happens by date.
        let stored = sqlx::query!(
            "UPDATE mail.mailbox_absences SET
                 state = $4, enabled = $4 <> 'ended',
                 ended_at = CASE WHEN $4 = 'ended' THEN coalesce(ended_at, now()) END,
                 ended_by = CASE WHEN $4 = 'ended' THEN coalesce(ended_by, $5) END,
                 on_server = $6, rested_filter = $7, careful = false,
                 applied_revision = revision, leased_until = NULL, failures = 0,
                 last_error = NULL,
                 next_run_at = CASE
                     WHEN next_run_at IS DISTINCT FROM $8 THEN next_run_at
                     WHEN $9::float8 IS NULL THEN NULL
                     ELSE least(now() + make_interval(secs => $9),
                                CASE WHEN starts_at > now() THEN starts_at END,
                                CASE WHEN ends_at > now() THEN ends_at END) END
             WHERE mailbox_id = $1 AND leased_until = $2 AND revision = $3",
            claimed.id,
            claimed.leased_until,
            claimed.revision,
            done.state.as_str(),
            done.ended_by.map(AbsenceEnd::as_str),
            done.on_server,
            done.rested,
            claimed.next_run_at,
            done.next
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
        if stored == 0 {
            return Err(StepError::Overtaken);
        }
        if let (true, Some(by)) = (claimed.wanted.enabled, done.ended_by) {
            let event = Event {
                action: Action::MailboxAbsenceEnded,
                actor: None,
                resource: ("mailbox", claimed.id),
                tenant: Tenant::Customer(CustomerId::from_uuid(claimed.customer)),
                client: None,
                detail: json!({"address": claimed.account.address, "by": by.as_str()}),
            };
            resellermail_audit::record(tx.conn(), event).await?;
        }
        tx.commit().await?;
        if claimed.state != done.state.as_str() {
            tracing::info!(mailbox_id = %claimed.id, state = done.state.as_str(),
                "automatic reply");
        }
        Ok(())
    }

    /// What the owner has written holds from now on, also the last day.
    async fn adopt(&self, claimed: &Claimed, reply: &AbsenceReply) -> Result<(), StepError> {
        let mut tx = self.here(claimed).await?;
        let stored = sqlx::query!(
            "UPDATE mail.mailbox_absences
             SET subject = $4, body = $5, starts_at = $6, ends_at = $7, careful = false,
                 applied_revision = revision, leased_until = NULL, next_run_at = now()
             WHERE mailbox_id = $1 AND leased_until = $2 AND revision = $3",
            claimed.id,
            claimed.leased_until,
            claimed.revision,
            reply.subject,
            reply.text,
            reply.starts_at,
            reply.ends_at
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
        if stored == 0 {
            return Err(StepError::Overtaken);
        }
        tx.commit().await?;
        tracing::info!(mailbox_id = %claimed.id, "the owner has changed the automatic reply");
        Ok(())
    }

    /// Everything stays as it is.
    async fn wait(&self, claimed: &Claimed) -> Result<(), StepError> {
        let mut tx = self.here(claimed).await?;
        sqlx::query!(
            "UPDATE mail.mailbox_absences SET leased_until = NULL, failures = 0, last_error = NULL,
                 next_run_at = CASE WHEN next_run_at IS DISTINCT FROM $3 THEN next_run_at
                                    ELSE now() + make_interval(secs => $4) END
             WHERE mailbox_id = $1 AND leased_until = $2",
            claimed.id,
            claimed.leased_until,
            claimed.next_run_at,
            LOOK_AGAIN
        )
        .execute(tx.conn())
        .await?;
        Ok(tx.commit().await?)
    }

    async fn release(&self, claimed: &Claimed) -> Result<(), sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        sqlx::query!(
            "UPDATE mail.mailbox_absences SET leased_until = NULL
             WHERE mailbox_id = $1 AND leased_until = $2",
            claimed.id,
            claimed.leased_until
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await
    }

    /// 10 s, 20 s, ... up to an hour. One that is on stays so: only the look has failed.
    async fn failed(&self, claimed: &Claimed, error: &StepError) -> Result<(), sqlx::Error> {
        let pause = f64::from(10 << i32::from(claimed.failures.clamp(0, 9))).min(LOOK_BEFORE);
        let mut tx = self.db.begin_system().await?;
        sqlx::query!(
            "UPDATE mail.mailbox_absences SET
                 leased_until = NULL, failures = least(failures + 1, 1000), last_error = $3,
                 state = CASE WHEN enabled AND revision = $6 AND failures + 1 >= $5
                                  AND (applied_revision <> revision
                                       OR (state = 'waiting' AND coalesce(starts_at, now()) <= now()))
                              THEN 'failed' ELSE state END,
                 next_run_at = CASE WHEN next_run_at IS DISTINCT FROM $4 THEN next_run_at
                                    ELSE now() + make_interval(secs => $7) END
             WHERE mailbox_id = $1 AND leased_until = $2",
            claimed.id,
            claimed.leased_until,
            error.kind(),
            claimed.next_run_at,
            FAILURES,
            claimed.revision,
            pause
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await
    }
}

#[cfg(test)]
mod tests {
    use resellermail_mail_engine::Filters;

    use super::*;

    const NOW: OffsetDateTime = OffsetDateTime::UNIX_EPOCH;
    const DAY: time::Duration = time::Duration::DAY;

    fn reply() -> AbsenceReply {
        AbsenceReply {
            subject: "Away".into(),
            text: "Back soon".into(),
            starts_at: Some(NOW - DAY),
            ends_at: Some(NOW + DAY),
        }
    }

    /// Set, and never on the server.
    fn fresh() -> Wanted {
        Wanted {
            enabled: true,
            reply: reply(),
            replace_filters: false,
            applied: false,
            on_server: false,
            careful: false,
            rested: None,
            answers: true,
        }
    }

    fn running() -> Wanted {
        Wanted {
            applied: true,
            on_server: true,
            ..fresh()
        }
    }

    fn nothing() -> AbsenceNow {
        AbsenceNow {
            state: "s".into(),
            on: false,
            reply: AbsenceReply {
                subject: String::new(),
                text: String::new(),
                starts_at: None,
                ends_at: None,
            },
            filters: None,
        }
    }

    fn ours(on: bool) -> AbsenceNow {
        AbsenceNow {
            on,
            reply: reply(),
            ..nothing()
        }
    }

    fn filters(with_reply: bool) -> Option<Filters> {
        Some(Filters {
            name: "mine".into(),
            with_reply,
        })
    }

    fn now(row: &Wanted, seen: &AbsenceNow) -> Step {
        decide(row, NOW, true, seen)
    }

    const PUT: Step = Step::Put { over: None };
    const BY_OWNER: Step = Step::TakeOff(Then::Ended(Some(AbsenceEnd::Owner)));
    const BY_DATE: Step = Step::TakeOff(Then::Ended(Some(AbsenceEnd::Date)));

    #[test]
    fn it_begins_at_its_first_day_and_ends_after_its_last() {
        let mut row = fresh();
        assert_eq!(now(&row, &nothing()), PUT);
        assert_eq!(now(&row, &ours(true)), Step::Leave(AbsenceState::On));
        row.reply.starts_at = Some(NOW + DAY);
        row.reply.ends_at = Some(NOW + DAY * 2);
        assert_eq!(now(&row, &nothing()), Step::Leave(AbsenceState::Waiting));
        row.reply.ends_at = Some(NOW);
        row.reply.starts_at = None;
        let done = Step::Ended(Some(AbsenceEnd::Date));
        assert_eq!(now(&row, &nothing()), done);

        let mut row = running();
        row.reply.ends_at = Some(NOW);
        let mut seen = ours(true);
        seen.reply = row.reply.clone();
        assert_eq!(now(&row, &seen), BY_DATE);
        // Cut off after the server and before the note: the date still says who it was.
        seen.on = false;
        assert_eq!(now(&row, &seen), BY_DATE);
        // Not by a clock that may be wrong.
        assert_eq!(decide(&row, NOW, false, &seen), Step::Wait);
    }

    #[test]
    fn the_owner_has_the_last_word() {
        assert_eq!(now(&running(), &ours(false)), BY_OWNER);
        // Cut off in between: it was never there.
        let unsure = Wanted {
            applied: false,
            ..running()
        };
        assert_eq!(now(&unsure, &ours(false)), PUT);
        // What is written there holds, also a later end.
        let mut seen = ours(true);
        seen.reply.ends_at = Some(NOW + DAY * 9);
        assert_eq!(now(&running(), &seen), Step::Adopt);
        let mut last = running();
        last.reply.ends_at = Some(NOW - DAY);
        assert_eq!(now(&last, &seen), Step::Adopt);
        // But a change here that the server does not have yet is newer.
        assert_eq!(now(&unsure, &seen), PUT);
        // One that the owner had before is replaced.
        assert_eq!(now(&fresh(), &seen), PUT);
    }

    #[test]
    fn filters_of_the_owner_only_rest_with_permission() {
        let with = |with_reply| AbsenceNow {
            filters: filters(with_reply),
            ..nothing()
        };
        let over = Step::Put {
            over: Some("mine".into()),
        };
        let mut row = fresh();
        assert_eq!(
            now(&row, &with(false)),
            Step::Leave(AbsenceState::OwnFilters)
        );
        assert_eq!(now(&row, &with(true)), over);
        row.replace_filters = true;
        assert_eq!(now(&row, &with(false)), over);
        row.replace_filters = false;
        row.reply.starts_at = Some(NOW + DAY / 2);
        assert_eq!(
            now(&row, &with(false)),
            Step::Leave(AbsenceState::OwnFilters)
        );

        // The permission is taken back while they rest.
        let row = Wanted {
            applied: false,
            rested: Some("mine".into()),
            ..running()
        };
        let back = Step::TakeOff(Then::Still(AbsenceState::OwnFilters));
        assert_eq!(now(&row, &ours(true)), back);
        // The owner has switched to filters: the reply is off.
        let seen = AbsenceNow {
            filters: filters(false),
            ..ours(false)
        };
        assert_eq!(now(&running(), &seen), BY_OWNER);
    }

    #[test]
    fn who_ends_or_delays_it_here_finds_it_off() {
        let ended = Wanted {
            enabled: false,
            applied: false,
            ..running()
        };
        let off = Step::TakeOff(Then::Ended(None));
        assert_eq!(now(&ended, &ours(true)), off);
        assert_eq!(now(&ended, &ours(false)), off);
        let mut later = Wanted {
            applied: false,
            ..running()
        };
        later.reply.starts_at = Some(NOW + DAY / 2);
        let wait = Step::TakeOff(Then::Still(AbsenceState::Waiting));
        assert_eq!(now(&later, &ours(true)), wait);
    }

    #[test]
    fn nothing_new_for_a_suspended_mailbox() {
        let row = Wanted {
            answers: false,
            ..fresh()
        };
        assert_eq!(now(&row, &nothing()), Step::Wait);
        let row = Wanted {
            answers: false,
            ..running()
        };
        assert_eq!(now(&row, &ours(true)), Step::Leave(AbsenceState::On));
    }

    #[test]
    fn after_a_restore() {
        // Only the mail server: it has lost the reply.
        let lost = Wanted {
            applied: false,
            ..running()
        };
        assert_eq!(now(&lost, &nothing()), PUT);
        // The platform has forgotten that it was on, and that the owner turned it off.
        let forgot = Wanted {
            careful: true,
            ..fresh()
        };
        assert_eq!(now(&forgot, &ours(false)), BY_OWNER);
        assert_eq!(now(&forgot, &nothing()), PUT);
        // It has forgotten another text that was set since.
        let older = Wanted {
            careful: true,
            ..lost
        };
        let mut seen = ours(true);
        seen.reply.text = "newer".into();
        assert_eq!(now(&older, &seen), Step::Adopt);
        // One that has ended may be on again, but the owner may also have set one since.
        let ended = Wanted {
            enabled: false,
            careful: true,
            ..running()
        };
        assert_eq!(now(&ended, &ours(true)), Step::TakeOff(Then::Ended(None)));
        assert_eq!(now(&ended, &seen), Step::Ended(None));
        assert_eq!(now(&ended, &nothing()), Step::Ended(None));
    }
}
