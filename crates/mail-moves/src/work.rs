//! The workflow. One step per claim; whatever a step stores, it stores under its
//! lease, so somebody who lost it changes nothing any more.

use std::{collections::VecDeque, sync::Arc, time::Duration};

use resellermail_audit::Action;
use resellermail_config::Portals;
use resellermail_crypto::Sealer;
use resellermail_mail_engine::{
    AccountAccess, AccountSettings, AccountUses, CopyStep, EngineDomainId, MailError, MoveItem,
    MoveJob, MoveWhat, Mover, Movers, Progress, Unconfirmed,
};
use resellermail_nodes::Failure;
use resellermail_notifications::QueueError;
use resellermail_rbac::{Db, SystemTx};
use serde_json::json;
use time::OffsetDateTime;
use tokio::{task::JoinSet, time::Instant};
use uuid::Uuid;

use crate::{
    CLOSED_MINUTES, SILENCE_SECONDS,
    change::{self, Cancel, Opening},
    emails::{Emails, Notice, tell},
    view::Compared,
};

/// Longer than any single request to a mail server, so that nobody else copies
/// into a mailbox while the last request of a killed process still runs there.
const LEASE_SECONDS: f64 = 180.0;
const CALL_TIMEOUT: Duration = Duration::from_secs(600);
/// The domain is closed so long after the announced time at the latest.
const LATE_MINUTES: i32 = 30;
/// The last round before the domain is closed must not be older.
const FRESH_HOURS: i32 = 2;
const SOON: Duration = Duration::from_secs(3);
const HOUR: f64 = 3600.0;

/// How patient the worker is. Tests are not.
#[derive(Clone, Copy, Debug)]
pub struct Pace {
    /// After this time a step makes room for others and goes on later.
    pub slice: Duration,
    pub heartbeat: Duration,
    /// Mailboxes of one domain at the same time.
    pub mailboxes: usize,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            slice: Duration::from_secs(300),
            heartbeat: Duration::from_secs(45),
            mailboxes: 4,
        }
    }
}

const REFUSED_MESSAGE: &str = "refused_message";

#[derive(Debug, thiserror::Error)]
enum StepError {
    #[error(transparent)]
    Mail(#[from] MailError),
    #[error("no result in time")]
    Timeout,
    /// Stored as it is.
    #[error("{0}")]
    Why(&'static str),
    /// The new server does not accept the message with this ID at the source.
    #[error("message {0} is refused")]
    Refused(String),
    /// Cancelled, or somebody else works on it.
    #[error("the lease is lost")]
    Lost,
    #[error(transparent)]
    Queue(#[from] QueueError),
}

impl From<sqlx::Error> for StepError {
    fn from(error: sqlx::Error) -> Self {
        Self::Queue(error.into())
    }
}

impl StepError {
    fn kind(&self) -> &'static str {
        match self {
            Self::Refused(_) => REFUSED_MESSAGE,
            Self::Mail(error) => Failure::from(error).as_str(),
            Self::Timeout => "timeout",
            Self::Why(why) => why,
            Self::Lost | Self::Queue(_) => "internal",
        }
    }

    /// 10 s, 20 s, 40 s, ... While people wait, never long.
    fn pause(&self, failures: i16, status: &str) -> Duration {
        let longest = match status {
            // Not yet: nothing is wrong.
            _ if matches!(self, Self::Mail(MailError::Busy)) => 60,
            "closing" => 60,
            "redirecting" => 300,
            _ => 3600,
        };
        let pause = (10_u64 << failures.clamp(0, 9)).min(longest);
        // The request may still run on the server.
        Duration::from_secs(if self.cut_off() {
            pause.max(120)
        } else {
            pause
        })
    }

    /// A mail server may have done something nevertheless.
    const fn cut_off(&self) -> bool {
        matches!(self, Self::Timeout | Self::Mail(MailError::Unavailable(_)))
    }
}

/// The new server never accepts a certain message. The answer to a copy names it
/// as `Email ID: reason`.
fn refused(result: Result<CopyStep, StepError>) -> Result<CopyStep, StepError> {
    if let Err(StepError::Mail(MailError::InvalidInput { message, .. })) = &result
        && let Some((id, _)) = message
            .strip_prefix("Email ")
            .and_then(|rest| rest.split_once(':'))
        && !id.is_empty()
        && id.chars().all(|c| c.is_ascii_alphanumeric())
    {
        return Err(StepError::Refused(id.to_owned()));
    }
    result
}

/// When to come back.
#[derive(Clone, Copy, Debug)]
enum Next {
    Now,
    In(Duration),
    At(OffsetDateTime),
}

struct Claimed {
    id: Uuid,
    lease: Uuid,
    status: String,
    domain_id: Uuid,
    customer_id: Uuid,
    domain: String,
    domain_status: String,
    suspended: bool,
    source: String,
    target: String,
    target_active: bool,
    source_engine_id: Option<String>,
    target_engine_id: Option<String>,
    round_started_at: Option<OffsetDateTime>,
    redirected_at: Option<OffsetDateTime>,
    clean_at: Option<OffsetDateTime>,
    /// Negative after the announced time.
    seconds_left: f64,
    /// The copy is complete and not too old.
    fresh: bool,
    late: bool,
    closed_too_long: bool,
    may_clean: bool,
    failures: i16,
    /// The work before this was cut off.
    unconfirmed: Unconfirmed,
    next_run_at: OffsetDateTime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Round {
    /// While people work.
    Copy,
    /// The domain is closed: everything has to be the same.
    Close,
    /// After the redirection: the same, and then never copied again.
    Last,
}

struct Item {
    of: MoveItem,
    progress: Progress,
    prepared: bool,
    copied: bool,
    compared: bool,
    finished: bool,
}

impl Item {
    const fn is_mailbox(&self) -> bool {
        matches!(self.of.what, MoveWhat::Mailbox(_))
    }
    const fn kind(&self) -> &'static str {
        if self.is_mailbox() {
            "mailbox"
        } else {
            "forwarder"
        }
    }
}

/// How far a round is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Done,
    /// Out of time.
    More,
    /// Cannot move, for this reason.
    Never(&'static str),
}

/// Works on moves. Several loops share one.
#[derive(Clone)]
pub struct Worker {
    db: Db,
    movers: Arc<dyn Movers>,
    emails: Arc<Emails>,
    /// Mail servers in the settings of this process.
    nodes: Arc<[String]>,
    pace: Pace,
    /// This process.
    instance: Uuid,
}

async fn within<T>(call: impl Future<Output = Result<T, MailError>>) -> Result<T, StepError> {
    match tokio::time::timeout(CALL_TIMEOUT, call).await {
        Ok(result) => Ok(result?),
        Err(_) => Err(StepError::Timeout),
    }
}

/// What a killed process may have done already.
fn or_gone(result: Result<(), StepError>) -> Result<(), StepError> {
    match result {
        Err(StepError::Mail(MailError::NotFound)) => Ok(()),
        other => other,
    }
}

impl Worker {
    pub fn new(
        db: Db,
        movers: Arc<dyn Movers>,
        sealer: Sealer,
        portals: Portals,
        nodes: Vec<String>,
        pace: Pace,
    ) -> Self {
        Self {
            db,
            movers,
            emails: Arc::new(Emails { sealer, portals }),
            nodes: nodes.into(),
            pace,
            instance: Uuid::now_v7(),
        }
    }

    // The process -----------------------------------------------------------

    /// Sign of life, and the right to work: `false` while another process has it.
    /// Repeat it well within two minutes.
    pub async fn hold(&self) -> Result<bool, sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        let held = sqlx::query!(
            "INSERT INTO infrastructure.move_worker (instance, seen_at, nodes)
             VALUES ($1, now(), $2)
             ON CONFLICT (single) DO UPDATE
                 SET instance = excluded.instance, seen_at = now(), nodes = excluded.nodes
                 WHERE move_worker.instance IS NULL OR move_worker.instance = $1
                    OR move_worker.seen_at < now() - make_interval(secs => $3)",
            self.instance,
            &*self.nodes,
            SILENCE_SECONDS
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
        tx.commit().await?;
        Ok(held > 0)
    }

    /// The process ends by itself.
    pub async fn leave(&self) -> Result<(), sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        sqlx::query!(
            "UPDATE infrastructure.move_worker SET instance = NULL WHERE instance = $1",
            self.instance
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await
    }

    /// Takes back what a killed process left on the servers. Before anything else.
    pub async fn tidy(&self) -> Result<(), MailError> {
        self.movers.tidy().await
    }

    /// Whether no move needs this process within the next ten minutes.
    pub async fn is_idle(&self) -> Result<bool, sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        let idle = sqlx::query_scalar!(
            r#"SELECT NOT EXISTS (
                   SELECT 1 FROM infrastructure.mail_moves
                   WHERE held_since IS NULL
                     AND (ended_at IS NULL OR (status = 'cancelled' AND clean_at IS NOT NULL))
                     AND (next_run_at <= now() + interval '10 minutes' OR failures > 0
                          OR status IN ('closing', 'redirecting'))) AS "idle!""#
        )
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(idle)
    }

