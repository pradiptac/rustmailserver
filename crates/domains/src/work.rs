use std::{sync::Arc, time::Duration};

use resellermail_audit::{Action, Event};
use resellermail_core::CustomerId;
use resellermail_dns::{ExpectedRecord, Finding, RecordPurpose, RecordState, Resolver};
use resellermail_mail_engine::{
    CreateDomainRequest, DnsRecord, DomainRef, EngineDomainId, MailEngine, MailError, RULES,
    Unconfirmed,
};
use resellermail_nodes::{Failure, choose_node};
use resellermail_rbac::{Db, SystemTx, Tenant};
use serde_json::json;
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::{
    CLAIM_DAYS, DomainError, NO_SERVER,
    names::{Permanent, SPF, mx_of, permanent, spf_of},
    parse_purpose, programs,
};

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(3600);
const DAY: Duration = Duration::from_secs(24 * 3600);
/// Another worker takes over a domain after this time. Longer than any step.
const LEASE_SECONDS: f64 = 120.0;
const STEP_TIMEOUT: Duration = Duration::from_secs(90);
/// The longest wait for a mail server with room.
const SERVER_WAIT: Duration = Duration::from_secs(300);
/// Ed25519 and RSA, which the mail server generates after the domain.
const DKIM_KEYS: usize = 2;
/// Collects no reports and asks nobody to refuse mail: a stricter policy is
/// right only after the owner has seen that all of their senders pass.
const DMARC: &str = "v=DMARC1; p=none";

/// How long the worker waits for the mail server's DKIM keys and for the
/// permanent name within one step.
#[derive(Clone, Copy, Debug)]
pub struct Pace {
    pub keys_every: Duration,
    pub keys_at_most: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            keys_every: Duration::from_secs(1),
            keys_at_most: Duration::from_secs(20),
        }
    }
}

/// Brings domains into the state that the database asks for, one step at a
/// time. Every step can be repeated.
#[derive(Clone)]
pub struct Worker {
    db: Db,
    engine: Arc<dyn MailEngine>,
    resolver: Resolver,
    /// Name of the mail node that `engine` talks to.
    node: Arc<str>,
    pace: Pace,
    claims: bool,
}

struct Claimed {
    id: Uuid,
    customer_id: Uuid,
    name: String,
    status: String,
    suspended: bool,
    engine_id: Option<String>,
    /// None: a call to the mail server was not confirmed.
    engine_enabled: Option<bool>,
    failures: i16,
    /// The work before this was cut off.
    unconfirmed: Unconfirmed,
    /// None: not on any mail server yet.
    mail_node_id: Option<Uuid>,
    /// Proven, but no mail server had room.
    waits: bool,
    /// To notice a request that arrives during the work.
    next_run_at: time::OffsetDateTime,
    /// Unique among the claims of this domain, so that nobody stores a result too late.
    leased_until: time::OffsetDateTime,
    seconds: f64,
    expired: bool,
    /// What the mail server has to be told besides on and off.
    settings_revision: i64,
    applied_settings: i64,
    second: bool,
    sending: bool,
    catch_all: Option<String>,
    mx_elsewhere: bool,
    sent_elsewhere: Option<bool>,
    /// The server has the rules for these.
    has_rules: bool,
    name_taken: bool,
    customer_active: bool,
}

#[derive(Debug, thiserror::Error)]
enum StepError {
    #[error(transparent)]
    Mail(#[from] MailError),
    #[error("the mail server has no DKIM keys yet")]
    Keys,
    #[error("no mail server has room")]
    NoServer,
    #[error("the domain is on another mail server now")]
    Moved,
    #[error("no result in time")]
    Timeout,
    #[error(transparent)]
    Domain(#[from] DomainError),
}

impl From<sqlx::Error> for StepError {
    fn from(error: sqlx::Error) -> Self {
        Self::Domain(error.into())
    }
}

impl StepError {
    fn kind(&self) -> &'static str {
        match self {
            Self::Mail(error) => Failure::from(error).as_str(),
            Self::Keys => "keys_missing",
            Self::NoServer => NO_SERVER,
            Self::Moved => "moved",
            Self::Timeout => "timeout",
            Self::Domain(_) => "internal",
        }
    }

    /// The mail server may have done something nevertheless.
    const fn cut_off(&self) -> bool {
        matches!(self, Self::Timeout | Self::Mail(MailError::Unavailable(_)))
    }
}

/// Often while someone is probably waiting, rarely later.
const fn patience(seconds: f64) -> Duration {
    if seconds < 3600.0 {
        MINUTE
    } else if seconds < 86400.0 {
        Duration::from_secs(600)
    } else if seconds < 30.0 * 86400.0 {
        HOUR
    } else {
        DAY
    }
}

impl Worker {
    pub fn new(
        db: Db,
        engine: Arc<dyn MailEngine>,
        resolver: Resolver,
        node: &str,
        pace: Pace,
    ) -> Self {
        Self {
            db,
            engine,
            resolver,
            node: node.into(),
            pace,
            claims: true,
        }
    }

    /// Leaves domains without proof to other workers. Anybody can add those, and
    /// make their lookups slow.
    #[must_use]
    pub fn without_claims(mut self) -> Self {
        self.claims = false;
        self
    }

