//! The copy of old mail into the shared mailbox of a hand-over ([`crate::handover`]).
//!
//! The mail server copies, and the worker only tells it what. For that the closed mailbox is open
//! for a moment, for nobody but this worker. The database says so before it opens, and no longer
//! after it is closed. So whatever happens to the worker, the next one finds it and closes it.

use std::time::{Duration, Instant};

use resellermail_mail_engine::{AccountRef, MailError, OldMail};
use resellermail_rbac::SystemTx;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    OldMailProblem, Worker,
    handover::FULL,
    work::{MINUTE, StepError, backoff},
};

/// Another worker takes over after this time, and [`SETTLED`] more. Renewed before each request.
const LEASE_SECONDS: f64 = 180.0;
/// Less than that, also for several requests that belong together.
const LIMIT: Duration = Duration::from_secs(150);
/// The mail server ends a request whose sender is gone within that time. What it did of it can be
/// seen only after that.
const SETTLED: f64 = 6.0;
/// Then the mailbox is closed and the next one has its turn.
const TURN: Duration = Duration::from_secs(60);
/// So often the server can refuse the same before the copy ends.
const ATTEMPTS: i16 = 5;

struct Claimed {
    mailbox_id: Uuid,
    shared_id: Uuid,
    domain_id: Uuid,
    domain_engine_id: Option<String>,
    engine_id: Option<String>,
    shared_engine_id: Option<String>,
    /// What the mail server calls the closed one.
    address: String,
    former: Vec<String>,
    shared_address: String,
    shared_former: Vec<String>,
    folder: String,
    old_mail: String,
    reached_at: Option<OffsetDateTime>,
    total: Option<i64>,
    /// So much fits into the shared mailbox.
    most_bytes: i64,
    undone: bool,
    /// As `mail.copy_of_old_mail` says.
    can: String,
    /// Somebody else has left it open.
    was_open: bool,
    failures: i16,
    leased_until: OffsetDateTime,
}

/// Why the work on it stops now.
enum End {
    /// Its turn is over, or something else has to happen first.
    Later(f64),
    Done,
    Failed(OldMailProblem),
}

impl Claimed {
    fn person(&self) -> Option<AccountRef> {
        self.engine_id.clone().map(|id| AccountRef {
            id,
            address: self.address.clone(),
            mailbox: Some(self.mailbox_id),
            former: self.former.clone(),
        })
    }
    fn shared(&self) -> Option<AccountRef> {
        self.shared_engine_id.clone().map(|id| AccountRef {
            id,
            address: self.shared_address.clone(),
            mailbox: Some(self.shared_id),
            former: self.shared_former.clone(),
        })
    }
    fn wanted(&self) -> bool {
        !self.undone && matches!(self.old_mail.as_str(), "waiting" | "copying")
    }
    /// Whether this work opens it.
    fn opens(&self) -> bool {
        self.wanted() && self.can == "go"
    }
}

fn number(count: u64) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

async fn in_time<T>(work: impl Future<Output = Result<T, MailError>>) -> Result<T, StepError> {
    match tokio::time::timeout(LIMIT, work).await {
        Ok(done) => Ok(done?),
        Err(_) => Err(StepError::Timeout),
    }
}

impl Worker {
    pub(crate) async fn run_old_mail(&self) -> Result<bool, sqlx::Error> {
        let Some(mut claimed) = self.claim_old_mail().await? else {
            return Ok(false);
        };
        let mut opened = claimed.was_open;
        let mut result = self.copy(&mut claimed, &mut opened).await;
        if opened {
            // In any case, and before anybody hears that it is done.
            let closed = match claimed.person() {
                Some(person) => in_time(self.engine.close_old_mail(&person)).await,
                None => Ok(()),
            };
            match closed {
                Ok(()) => opened = false,
                Err(error) => result = Err(error),
            }
        }
        if let Err(error) = &result {
            tracing::warn!(mailbox_id = %claimed.mailbox_id, %error, still_open = opened,
                failures = claimed.failures + 1, "copy of old mail interrupted");
        }
        self.store_end(&claimed, result, opened).await?;
        Ok(true)
    }