    // One step --------------------------------------------------------------

    /// `false` if nothing is due. `Err` means that the result could not be stored;
    /// the work comes back.
    pub async fn run_once(&self) -> Result<bool, sqlx::Error> {
        let Some(claimed) = self.claim().await? else {
            return Ok(false);
        };
        let claimed = Arc::new(claimed);
        let result = tokio::select! {
            result = self.step(&claimed) => result,
            () = self.lose(&claimed) => Err(StepError::Lost),
        };
        let unconfirmed =
            claimed.unconfirmed.get() || result.as_ref().is_err_and(StepError::cut_off);
        let (next, error) = match result {
            Ok(next) => (next, None),
            Err(StepError::Lost) => {
                tracing::warn!(move_id = %claimed.id, "a move was cancelled or taken over");
                return Ok(true);
            }
            Err(error) => {
                tracing::warn!(move_id = %claimed.id, status = claimed.status, %error,
                    failures = claimed.failures + 1, "step of a move failed");
                let pause = error.pause(claimed.failures, &claimed.status);
                (Next::In(pause), Some(error.kind()))
            }
        };
        self.release(&claimed, next, error, unconfirmed).await?;
        Ok(true)
    }

    async fn claim(&self) -> Result<Option<Claimed>, sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        // The copy of a domain that was deleted after its move goes at once.
        sqlx::query!(
            "UPDATE infrastructure.mail_moves m SET clean_at = now(), next_run_at = now()
             FROM mail.domains d
             WHERE d.id = m.domain_id AND m.status = 'opened' AND d.status = 'deleted'
               AND m.clean_at > now() AND m.held_since IS NULL"
        )
        .execute(tx.conn())
        .await?;
        let claimed = sqlx::query_as!(
            Claimed,
            r#"
            WITH due AS (
                SELECT id FROM infrastructure.mail_moves
                WHERE held_since IS NULL
                  AND (ended_at IS NULL OR (status = 'cancelled' AND clean_at IS NOT NULL))
                  AND next_run_at <= now() AND (leased_until IS NULL OR leased_until <= now())
                -- First where people wait.
                ORDER BY status IN ('closing', 'redirecting') DESC,
                         (status = 'copying' AND close_at <= now()) DESC, next_run_at
                LIMIT 1 FOR UPDATE SKIP LOCKED
            )
            UPDATE infrastructure.mail_moves m
            SET lease_id = $1, leased_until = now() + make_interval(secs => $2),
                unconfirmed = true
            FROM due, mail.domains d, infrastructure.mail_nodes s, infrastructure.mail_nodes t,
                -- While the clock may be wrong, the old copy goes only if a person deleted the
                -- domain. Otherwise it is looked at again in an hour.
                LATERAL (SELECT infrastructure.time_is_sure()
                             OR d.status = 'deleted') allowed (yes)
            WHERE m.id = due.id AND d.id = m.domain_id AND s.id = m.source_node_id
              AND t.id = m.target_node_id
            RETURNING m.id, m.lease_id AS "lease!", m.status, m.domain_id, m.customer_id,
                d.name AS domain, d.status AS domain_status,
                d.suspension_reason IS NOT NULL AS "suspended!", s.name AS source,
                t.name AS target, t.status = 'active' AS "target_active!", m.source_engine_id,
                m.target_engine_id, m.round_started_at, m.redirected_at,
                CASE WHEN allowed.yes THEN m.clean_at
                     ELSE greatest(m.clean_at, now() + interval '1 hour') END AS clean_at,
                extract(epoch FROM m.close_at - now())::float8 AS "seconds_left!",
                coalesce(m.copied_at >= m.close_at - make_interval(hours => $3), false) AS "fresh!",
                m.close_at < now() - make_interval(mins => $4) AS "late!",
                coalesce(m.closed_at < now() - make_interval(mins => $5), false)
                    AS "closed_too_long!",
                coalesce(m.clean_at <= now() AND allowed.yes, false) AS "may_clean!",
                m.failures, old.unconfirmed AS "unconfirmed!", m.next_run_at
            "#,
            Uuid::new_v4(),
            LEASE_SECONDS,
            FRESH_HOURS,
            LATE_MINUTES,
            CLOSED_MINUTES
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(claimed)
    }