    /// Works on the domain that is due first; those that need a change on the mail
    /// server go before mere lookups. `false` if there is none.
    /// `Err` means that the result could not be stored; the domain comes back.
    pub async fn run_once(&self) -> Result<bool, sqlx::Error> {
        self.names_arrive().await?;
        let Some(domain) = self.claim().await? else {
            return Ok(false);
        };
        let work = async {
            let result = self.step(&domain).await;
            // Also when the server refuses the work, it should act on what it has
            // stored before.
            if !result.as_ref().is_err_and(StepError::cut_off) {
                domain.unconfirmed.settle(self.engine.refresh()).await?;
            }
            result
        };
        let result = tokio::time::timeout(STEP_TIMEOUT, work)
            .await
            .unwrap_or(Err(StepError::Timeout));
        match result {
            Ok(next) => self.release(&domain, next, None).await?,
            Err(error) => {
                // 10 s, 20 s, 40 s, ... up to one hour.
                let exponent = u32::try_from(domain.failures.clamp(0, 9)).unwrap_or(0);
                // A domain that has to be blocked must not stay open for an hour
                // after an outage.
                let blocking = domain.suspended && domain.engine_enabled != Some(false);
                let outage = match &error {
                    StepError::Mail(error) => error.is_retryable(),
                    error => matches!(error, StepError::Timeout),
                };
                let longest = match error {
                    StepError::NoServer => SERVER_WAIT,
                    _ if blocking && outage => MINUTE,
                    _ => HOUR,
                };
                let next = Duration::from_secs(10 << exponent).min(longest);
                tracing::warn!(domain_id = %domain.id, status = domain.status, %error,
                    failures = domain.failures + 1, "domain step failed");
                self.release(&domain, next, Some(&error)).await?;
            }
        }
        Ok(true)
    }