    async fn claim_old_mail(&self) -> Result<Option<Claimed>, sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        // From here on the usual work leaves the mailbox alone, if this one opens it.
        let found = sqlx::query!(
            r#"WITH due AS (
                   SELECT h.mailbox_id, h.open_there, mail.copy_of_old_mail(h.mailbox_id) AS can
                   FROM mail.handovers h
                   JOIN mail.mailboxes m ON m.id = h.mailbox_id
                   JOIN mail.domains d ON d.id = h.domain_id
                   JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
                   WHERE n.name = $1 AND h.next_run_at <= now()
                     AND (h.open_there OR h.old_mail IN ('waiting', 'copying'))
                     AND (h.leased_until IS NULL
                          OR h.leased_until <= now() - make_interval(secs => $3))
                     AND (m.leased_until IS NULL OR m.leased_until <= now())
                   ORDER BY h.undone_at IS NULL, h.next_run_at
                   LIMIT 1 FOR UPDATE OF h, m SKIP LOCKED
               )
               UPDATE mail.handovers h
               SET leased_until = now() + make_interval(secs => $2),
                   open_there = h.open_there OR due.can = 'go' AND h.undone_at IS NULL
               FROM due WHERE h.mailbox_id = due.mailbox_id
               RETURNING h.mailbox_id, due.open_there AS was_open, due.can AS "can!""#,
            &*self.node,
            LEASE_SECONDS,
            SETTLED
        )
        .fetch_optional(tx.conn())
        .await?;
        let claimed = match found {
            Some(found) => sqlx::query_as!(
                Claimed,
                r#"SELECT h.mailbox_id, h.shared_id, h.domain_id, d.engine_id AS domain_engine_id,
                           m.engine_id, s.engine_id AS shared_engine_id,
                           mail.closed_name(m.id) || '@' || d.name AS "address!",
                           ARRAY(SELECT n.local_part || '@' || d.name FROM mail.former_names n
                                 WHERE n.mailbox_id = m.id AND NOT n.alias
                                 UNION SELECT m.local_part || '@' || d.name) AS "former!",
                           s.local_part || '@' || d.name AS "shared_address!",
                           ARRAY(SELECT DISTINCT n.local_part || '@' || d.name
                                 FROM mail.former_names n
                                 WHERE n.mailbox_id = s.id AND NOT n.alias) AS "shared_former!",
                           h.folder, h.old_mail, h.reached_at, h.total,
                           least(s.quota_bytes, (SELECT l.storage_bytes
                                                 FROM billing.limits(h.customer_id) l))
                               AS "most_bytes!",
                           h.undone_at IS NOT NULL AS "undone!", $2::text AS "can!",
                           $3::boolean AS "was_open!", h.failures,
                           h.leased_until AS "leased_until!"
                       FROM mail.handovers h
                       JOIN mail.mailboxes m ON m.id = h.mailbox_id
                       JOIN mail.mailboxes s ON s.id = h.shared_id
                       JOIN mail.domains d ON d.id = h.domain_id
                       WHERE h.mailbox_id = $1"#,
                found.mailbox_id,
                found.can,
                found.was_open
            )
            .fetch_optional(tx.conn())
            .await?,
            None => None,
        };
        tx.commit().await?;
        Ok(claimed)
    }

    /// `opened` says whether the mailbox can be open on the mail server afterwards.
    async fn copy(&self, claimed: &mut Claimed, opened: &mut bool) -> Result<End, StepError> {
        if !claimed.opens() {
            return Ok(match claimed.can.as_str() {
                "over" if claimed.wanted() => End::Failed(OldMailProblem::SharedDeleted),
                _ => End::Later(MINUTE),
            });
        }
        let (Some(person), Some(shared)) = (claimed.person(), claimed.shared()) else {
            return Ok(End::Later(MINUTE));
        };
        if in_time(self.engine.old_mail_is_encrypted(&person)).await? {
            return Ok(End::Failed(OldMailProblem::Encrypted));
        }
        if !self.goes_on(claimed, true).await? {
            return Ok(End::Later(0.0));
        }
        let end = Instant::now() + TURN;
        *opened = true;
        let folder = &claimed.folder;
        let old = in_time(self.engine.open_old_mail(&person, &shared, folder)).await?;
        if claimed.total.is_none() {
            let count = in_time(old.count()).await?;
            let (total, unreadable) = (number(count.messages), number(count.unreadable));
            let mut tx = self.result_of_copy(claimed).await?;
            sqlx::query!(
                "UPDATE mail.handovers SET total = $3, unreadable = $4
                 WHERE mailbox_id = $1 AND leased_until = $2",
                claimed.mailbox_id,
                claimed.leased_until,
                total,
                unreadable
            )
            .execute(tx.conn())
            .await?;
            tx.commit().await?;
        }
        while Instant::now() < end {
            if let Some(end) = self.copy_batch(claimed, &*old).await? {
                return Ok(end);
            }
        }
        Ok(End::Later(0.0))
    }

    /// `None`: there may be more.
    async fn copy_batch(
        &self,
        claimed: &mut Claimed,
        old: &dyn OldMail,
    ) -> Result<Option<End>, StepError> {
        if !self.goes_on(claimed, false).await? {
            return Ok(Some(End::Later(0.0)));
        }
        let Some(batch) = in_time(old.next(claimed.reached_at)).await? else {
            return Ok(Some(End::Done));
        };
        if !batch.parts.is_empty() {
            let used = in_time(old.used()).await?;
            let after = i128::from(used) + i128::from(batch.bytes);
            if after * 100 >= i128::from(claimed.most_bytes) * i128::from(FULL) {
                return Ok(Some(End::Failed(OldMailProblem::Full)));
            }
        }
        let mut refused = 0;
        for part in &batch.parts {
            if !self.goes_on(claimed, false).await? {
                return Ok(Some(End::Later(0.0)));
            }
            let copied = in_time(old.copy(part)).await?;
            if copied.full {
                return Ok(Some(End::Failed(OldMailProblem::Full)));
            }
            refused += copied.refused;
        }
        let mut tx = self.result_of_copy(claimed).await?;
        sqlx::query!(
            "UPDATE mail.handovers
             SET reached_at = $3, copied = copied + $4, refused = refused + $5, failures = 0
             WHERE mailbox_id = $1 AND leased_until = $2",
            claimed.mailbox_id,
            claimed.leased_until,
            batch.until,
            number(batch.messages.saturating_sub(refused)),
            number(refused)
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        claimed.reached_at = Some(batch.until);
        claimed.failures = 0;
        Ok(None)
    }

    async fn result_of_copy(&self, claimed: &Claimed) -> Result<SystemTx, StepError> {
        let found = self.still_here(claimed.domain_id, claimed.domain_engine_id.as_deref());
        found.await?.ok_or(StepError::Moved)
    }

    /// Asked before each request that writes: whether the mailbox still belongs to this worker,
    /// and nobody took the hand-over back, suspended anything or moves the domain. If so, there is
    /// time for the request.
    async fn goes_on(&self, claimed: &mut Claimed, opens: bool) -> Result<bool, StepError> {
        let mut tx = self.result_of_copy(claimed).await?;
        let renewed = sqlx::query_scalar!(
            r#"UPDATE mail.handovers
               SET leased_until = now() + make_interval(secs => $3), old_mail = 'copying',
                   password_gone = password_gone OR $4
               WHERE mailbox_id = $1 AND leased_until = $2 AND undone_at IS NULL AND open_there
                 AND mail.copy_of_old_mail(mailbox_id) = 'go'
               RETURNING leased_until AS "leased_until!""#,
            claimed.mailbox_id,
            claimed.leased_until,
            LEASE_SECONDS,
            opens
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        if let Some(until) = renewed {
            claimed.leased_until = until;
        }
        Ok(renewed.is_some())
    }

    async fn store_end(
        &self,
        claimed: &Claimed,
        result: Result<End, StepError>,
        still_open: bool,
    ) -> Result<(), sqlx::Error> {
        let id = claimed.mailbox_id;
        let engine_id = claimed.domain_engine_id.as_deref();
        let Some(mut tx) = self.still_here(claimed.domain_id, engine_id).await? else {
            return Ok(());
        };
        // The usual work follows: it takes the person out of the shared mailbox, if an older
        // attempt has put him there again. In this order, as everywhere.
        for mailbox in [id, claimed.shared_id] {
            sqlx::query!(
                "UPDATE mail.mailboxes SET revision = revision + 1, next_run_at = now()
                 WHERE id = $1 AND status IN ('provisioning', 'active') AND $2",
                mailbox,
                claimed.was_open || claimed.opens()
            )
            .execute(tx.conn())
            .await?;
        }
        let (error, end) = match result {
            Err(error) => {
                let waits = backoff(claimed.failures, &error, true);
                let lasting = !matches!(&error, StepError::Timeout | StepError::Moved)
                    && !matches!(&error, StepError::Mail(error) if error.is_retryable());
                if lasting && claimed.failures + 1 >= ATTEMPTS && !still_open {
                    (Some(error.kind()), End::Failed(OldMailProblem::Other))
                } else {
                    (Some(error.kind()), End::Later(waits.max(SETTLED)))
                }
            }
            Ok(end) => (None, end),
        };
        let (state, problem, waits) = match end {
            End::Later(waits) => (None, None, waits),
            _ if !claimed.wanted() => (None, None, MINUTE),
            End::Done => (Some("done"), None, 0.0),
            End::Failed(problem) => (Some("failed"), Some(problem.as_str()), 0.0),
        };
        let stored = sqlx::query!(
            r#"UPDATE mail.handovers SET
                   leased_until = NULL, open_there = $3,
                   next_run_at = CASE WHEN undone_at IS NULL OR $4::text IS NOT NULL
                                      THEN now() + make_interval(secs => $5) ELSE now() END,
                   failures = CASE WHEN $4::text IS NULL THEN 0 ELSE least(failures + 1, 1000) END,
                   last_error = $4,
                   old_mail = CASE WHEN $6::text = 'done' AND refused > 0 THEN 'failed'
                                   ELSE coalesce($6, old_mail) END,
                   problem = CASE WHEN $6::text = 'done' AND refused > 0 THEN 'messages_refused'
                                  ELSE coalesce($7, problem) END,
                   finished_at = CASE WHEN $6::text IS NOT NULL THEN now() ELSE finished_at END
               WHERE mailbox_id = $1 AND leased_until = $2
               RETURNING undone_at IS NOT NULL AND NOT open_there AS "gone!", old_mail, copied"#,
            id,
            claimed.leased_until,
            still_open,
            error,
            waits,
            state,
            problem
        )
        .fetch_optional(tx.conn())
        .await?;
        let Some(stored) = stored else {
            tracing::warn!(mailbox_id = %id, "the copy took too long; its result is not used");
            return Ok(());
        };
        if stored.gone {
            sqlx::query!("DELETE FROM mail.handovers WHERE mailbox_id = $1", id)
                .execute(tx.conn())
                .await?;
        }
        tx.commit().await?;
        if state.is_some() {
            tracing::info!(mailbox_id = %id, old_mail = stored.old_mail, copied = stored.copied,
                "copy of old mail has ended");
        }
        Ok(())
    }
}