    /// Ends when the lease is lost.
    async fn lose(&self, claimed: &Claimed) {
        let mut sure_until = Instant::now() + Duration::from_secs_f64(LEASE_SECONDS);
        loop {
            tokio::time::sleep(self.pace.heartbeat).await;
            match self.begin(claimed).await {
                Ok(tx) => {
                    if tx.commit().await.is_ok() {
                        sure_until = Instant::now() + Duration::from_secs_f64(LEASE_SECONDS);
                    }
                }
                Err(StepError::Lost) => return,
                Err(error) => tracing::warn!(move_id = %claimed.id, %error, "no heartbeat"),
            }
            if Instant::now() + self.pace.heartbeat >= sure_until {
                return;
            }
        }
    }

    /// Every transaction of a step begins here, except those that lock the domain
    /// first; they call [`own`] after that.
    async fn begin(&self, claimed: &Claimed) -> Result<SystemTx, StepError> {
        let mut tx = self.db.begin_system().await?;
        own(&mut tx, claimed).await?;
        Ok(tx)
    }

    async fn release(
        &self,
        claimed: &Claimed,
        next: Next,
        error: Option<&str>,
        unconfirmed: bool,
    ) -> Result<(), sqlx::Error> {
        let (seconds, at) = match next {
            Next::Now => (0.0, None),
            Next::In(pause) => (pause.as_secs_f64(), None),
            Next::At(time) => (0.0, Some(time)),
        };
        let mut tx = self.db.begin_system().await?;
        // A request that came in meanwhile keeps its time.
        sqlx::query!(
            "UPDATE infrastructure.mail_moves SET
                 leased_until = NULL,
                 next_run_at = CASE WHEN next_run_at <> $3 THEN next_run_at
                                    ELSE coalesce($5, now() + make_interval(secs => $4)) END,
                 failures = CASE WHEN $6::text IS NULL THEN 0 ELSE least(failures + 1, 1000) END,
                 last_error = $6, unconfirmed = $7
             WHERE id = $1 AND lease_id = $2",
            claimed.id,
            claimed.lease,
            claimed.next_run_at,
            seconds,
            at,
            error,
            unconfirmed
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await
    }

    async fn step(&self, claimed: &Arc<Claimed>) -> Result<Next, StepError> {
        let before_redirect = matches!(claimed.status.as_str(), "planned" | "copying" | "closing");
        if before_redirect && claimed.domain_status != "active" {
            return self.cancel(claimed, "domain_deleted").await;
        }
        match claimed.status.as_str() {
            "planned" | "copying" if claimed.late => {
                return self.cancel(claimed, "not_ready").await;
            }
            "planned" | "copying" if !claimed.target_active => {
                return Err(StepError::Why("target_not_active"));
            }
            "copying" if claimed.seconds_left <= 0.0 && claimed.fresh => {
                return self.close(claimed).await;
            }
            "closing" => {
                if claimed.closed_too_long {
                    return self.cancel(claimed, "took_too_long").await;
                }
                let mut tx = self.begin(claimed).await?;
                let busy = change::busy(tx.conn(), claimed.domain_id, true).await?;
                tx.commit().await?;
                if busy {
                    return Ok(Next::In(SOON));
                }
            }
            "opened" if claimed.may_clean => self.may_clean(claimed).await?,
            _ => {}
        }

        let source_domain = claimed
            .source_engine_id
            .clone()
            .ok_or(StepError::Why("no_source_domain"))?;
        let job = MoveJob {
            move_id: claimed.id,
            domain_id: claimed.domain_id,
            domain: claimed.domain.clone(),
            source: claimed.source.clone(),
            target: claimed.target.clone(),
            source_domain: EngineDomainId(source_domain),
            target_domain: claimed.target_engine_id.clone().map(EngineDomainId),
            deleted: claimed.domain_status == "deleted",
        };
        let mover: Arc<dyn Mover> = within(self.movers.open(&job)).await?.into();
        let result = match claimed.status.as_str() {
            "planned" => self.prepare(claimed, &*mover).await,
            "copying" => self.copy(claimed, &mover).await,
            "closing" => self.last_copy(claimed, &mover).await,
            "redirecting" => self.redirect(claimed, &mover).await,
            "opened" => self.clean(claimed, &*mover).await,
            "cancelled" => self.take_back(claimed, &*mover).await,
            _ => Err(StepError::Why("internal")),
        };
        // Also when a server refuses the work, it should act on what it has stored
        // before.
        let settled = if result.as_ref().is_err_and(StepError::cut_off) {
            Ok(())
        } else {
            claimed.unconfirmed.settle(within(mover.refresh())).await
        };
        if let Err(error) = within(mover.end()).await {
            tracing::warn!(move_id = %claimed.id, %error, "short-lived keys are left until they expire");
        }
        settled.and(result)
    }

    // The steps, in their order ---------------------------------------------

    async fn prepare(&self, claimed: &Claimed, mover: &dyn Mover) -> Result<Next, StepError> {
        let id = within(mover.prepare_domain()).await?;
        // Needed once nobody can sign in any more. A key without the right to it has to
        // show now.
        within(mover.refresh()).await?;
        let mut tx = self.begin(claimed).await?;
        sqlx::query!(
            "UPDATE infrastructure.mail_moves SET status = 'copying', target_engine_id = $2
             WHERE id = $1",
            claimed.id,
            id.0
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(Next::Now)
    }

    async fn copy(
        &self,
        claimed: &Arc<Claimed>,
        mover: &Arc<dyn Mover>,
    ) -> Result<Next, StepError> {
        match self.round(claimed, mover, Round::Copy).await? {
            Part::Never(reason) => self.cancel(claimed, reason).await,
            Part::More => Ok(Next::Now),
            Part::Done => {
                self.end_round(claimed, None).await?;
                // Once more an hour before, and then every few minutes.
                let left = claimed.seconds_left.max(0.0);
                let pause = if left > 1.5 * HOUR {
                    left - HOUR
                } else {
                    left.min(300.0)
                };
                Ok(Next::In(Duration::from_secs_f64(pause)))
            }
        }
    }

    async fn close(&self, claimed: &Claimed) -> Result<Next, StepError> {
        let mut tx = self.db.begin_system().await?;
        change::lock(tx.conn(), claimed.id).await?;
        own(&mut tx, claimed).await?;
        let named = change::names_in_use(tx.conn(), claimed.domain_id).await?;
        if !named {
            return Err(StepError::Why("mail_names"));
        }
        // Made after the move was planned.
        if change::has_groups(tx.conn(), claimed.domain_id).await? {
            return Err(StepError::Why("shared_mailboxes_or_lists"));
        }
        // It may have been deleted since the claim; that shows at the next one.
        let active = sqlx::query_scalar!(
            r#"SELECT status = 'active' AS "active!" FROM mail.domains WHERE id = $1"#,
            claimed.domain_id
        )
        .fetch_one(tx.conn())
        .await?;
        if !active || !change::close(tx.conn(), claimed.id, claimed.domain_id).await? {
            return Ok(Next::In(SOON));
        }
        change::record(
            tx.conn(),
            Action::MailMoveClosed,
            claimed.id,
            None,
            json!({}),
        )
        .await?;
        tx.commit().await?;
        tracing::info!(move_id = %claimed.id, "domain closed for its move");
        Ok(Next::Now)
    }

    async fn last_copy(
        &self,
        claimed: &Arc<Claimed>,
        mover: &Arc<dyn Mover>,
    ) -> Result<Next, StepError> {
        match self.round(claimed, mover, Round::Close).await? {
            Part::Never(reason) => self.cancel(claimed, reason).await,
            Part::More => Ok(Next::Now),
            // Whoever cancels after this comes too late.
            Part::Done => {
                self.end_round(claimed, Some("redirecting")).await?;
                Ok(Next::Now)
            }
        }
    }

    async fn redirect(
        &self,
        claimed: &Arc<Claimed>,
        mover: &Arc<dyn Mover>,
    ) -> Result<Next, StepError> {
        if claimed.redirected_at.is_none() {
            // Nobody can sign in, because all mailboxes are closed.
            let accepts = self.switch_target(claimed, &**mover).await?;
            within(mover.redirect(!accepts)).await?;
            let mut tx = self.begin(claimed).await?;
            sqlx::query!(
                "UPDATE infrastructure.mail_moves SET redirected_at = now() WHERE id = $1",
                claimed.id
            )
            .execute(tx.conn())
            .await?;
            tx.commit().await?;
        }
        // Again each time: somebody may have suspended the domain since, or lifted
        // that, which also switches it on at the old server.
        self.switch_target(claimed, &**mover).await?;
        within(mover.leave_source()).await?;
        claimed.unconfirmed.settle(within(mover.refresh())).await?;
        if !within(mover.settled()).await? {
            return Ok(Next::In(SOON));
        }
        let round = self.round(claimed, mover, Round::Last);
        tokio::pin!(round);
        let part = loop {
            tokio::select! {
                part = &mut round => break part?,
                () = tokio::time::sleep(SOON) => {
                    // A long round must not keep a suspension waiting.
                    if let Err(error) = self.follow_suspension(claimed, &**mover).await {
                        tracing::warn!(move_id = %claimed.id, %error,
                            "cannot see whether the domain is suspended");
                    }
                }
            }
        };
        match part {
            Part::Never(_) | Part::More => return Ok(Next::Now),
            Part::Done => {}
        }
        self.follow_suspension(claimed, &**mover).await?;
        // Otherwise a call without an answer, perhaps days ago, could keep people out.
        within(mover.refresh()).await?;
        self.open(claimed).await
    }

    /// Lets the new server accept mail for the domain, or refuse it if the domain or
    /// its customer is suspended. `true`: it accepts. What the old server passes on
    /// meanwhile goes back to its sender.
    async fn switch_target(&self, claimed: &Claimed, mover: &dyn Mover) -> Result<bool, StepError> {
        // Unknown until the server confirms it, also for the provisioning worker.
        let mut tx = self.begin(claimed).await?;
        sqlx::query!(
            "UPDATE infrastructure.mail_moves SET target_enabled = NULL WHERE id = $1",
            claimed.id
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;

        let mut tx = self.db.begin_system().await?;
        sqlx::query!("SELECT infrastructure.lock_target($1)", claimed.id)
            .execute(tx.conn())
            .await?;
        let accepts = sqlx::query_scalar!(
            r#"SELECT NOT mail.domain_refuses_mail(domain_id) AS "accepts!"
               FROM infrastructure.mail_moves WHERE id = $1 AND lease_id = $2"#,
            claimed.id,
            claimed.lease
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(StepError::Lost)?;
        within(mover.switch_target(accepts)).await?;
        sqlx::query!(
            "UPDATE infrastructure.mail_moves SET target_enabled = $2 WHERE id = $1",
            claimed.id,
            accepts
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(accepts)
    }

    /// [`Self::switch_target`], if anything has changed.
    async fn follow_suspension(
        &self,
        claimed: &Claimed,
        mover: &dyn Mover,
    ) -> Result<(), StepError> {
        let mut tx = self.db.begin_system().await?;
        let changed = sqlx::query_scalar!(
            r#"SELECT target_enabled IS DISTINCT FROM NOT mail.domain_refuses_mail(domain_id)
                   AS "changed!"
               FROM infrastructure.mail_moves WHERE id = $1"#,
            claimed.id
        )
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        if changed {
            self.switch_target(claimed, mover).await?;
        }
        Ok(())
    }

    async fn open(&self, claimed: &Claimed) -> Result<Next, StepError> {
        let mut tx = self.db.begin_system().await?;
        // Nobody switches the domain at the new server until this is stored.
        sqlx::query!("SELECT infrastructure.lock_target($1)", claimed.id)
            .execute(tx.conn())
            .await?;
        change::lock(tx.conn(), claimed.id).await?;
        own(&mut tx, claimed).await?;
        match change::open(tx.conn(), claimed.id).await? {
            Opening::Done => {}
            Opening::Changed => return Ok(Next::Now),
            Opening::Busy => return Ok(Next::In(SOON)),
            Opening::Incomplete => return Err(StepError::Why("incomplete")),
        }
        let action = Action::MailMoveOpened;
        let domain = change::record(tx.conn(), action, claimed.id, None, json!({})).await?;
        let (sealer, portals) = (&self.emails.sealer, &self.emails.portals);
        let customer = claimed.customer_id;
        tell(
            tx.conn(),
            sealer,
            portals,
            customer,
            &domain,
            Notice::Finished,
        )
        .await?;
        tx.commit().await?;
        tracing::info!(move_id = %claimed.id, "domain opened on its new mail server");
        Ok(Next::Now)
    }

    /// The domain must be somewhere else, whatever the move says, and the DNS has to
    /// show it: a person may have to change the entry.
    async fn may_clean(&self, claimed: &Claimed) -> Result<(), StepError> {
        let mut tx = self.begin(claimed).await?;
        let found = sqlx::query!(
            r#"SELECT d.status = 'deleted' AS "deleted!",
                   coalesce(d.mail_node_id = m.target_node_id
                            AND d.engine_id = m.target_engine_id, false) AS "elsewhere!",
                   coalesce((SELECT bool_and(e.state IS NOT DISTINCT FROM 'verified'
                                             AND e.value IN (host(t.ipv4), host(t.ipv6)))
                             FROM infrastructure.mail_names e
                             WHERE e.domain_id = d.id AND e.value IS NOT NULL), false) AS "named!"
               FROM infrastructure.mail_moves m
               JOIN mail.domains d ON d.id = m.domain_id
               JOIN infrastructure.mail_nodes t ON t.id = m.target_node_id
               WHERE m.id = $1"#,
            claimed.id
        )
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        match (found.deleted, found.elsewhere, found.named) {
            (true, ..) | (_, true, true) => Ok(()),
            (_, false, _) => Err(StepError::Why("not_elsewhere")),
            (_, true, false) => Err(StepError::Why("old_address")),
        }
    }

    async fn clean(&self, claimed: &Claimed, mover: &dyn Mover) -> Result<Next, StepError> {
        let items = self.items(claimed).await?;
        if !claimed.may_clean {
            // Once more: until the domain opened, the provisioning worker of the old
            // server could switch it on there, or allow alarms again.
            within(mover.leave_source()).await?;
            for item in items.iter().filter(|item| item.is_mailbox()) {
                or_gone(within(mover.silence(&item.of, true)).await)?;
            }
            return Ok(claimed.clean_at.map_or(Next::Now, Next::At));
        }
        // While it is suspended, the new server refuses mail that comes from here.
        if claimed.suspended && claimed.domain_status != "deleted"
            || !within(mover.drained()).await?
        {
            return Ok(Next::In(Duration::from_secs(3600)));
        }
        for item in &items {
            if item.is_mailbox() {
                let known = self.messages(claimed, item.of.id).await?;
                match within(mover.count_source(&item.of)).await {
                    Ok(now) if now > known => return Err(StepError::Why("late_mail")),
                    Ok(_) | Err(StepError::Mail(MailError::NotFound)) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        for item in &items {
            or_gone(within(mover.clean_item(&item.of)).await)?;
        }
        or_gone(within(mover.clean_source()).await)?;
        claimed.unconfirmed.settle(within(mover.refresh())).await?;
        let mut tx = self.begin(claimed).await?;
        sqlx::query!(
            "UPDATE infrastructure.mail_moves SET status = 'finished', ended_at = now()
             WHERE id = $1",
            claimed.id
        )
        .execute(tx.conn())
        .await?;
        change::record(
            tx.conn(),
            Action::MailMoveFinished,
            claimed.id,
            None,
            json!({}),
        )
        .await?;
        tx.commit().await?;
        Ok(Next::Now)
    }

    /// How many messages the last comparison found.
    async fn messages(&self, claimed: &Claimed, item: Uuid) -> Result<u64, StepError> {
        let mut tx = self.begin(claimed).await?;
        let messages = sqlx::query_scalar!(
            "SELECT (comparison->>'messages')::bigint FROM infrastructure.mail_move_items
             WHERE move_id = $1 AND kind = 'mailbox' AND item_id = $2",
            claimed.id,
            item
        )
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(messages.unwrap_or(0).unsigned_abs())
    }

    async fn cancel(&self, claimed: &Claimed, reason: &str) -> Result<Next, StepError> {
        let mut tx = self.db.begin_system().await?;
        change::lock(tx.conn(), claimed.id).await?;
        own(&mut tx, claimed).await?;
        let why = Cancel {
            reason,
            person: None,
            sealer: &self.emails.sealer,
            portals: &self.emails.portals,
        };
        change::cancel(tx.conn(), claimed.id, why).await?;
        // Nobody else has to wait for this process.
        sqlx::query!(
            "UPDATE infrastructure.mail_moves SET leased_until = NULL WHERE id = $1",
            claimed.id
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        tracing::warn!(move_id = %claimed.id, reason, "move cancelled");
        Ok(Next::Now)
    }

    /// After a cancellation.
    async fn take_back(&self, claimed: &Claimed, mover: &dyn Mover) -> Result<Next, StepError> {
        for item in self.items(claimed).await? {
            if item.is_mailbox() {
                or_gone(within(mover.silence(&item.of, false)).await)?;
            }
        }
        or_gone(within(mover.drop_target()).await)?;
        claimed.unconfirmed.settle(within(mover.refresh())).await?;
        let mut tx = self.begin(claimed).await?;
        sqlx::query!(
            "UPDATE infrastructure.mail_moves SET clean_at = NULL WHERE id = $1",
            claimed.id
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(Next::Now)
    }

    // Rounds ----------------------------------------------------------------

    /// Brings the list of items up to date, and says since when the round runs.
    async fn begin_round(&self, claimed: &Claimed) -> Result<OffsetDateTime, StepError> {
        let mut tx = self.begin(claimed).await?;
        if claimed.round_started_at.is_none() {
            sqlx::query!(
                "INSERT INTO infrastructure.mail_move_items (move_id, kind, item_id, source_engine_id)
                 SELECT $1::uuid, 'mailbox', id, engine_id FROM mail.mailboxes
                 WHERE domain_id = $2 AND status = 'active' AND engine_id IS NOT NULL
                   AND kind = 'person'
                 UNION ALL
                 SELECT $1::uuid, 'forwarder', id, engine_id FROM mail.mail_forwarders
                 WHERE domain_id = $2 AND status = 'active' AND engine_id IS NOT NULL
                   AND on_server IS NOT FALSE AND kind = 'forwarder'
                 ON CONFLICT (move_id, kind, item_id) DO UPDATE
                     SET source_engine_id = excluded.source_engine_id",
                claimed.id,
                claimed.domain_id
            )
            .execute(tx.conn())
            .await?;
        }
        let since = sqlx::query_scalar!(
            r#"UPDATE infrastructure.mail_moves
               SET round_started_at = coalesce(round_started_at, now())
               WHERE id = $1 RETURNING round_started_at AS "since!""#,
            claimed.id
        )
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(since)
    }

    /// Ends a round in which everything was done, and perhaps begins the next part
    /// of the move.
    async fn end_round(&self, claimed: &Claimed, status: Option<&str>) -> Result<(), StepError> {
        let mut tx = self.begin(claimed).await?;
        let found: Vec<Compared> = sqlx::query_scalar!(
            r#"SELECT comparison AS "comparison!" FROM infrastructure.mail_move_items
               WHERE move_id = $1 AND comparison IS NOT NULL"#,
            claimed.id
        )
        .fetch_all(tx.conn())
        .await?
        .into_iter()
        .filter_map(|value| serde_json::from_value(value).ok())
        .collect();
        let sum = |of: fn(&Compared) -> u64| found.iter().map(of).sum::<u64>();
        let sum = json!({
            "messages": sum(|c| c.messages), "folders": sum(|c| c.folders),
            "others": sum(|c| c.others), "missing": sum(|c| c.missing),
            "different": sum(|c| c.different), "extra": sum(|c| c.extra),
        });
        sqlx::query!(
            "UPDATE infrastructure.mail_moves
             SET copied_at = now(), round_started_at = NULL, status = coalesce($2, status),
                 comparison = CASE WHEN status = 'copying' THEN comparison ELSE $3 END
             WHERE id = $1",
            claimed.id,
            status,
            sum
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// All items as the platform wants them now, by address. With `gone` those that
    /// are not to be moved any more.
    async fn load(
        &self,
        claimed: &Claimed,
        since: OffsetDateTime,
        gone: Option<bool>,
    ) -> Result<Vec<Item>, StepError> {
        let mut tx = self.begin(claimed).await?;
        let rows = sqlx::query!(
            r#"SELECT i.kind, i.item_id, i.source_engine_id, i.target_engine_id, i.progress,
                   coalesce(b.local_part, f.local_part) || '@' || d.name AS "address!",
                   b.display_name, b.quota_bytes AS "quota_bytes?",
                   b.allow_imap AS "allow_imap?", b.allow_pop3 AS "allow_pop3?",
                   b.allow_manage_sieve AS "allow_manage_sieve?",
                   b.allow_sending AS "allow_sending?",
                   ARRAY(SELECT a.local_part FROM mail.addresses a
                         WHERE a.mailbox_id = b.id AND a.alias ORDER BY 1) AS "aliases!",
                   v.access IS NOT DISTINCT FROM 'refused' AS "refused!",
                   f.destinations AS "destinations?",
                   coalesce(i.prepared_at >= $2, false) AS "prepared!",
                   coalesce(i.copied_at >= $2, false) AS "copied!",
                   i.compared_at IS NOT NULL AS "compared!",
                   i.finished_at IS NOT NULL AS "finished!"
               FROM infrastructure.mail_move_items i
               JOIN infrastructure.mail_moves m ON m.id = i.move_id
               JOIN mail.domains d ON d.id = m.domain_id
               LEFT JOIN mail.mailboxes b ON i.kind = 'mailbox' AND b.id = i.item_id
               LEFT JOIN mail.mailbox_details v ON v.id = b.id
               LEFT JOIN mail.mail_forwarders f ON i.kind = 'forwarder' AND f.id = i.item_id
               LEFT JOIN customer.customers c ON c.id = f.customer_id
               WHERE i.move_id = $1
                 AND ($3::boolean IS NULL OR $3 = NOT coalesce(b.status = 'active', f.status = 'active'
                      AND mail.customer_forwards(c.status, c.suspension_reason, c.sending_blocked_at, f.automatic),
                      false))
               ORDER BY 6, i.item_id"#,
            claimed.id,
            since,
            gone
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(rows
            .into_iter()
            .map(|row| Item {
                of: MoveItem {
                    id: row.item_id,
                    address: row.address,
                    source_id: row.source_engine_id,
                    target_id: row.target_engine_id,
                    what: if row.kind == "forwarder" {
                        MoveWhat::Forwarder(row.destinations.unwrap_or_default())
                    } else {
                        MoveWhat::Mailbox(AccountSettings {
                            display_name: row.display_name,
                            quota_bytes: row.quota_bytes.unwrap_or(0).unsigned_abs(),
                            aliases: row.aliases,
                            mirrored: Vec::new(),
                            access: if row.refused {
                                AccountAccess::Refused
                            } else {
                                AccountAccess::Blocked
                            },
                            allowed: AccountUses {
                                imap: row.allow_imap.unwrap_or(false),
                                pop3: row.allow_pop3.unwrap_or(false),
                                manage_sieve: row.allow_manage_sieve.unwrap_or(false),
                                sending: row.allow_sending.unwrap_or(false),
                            },
                        })
                    },
                },
                progress: Progress(row.progress),
                prepared: row.prepared,
                copied: row.copied,
                compared: row.compared,
                finished: row.finished,
            })
            .collect())
    }

    /// All items. How far they are does not matter outside a round.
    async fn items(&self, claimed: &Claimed) -> Result<Vec<Item>, StepError> {
        self.load(claimed, claimed.next_run_at, None).await
    }

    /// Goes on with the round until everything is done or the time is over.
    async fn round(
        &self,
        claimed: &Arc<Claimed>,
        mover: &Arc<dyn Mover>,
        round: Round,
    ) -> Result<Part, StepError> {
        let until = Instant::now() + self.pace.slice;
        let since = self.begin_round(claimed).await?;
        for item in self.load(claimed, since, Some(true)).await? {
            // What was compared stays as it is. The new server's own worker removes
            // a forwarding address that is not wanted.
            if !item.compared {
                or_gone(within(mover.drop_item(&item.of)).await)?;
                self.forget(claimed, &item).await?;
            }
        }
        let items = self.load(claimed, since, Some(false)).await?;
        let part = self
            .each(claimed, mover, round, until, items, |item| {
                (!item.prepared && !item.compared).then_some(Work::Prepare)
            })
            .await?;
        if part != Part::Done {
            return Ok(part);
        }
        // Loaded again, because they have their IDs at the target now.
        let items = self.load(claimed, since, Some(false)).await?;
        self.each(claimed, mover, round, until, items, |item| {
            let done = match round {
                Round::Copy | Round::Close => item.copied,
                Round::Last => item.finished,
            };
            (item.is_mailbox() && !done).then_some(Work::Copy)
        })
        .await
    }

    /// Several items at once. One that fails does not keep the others waiting.
    async fn each(
        &self,
        claimed: &Arc<Claimed>,
        mover: &Arc<dyn Mover>,
        round: Round,
        until: Instant,
        items: Vec<Item>,
        what: impl Fn(&Item) -> Option<Work>,
    ) -> Result<Part, StepError> {
        let mut waiting: VecDeque<_> = items
            .into_iter()
            .filter_map(|item| what(&item).map(|work| (work, item)))
            .collect();
        let mut running = JoinSet::new();
        let mut part = Part::Done;
        let mut failed = None;
        // Each step does at least something.
        let mut begun = false;
        loop {
            while running.len() < self.pace.mailboxes
                && !matches!(part, Part::Never(_))
                && (!begun || Instant::now() < until)
                && let Some((work, item)) = waiting.pop_front()
            {
                begun = true;
                let (worker, claimed, mover) = (self.clone(), claimed.clone(), mover.clone());
                running.spawn(async move {
                    match work {
                        Work::Prepare => worker.prepare_item(&claimed, &*mover, round, item).await,
                        Work::Copy => {
                            worker
                                .copy_item(&claimed, &*mover, round, until, item)
                                .await
                        }
                    }
                });
            }
            match running.join_next().await {
                None => break,
                Some(Ok(Ok(Part::Done))) => {}
                Some(Ok(Ok(Part::More))) => {
                    if part == Part::Done {
                        part = Part::More;
                    }
                }
                Some(Ok(Ok(never @ Part::Never(_)))) => part = never,
                Some(Ok(Err(StepError::Lost))) => return Err(StepError::Lost),
                Some(Ok(Err(error))) => failed = Some(error),
                Some(Err(error)) => {
                    tracing::error!(move_id = %claimed.id, %error, "work on a mailbox stopped");
                    failed = Some(StepError::Why("internal"));
                }
            }
        }
        if part == Part::Done && !waiting.is_empty() {
            part = Part::More;
        }
        match (part, failed) {
            (Part::Never(reason), _) => Ok(Part::Never(reason)),
            (_, Some(error)) => Err(error),
            (part, None) => Ok(part),
        }
    }

    async fn forget(&self, claimed: &Claimed, item: &Item) -> Result<(), StepError> {
        let mut tx = self.begin(claimed).await?;
        sqlx::query!(
            "DELETE FROM infrastructure.mail_move_items
             WHERE move_id = $1 AND kind = $2 AND item_id = $3",
            claimed.id,
            item.kind(),
            item.of.id
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn prepare_item(
        &self,
        claimed: &Claimed,
        mover: &dyn Mover,
        round: Round,
        item: Item,
    ) -> Result<Part, StepError> {
        if item.is_mailbox()
            && round != Round::Last
            && let Some(reason) = within(mover.check_item(&item.of)).await?
        {
            tracing::warn!(mailbox_id = %item.of.id, reason, "this mailbox cannot move");
            self.store_problem(claimed, item.of.id, reason, None)
                .await?;
            return Ok(Part::Never(reason));
        }
        let id = within(mover.prepare_item(&item.of)).await?;
        let mut tx = self.begin(claimed).await?;
        sqlx::query!(
            "UPDATE infrastructure.mail_move_items SET target_engine_id = $4, prepared_at = now(), problem = NULL, problem_message = NULL
             WHERE move_id = $1 AND kind = $2 AND item_id = $3",
            claimed.id,
            item.kind(),
            item.of.id,
            id
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(Part::Done)
    }

    /// What the new server refuses ends the move, as long as it can be cancelled.
    /// Repeating does not help: the owner has to delete it.
    async fn copy_item(
        &self,
        claimed: &Claimed,
        mover: &dyn Mover,
        round: Round,
        until: Instant,
        item: Item,
    ) -> Result<Part, StepError> {
        let id = item.of.id;
        let result = self.copy_all(claimed, mover, round, until, item).await;
        let Err(StepError::Refused(message)) = &result else {
            return result;
        };
        tracing::warn!(mailbox_id = %id, message, "the new mail server refuses a message");
        self.store_problem(claimed, id, REFUSED_MESSAGE, Some(message))
            .await?;
        if round == Round::Last {
            return result;
        }
        Ok(Part::Never(REFUSED_MESSAGE))
    }

    async fn store_problem(
        &self,
        claimed: &Claimed,
        item: Uuid,
        problem: &str,
        message: Option<&str>,
    ) -> Result<(), StepError> {
        let mut tx = self.begin(claimed).await?;
        sqlx::query!(
            "UPDATE infrastructure.mail_move_items SET problem = $3, problem_message = $4
             WHERE move_id = $1 AND kind = 'mailbox' AND item_id = $2",
            claimed.id,
            item,
            problem,
            message
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn copy_all(
        &self,
        claimed: &Claimed,
        mover: &dyn Mover,
        round: Round,
        until: Instant,
        item: Item,
    ) -> Result<Part, StepError> {
        let of = &item.of;
        // Never copied again after this: the marks may be gone already.
        if !item.compared {
            if round != Round::Copy {
                within(mover.silence(of, true)).await?;
            }
            let mut progress = item.progress;
            loop {
                let step = refused(within(mover.copy(of, &progress)).await)?;
                self.store_progress(claimed, of.id, &step.progress, step.found, step.copied)
                    .await?;
                if step.done {
                    break;
                }
                if Instant::now() >= until {
                    return Ok(Part::More);
                }
                progress = step.progress;
            }
            within(mover.copy_rest(of)).await?;
            let comparison = match round {
                Round::Copy => None,
                Round::Close | Round::Last => Some(within(mover.compare(of)).await?),
            };
            let agrees = comparison.is_none_or(|comparison| comparison.agrees());
            self.store_copied(claimed, of.id, comparison.map(Into::into), agrees, round)
                .await?;
            if !agrees {
                return Err(StepError::Why("difference"));
            }
        }
        if round == Round::Last {
            within(mover.finish_item(of)).await?;
            let mut tx = self.begin(claimed).await?;
            sqlx::query!(
                "UPDATE infrastructure.mail_move_items SET finished_at = now()
                 WHERE move_id = $1 AND kind = 'mailbox' AND item_id = $2",
                claimed.id,
                of.id
            )
            .execute(tx.conn())
            .await?;
            tx.commit().await?;
        }
        Ok(Part::Done)
    }

    async fn store_progress(
        &self,
        claimed: &Claimed,
        item: Uuid,
        progress: &Progress,
        found: u64,
        copied: u64,
    ) -> Result<(), StepError> {
        let number = |count| i64::try_from(count).unwrap_or(i64::MAX);
        let mut tx = self.begin(claimed).await?;
        sqlx::query!(
            "UPDATE infrastructure.mail_move_items
             SET progress = $3, messages_found = $4, messages_copied = $5
             WHERE move_id = $1 AND kind = 'mailbox' AND item_id = $2",
            claimed.id,
            item,
            progress.0,
            number(found),
            number(copied)
        )
        .execute(tx.conn())
        .await?;
        sqlx::query!(
            "UPDATE infrastructure.mail_moves m
             SET messages_found = i.found, messages_copied = i.copied
             FROM (SELECT coalesce(sum(messages_found), 0)::bigint AS found,
                          coalesce(sum(messages_copied), 0)::bigint AS copied
                   FROM infrastructure.mail_move_items WHERE move_id = $1) i
             WHERE m.id = $1",
            claimed.id
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn store_copied(
        &self,
        claimed: &Claimed,
        item: Uuid,
        comparison: Option<Compared>,
        agrees: bool,
        round: Round,
    ) -> Result<(), StepError> {
        let mut tx = self.begin(claimed).await?;
        sqlx::query!(
            "UPDATE infrastructure.mail_move_items
             SET comparison = coalesce($3, comparison),
                 copied_at = CASE WHEN $4 THEN now() ELSE copied_at END,
                 problem = CASE WHEN NOT $4 THEN problem END,
                 problem_message = CASE WHEN NOT $4 THEN problem_message END,
                 compared_at = CASE WHEN $4 AND $5 THEN now() ELSE compared_at END
             WHERE move_id = $1 AND kind = 'mailbox' AND item_id = $2",
            claimed.id,
            item,
            comparison.map(|comparison| json!(comparison)),
            agrees,
            round == Round::Last
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum Work {
    Prepare,
    Copy,
}

/// Locks the move and extends the lease, if we still have it.
async fn own(tx: &mut SystemTx, claimed: &Claimed) -> Result<(), StepError> {
    let owned = sqlx::query!(
        "UPDATE infrastructure.mail_moves SET leased_until = now() + make_interval(secs => $3)
         WHERE id = $1 AND lease_id = $2",
        claimed.id,
        claimed.lease,
        LEASE_SECONDS
    )
    .execute(tx.conn())
    .await?
    .rows_affected();
    if owned == 0 {
        return Err(StepError::Lost);
    }
    Ok(())
}