    /// While an address goes from one mailbox to another, mail to unknown names is refused in
    /// its domain. Afterwards the mailbox for that gets it again.
    async fn names_arrive(&self) -> Result<(), sqlx::Error> {
        loop {
            let mut tx = self.db.begin_system().await?;
            let found = sqlx::query_scalar!(r#"SELECT mail.names_arrive() AS "found!""#);
            let found = found.fetch_one(tx.conn()).await?;
            tx.commit().await?;
            if !found {
                return Ok(());
            }
        }
    }

    /// Domains on their way to this mail server that get mail here already, and are
    /// suspended now: refuses their mail. Without waiting for the move worker, which
    /// is off most of the time. That one switches them on again. `false` if there is
    /// none.
    pub async fn block_moving_once(&self) -> Result<bool, sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        let due = sqlx::query_scalar!(
            "SELECT m.id FROM infrastructure.mail_moves m
             JOIN infrastructure.mail_nodes n ON n.id = m.target_node_id
             WHERE n.name = $1 AND m.status = 'redirecting' AND m.target_engine_id IS NOT NULL
               AND m.target_enabled IS NOT FALSE AND mail.domain_refuses_mail(m.domain_id)
             ORDER BY m.id",
            &*self.node
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        let mut blocked = false;
        for id in due {
            match tokio::time::timeout(STEP_TIMEOUT, self.block_moving(id))
                .await
                .unwrap_or(Err(StepError::Timeout))
            {
                Ok(()) => blocked = true,
                Err(StepError::Domain(DomainError::Database(error))) => return Err(error),
                // Comes back at the next look.
                Err(error) => {
                    tracing::warn!(move_id = %id, %error, "cannot block a domain that moves here");
                }
            }
        }
        Ok(blocked)
    }

    /// Asks the mail server which rules it has, and wakes the domains that waited for them.
    pub async fn rules_once(&self) -> Result<bool, sqlx::Error> {
        let rules = match tokio::time::timeout(STEP_TIMEOUT, self.engine.rules()).await {
            Ok(Ok(rules)) => i32::try_from(rules).unwrap_or(i32::MAX),
            // The next look will tell. What was known before is still the best guess.
            Ok(Err(error)) => {
                tracing::debug!(%error, "cannot ask the mail server for its rules");
                return Ok(false);
            }
            Err(_) => return Ok(false),
        };
        let mut tx = self.db.begin_system().await?;
        let changed = sqlx::query_scalar!(
            "UPDATE infrastructure.mail_nodes SET rules_version = $2
             WHERE name = $1 AND rules_version <> $2 RETURNING id",
            &*self.node,
            rules
        )
        .fetch_optional(tx.conn())
        .await?;
        if let Some(node) = changed.filter(|_| rules >= needed_rules()) {
            sqlx::query!(
                "UPDATE mail.domains SET next_run_at = now()
                 WHERE mail_node_id = $1 AND status = 'active' AND next_run_at > now()
                   AND (mx_elsewhere IS DISTINCT FROM sent_elsewhere
                        OR settings_revision <> applied_settings)",
                node
            )
            .execute(tx.conn())
            .await?;
        }
        tx.commit().await?;
        if changed.is_some() {
            tracing::info!(
                node = &*self.node,
                rules,
                "the mail server has other rules now"
            );
        }
        Ok(false)
    }

    async fn block_moving(&self, move_id: Uuid) -> Result<(), StepError> {
        let mut tx = self.db.begin_system().await?;
        sqlx::query!("SELECT infrastructure.lock_target($1)", move_id)
            .execute(tx.conn())
            .await?;
        // Once more, because the move may have gone on meanwhile.
        let found = sqlx::query!(
            r#"SELECT domain_id, target_engine_id AS "engine_id!" FROM infrastructure.mail_moves
               WHERE id = $1 AND status = 'redirecting' AND target_engine_id IS NOT NULL
                 AND target_enabled IS NOT FALSE AND mail.domain_refuses_mail(domain_id)"#,
            move_id
        )
        .fetch_optional(tx.conn())
        .await?;
        let Some(found) = found else {
            return Ok(());
        };
        let own = DomainRef {
            id: EngineDomainId(found.engine_id),
            owner_ref: found.domain_id,
        };
        self.engine.set_domain_enabled(&own, false).await?;
        // Always, because nothing notes whether a call before this was cut off.
        self.engine.refresh().await?;
        sqlx::query!(
            "UPDATE infrastructure.mail_moves SET target_enabled = false WHERE id = $1",
            move_id
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        tracing::info!(domain_id = %found.domain_id, "suspended domain blocked during its move");
        Ok(())
    }

    async fn claim(&self) -> Result<Option<Claimed>, sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        let claimed = sqlx::query_as!(
            Claimed,
            r#"
            WITH node AS (SELECT id, rules_version FROM infrastructure.mail_nodes WHERE name = $1), due AS (
                SELECT d.id FROM mail.domains d, node
                WHERE d.status <> 'deleted' AND d.next_run_at <= now()
                  -- During a move only what blocks.
                  AND (d.moving_since IS NULL OR (d.server_work AND d.status = 'active'))
                  AND (d.leased_until IS NULL OR d.leased_until <= now())
                  AND (d.mail_node_id IS NULL OR d.mail_node_id = node.id)
                  AND ($4 OR d.status <> 'pending')
                ORDER BY d.server_work DESC, d.next_run_at LIMIT 1 FOR UPDATE OF d SKIP LOCKED
            )
            UPDATE mail.domains d
            SET leased_until = now() + make_interval(secs => $2), unconfirmed = true
            FROM due, node WHERE d.id = due.id
            RETURNING d.id, d.customer_id, d.name, d.status,
                d.suspension_reason IS NOT NULL AS "suspended!", d.engine_id, d.engine_enabled,
                d.failures, old.unconfirmed AS "unconfirmed!", d.name_taken, d.mail_node_id, d.next_run_at,
                d.last_error IS NOT DISTINCT FROM $5 AS "waits!",
                d.leased_until AS "leased_until!",
                extract(epoch FROM now() - coalesce(d.verified_at, d.created_at))::float8
                    AS "seconds!",
                d.created_at < now() - make_interval(days => $3)
                    AND (SELECT infrastructure.time_is_sure()) AS "expired!",
                d.settings_revision, d.applied_settings, d.main_domain_id IS NOT NULL AS "second!",
                d.sending_since IS NOT NULL AS "sending!",
                mail.catch_all_address(d.id) AS catch_all, d.mx_elsewhere, d.sent_elsewhere,
                node.rules_version >= $6 AS "has_rules!",
                identity.tenant_active(NULL, d.customer_id) AS "customer_active!"
            "#,
            &*self.node,
            LEASE_SECONDS,
            CLAIM_DAYS,
            self.claims,
            NO_SERVER,
            needed_rules()
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(claimed)
    }

    /// Locks the domain if it is still where the work happened. Mail servers use
    /// the same numbers, so after a move a late result would describe something
    /// else. To be called first in every transaction that stores a result.
    async fn still_here(tx: &mut SystemTx, domain: &Claimed) -> Result<bool, sqlx::Error> {
        let found = sqlx::query_scalar!(
            "SELECT id FROM mail.domains
             WHERE id = $1 AND ($2::uuid IS NULL OR mail_node_id = $2)
               AND ($3::text IS NULL OR engine_id = $3)
             FOR NO KEY UPDATE",
            domain.id,
            domain.mail_node_id,
            domain.engine_id
        )
        .fetch_optional(tx.conn())
        .await?;
        Ok(found.is_some())
    }

    /// A request that came in meanwhile keeps its time.
    async fn release(
        &self,
        domain: &Claimed,
        next: Duration,
        error: Option<&StepError>,
    ) -> Result<(), sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        if !Self::still_here(&mut tx, domain).await? {
            tracing::warn!(domain_id = %domain.id, "a result arrived after the domain had moved");
            return Ok(());
        }
        sqlx::query!(
            "UPDATE mail.domains SET
                 leased_until = NULL,
                 next_run_at = CASE WHEN next_run_at = $2
                                    THEN now() + make_interval(secs => $3) ELSE next_run_at END,
                 failures = CASE WHEN $4::text IS NULL THEN 0 ELSE least(failures + 1, 1000) END,
                 last_error = $4, unconfirmed = $6
             WHERE id = $1 AND leased_until = $5",
            domain.id,
            domain.next_run_at,
            next.as_secs_f64(),
            error.map(StepError::kind),
            domain.leased_until,
            domain.unconfirmed.get() || error.is_some_and(StepError::cut_off)
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await
    }

    /// Returns when to come back.
    async fn step(&self, domain: &Claimed) -> Result<Duration, StepError> {
        match domain.status.as_str() {
            // A proven claim waits for the platform, not its owner.
            "pending" if domain.expired && !domain.name_taken && !domain.waits => {
                self.expire(domain).await
            }
            "pending" if domain.waits && !domain.customer_active => Err(StepError::NoServer),
            // Restoring the customer does not wake the domain; an hour is short
            // enough, and its owner can ask for a check.
            "pending" | "verified" if !domain.customer_active => Ok(HOUR),
            "pending" => self.prove(domain).await,
            "verified" => self.provision(domain).await,
            "active" => self.maintain(domain).await,
            "deleting" => self.remove(domain).await,
            _ => Err(DomainError::Data("domain status").into()),
        }
    }

    async fn record(
        tx: &mut SystemTx,
        domain: &Claimed,
        action: Action,
    ) -> Result<(), sqlx::Error> {
        let event = Event {
            action,
            actor: None,
            resource: ("domain", domain.id),
            tenant: Tenant::Customer(CustomerId::from_uuid(domain.customer_id)),
            client: None,
            detail: json!({"name": domain.name}),
        };
        resellermail_audit::record(tx.conn(), event).await
    }

    async fn expire(&self, domain: &Claimed) -> Result<Duration, StepError> {
        self.end(domain, "pending", Action::DomainClaimExpired)
            .await?;
        Ok(DAY)
    }

    /// Keeps the row as history.
    async fn end(&self, domain: &Claimed, from: &str, action: Action) -> Result<(), StepError> {
        let mut tx = self.db.begin_system().await?;
        if !Self::still_here(&mut tx, domain).await? {
            return Err(StepError::Moved);
        }
        let ended = sqlx::query!(
            "UPDATE mail.domains SET status = 'deleted', deleted_at = now(), name_taken = false,
                 main_domain_id = NULL, catch_all_mailbox_id = NULL, suspended_with_main = false
             WHERE id = $1 AND status = $2",
            domain.id,
            from
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
        if ended > 0 {
            sqlx::query!(
                "DELETE FROM mail.domain_dns_records WHERE domain_id = $1",
                domain.id
            )
            .execute(tx.conn())
            .await?;
            sqlx::query!(
                "DELETE FROM mail.program_dns_records WHERE domain_id = $1",
                domain.id
            )
            .execute(tx.conn())
            .await?;
            Self::record(&mut tx, domain, action).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn prove(&self, domain: &Claimed) -> Result<Duration, StepError> {
        let (states, _) = self.check_records(domain).await?;
        if states != [RecordState::Verified] {
            let gone = [RecordState::Missing, RecordState::Incorrect];
            let gone = states.iter().any(|state| gone.contains(state));
            if domain.name_taken && gone {
                self.set_name_taken(domain, false).await?;
            }
            if domain.waits && !gone {
                return Err(StepError::NoServer);
            }
            return Ok(next_check(&states, domain.seconds));
        }
        let mut tx = self.db.begin_system().await?;
        let claim = sqlx::query!(
            "SELECT wanted_node_id FROM mail.domains WHERE id = $1 AND status = 'pending'
             FOR NO KEY UPDATE",
            domain.id
        )
        .fetch_optional(tx.conn())
        .await?;
        let Some(claim) = claim else {
            // Deleted in the meantime.
            return Ok(Duration::ZERO);
        };
        let node = choose_node(&mut tx, domain.customer_id, claim.wanted_node_id)
            .await?
            .ok_or(StepError::NoServer)?;
        // The unique index decides between customers who prove the same name at
        // the same moment.
        let result = sqlx::query!(
            "UPDATE mail.domains
             SET status = 'verified', verified_at = now(), mail_node_id = $2, name_taken = false
             WHERE id = $1 AND status = 'pending'",
            domain.id,
            node
        )
        .execute(tx.conn())
        .await;
        match result {
            Ok(_) => {
                Self::record(&mut tx, domain, Action::DomainVerified).await?;
                tx.commit().await?;
                tracing::info!(domain_id = %domain.id, mail_node_id = %node, "domain verified");
            }
            Err(error)
                if error
                    .as_database_error()
                    .is_some_and(|error| error.is_unique_violation()) =>
            {
                drop(tx);
                self.set_name_taken(domain, true).await?;
                return Ok(HOUR);
            }
            Err(error) => return Err(error.into()),
        }
        Ok(Duration::ZERO)
    }

    async fn set_name_taken(&self, domain: &Claimed, taken: bool) -> Result<(), sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        sqlx::query!(
            "UPDATE mail.domains SET name_taken = $2 WHERE id = $1 AND status = 'pending'",
            domain.id,
            taken
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await
    }

    /// Creates the domain on the mail server and learns its records.
    async fn provision(&self, domain: &Claimed) -> Result<Duration, StepError> {
        let request = CreateDomainRequest {
            name: domain.name.clone(),
            owner_ref: domain.id,
        };
        let engine_id = self.engine.create_domain(request).await?.value.id;
        let started = tokio::time::Instant::now();
        let mut records = loop {
            let zone = self.engine.get_domain_dns_records(&engine_id).await?;
            if let Some(records) = mail_records(&domain.name, zone) {
                break records;
            }
            if started.elapsed() >= self.pace.keys_at_most {
                return Err(StepError::Keys);
            }
            tokio::time::sleep(self.pace.keys_every).await;
        };
        // Its owner should not have to change the records soon after. Without the
        // name they get those that work now; `Names::follow_once` changes them later.
        loop {
            match permanent(&self.db, domain.id).await? {
                Permanent::Works { name, zone } => {
                    use_permanent(&mut records, &name, &zone);
                    break;
                }
                Permanent::Soon if started.elapsed() < self.pace.keys_at_most => {}
                Permanent::Soon | Permanent::No => break,
            }
            tokio::time::sleep(self.pace.keys_every).await;
        }
        domain.unconfirmed.settle(self.engine.refresh()).await?;
        let mut tx = self.db.begin_system().await?;
        if !Self::still_here(&mut tx, domain).await? {
            return Err(StepError::Moved);
        }
        let active = sqlx::query!(
            "UPDATE mail.domains SET status = 'active', engine_id = $2, engine_enabled = true,
                 -- Until the first lookup: that way is right for whoever still works with an
                 -- old provider, and mail comes back at once if the MX is ours.
                 mx_elsewhere = true
             WHERE id = $1 AND status = 'verified' AND leased_until = $3",
            domain.id,
            engine_id.0,
            domain.leased_until
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
        // Otherwise it is to be deleted: that step finds it by its name.
        if active > 0 {
            sqlx::query!(
                "DELETE FROM mail.domain_dns_records WHERE domain_id = $1",
                domain.id
            )
            .execute(tx.conn())
            .await?;
            for record in records {
                sqlx::query!(
                    "INSERT INTO mail.domain_dns_records
                         (domain_id, customer_id, purpose, name, value)
                     VALUES ($1, $2, $3, $4, $5)",
                    domain.id,
                    domain.customer_id,
                    record.purpose.as_str(),
                    record.name,
                    record.value
                )
                .execute(tx.conn())
                .await?;
            }
            tracing::info!(domain_id = %domain.id, "domain created on the mail server");
        }
        tx.commit().await?;
        Ok(Duration::ZERO)
    }

    /// Applies or lifts a suspension, or checks the records. Not both in one
    /// step, so that slow lookups don't hold up the next suspension.
    async fn maintain(&self, domain: &Claimed) -> Result<Duration, StepError> {
        if domain.engine_enabled != Some(!domain.suspended) {
            // After a move the mailboxes of a customer that may not get mail are
            // only closed, so that they would take it.
            if !domain.suspended && self.must_wait(domain).await? {
                return Ok(Duration::from_secs(2));
            }
            let id = domain.engine_id.clone();
            let id = EngineDomainId(id.ok_or(DomainError::Data("engine ID"))?);
            self.switch(domain, &id).await?;
            return Ok(Duration::ZERO);
        }
        self.apply_settings(domain).await?;
        self.apply_elsewhere(domain, domain.mx_elsewhere).await?;
        let (states, elsewhere) = self.check_records(domain).await?;
        if let Some(elsewhere) = elsewhere.filter(|now| *now != domain.mx_elsewhere) {
            self.apply_elsewhere(domain, elsewhere).await?;
        }
        self.check_programs(domain).await?;
        // The optional records change nothing about the next time.
        Ok(next_check(&states, domain.seconds))
    }

    /// Who gets the mail to unknown names, and whether a second domain may send yet.
    async fn apply_settings(&self, domain: &Claimed) -> Result<(), StepError> {
        if domain.applied_settings == domain.settings_revision {
            return Ok(());
        }
        let own = domain.on_server()?;
        // Its mailboxes belong to the main domain, so nothing else stops their mail.
        let quiet = domain.second && !domain.sending;
        if !domain.has_rules {
            if quiet || domain.catch_all.is_some() {
                // The server was set up by an older version. `rules_once` wakes the domain.
                return Ok(());
            }
            self.engine.set_catch_all(&own, None).await?;
        } else {
            self.engine.set_quiet(&own, quiet).await?;
            let address = domain.catch_all.as_deref();
            self.engine.set_catch_all(&own, address).await?;
        }
        domain.unconfirmed.settle(self.engine.refresh()).await?;
        let mut tx = self.db.begin_system().await?;
        if !Self::still_here(&mut tx, domain).await? {
            return Err(StepError::Moved);
        }
        sqlx::query!(
            "UPDATE mail.domains SET applied_settings = $2 WHERE id = $1 AND leased_until = $3",
            domain.id,
            domain.settings_revision,
            domain.leased_until
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// As long as the MX is somebody else's, mail of our other customers goes there, too.
    async fn apply_elsewhere(&self, domain: &Claimed, elsewhere: bool) -> Result<(), StepError> {
        let known = domain.sent_elsewhere == Some(elsewhere) && domain.mx_elsewhere == elsewhere;
        if known {
            return Ok(());
        }
        if !domain.has_rules {
            // `mail_arrives` tells the customer. An older version never sent it elsewhere.
            return Ok(());
        }
        let own = domain.on_server()?;
        self.set_sent_elsewhere(domain, None).await?;
        self.engine.set_elsewhere(&own, elsewhere).await?;
        domain.unconfirmed.settle(self.engine.refresh()).await?;
        self.set_sent_elsewhere(domain, Some(elsewhere)).await?;
        tracing::info!(domain_id = %domain.id, elsewhere, "way of mail between customers set");
        Ok(())
    }

    async fn set_sent_elsewhere(
        &self,
        domain: &Claimed,
        elsewhere: Option<bool>,
    ) -> Result<(), StepError> {
        let mut tx = self.db.begin_system().await?;
        if !Self::still_here(&mut tx, domain).await? {
            return Err(StepError::Moved);
        }
        sqlx::query!(
            "UPDATE mail.domains SET sent_elsewhere = $2 WHERE id = $1 AND leased_until = $3",
            domain.id,
            elsewhere,
            domain.leased_until
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn check_programs(&self, domain: &Claimed) -> Result<(), StepError> {
        let mut tx = self.db.begin_system().await?;
        let mx = sqlx::query_scalar!(
            "SELECT value FROM mail.domain_dns_records WHERE domain_id = $1 AND purpose = 'mx'",
            domain.id
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        let mut checks = JoinSet::new();
        for (name, value) in programs::wanted(&domain.name, mx.as_deref().unwrap_or_default()) {
            let resolver = self.resolver.clone();
            checks.spawn(async move {
                let finding = resolver.check_service(&name, &value).await;
                (name, value, finding)
            });
        }
        let mut findings = checks.join_all().await;
        findings.sort_by(|(a, ..), (b, ..)| a.cmp(b));
        let mut tx = self.db.begin_system().await?;
        if !Self::still_here(&mut tx, domain).await? {
            return Err(StepError::Moved);
        }
        for (name, value, finding) in findings {
            // Nothing is known, so the last result stays.
            if finding.state == RecordState::ProviderFailure {
                continue;
            }
            let result = (finding.state, finding.found.as_slice());
            let owner = (domain.id, domain.customer_id);
            programs::store(&mut tx, owner, (&name, &value), result).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn must_wait(&self, domain: &Claimed) -> Result<bool, StepError> {
        let mut tx = self.db.begin_system().await?;
        let waits = sqlx::query_scalar!(
            r#"SELECT mail.domain_refuses_mail($1) AND EXISTS (
                   -- Those of a second domain belong to its main domain.
                   SELECT 1 FROM mail.domains d JOIN mail.mailboxes m
                       ON m.domain_id IN (d.id, d.main_domain_id)
                   WHERE d.id = $1 AND m.status = 'active' AND m.server_work
                   UNION ALL
                   SELECT 1 FROM mail.domains d JOIN mail.mail_forwarders f
                       ON f.domain_id IN (d.id, d.main_domain_id)
                   WHERE d.id = $1 AND f.status = 'active' AND f.server_work) AS "waits!""#,
            domain.id
        )
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(waits)
    }

    /// Switches the domain on the mail server as the database asks.
    async fn switch(&self, domain: &Claimed, id: &EngineDomainId) -> Result<(), StepError> {
        let enabled = !domain.suspended;
        // From here on the state is unknown until the server confirms it.
        self.set_engine_enabled(domain, None).await?;
        let own = DomainRef {
            id: id.clone(),
            owner_ref: domain.id,
        };
        self.engine.set_domain_enabled(&own, enabled).await?;
        domain.unconfirmed.settle(self.engine.refresh()).await?;
        self.set_engine_enabled(domain, Some(enabled)).await?;
        tracing::info!(domain_id = %domain.id, enabled, "domain switched on the mail server");
        Ok(())
    }

    async fn set_engine_enabled(
        &self,
        domain: &Claimed,
        enabled: Option<bool>,
    ) -> Result<(), StepError> {
        let mut tx = self.db.begin_system().await?;
        if !Self::still_here(&mut tx, domain).await? {
            return Err(StepError::Moved);
        }
        sqlx::query!(
            "UPDATE mail.domains SET engine_enabled = $2 WHERE id = $1 AND leased_until = $3",
            domain.id,
            enabled,
            domain.leased_until
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn remove(&self, domain: &Claimed) -> Result<Duration, StepError> {
        let mut tx = self.db.begin_system().await?;
        let addresses = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM mail.mail_forwarders
                              WHERE domain_id = $1 AND status = 'deleting')
                   -- Their names in this domain. After a failure only the server can tell.
                   OR EXISTS (SELECT 1 FROM mail.domains d JOIN mail.mailboxes m
                                  ON m.domain_id = d.main_domain_id AND m.status = 'active'
                              WHERE d.id = $1 AND m.server_work AND m.failures = 0)
                   OR EXISTS (SELECT 1 FROM mail.domains d JOIN mail.mail_forwarders f
                                  ON f.domain_id = d.main_domain_id AND f.status = 'active'
                              WHERE d.id = $1 AND f.server_work AND f.failures = 0) AS "left!""#,
            domain.id
        )
        .fetch_one(tx.conn())
        .await?;
        let resting = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM mail.mailboxes
                              WHERE domain_id = $1 AND status = 'purging') AS "resting!""#,
            domain.id
        )
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        if addresses {
            // `postmaster@` and `abuse@` leave the mail server first.
            return Ok(Duration::from_secs(2));
        }
        if resting {
            // Mailboxes that are destroyed, but whose addresses are not free yet. Whoever has
            // the domain next could make the same ones.
            return Ok(Duration::from_secs(60));
        }
        // By name and owner, not by the stored ID: that may be missing after a
        // crash, or belong to something else after a repeated deletion.
        match self.engine.find_domain(&domain.name).await? {
            Some(found) if found.owner_ref == Some(domain.id) => {
                // The server may refuse the deletion for a long time.
                if domain.engine_enabled != Some(!domain.suspended) {
                    self.switch(domain, &found.id).await?;
                }
                if domain.has_rules {
                    // The entries go by the name, and somebody else may have it later.
                    let own = DomainRef {
                        id: found.id.clone(),
                        owner_ref: domain.id,
                    };
                    if domain.sent_elsewhere != Some(false) {
                        self.engine.set_elsewhere(&own, false).await?;
                    }
                    if domain.second || domain.applied_settings != domain.settings_revision {
                        self.engine.set_quiet(&own, false).await?;
                    }
                    // A second name of a list has an entry too, and the list knows it no more.
                    let entries = self.engine.lookups().await?;
                    let end = format!("@{}", domain.name);
                    for address in entries.lists.keys().filter(|one| one.ends_with(&end)) {
                        self.engine.set_list(address, None).await?;
                    }
                    for address in entries.everyone.iter().filter(|one| one.ends_with(&end)) {
                        self.engine.set_everyone(address, false).await?;
                    }
                }
                self.engine.delete_domain(&found.id).await?;
            }
            Some(_) => {
                tracing::warn!(domain_id = %domain.id, "the mail server has another domain of this name");
            }
            None => {}
        }
        domain.unconfirmed.settle(self.engine.refresh()).await?;
        self.end(domain, "deleting", Action::DomainDeleted).await?;
        tracing::info!(domain_id = %domain.id, "domain deleted");
        Ok(DAY)
    }

    /// Looks all records of a domain up and stores what was found. The second value says
    /// whether the MX is somebody else's, if that is known.
    async fn check_records(
        &self,
        domain: &Claimed,
    ) -> Result<(Vec<RecordState>, Option<bool>), StepError> {
        let mut tx = self.db.begin_system().await?;
        let rows = sqlx::query!(
            "SELECT purpose, name, value FROM mail.domain_dns_records WHERE domain_id = $1",
            domain.id
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        let mut checks = JoinSet::new();
        for row in rows {
            let expected = ExpectedRecord {
                purpose: parse_purpose(&row.purpose)?,
                name: row.name,
                value: row.value,
            };
            let resolver = self.resolver.clone();
            checks.spawn(async move {
                let finding = resolver.check(&expected).await;
                (expected, finding)
            });
        }
        let mut findings: Vec<(ExpectedRecord, Finding)> = checks.join_all().await;
        // Always in the same order, so that two updates never wait for each other.
        findings.sort_by(|(a, _), (b, _)| {
            (a.purpose.as_str(), &a.name).cmp(&(b.purpose.as_str(), &b.name))
        });
        let mut tx = self.db.begin_system().await?;
        if !Self::still_here(&mut tx, domain).await? {
            return Err(StepError::Moved);
        }
        for (expected, finding) in &findings {
            store(&mut tx, domain.id, expected, finding).await?;
        }
        if may_send(&findings) {
            // Once and for all: later faults are shown but stop nobody's mail.
            sqlx::query!(
                // The mail server learns it about a second domain at once.
                "UPDATE mail.domains SET sending_since = now(),
                     settings_revision = settings_revision + (main_domain_id IS NOT NULL)::int,
                     next_run_at = CASE WHEN main_domain_id IS NULL THEN next_run_at ELSE now() END
                 WHERE id = $1 AND status = 'active' AND sending_since IS NULL",
                domain.id
            )
            .execute(tx.conn())
            .await?;
        }
        let elsewhere = match exchangers(&findings) {
            Exchangers::Unknown => None,
            Exchangers::Ours => Some(false),
            Exchangers::Named(hosts) => Some(!any_is_ours(&mut tx, &hosts).await?),
        };
        if let Some(elsewhere) = elsewhere {
            sqlx::query!(
                "UPDATE mail.domains SET mx_elsewhere = $2 WHERE id = $1 AND mx_elsewhere <> $2",
                domain.id,
                elsewhere
            )
            .execute(tx.conn())
            .await?;
        }
        tx.commit().await?;
        let states = findings.into_iter().map(|(_, finding)| finding.state);
        Ok((states.collect(), elsewhere))
    }
}

impl Claimed {
    fn on_server(&self) -> Result<DomainRef, StepError> {
        let id = self.engine_id.clone();
        Ok(DomainRef {
            id: EngineDomainId(id.ok_or(DomainError::Data("engine ID"))?),
            owner_ref: self.id,
        })
    }
}

fn needed_rules() -> i32 {
    i32::try_from(RULES).unwrap_or(i32::MAX)
}

#[derive(Debug, PartialEq, Eq)]
enum Exchangers {
    /// Nothing changes after a lookup that failed, or while servers of the DNS still
    /// differ.
    Unknown,
    /// Also if there is no MX: nobody else takes the mail then.
    Ours,
    /// Not only the one that we expect.
    Named(Vec<String>),
}

fn exchangers(findings: &[(ExpectedRecord, Finding)]) -> Exchangers {
    let Some((_, mx)) = findings
        .iter()
        .find(|(e, _)| e.purpose == RecordPurpose::Mx)
    else {
        return Exchangers::Unknown;
    };
    match mx.state {
        RecordState::Verified | RecordState::Missing => Exchangers::Ours,
        RecordState::Incorrect => {
            let hosts = mx.found.iter().filter_map(|value| {
                let host = value.split_ascii_whitespace().nth(1)?;
                Some(host.trim_end_matches('.').to_ascii_lowercase())
            });
            // `0 .` says that nobody takes mail.
            let hosts: Vec<String> = hosts.filter(|host| !host.is_empty()).collect();
            if hosts.is_empty() {
                Exchangers::Ours
            } else {
                Exchangers::Named(hosts)
            }
        }
        RecordState::Propagating | RecordState::ProviderFailure => Exchangers::Unknown,
    }
}

/// By the names of our servers, those that they had before included. A name of the customer
/// for our server is not noticed, which does no harm: the mail goes out and comes back in.
async fn any_is_ours(tx: &mut SystemTx, hosts: &[String]) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT 1 FROM unnest($1::text[]) host
               WHERE EXISTS (SELECT 1 FROM infrastructure.mail_nodes n
                             WHERE lower(n.hostname) = host AND n.status <> 'removed')
                  OR EXISTS (SELECT 1 FROM infrastructure.mail_zone z
                             WHERE right(host, length(z.zone) + 1) = '.' || z.zone)) AS "ours!""#,
        hosts
    )
    .fetch_one(tx.conn())
    .await
}

/// A failed lookup says nothing about the record, so the last result stays. One for
/// a value that has changed meanwhile says nothing either.
async fn store(
    tx: &mut SystemTx,
    domain: Uuid,
    expected: &ExpectedRecord,
    finding: &Finding,
) -> Result<(), sqlx::Error> {
    if finding.state == RecordState::ProviderFailure {
        sqlx::query!(
            "UPDATE mail.domain_dns_records
             SET state = coalesce(state, 'provider_failure'),
                 failing_since = coalesce(failing_since, now())
             WHERE domain_id = $1 AND purpose = $2 AND name = $3 AND value = $4",
            domain,
            expected.purpose.as_str(),
            expected.name,
            expected.value
        )
        .execute(tx.conn())
        .await?;
        return Ok(());
    }
    sqlx::query!(
        "UPDATE mail.domain_dns_records
         SET state = $4, found = $5, suggestion = $6, checked_at = now(), failing_since = NULL
         WHERE domain_id = $1 AND purpose = $2 AND name = $3 AND value = $7",
        domain,
        expected.purpose.as_str(),
        expected.name,
        finding.state.as_str(),
        &finding.found,
        finding.suggestion,
        expected.value
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// Without SPF and DKIM, mail would arrive as spam and harm the server's name.
fn may_send(findings: &[(ExpectedRecord, Finding)]) -> bool {
    [RecordPurpose::Spf, RecordPurpose::Dkim]
        .iter()
        .all(|purpose| {
            let mut found = findings.iter().filter(|(e, _)| e.purpose == *purpose);
            let first = found
                .next()
                .is_some_and(|(_, f)| f.state == RecordState::Verified);
            first && found.all(|(_, f)| f.state == RecordState::Verified)
        })
}

pub(crate) fn next_check(states: &[RecordState], seconds: f64) -> Duration {
    if states.contains(&RecordState::Propagating) {
        MINUTE
    } else if states.contains(&RecordState::ProviderFailure) {
        patience(seconds).clamp(5 * MINUTE, HOUR)
    } else if states.iter().all(|state| *state == RecordState::Verified) {
        DAY
    } else {
        patience(seconds)
    }
}

fn use_permanent(records: &mut [ExpectedRecord], name: &str, zone: &str) {
    for record in records {
        match record.purpose {
            RecordPurpose::Mx => record.value = mx_of(name),
            RecordPurpose::Spf => record.value = spf_of(zone),
            _ => {}
        }
    }
}

/// The records a customer has to publish, from everything the mail server
/// proposes. `None` until it has all DKIM keys.
fn mail_records(domain: &str, zone: Vec<DnsRecord>) -> Option<Vec<ExpectedRecord>> {
    let keys_below = format!("._domainkey.{domain}");
    let record = |purpose, name: &str, value: &str| ExpectedRecord {
        purpose,
        name: name.to_owned(),
        value: value.to_owned(),
    };
    let mut records = Vec::new();
    let (mut keys, mut exchangers) = (0, 0);
    for proposed in &zone {
        let (name, value) = (&proposed.name, &proposed.value);
        match proposed.record_type.as_str() {
            "MX" if name == domain => {
                exchangers += 1;
                let value = value.trim_end_matches('.');
                records.push(record(RecordPurpose::Mx, name, value));
            }
            "TXT" if name.ends_with(&keys_below) => {
                keys += 1;
                records.push(record(RecordPurpose::Dkim, name, value));
            }
            _ => {}
        }
    }
    records.push(record(RecordPurpose::Spf, domain, SPF));
    let policy = format!("_dmarc.{domain}");
    records.push(record(RecordPurpose::Dmarc, &policy, DMARC));
    (keys >= DKIM_KEYS && exchangers > 0).then_some(records)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proposed(name: &str, record_type: &str, value: &str) -> DnsRecord {
        DnsRecord {
            name: name.into(),
            record_type: record_type.into(),
            value: value.into(),
        }
    }

    #[test]
    fn picks_the_records_a_customer_publishes() {
        let mut zone = vec![
            proposed("example.com", "MX", "10 mx.host.example."),
            proposed("example.com", "TXT", "v=spf1 mx -all"),
            proposed("_dmarc.example.com", "TXT", "v=DMARC1; p=reject"),
            proposed("autoconfig.example.com", "CNAME", "mx.host.example."),
            proposed("_domainkey.example.com", "TXT", "v=DKIM1; f=strict"),
            proposed("a._domainkey.example.com", "TXT", "v=DKIM1; k=ed25519; p=x"),
        ];
        assert!(mail_records("example.com", zone.clone()).is_none());
        zone.push(proposed("b._domainkey.example.com", "TXT", "v=DKIM1; p=y"));
        let records = mail_records("example.com", zone).unwrap();
        let of = |purpose| {
            records
                .iter()
                .filter(|r| r.purpose == purpose)
                .map(|r| (r.name.as_str(), r.value.as_str()))
                .collect::<Vec<_>>()
        };
        assert_eq!(records.len(), 5);
        assert_eq!(
            of(RecordPurpose::Mx),
            [("example.com", "10 mx.host.example")]
        );
        assert_eq!(of(RecordPurpose::Spf), [("example.com", SPF)]);
        assert_eq!(of(RecordPurpose::Dkim).len(), 2);
        assert_eq!(of(RecordPurpose::Dmarc), [("_dmarc.example.com", DMARC)]);
    }

    #[test]
    fn sending_needs_spf_and_every_dkim_key() {
        use RecordPurpose::{Dkim, Dmarc, Spf};
        use RecordState::{Missing, Verified};
        let of = |states: &[(RecordPurpose, RecordState)]| {
            let findings: Vec<_> = states
                .iter()
                .map(|&(purpose, state)| {
                    let expected = ExpectedRecord {
                        purpose,
                        name: String::new(),
                        value: String::new(),
                    };
                    let finding = Finding {
                        state,
                        found: Vec::new(),
                        suggestion: None,
                    };
                    (expected, finding)
                })
                .collect();
            may_send(&findings)
        };
        let right = [(Spf, Verified), (Dkim, Verified), (Dkim, Verified)];
        assert!(of(&right));
        assert!(of(&[right.as_slice(), &[(Dmarc, Missing)]].concat()));
        assert!(!of(&right[..1]));
        assert!(!of(&right[1..]));
        assert!(!of(&[(Spf, Verified), (Dkim, Verified), (Dkim, Missing)]));
        assert!(!of(&[(Spf, Missing), (Dkim, Verified)]));
        assert!(!of(&[(RecordPurpose::Ownership, Verified)]));
    }

    #[test]
    fn a_foreign_mx_is_known_only_after_a_lookup_that_worked() {
        let of = |state, found: &[&str]| {
            let expected = ExpectedRecord {
                purpose: RecordPurpose::Mx,
                name: "example.com".into(),
                value: "10 mx.host.example".into(),
            };
            let finding = Finding {
                state,
                found: found.iter().map(|&value| value.into()).collect(),
                suggestion: None,
            };
            exchangers(&[(expected, finding)])
        };
        let google = ["1 ASPMX.L.GOOGLE.COM.", "5 alt1.aspmx.l.google.com"];
        assert_eq!(
            of(RecordState::Incorrect, &google),
            Exchangers::Named(vec![
                "aspmx.l.google.com".into(),
                "alt1.aspmx.l.google.com".into()
            ])
        );
        assert_eq!(
            of(RecordState::Verified, &["10 mx.host.example"]),
            Exchangers::Ours
        );
        assert_eq!(of(RecordState::Missing, &[]), Exchangers::Ours);
        assert_eq!(of(RecordState::Incorrect, &["0 ."]), Exchangers::Ours);
        for state in [RecordState::ProviderFailure, RecordState::Propagating] {
            assert_eq!(of(state, &google), Exchangers::Unknown);
        }
        assert_eq!(exchangers(&[]), Exchangers::Unknown);
    }

    #[test]
    fn checks_often_at_first_and_rarely_once_all_is_right() {
        use RecordState::{Missing, Propagating, ProviderFailure, Verified};
        let old = 90.0 * 86400.0;
        assert_eq!(next_check(&[Verified, Verified], 5.0), DAY);
        assert_eq!(next_check(&[Verified, Missing], 5.0), MINUTE);
        assert_eq!(next_check(&[Missing], 7200.0), Duration::from_secs(600));
        assert_eq!(next_check(&[Missing], 2.0 * 86400.0), HOUR);
        assert_eq!(next_check(&[Missing], old), DAY);
        assert_eq!(next_check(&[Propagating, Missing], old), MINUTE);
        for (seconds, next) in [(5.0, 5 * MINUTE), (7200.0, 10 * MINUTE), (old, HOUR)] {
            assert_eq!(next_check(&[ProviderFailure, Verified], seconds), next);
        }
    }
}
