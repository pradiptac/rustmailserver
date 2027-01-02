//! The workflow. One step per claim; whatever a step stores, it stores under its
//! lease, so somebody who lost it changes nothing any more.

use std::{collections::VecDeque, sync::Arc, time::Duration};

use resellermail_audit::Action;
use resellermail_config::Portals;
use resellermail_crypto::Sealer;
use resellermail_mail_engine::{
    AccountAccess, AccountSettings, AccountUses, CopyStep, DomainRef, EngineDomainId, HiddenName,
    ListWriters, MailError, MirroredName, MoveDomain, MoveForwarder, MoveItem, MoveJob, MoveWhat,
    Mover, Movers, Progress, RULES, Unconfirmed,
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
    change::{self, Cancel, Followed, Opening},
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
    customer_id: Uuid,
    domain_status: String,
    suspended: bool,
    source: String,
    target: String,
    target_active: bool,
    /// The new server was set up by this version.
    target_has_rules: bool,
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

/// One of the domains that a step works on: the one that leads and, until they are open, all
/// its second domains.
#[derive(Clone)]
struct Part {
    move_id: Uuid,
    of: MoveDomain,
}

fn moves(parts: &[Part]) -> Vec<Uuid> {
    parts.iter().map(|part| part.move_id).collect()
}

fn domains(parts: &[Part]) -> Vec<Uuid> {
    parts.iter().map(|part| part.of.id).collect()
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
    /// That of its own domain.
    move_id: Uuid,
    of: MoveItem,
    progress: Progress,
    prepared: bool,
    copied: bool,
    compared: bool,
    finished: bool,
}

impl Item {
    const fn is_mailbox(&self) -> bool {
        self.of.what.settings().is_some()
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
enum Reached {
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
                     AND (main_move_id IS NULL OR opened_at IS NOT NULL OR ended_at IS NOT NULL)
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
                SELECT id FROM infrastructure.mail_moves m
                WHERE held_since IS NULL
                  -- Until the domains are open, the main one leads, and none may be held.
                  AND (opened_at IS NOT NULL OR ended_at IS NOT NULL
                       OR main_move_id IS NULL AND NOT EXISTS (
                           SELECT 1 FROM infrastructure.mail_moves f
                           WHERE f.main_move_id = m.id AND f.ended_at IS NULL
                             AND f.held_since IS NOT NULL))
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
            RETURNING m.id, m.lease_id AS "lease!", m.status, m.customer_id,
                d.status AS domain_status,
                d.suspension_reason IS NOT NULL AS "suspended!", s.name AS source,
                t.name AS target, t.status = 'active' AS "target_active!",
                t.rules_version >= $6 AS "target_has_rules!", m.round_started_at, m.redirected_at,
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
            CLOSED_MINUTES,
            i32::try_from(RULES).unwrap_or(i32::MAX)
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
            "planned" | "copying" if !claimed.target_has_rules => {
                return Err(StepError::Why("old_rules"));
            }
            "copying" if claimed.seconds_left <= 0.0 && claimed.fresh => {
                return self.close(claimed).await;
            }
            "closing" => {
                if claimed.closed_too_long {
                    return self.cancel(claimed, "took_too_long").await;
                }
                let parts = self.parts(claimed).await?;
                let mut tx = self.begin(claimed).await?;
                let busy = change::busy(tx.conn(), &domains(&parts), true).await?;
                tx.commit().await?;
                if busy {
                    return Ok(Next::In(SOON));
                }
            }
            "opened" if claimed.may_clean => self.may_clean(claimed).await?,
            _ => {}
        }

        if matches!(claimed.status.as_str(), "planned" | "copying") {
            self.follow(claimed).await?;
        }
        let parts = self.parts(claimed).await?;
        let job = MoveJob {
            // All messages of a move carry the same mark.
            move_id: claimed.id,
            source: claimed.source.clone(),
            target: claimed.target.clone(),
            domains: parts.iter().map(|part| part.of.clone()).collect(),
        };
        let mover: Arc<dyn Mover> = within(self.movers.open(&job)).await?.into();
        let unprepared = parts.iter().any(|part| part.of.target.is_none());
        let result = match claimed.status.as_str() {
            "planned" => self.prepare(claimed, &parts, &*mover).await,
            "copying" if unprepared => self.prepare(claimed, &parts, &*mover).await,
            "copying" => self.copy(claimed, &parts, &mover).await,
            "closing" => self.last_copy(claimed, &parts, &mover).await,
            "redirecting" => self.redirect(claimed, &parts, &mover).await,
            "opened" => self.clean(claimed, &parts, &*mover).await,
            "cancelled" => self.take_back(claimed, &parts, &*mover).await,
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

    /// Second domains may come and go until the domains are closed.
    async fn follow(&self, claimed: &Claimed) -> Result<(), StepError> {
        let mut tx = self.db.begin_system().await?;
        change::lock(tx.conn(), claimed.id).await?;
        own(&mut tx, claimed).await?;
        let followed = change::follow(tx.conn(), claimed.id).await?;
        tx.commit().await?;
        match followed {
            Followed::Waits(why) => Err(StepError::Why(why)),
            Followed::Same | Followed::Changed => Ok(()),
        }
    }

    /// The domains that this step is about, the leading one first.
    async fn parts(&self, claimed: &Claimed) -> Result<Vec<Part>, StepError> {
        let mut tx = self.begin(claimed).await?;
        let moves = change::together(tx.conn(), claimed.id).await?;
        let rows = sqlx::query!(
            r#"SELECT m.id AS move_id, d.id, d.name, m.source_engine_id, m.target_engine_id,
                   d.status = 'deleted' AS "deleted!", mail.catch_all_address(d.id) AS catch_all,
                   d.main_domain_id IS NOT NULL AND d.sending_since IS NULL AS "quiet!",
                   d.mx_elsewhere OR d.sent_elsewhere IS NOT FALSE AS "elsewhere!"
               FROM infrastructure.mail_moves m JOIN mail.domains d ON d.id = m.domain_id
               WHERE m.id = ANY($1) ORDER BY m.main_move_id NULLS FIRST, m.id"#,
            &moves
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        rows.into_iter()
            .map(|row| {
                let source = row.source_engine_id;
                Ok(Part {
                    move_id: row.move_id,
                    of: MoveDomain {
                        id: row.id,
                        name: row.name,
                        source: EngineDomainId(source.ok_or(StepError::Why("no_source_domain"))?),
                        target: row.target_engine_id.map(EngineDomainId),
                        deleted: row.deleted,
                        catch_all: row.catch_all,
                        quiet: row.quiet,
                        elsewhere: row.elsewhere,
                    },
                })
            })
            .collect()
    }

    /// All domains, and later those that were added since.
    async fn prepare(
        &self,
        claimed: &Claimed,
        parts: &[Part],
        mover: &dyn Mover,
    ) -> Result<Next, StepError> {
        for part in parts.iter().filter(|part| part.of.target.is_none()) {
            let id = within(mover.prepare_domain(part.of.id)).await?;
            let mut tx = self.begin(claimed).await?;
            sqlx::query!(
                "UPDATE infrastructure.mail_moves SET target_engine_id = $2 WHERE id = $1",
                part.move_id,
                id.0
            )
            .execute(tx.conn())
            .await?;
            tx.commit().await?;
        }
        // Needed once nobody can sign in any more. A key without the right to it has to
        // show now.
        within(mover.refresh()).await?;
        let mut tx = self.begin(claimed).await?;
        sqlx::query!(
            "UPDATE infrastructure.mail_moves SET status = 'copying' WHERE id = $1",
            claimed.id
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(Next::Now)
    }

    async fn copy(
        &self,
        claimed: &Arc<Claimed>,
        parts: &[Part],
        mover: &Arc<dyn Mover>,
    ) -> Result<Next, StepError> {
        match self.round(claimed, parts, mover, Round::Copy).await? {
            Reached::Never(reason) => self.cancel(claimed, reason).await,
            Reached::More => Ok(Next::Now),
            Reached::Done => {
                self.end_round(claimed, parts, None).await?;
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
        // Nobody can add or remove a second domain from here on.
        match change::follow(tx.conn(), claimed.id).await? {
            Followed::Same => {}
            Followed::Changed => {
                tx.commit().await?;
                return Ok(Next::Now);
            }
            Followed::Waits(why) => return Err(StepError::Why(why)),
        }
        // The mailboxes at the new server have other numbers, so its rules are others as well.
        // If that never works, the move ends with its last day, and nobody was closed.
        if change::rules_missing(tx.conn(), claimed.id, None).await? {
            return Ok(Next::In(SOON));
        }
        let moves = change::together(tx.conn(), claimed.id).await?;
        let found = sqlx::query!(
            r#"SELECT d.id, d.status = 'active' AS "active!", m.target_engine_id IS NOT NULL AS "prepared!"
               FROM infrastructure.mail_moves m JOIN mail.domains d ON d.id = m.domain_id
               WHERE m.id = ANY($1)"#,
            &moves
        )
        .fetch_all(tx.conn())
        .await?;
        for domain in &found {
            if !change::names_in_use(tx.conn(), domain.id).await? {
                return Err(StepError::Why("mail_names"));
            }
        }
        // The main one may have been deleted since the claim; that shows at the next one.
        let ready = found.iter().all(|domain| domain.active && domain.prepared);
        let domains: Vec<Uuid> = found.iter().map(|domain| domain.id).collect();
        if !ready || !change::close(tx.conn(), claimed.id, &domains).await? {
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
        parts: &[Part],
        mover: &Arc<dyn Mover>,
    ) -> Result<Next, StepError> {
        match self.round(claimed, parts, mover, Round::Close).await? {
            Reached::Never(reason) => self.cancel(claimed, reason).await,
            Reached::More => Ok(Next::Now),
            // Whoever cancels after this comes too late.
            Reached::Done => {
                self.end_round(claimed, parts, Some("redirecting")).await?;
                Ok(Next::Now)
            }
        }
    }

    async fn redirect(
        &self,
        claimed: &Arc<Claimed>,
        parts: &[Part],
        mover: &Arc<dyn Mover>,
    ) -> Result<Next, StepError> {
        if claimed.redirected_at.is_none() {
            // Somebody may have changed a rule since. But the domain is closed, so not for long.
            let mut tx = self.begin(claimed).await?;
            let wait = change::rules_missing(tx.conn(), claimed.id, Some(120.0)).await?;
            tx.commit().await?;
            if wait {
                return Ok(Next::In(SOON));
            }
            // Before any mail comes: what goes to unknown names, and what it must refuse.
            within(mover.prepare_rules()).await?;
            // Nobody can sign in, because all mailboxes are closed.
            let mut accepting = Vec::with_capacity(parts.len());
            for part in parts {
                accepting.push(self.switch_target(claimed, part, &**mover).await?);
            }
            for (part, accepts) in parts.iter().zip(accepting) {
                within(mover.redirect(part.of.id, !accepts)).await?;
            }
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
        for part in parts {
            self.switch_target(claimed, part, &**mover).await?;
        }
        within(mover.leave_source()).await?;
        claimed.unconfirmed.settle(within(mover.refresh())).await?;
        if !within(mover.settled()).await? {
            return Ok(Next::In(SOON));
        }
        let round = self.round(claimed, parts, mover, Round::Last);
        tokio::pin!(round);
        let part = loop {
            tokio::select! {
                part = &mut round => break part?,
                () = tokio::time::sleep(SOON) => {
                    // A long round must not keep a suspension waiting.
                    if let Err(error) = self.follow_suspension(claimed, parts, &**mover).await {
                        tracing::warn!(move_id = %claimed.id, %error,
                            "cannot see whether the domain is suspended");
                    }
                }
            }
        };
        match part {
            Reached::Never(_) | Reached::More => return Ok(Next::Now),
            Reached::Done => {}
        }
        self.follow_suspension(claimed, parts, &**mover).await?;
        // Otherwise a call without an answer, perhaps days ago, could keep people out.
        within(mover.refresh()).await?;
        self.open(claimed, parts).await
    }

    /// Lets the new server accept mail for the domain, or refuse it if the domain or
    /// its customer is suspended. `true`: it accepts. What the old server passes on
    /// meanwhile goes back to its sender.
    async fn switch_target(
        &self,
        claimed: &Claimed,
        part: &Part,
        mover: &dyn Mover,
    ) -> Result<bool, StepError> {
        // Unknown until the server confirms it, also for the provisioning worker.
        let mut tx = self.begin(claimed).await?;
        sqlx::query!(
            "UPDATE infrastructure.mail_moves SET target_enabled = NULL WHERE id = $1",
            part.move_id
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;

        let mut tx = self.db.begin_system().await?;
        sqlx::query!("SELECT infrastructure.lock_target($1)", part.move_id)
            .execute(tx.conn())
            .await?;
        let accepts = sqlx::query_scalar!(
            r#"SELECT NOT mail.domain_refuses_mail(domain_id) AS "accepts!"
               FROM infrastructure.mail_moves
               WHERE id = $1 AND EXISTS (SELECT 1 FROM infrastructure.mail_moves
                                         WHERE id = $3 AND lease_id = $2)"#,
            part.move_id,
            claimed.lease,
            claimed.id
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(StepError::Lost)?;
        within(mover.switch_target(part.of.id, accepts)).await?;
        sqlx::query!(
            "UPDATE infrastructure.mail_moves SET target_enabled = $2 WHERE id = $1",
            part.move_id,
            accepts
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(accepts)
    }

    /// [`Self::switch_target`], where anything has changed.
    async fn follow_suspension(
        &self,
        claimed: &Claimed,
        parts: &[Part],
        mover: &dyn Mover,
    ) -> Result<(), StepError> {
        let mut tx = self.db.begin_system().await?;
        let changed = sqlx::query_scalar!(
            "SELECT id FROM infrastructure.mail_moves
             WHERE id = ANY($1)
               AND target_enabled IS DISTINCT FROM NOT mail.domain_refuses_mail(domain_id)",
            &moves(parts)
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        for part in parts.iter().filter(|part| changed.contains(&part.move_id)) {
            self.switch_target(claimed, part, mover).await?;
        }
        Ok(())
    }

    async fn open(&self, claimed: &Claimed, parts: &[Part]) -> Result<Next, StepError> {
        let mut tx = self.db.begin_system().await?;
        // Nobody switches the domains at the new server until this is stored.
        for part in parts {
            sqlx::query!("SELECT infrastructure.lock_target($1)", part.move_id)
                .execute(tx.conn())
                .await?;
        }
        change::lock(tx.conn(), claimed.id).await?;
        own(&mut tx, claimed).await?;
        match change::open(tx.conn(), claimed.id).await? {
            Opening::Done => {}
            Opening::Changed => return Ok(Next::Now),
            Opening::Busy => return Ok(Next::In(SOON)),
            Opening::Incomplete => return Err(StepError::Why("incomplete")),
        }
        let action = Action::MailMoveOpened;
        let domains = change::record(tx.conn(), action, claimed.id, None, json!({})).await?;
        let (sealer, portals) = (&self.emails.sealer, &self.emails.portals);
        let customer = claimed.customer_id;
        tell(
            tx.conn(),
            sealer,
            portals,
            customer,
            &domains,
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

    async fn clean(
        &self,
        claimed: &Claimed,
        parts: &[Part],
        mover: &dyn Mover,
    ) -> Result<Next, StepError> {
        let items = self.items(claimed, parts).await?;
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
    async fn take_back(
        &self,
        claimed: &Claimed,
        parts: &[Part],
        mover: &dyn Mover,
    ) -> Result<Next, StepError> {
        for item in self.items(claimed, parts).await? {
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
    async fn begin_round(
        &self,
        claimed: &Claimed,
        parts: &[Part],
    ) -> Result<OffsetDateTime, StepError> {
        let mut tx = self.begin(claimed).await?;
        if claimed.round_started_at.is_none() {
            sqlx::query!(
                "INSERT INTO infrastructure.mail_move_items (move_id, kind, item_id, source_engine_id)
                 SELECT m.id, 'mailbox', b.id, b.engine_id
                 FROM infrastructure.mail_moves m JOIN mail.mailboxes b ON b.domain_id = m.domain_id
                 WHERE m.id = ANY($1) AND b.status = 'active' AND b.engine_id IS NOT NULL
                 UNION ALL
                 SELECT m.id, 'forwarder', f.id, f.engine_id
                 FROM infrastructure.mail_moves m
                 JOIN mail.mail_forwarders f ON f.domain_id = m.domain_id
                 WHERE m.id = ANY($1) AND f.status = 'active' AND f.engine_id IS NOT NULL
                   AND f.on_server IS NOT FALSE
                 ON CONFLICT (move_id, kind, item_id) DO UPDATE
                     SET source_engine_id = excluded.source_engine_id",
                &moves(parts)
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
    async fn end_round(
        &self,
        claimed: &Claimed,
        parts: &[Part],
        status: Option<&str>,
    ) -> Result<(), StepError> {
        let mut tx = self.begin(claimed).await?;
        let found: Vec<Compared> = sqlx::query_scalar!(
            r#"SELECT comparison AS "comparison!" FROM infrastructure.mail_move_items
               WHERE move_id = ANY($1) AND comparison IS NOT NULL"#,
            &moves(parts)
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
        parts: &[Part],
        since: OffsetDateTime,
        gone: Option<bool>,
    ) -> Result<Vec<Item>, StepError> {
        let mut tx = self.begin(claimed).await?;
        let rows = sqlx::query!(
            r#"SELECT i.move_id, m.domain_id, i.kind, i.item_id, i.source_engine_id, i.target_engine_id, i.progress,
                   -- Somebody else can have the address of one that gave it away.
                   coalesce(CASE WHEN b.address_free_at IS NOT NULL THEN mail.closed_name(b.id) END,
                            b.local_part, f.local_part) || '@' || d.name AS "address!",
                   b.display_name, b.quota_bytes AS "quota_bytes?",
                   b.allow_imap AS "allow_imap?", b.allow_pop3 AS "allow_pop3?",
                   b.allow_manage_sieve AS "allow_manage_sieve?", b.allow_dav AS "allow_dav?",
                   b.allow_sending AS "allow_sending?",
                   -- With its secret, which is copied like the password.
                   coalesce(b.two_step_locked, false) AS "locked!",
                   ARRAY(SELECT a.local_part FROM mail.addresses a
                         WHERE a.mailbox_id = b.id AND a.alias ORDER BY 1) AS "aliases!",
                   v.access IS NOT DISTINCT FROM 'refused' AS "refused!",
                   coalesce(b.kind = 'shared', false) AS "shared!",
                   coalesce(f.kind = 'list', false) AS "is_list!",
                   CASE WHEN f.kind = 'list' THEN f.hidden_name END AS hidden_name,
                   coalesce(f.kind = 'list' AND f.everyone, false) AS "everyone!",
                   mail.recipients(f.id) AS destinations,
                   CASE WHEN f.internal_only THEN ARRAY(
                       SELECT o.name FROM mail.domains o
                       WHERE o.customer_id = f.customer_id AND o.status = 'active'
                       ORDER BY 1) END AS writers,
                   ARRAY(SELECT a.local_part FROM mail.addresses a
                         JOIN infrastructure.mail_moves o ON o.domain_id = a.domain_id
                         WHERE a.mirrored AND i.item_id IN (a.mailbox_id, a.forwarder_id)
                           AND o.id = ANY($1) ORDER BY o.id, a.local_part) AS "second_names!",
                   ARRAY(SELECT a.domain_id FROM mail.addresses a
                         JOIN infrastructure.mail_moves o ON o.domain_id = a.domain_id
                         WHERE a.mirrored AND i.item_id IN (a.mailbox_id, a.forwarder_id)
                           AND o.id = ANY($1) ORDER BY o.id, a.local_part) AS "second_domains!",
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
               WHERE i.move_id = ANY($1)
                 AND ($3::boolean IS NULL OR $3 = NOT coalesce(b.status = 'active', f.status = 'active'
                      -- A list without anybody who gets the mail would swallow it.
                      AND mail.recipients(f.id) <> '{}'
                      AND mail.customer_forwards(c.status, c.suspension_reason, c.sending_blocked_at, f.automatic),
                      false))
               ORDER BY 8, i.item_id"#,
            &moves(parts),
            since,
            gone
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        let items = rows.into_iter().map(|row| {
            // The server has other IDs for these domains; the mover knows them.
            let mirrored = row.second_names.into_iter().zip(row.second_domains);
            let mirrored: Vec<MirroredName> = mirrored
                .map(|(local_part, id)| MirroredName {
                    local_part,
                    domain: DomainRef {
                        id: EngineDomainId(String::new()),
                        owner_ref: id,
                    },
                })
                .collect();
            let what = if row.kind == "forwarder" {
                let writers = row.writers.map_or(ListWriters::Everybody, |domains| {
                    ListWriters::Only(domains.into_iter().collect())
                });
                MoveWhat::Forwarder(MoveForwarder {
                    hidden_name: row.hidden_name.map(HiddenName::new),
                    destinations: row.destinations.unwrap_or_default(),
                    mirrored,
                    writers: row.is_list.then_some(writers),
                    everyone: row.everyone,
                })
            } else {
                let settings = AccountSettings {
                    display_name: row.display_name,
                    quota_bytes: row.quota_bytes.unwrap_or(0).unsigned_abs(),
                    aliases: row.aliases,
                    mirrored,
                    access: if row.refused {
                        AccountAccess::Refused
                    } else {
                        AccountAccess::Blocked
                    },
                    allowed: AccountUses {
                        imap: row.allow_imap.unwrap_or(false),
                        pop3: row.allow_pop3.unwrap_or(false),
                        manage_sieve: row.allow_manage_sieve.unwrap_or(false),
                        dav: row.allow_dav.unwrap_or(false),
                        sending: row.allow_sending.unwrap_or(false),
                    },
                    locked: row.locked,
                    networks: Vec::new(),
                    programs_only: false,
                    active_sync: false,
                    app_password_place: false,
                };
                if row.shared {
                    MoveWhat::Shared(settings)
                } else {
                    MoveWhat::Mailbox(settings)
                }
            };
            Item {
                move_id: row.move_id,
                of: MoveItem {
                    id: row.item_id,
                    domain: row.domain_id,
                    address: row.address,
                    source_id: row.source_engine_id,
                    target_id: row.target_engine_id,
                    what,
                },
                progress: Progress(row.progress),
                prepared: row.prepared,
                copied: row.copied,
                compared: row.compared,
                finished: row.finished,
            }
        });
        Ok(items.collect())
    }

    /// All items. How far they are does not matter outside a round.
    async fn items(&self, claimed: &Claimed, parts: &[Part]) -> Result<Vec<Item>, StepError> {
        self.load(claimed, parts, claimed.next_run_at, None).await
    }

    /// Goes on with the round until everything is done or the time is over.
    async fn round(
        &self,
        claimed: &Arc<Claimed>,
        parts: &[Part],
        mover: &Arc<dyn Mover>,
        round: Round,
    ) -> Result<Reached, StepError> {
        let until = Instant::now() + self.pace.slice;
        let since = self.begin_round(claimed, parts).await?;
        for item in self.load(claimed, parts, since, Some(true)).await? {
            // What was compared stays as it is. The new server's own worker removes
            // a forwarding address that is not wanted.
            if !item.compared {
                or_gone(within(mover.drop_item(&item.of)).await)?;
                self.forget(claimed, &item).await?;
            }
        }
        let items = self.load(claimed, parts, since, Some(false)).await?;
        let part = self
            .each(claimed, mover, round, until, items, |item| {
                (!item.prepared && !item.compared).then_some(Work::Prepare)
            })
            .await?;
        if part != Reached::Done {
            return Ok(part);
        }
        // Loaded again, because they have their IDs at the target now.
        let items = self.load(claimed, parts, since, Some(false)).await?;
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
    ) -> Result<Reached, StepError> {
        let mut waiting: VecDeque<_> = items
            .into_iter()
            .filter_map(|item| what(&item).map(|work| (work, item)))
            .collect();
        let mut running = JoinSet::new();
        let mut part = Reached::Done;
        let mut failed = None;
        // Each step does at least something.
        let mut begun = false;
        loop {
            while running.len() < self.pace.mailboxes
                && !matches!(part, Reached::Never(_))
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
                Some(Ok(Ok(Reached::Done))) => {}
                Some(Ok(Ok(Reached::More))) => {
                    if part == Reached::Done {
                        part = Reached::More;
                    }
                }
                Some(Ok(Ok(never @ Reached::Never(_)))) => part = never,
                Some(Ok(Err(StepError::Lost))) => return Err(StepError::Lost),
                Some(Ok(Err(error))) => failed = Some(error),
                Some(Err(error)) => {
                    tracing::error!(move_id = %claimed.id, %error, "work on a mailbox stopped");
                    failed = Some(StepError::Why("internal"));
                }
            }
        }
        if part == Reached::Done && !waiting.is_empty() {
            part = Reached::More;
        }
        match (part, failed) {
            (Reached::Never(reason), _) => Ok(Reached::Never(reason)),
            (_, Some(error)) => Err(error),
            (part, None) => Ok(part),
        }
    }

    async fn forget(&self, claimed: &Claimed, item: &Item) -> Result<(), StepError> {
        let mut tx = self.begin(claimed).await?;
        sqlx::query!(
            "DELETE FROM infrastructure.mail_move_items
             WHERE move_id = $1 AND kind = $2 AND item_id = $3",
            item.move_id,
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
    ) -> Result<Reached, StepError> {
        let key = Key::of(&item);
        if item.is_mailbox()
            && round != Round::Last
            && let Some(reason) = within(mover.check_item(&item.of)).await?
        {
            tracing::warn!(mailbox_id = %item.of.id, reason, "this mailbox cannot move");
            self.store_problem(claimed, key, reason, None).await?;
            return Ok(Reached::Never(reason));
        }
        let id = within(mover.prepare_item(&item.of)).await?;
        let mut tx = self.begin(claimed).await?;
        sqlx::query!(
            "UPDATE infrastructure.mail_move_items SET target_engine_id = $4, prepared_at = now(), problem = NULL, problem_message = NULL
             WHERE move_id = $1 AND kind = $2 AND item_id = $3",
            item.move_id,
            item.kind(),
            item.of.id,
            id
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(Reached::Done)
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
    ) -> Result<Reached, StepError> {
        let key = Key::of(&item);
        let result = self.copy_all(claimed, mover, round, until, item).await;
        let Err(StepError::Refused(message)) = &result else {
            return result;
        };
        tracing::warn!(mailbox_id = %key.item, message, "the new mail server refuses a message");
        self.store_problem(claimed, key, REFUSED_MESSAGE, Some(message))
            .await?;
        if round == Round::Last {
            return result;
        }
        Ok(Reached::Never(REFUSED_MESSAGE))
    }

    async fn store_problem(
        &self,
        claimed: &Claimed,
        item: Key,
        problem: &str,
        message: Option<&str>,
    ) -> Result<(), StepError> {
        let mut tx = self.begin(claimed).await?;
        sqlx::query!(
            "UPDATE infrastructure.mail_move_items SET problem = $3, problem_message = $4
             WHERE move_id = $1 AND kind = 'mailbox' AND item_id = $2",
            item.move_id,
            item.item,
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
    ) -> Result<Reached, StepError> {
        let of = &item.of;
        let key = Key::of(&item);
        // Never copied again after this: the marks may be gone already.
        if !item.compared {
            if round != Round::Copy {
                within(mover.silence(of, true)).await?;
            }
            let mut progress = item.progress.clone();
            loop {
                let step = refused(within(mover.copy(of, &progress)).await)?;
                self.store_progress(claimed, key, &step.progress, step.found, step.copied)
                    .await?;
                if step.done {
                    break;
                }
                if Instant::now() >= until {
                    return Ok(Reached::More);
                }
                progress = step.progress;
            }
            within(mover.copy_rest(of)).await?;
            let comparison = match round {
                Round::Copy => None,
                Round::Close | Round::Last => Some(within(mover.compare(of)).await?),
            };
            let agrees = comparison.is_none_or(|comparison| comparison.agrees());
            self.store_copied(claimed, key, comparison.map(Into::into), agrees, round)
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
                item.move_id,
                of.id
            )
            .execute(tx.conn())
            .await?;
            tx.commit().await?;
        }
        Ok(Reached::Done)
    }

    async fn store_progress(
        &self,
        claimed: &Claimed,
        item: Key,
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
            item.move_id,
            item.item,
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
                   FROM infrastructure.mail_move_items
                   WHERE move_id IN (SELECT id FROM infrastructure.mail_moves
                                     WHERE id = $1 OR (main_move_id = $1 AND ended_at IS NULL))) i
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
        item: Key,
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
            item.move_id,
            item.item,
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

/// Where the state of an item is stored.
#[derive(Clone, Copy)]
struct Key {
    move_id: Uuid,
    item: Uuid,
}

impl Key {
    const fn of(item: &Item) -> Self {
        Self {
            move_id: item.move_id,
            item: item.of.id,
        }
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
