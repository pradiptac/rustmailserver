use std::{collections::BTreeSet, sync::Arc, time::Duration};

use resellermail_audit::{Action, Event};
use resellermail_core::CustomerId;
use resellermail_crypto::Sealer;
use resellermail_mail_engine::{
    AccountRef, AccountSettings, AccountState, AccountUses, CreateAccountRequest,
    CreateGroupRequest, DomainRef, EngineDomainId, EngineForwarderId, ForwarderRequest, HiddenName,
    ListWriters, MailEngine, MailError, MirroredName, QueuedMessageId, TwoStep, Unconfirmed,
};
use resellermail_nodes::Failure;
use resellermail_rbac::{Db, SystemTx, Tenant};
use secrecy::SecretString;
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    AppPassword, MailboxAccess, MailboxError, MailboxKind, handover::give_to_colleagues,
    own_work::PLACE_SECONDS,
};

const DAY: f64 = 24.0 * 3600.0;
/// Mailboxes that are used to so many percent are measured each hour, so that a warning comes
/// before they are full.
const FILLING_PERCENT: i128 = 75;
const HOUR: f64 = 3600.0;
pub(crate) const MINUTE: f64 = 60.0;
/// Another worker takes over after this time. Longer than any step.
const LEASE_SECONDS: f64 = 120.0;
const STEP_TIMEOUT: Duration = Duration::from_secs(90);
/// Snapshots of the usage are kept for this long.
const SNAPSHOT_DAYS: i32 = 90;

/// What one job loop works on, so that no kind of work waits for another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    /// Only blocking, deleting and new passwords.
    Urgent,
    Mailboxes,
    /// Forwarding addresses, and the daily comparison of whole domains.
    Rest,
    /// Copies old mail of people who have left. That can take hours.
    OldMail,
}

impl Lane {
    /// In the metrics.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Urgent => "mailboxes_urgent",
            Self::Mailboxes => "mailboxes",
            Self::Rest => "forwarders",
            Self::OldMail => "old_mail",
        }
    }
}

/// Which mailboxes a claim looks at.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Due {
    /// Not those of one action for many mailboxes.
    Urgent,
    UrgentBulk,
    Any,
}

/// Brings mailboxes and forwarding addresses into the state that the database
/// asks for. Every step can be repeated.
#[derive(Clone)]
pub struct Worker {
    pub(crate) db: Db,
    pub(crate) engine: Arc<dyn MailEngine>,
    /// Name of the mail node that `engine` talks to.
    pub(crate) node: Arc<str>,
    /// Opens what the owner of a mailbox set up two-step sign-in with.
    pub(crate) sealer: Option<Arc<Sealer>>,
    /// The operator offers ActiveSync.
    pub(crate) phones: bool,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum StepError {
    #[error(transparent)]
    Mail(#[from] MailError),
    #[error("the mail server no longer has this mailbox")]
    Missing,
    /// Only a new password helps.
    #[error("the mailbox is not on the mail server, and has no password to create it with")]
    NoPassword,
    #[error("the domain is on another mail server now")]
    Moved,
    #[error("no result in time")]
    Timeout,
    #[error(transparent)]
    Mailbox(#[from] MailboxError),
}

impl From<sqlx::Error> for StepError {
    fn from(error: sqlx::Error) -> Self {
        Self::Mailbox(error.into())
    }
}

impl StepError {
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Mail(error) => Failure::from(error).as_str(),
            Self::Missing => "missing",
            Self::NoPassword => "password_missing",
            Self::Moved => "moved",
            Self::Timeout => "timeout",
            Self::Mailbox(_) => "internal",
        }
    }

    /// The mail server may have done something nevertheless.
    const fn cut_off(&self) -> bool {
        matches!(self, Self::Timeout | Self::Mail(MailError::Unavailable(_)))
    }
}

/// 10 s, 20 s, 40 s, ... up to one hour. After an outage, whoever has to be
/// blocked must not be able to send for that long.
pub(crate) fn backoff(failures: i16, error: &StepError, urgent: bool) -> f64 {
    let outage = match error {
        StepError::Mail(error) => error.is_retryable(),
        StepError::Timeout => true,
        StepError::Missing | StepError::NoPassword | StepError::Moved | StepError::Mailbox(_) => {
            false
        }
    };
    let longest = if urgent && outage { MINUTE } else { HOUR };
    f64::from(10 << i32::from(failures.clamp(0, 9))).min(longest)
}

pub(crate) struct Claimed {
    pub id: Uuid,
    kind: String,
    domain_id: Uuid,
    customer_id: Uuid,
    /// Of the people, also when it was given away.
    address: String,
    local_part: String,
    /// What the mail server calls it once its address is given away.
    closed_name: Option<String>,
    /// Others can have the address.
    address_free: bool,
    /// Not before no mail waits for it.
    release_waits_for_mail: bool,
    /// Complete addresses that were its own before. An account without a mark is known by them.
    former: Vec<String>,
    display_name: Option<String>,
    quota_bytes: i64,
    /// Without the domain.
    aliases: Vec<String>,
    access: String,
    allow_imap: bool,
    allow_pop3: bool,
    allow_manage_sieve: bool,
    allow_dav: bool,
    allow_sending: bool,
    /// The company asks for two-step sign-in, and the owner is not exempt.
    pub two_step_asked: bool,
    /// The company and the mailbox let phones use ActiveSync.
    active_sync: bool,
    /// Until the time for it is over. `None`: nobody asks.
    two_step_seconds: Option<f64>,
    two_step_due_at: Option<OffsetDateTime>,
    /// Without a code of its owner, the password alone opens nothing.
    lock: bool,
    /// From which it may be opened. Empty: everywhere.
    networks: Vec<String>,
    /// None: the domain is not on the mail server, which should not happen.
    domain_engine_id: Option<String>,
    engine_id: Option<String>,
    password_hash: Option<String>,
    remove_two_step: bool,
    revoke_requested_at: Option<OffsetDateTime>,
    cancel_mail_requested_at: Option<OffsetDateTime>,
    revision: i64,
    server_work: bool,
    urgent: bool,
    purging: bool,
    /// The comparison after a restore has not found it.
    gone_from_server: bool,
    /// Until a deleted mailbox is destroyed.
    seconds_left: Option<f64>,
    failures: i16,
    /// The work before this was cut off.
    unconfirmed: Unconfirmed,
    /// To notice a request that arrives during the work.
    next_run_at: OffsetDateTime,
    /// Unique among the claims of this mailbox. Whoever comes too late, perhaps
    /// after the domain has moved to another server, no longer finds it.
    pub leased_until: OffsetDateTime,
}

impl Claimed {
    fn shared(&self) -> bool {
        self.kind == MailboxKind::Shared.as_str()
    }
    fn account(&self, id: &str) -> AccountRef {
        AccountRef {
            id: id.to_owned(),
            address: self.address_there(),
            mailbox: Some(self.id),
            former: self.former.clone(),
        }
    }
    /// What it is to be called on the mail server.
    fn address_there(&self) -> String {
        let domain = self.address.rsplit_once('@').map_or("", |(_, name)| name);
        match &self.closed_name {
            Some(closed) => format!("{closed}@{domain}"),
            None => self.address.clone(),
        }
    }
    /// The name with which an account of it is created. Somebody else has the address, if it is
    /// free.
    fn new_name(&self) -> String {
        match &self.closed_name {
            Some(closed) if self.address_free => closed.clone(),
            _ => self.local_part.clone(),
        }
    }
    fn domain(&self) -> Result<DomainRef, MailboxError> {
        domain_ref(self.domain_id, self.domain_engine_id.as_deref())
    }
    /// Seconds until the next look at one that is as it should be.
    fn next_visit(&self, state: &AccountState) -> f64 {
        let used = i128::from(state.used_bytes) * 100;
        let filling = used >= i128::from(self.quota_bytes) * FILLING_PERCENT;
        // Nobody is warned of one that is closed.
        let warned = matches!(self.access.as_str(), "full" | "no_sending");
        let pause = if filling && warned { HOUR } else { DAY };
        let next = self.seconds_left.unwrap_or(DAY).min(pause);
        match self.two_step_seconds {
            Some(left) if !state.two_step && !state.locked => {
                // The time is over, but perhaps the clock is wrong: a look now and then.
                next.min(if left > 0.0 { left + 1.0 } else { HOUR })
            }
            _ => next,
        }
    }
    fn quota(&self) -> u64 {
        self.quota_bytes.unsigned_abs()
    }
    fn settings(
        &self,
        access: MailboxAccess,
        mirrored: Vec<MirroredName>,
        phones: bool,
    ) -> AccountSettings {
        AccountSettings {
            display_name: self.display_name.clone(),
            quota_bytes: self.quota(),
            aliases: if self.closed_name.is_some() {
                Vec::new()
            } else {
                self.aliases.clone()
            },
            mirrored,
            access: access.into(),
            allowed: AccountUses {
                imap: self.allow_imap,
                pop3: self.allow_pop3,
                manage_sieve: self.allow_manage_sieve,
                dav: self.allow_dav,
                sending: self.allow_sending,
            },
            locked: self.lock,
            networks: self.networks.clone(),
            programs_only: self.two_step_asked,
            active_sync: self.active_sync && phones,
            app_password_place: false,
        }
    }
}

struct ClaimedForwarder {
    id: Uuid,
    is_list: bool,
    /// What the mail server calls a list. It belongs into no record or log.
    hidden_name: Uuid,
    /// Of a list: domains whose people may write to it, or `None` for everybody.
    writers: Option<Vec<String>>,
    /// Of a list: every mailbox of the domain is a member.
    everyone: bool,
    /// Its addresses in second domains.
    other_addresses: Vec<String>,
    domain_id: Uuid,
    customer_id: Uuid,
    address: String,
    domain: String,
    local_part: String,
    destinations: Vec<String>,
    /// Destinations that are a list of another customer.
    left_out: Vec<String>,
    deleting: bool,
    /// The customer is blocked for abuse.
    refused: bool,
    /// None: the domain is not on the mail server, which should not happen.
    domain_engine_id: Option<String>,
    engine_id: Option<String>,
    /// None: a call to the mail server was not confirmed.
    on_server: Option<bool>,
    revision: i64,
    failures: i16,
    /// The work before this was cut off.
    unconfirmed: Unconfirmed,
    next_run_at: OffsetDateTime,
    leased_until: OffsetDateTime,
}

fn domain_ref(id: Uuid, engine_id: Option<&str>) -> Result<DomainRef, MailboxError> {
    let engine_id = engine_id.ok_or(MailboxError::Data("engine ID of the domain"))?;
    Ok(DomainRef {
        id: EngineDomainId(engine_id.to_owned()),
        owner_ref: id,
    })
}

impl ClaimedForwarder {
    /// Whether the mail server should have it.
    ///
    /// A list without anybody who gets the mail would swallow it.
    fn wanted(&self) -> bool {
        !self.deleting && !self.refused && !self.destinations.is_empty()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CancelError {
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Mail(#[from] MailError),
}

/// Takes the waiting and delayed mail of the mailbox out of the queue. The events of
/// the mail server name each message with its mailbox, also when it was sent as
/// `name+x@`. The search by address finds what was not reported.
pub async fn cancel_mail_of(
    db: &Db,
    (engine, node): (&dyn MailEngine, &str),
    mailbox: Uuid,
    addresses: &[String],
) -> Result<(), CancelError> {
    let mut found = Vec::new();
    for address in addresses {
        for message in engine.waiting_from(address).await? {
            found.push((address, message.as_str().to_owned()));
        }
    }
    let ids: Vec<String> = found.iter().map(|(_, id)| id.clone()).collect();
    let mut tx = db.begin_system().await?;
    let reported = sqlx::query!(
        r#"SELECT q.queue_id, q.mailbox_id = $1 AS "own!" FROM abuse.queued q
           JOIN infrastructure.mail_nodes n ON n.id = q.mail_node_id
           WHERE n.name = $2 AND (q.mailbox_id = $1 OR q.queue_id = ANY($3))"#,
        mailbox,
        node,
        &ids
    )
    .fetch_all(tx.conn())
    .await?;
    tx.commit().await?;
    found.retain(|(_, id)| !reported.iter().any(|message| message.queue_id == *id));
    let mut waiting: BTreeSet<String> = reported
        .into_iter()
        .filter(|message| message.own)
        .map(|message| message.queue_id)
        .collect();
    for address in addresses {
        let mut of_address: BTreeSet<String> = found
            .iter()
            .filter(|(by, _)| *by == address)
            .map(|(_, id)| id.clone())
            .collect();
        // The server compares parts of addresses: anna@example.com also finds
        // joanna@example.com and anna@example.com.au. Those have one more letter.
        for letter in (b'!'..=b'~').map(char::from) {
            if of_address.is_empty() {
                break;
            }
            for longer in [format!("{letter}{address}"), format!("{address}{letter}")] {
                for message in engine.waiting_from(&longer).await? {
                    of_address.remove(message.as_str());
                }
            }
        }
        waiting.append(&mut of_address);
    }
    let waiting: Vec<QueuedMessageId> = waiting
        .iter()
        .filter_map(|id| QueuedMessageId::parse(id))
        .collect();
    // Of a run before this one that did not come to its end.
    let mut left = resellermail_mail_log::unfinished(db, node, mailbox).await;
    left.extend(resellermail_mail_log::cancelling(db, node, &waiting, Some(mailbox)).await);
    let mut all = waiting.clone();
    all.extend(left.iter().filter(|id| !waiting.contains(id)).cloned());
    let mut taken = engine.cancel_waiting(&all).await?;
    // Those were taken out by the run before, or delivered since. The server reports the
    // second, and its report counts.
    taken.gone.retain(|id| !left.contains(id));
    resellermail_mail_log::not_cancelled(db, node, &taken.gone).await;
    if let Some(error) = taken.problem {
        return Err(error.into());
    }
    all.retain(|id| !taken.gone.contains(id));
    resellermail_mail_log::cancelled(db, node, &all).await;
    tracing::info!(mailbox_id = %mailbox, messages = waiting.len(),
        "waiting mail of a blocked mailbox cancelled");
    Ok(())
}

impl Worker {
    pub fn new(db: Db, engine: Arc<dyn MailEngine>, node: &str) -> Self {
        Self {
            db,
            engine,
            node: node.into(),
            sealer: None,
            phones: false,
        }
    }

    /// Whether it asks the mail server for the phones of each mailbox.
    #[must_use]
    pub const fn with_phones(mut self, offered: bool) -> Self {
        self.phones = offered;
        self
    }

    /// Without it, no owner of a mailbox can set up two-step sign-in.
    #[must_use]
    pub fn with_sealer(mut self, sealer: Sealer) -> Self {
        self.sealer = Some(Arc::new(sealer));
        self
    }

    /// Does what is due first. `false` if there is nothing. `Err` means that the
    /// result could not be stored; the work comes back.
    pub async fn run_once(&self, lane: Lane) -> Result<bool, sqlx::Error> {
        match lane {
            // One action for many mailboxes comes after everything else that is urgent. The
            // other lanes help with it.
            Lane::Urgent => {
                Ok(self.run_mailbox(Due::Urgent).await?
                    || self.run_mailbox(Due::UrgentBulk).await?)
            }
            Lane::Mailboxes => self.run_mailbox(Due::Any).await,
            Lane::Rest => Ok(self.run_forwarder().await? || self.run_comparison().await?),
            Lane::OldMail => self.run_old_mail().await,
        }
    }

    /// A transaction for a result, if the domain is still where the work happened.
    /// Mail servers use the same numbers, so after a move a late result would
    /// describe something else. Until the end of the transaction nobody can move it.
    pub(crate) async fn still_here(
        &self,
        domain: Uuid,
        engine_id: Option<&str>,
    ) -> Result<Option<SystemTx>, sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        let found = sqlx::query_scalar!(
            "SELECT d.id FROM mail.domains d
             JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
             WHERE d.id = $1 AND n.name = $2 AND d.engine_id IS NOT DISTINCT FROM $3
             FOR SHARE OF d",
            domain,
            &*self.node,
            engine_id
        )
        .fetch_optional(tx.conn())
        .await?;
        if found.is_none() {
            tracing::warn!(domain_id = %domain, "a result arrived after the domain had moved");
        }
        Ok(found.map(|_| tx))
    }

    pub(crate) async fn result_of(&self, mailbox: &Claimed) -> Result<SystemTx, StepError> {
        let found = self.still_here(mailbox.domain_id, mailbox.domain_engine_id.as_deref());
        found.await?.ok_or(StepError::Moved)
    }

    async fn result_for(&self, forwarder: &ClaimedForwarder) -> Result<SystemTx, StepError> {
        let found = self.still_here(forwarder.domain_id, forwarder.domain_engine_id.as_deref());
        found.await?.ok_or(StepError::Moved)
    }

    /// Does the work. Also when the server refuses it, it should act on what it has
    /// stored before.
    async fn attempt<T>(
        &self,
        unconfirmed: &Unconfirmed,
        step: impl Future<Output = Result<T, StepError>>,
    ) -> Result<T, StepError> {
        let work = async {
            let result = step.await;
            if !result.as_ref().is_err_and(StepError::cut_off) {
                unconfirmed.settle(self.engine.refresh()).await?;
            }
            result
        };
        let result = tokio::time::timeout(STEP_TIMEOUT, work).await;
        result.unwrap_or(Err(StepError::Timeout))
    }

    // Mailboxes -------------------------------------------------------------

    async fn run_mailbox(&self, due: Due) -> Result<bool, sqlx::Error> {
        let Some(mailbox) = self.claim(due).await? else {
            return Ok(false);
        };
        let result = self
            .attempt(&mailbox.unconfirmed, self.step(&mailbox))
            .await;
        let unconfirmed = result.as_ref().is_err_and(StepError::cut_off);
        let (next, error) = match result {
            Ok(next) => (next, None),
            Err(error) => {
                tracing::warn!(mailbox_id = %mailbox.id, %error,
                    failures = mailbox.failures + 1, "mailbox step failed");
                let next = backoff(mailbox.failures, &error, mailbox.urgent);
                (next, Some(error.kind()))
            }
        };
        let Some(mut tx) = self
            .still_here(mailbox.domain_id, mailbox.domain_engine_id.as_deref())
            .await?
        else {
            return Ok(true);
        };
        // A request that came in meanwhile keeps its time.
        sqlx::query!(
            "UPDATE mail.mailboxes SET
                 leased_until = NULL,
                 next_run_at = CASE WHEN next_run_at = $2
                                    THEN now() + make_interval(secs => $3) ELSE next_run_at END,
                 failures = CASE WHEN $4::text IS NULL THEN 0 ELSE least(failures + 1, 1000) END,
                 last_error = $4, unconfirmed = $6
             WHERE id = $1 AND leased_until = $5",
            mailbox.id,
            mailbox.next_run_at,
            next,
            error,
            mailbox.leased_until,
            unconfirmed || mailbox.unconfirmed.get()
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    async fn claim(&self, due: Due) -> Result<Option<Claimed>, sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        let found = sqlx::query!(
            "WITH due AS (
                 SELECT m.id FROM mail.mailboxes m
                 JOIN mail.domains d ON d.id = m.domain_id
                 JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
                 WHERE n.name = $1
                   -- During a move only what blocks or closes.
                   AND (d.moving_since IS NULL OR (m.server_work AND m.status = 'active'))
                   -- Nothing opens while the server does not know yet that the domain
                   -- is suspended, as after a move.
                   AND NOT (d.suspension_reason IS NOT NULL AND d.engine_enabled
                            AND m.server_work AND m.status = 'active'
                            AND (SELECT v.access IN ('full', 'no_sending')
                                 FROM mail.mailbox_details v WHERE v.id = m.id))
                   AND m.status <> 'deleted' AND m.next_run_at <= now()
                   -- Not while old mail is copied out of it: that work closes it itself. And a
                   -- shared mailbox comes to the server only with an address.
                   AND NOT EXISTS (SELECT 1 FROM mail.handovers h
                                   WHERE h.mailbox_id = m.id AND h.open_there
                                      OR h.shared_id = m.id AND h.address_moved_at IS NULL)
                   -- Its names do not leave it while the server would give mail to them to the
                   -- mailbox for unknown names.
                   AND NOT mail.keeps_names(m.id)
                   AND (m.leased_until IS NULL OR m.leased_until <= now())
                   AND (m.urgent OR NOT $3) AND NOT (m.bulk AND $4)
                 ORDER BY m.server_work DESC, m.next_run_at
                 LIMIT 1 FOR UPDATE OF m SKIP LOCKED
             )
             UPDATE mail.mailboxes m
             SET leased_until = now() + make_interval(secs => $2), unconfirmed = true
             FROM due WHERE m.id = due.id RETURNING m.id, old.unconfirmed",
            &*self.node,
            LEASE_SECONDS,
            due != Due::Any,
            due == Due::Urgent
        )
        .fetch_optional(tx.conn())
        .await?;
        let claimed = match found {
            // A statement of its own: it sees the revision and what belongs to
            // it, also of the customer, at one moment.
            Some(found) => {
                sqlx::query_as!(
                    Claimed,
                    r#"
                    SELECT m.id, m.kind, m.domain_id, m.customer_id, v.address AS "address!", m.local_part,
                        CASE WHEN m.release_requested_at IS NOT NULL THEN mail.closed_name(m.id) END
                            AS closed_name,
                        m.address_free_at IS NOT NULL AS "address_free!", m.release_waits_for_mail,
                        ARRAY(SELECT DISTINCT x.local_part || '@' || d.name FROM (
                                  SELECT n.local_part FROM mail.former_names n
                                  WHERE n.mailbox_id = m.id AND NOT n.alias
                                  UNION ALL SELECT m.local_part) x) AS "former!",
                        m.display_name, m.quota_bytes,
                        ARRAY(SELECT a.local_part FROM mail.addresses a
                              WHERE a.mailbox_id = m.id AND a.alias ORDER BY 1) AS "aliases!",
                        CASE WHEN d.moving_since IS NOT NULL AND v.access IN ('full', 'no_sending')
                             THEN 'blocked' ELSE v.access END AS "access!", d.engine_id AS "domain_engine_id?", m.engine_id,
                        m.allow_imap, m.allow_pop3, m.allow_manage_sieve, m.allow_dav, m.allow_sending,
                        m.two_step_due_at IS NOT NULL AS "two_step_asked!",
                        m.kind = 'person' AND v.allow_active_sync AND v.customer_active_sync
                            AS "active_sync!",
                        extract(epoch FROM m.two_step_due_at - now())::float8 AS two_step_seconds,
                        m.two_step_due_at,
                        -- Whoever is locked stays so for as long as there is a rule. While the
                        -- clock may be wrong, nobody is locked only because time has passed. Nor
                        -- while nobody could set it up: because the mailbox is closed, or the
                        -- keys are missing. The owner has known of it for a day; only if no
                        -- email has left in a week, that no longer counts.
                        m.kind = 'person' AND NOT m.two_step_exempt AND m.two_step_due_at IS NOT NULL
                            AND (m.two_step_locked OR m.two_step_due_at <= now()
                                 AND infrastructure.time_is_sure()
                                 AND v.access IN ('full', 'no_sending')
                                 AND d.suspension_reason IS NULL
                                 AND $4 AND EXISTS (SELECT 1 FROM infrastructure.mailbox_key
                                                    WHERE readable)
                                 AND (m.two_step_told_at <= now() - interval '1 day'
                                      OR m.two_step_due_at <= now() - interval '7 days') IS TRUE
                                ) AS "lock!",
                        CASE WHEN m.kind = 'person'
                             THEN mail.networks_of(m.customer_id, m.networks_exempt)::text[]
                             ELSE '{}' END AS "networks!",
                        m.password_hash, m.remove_two_step, m.revoke_requested_at,
                        m.cancel_mail_requested_at, m.revision, m.server_work, m.urgent, m.failures,
                        $3::boolean AS "unconfirmed!",
                        m.next_run_at, m.leased_until AS "leased_until!",
                        m.status = 'purging' AS "purging!", m.gone_from_server,
                        -- While the clock may be wrong, only what a person wants gone at once
                        -- is destroyed. The rest is looked at again in an hour. Nothing is
                        -- destroyed before colleagues have the address and the old mail.
                        CASE WHEN d.moving_since IS NULL THEN greatest(
                             extract(epoch FROM m.purge_at - now())::float8,
                             (SELECT 60 FROM mail.handovers h WHERE h.mailbox_id = m.id
                              AND (h.address_moved_at IS NULL OR h.open_there
                                   OR h.old_mail IN ('waiting', 'copying'))),
                             CASE WHEN NOT m.destroy_at_once AND NOT infrastructure.time_is_sure()
                                  THEN 3600 END) END AS seconds_left
                    FROM mail.mailboxes m
                    JOIN mail.mailbox_details v ON v.id = m.id
                    JOIN mail.domains d ON d.id = m.domain_id
                    JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
                    WHERE m.id = $1 AND n.name = $2
                    "#,
                    found.id,
                    &*self.node,
                    found.unconfirmed,
                    self.sealer.is_some()
                )
                .fetch_optional(tx.conn())
                .await?
            }
            None => None,
        };
        tx.commit().await?;
        Ok(claimed)
    }

    /// The names of a mailbox or a list in second domains that the mail server has. A change
    /// after the claim raises the revision, so that they are written once more.
    async fn mirrored(
        &self,
        mailbox: Option<Uuid>,
        forwarder: Option<Uuid>,
    ) -> Result<Vec<MirroredName>, StepError> {
        let mut tx = self.db.begin_system().await?;
        let names = sqlx::query!(
            r#"SELECT a.local_part, d.id, d.engine_id AS "engine_id!"
               FROM mail.addresses a JOIN mail.domains d ON d.id = a.domain_id
               WHERE a.mirrored AND (a.mailbox_id = $1 OR a.forwarder_id = $2)
                 AND d.status = 'active' AND d.engine_id IS NOT NULL
               ORDER BY d.id, a.local_part"#,
            mailbox,
            forwarder
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        let names = names.into_iter().map(|row| MirroredName {
            local_part: row.local_part,
            domain: DomainRef {
                id: EngineDomainId(row.engine_id),
                owner_ref: row.id,
            },
        });
        Ok(names.collect())
    }

    async fn mirrored_of(&self, mailbox: &Claimed) -> Result<Vec<MirroredName>, StepError> {
        if mailbox.closed_name.is_some() {
            return Ok(Vec::new());
        }
        self.mirrored(Some(mailbox.id), None).await
    }

    /// Returns the seconds until the next visit.
    async fn step(&self, mailbox: &Claimed) -> Result<f64, StepError> {
        if mailbox.purging || mailbox.seconds_left.is_some_and(|left| left <= 0.0) {
            return self.purge(mailbox).await;
        }
        let access = MailboxAccess::parse(&mailbox.access)?;
        if mailbox.shared() {
            return self.step_shared(mailbox, access).await;
        }
        let mut hash = mailbox.password_hash.as_deref().map(SecretString::from);
        let account = match &mailbox.engine_id {
            Some(id) => mailbox.account(id),
            None => {
                let password = hash.clone().ok_or(StepError::NoPassword)?;
                let request = CreateAccountRequest {
                    domain: mailbox.domain()?,
                    local_part: mailbox.new_name(),
                    owner_ref: mailbox.id,
                    password,
                    quota_bytes: mailbox.quota(),
                };
                let made = self.engine.create_account(request).await?;
                // Before the first settings: these remove the mark by which a
                // lost account is found again.
                self.store_account(mailbox, &made.value).await?;
                // One from an interrupted attempt may have an older password.
                if made.created {
                    hash = None;
                }
                made.value
            }
        };
        let mirrored = self.mirrored_of(mailbox).await?;
        let mut settings = mailbox.settings(access, mirrored, self.phones);
        let own = self.own_work(mailbox).await?;
        settings.app_password_place = own.opens_a_place;
        // Nothing opens with an old password, and nothing delays blocking. That holds for
        // a new block of sending as well.
        let opens = matches!(access, MailboxAccess::Full | MailboxAccess::NoSending)
            && (hash.is_some() || mailbox.cancel_mail_requested_at.is_none());
        let two_step = match (mailbox.remove_two_step, mailbox.lock) {
            (false, _) => TwoStep::Keep,
            // Otherwise the new password alone would open it for a moment.
            (true, true) => TwoStep::Lock,
            (true, false) => TwoStep::Remove,
        };
        let revoke = mailbox.revoke_requested_at.is_some();
        let work = async {
            let secrets = async {
                if let Some(hash) = &hash {
                    self.engine.set_password(&account, hash, two_step).await?;
                }
                if revoke {
                    self.engine.revoke_app_passwords(&account).await?;
                }
                own.write(&*self.engine, &account).await
            };
            if opens {
                secrets.await?;
                return self.engine.configure_account(&account, &settings).await;
            }
            let mut state = self.engine.configure_account(&account, &settings).await?;
            secrets.await?;
            // What was seen before that.
            if hash.is_some() || revoke {
                state.credentials.clear();
            }
            if hash.is_some() && mailbox.remove_two_step {
                state.locked = mailbox.lock;
                state.two_step = false;
            }
            own.after(&mut state);
            Ok(state)
        };
        let mut done = work.await;
        if let Ok(state) = &mut done {
            // Before the result is stored: a worker that dies here does it once more.
            let foreign = own.foreign(state);
            if !foreign.is_empty() {
                self.engine.remove_app_passwords(&account, &foreign).await?;
                state.credentials.retain(|one| !foreign.contains(&one.id));
            }
            self.own_work_done(mailbox, &own, state).await?;
        }
        // Without its password a phone never comes back.
        let phones = match &done {
            Ok(_) => {
                let all_go = mailbox.password_hash.is_some() || revoke;
                self.see_phones(mailbox, &account, all_go).await?
            }
            Err(_) => None,
        };
        let next = self.finish(mailbox, done).await?;
        let place = own.opens_a_place.then_some(PLACE_SECONDS);
        Ok([place, phones].into_iter().flatten().fold(next, f64::min))
    }

    /// A shared mailbox and who can open it. While it is closed nobody can.
    async fn step_shared(
        &self,
        mailbox: &Claimed,
        access: MailboxAccess,
    ) -> Result<f64, StepError> {
        let account = match &mailbox.engine_id {
            Some(id) => mailbox.account(id),
            None => {
                let request = CreateGroupRequest {
                    domain: mailbox.domain()?,
                    local_part: mailbox.new_name(),
                    owner_ref: mailbox.id,
                    quota_bytes: mailbox.quota(),
                };
                let made = self.engine.create_group(request).await?;
                self.store_account(mailbox, &made.value).await?;
                made.value
            }
        };
        let open = matches!(access, MailboxAccess::Full | MailboxAccess::NoSending);
        let members = if open {
            self.members_now(mailbox).await?
        } else {
            Vec::new()
        };
        let mirrored = self.mirrored_of(mailbox).await?;
        let settings = mailbox.settings(access, mirrored, self.phones);
        let work = async {
            let mut state = self.engine.configure_account(&account, &settings).await?;
            state.changed |= self.engine.set_members(&account, &members).await?;
            Ok(state)
        };
        let done = work.await;
        self.finish(mailbox, done).await
    }

    /// Those who are on the mail server and neither suspended nor deleted. A change after
    /// the claim raises the revision of the shared mailbox, so the work comes back.
    async fn members_now(&self, mailbox: &Claimed) -> Result<Vec<AccountRef>, StepError> {
        let mut tx = self.result_of(mailbox).await?;
        let members = sqlx::query!(
            r#"SELECT m.id AS mailbox, m.engine_id AS "id!", m.local_part || '@' || d.name AS "address!",
                      ARRAY(SELECT DISTINCT n.local_part || '@' || d.name FROM mail.former_names n
                            WHERE n.mailbox_id = m.id AND NOT n.alias) AS "former!"
               FROM mail.mailboxes m
               JOIN mail.domains d ON d.id = m.domain_id
               WHERE m.engine_id IS NOT NULL AND (
                   m.state = 'active' AND m.release_requested_at IS NULL
                   AND EXISTS (SELECT 1 FROM mail.mailbox_members s
                               WHERE s.mailbox_id = $1 AND s.member_id = m.id)
                   -- For as long as its old mail is copied to here.
                   OR EXISTS (SELECT 1 FROM mail.handovers h
                              WHERE h.shared_id = $1 AND h.mailbox_id = m.id AND h.open_there))
               ORDER BY m.id"#,
            mailbox.id
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        let members = members.into_iter().map(|member| AccountRef {
            id: member.id,
            address: member.address,
            mailbox: Some(member.mailbox),
            former: member.former,
        });
        Ok(members.collect())
    }

    async fn finish(
        &self,
        mailbox: &Claimed,
        done: Result<AccountState, MailError>,
    ) -> Result<f64, StepError> {
        match done {
            Ok(state) => {
                mailbox.unconfirmed.settle(self.engine.refresh()).await?;
                // Not before the server refuses new mail.
                if mailbox.cancel_mail_requested_at.is_some() {
                    self.cancel_mail(mailbox).await?;
                }
                let next = mailbox.next_visit(&state);
                self.applied(mailbox, state).await?;
                let some_rest = self.old_names_rest(mailbox).await?;
                if mailbox.closed_name.is_some()
                    && !mailbox.address_free
                    && !self.free_address(mailbox).await?
                {
                    return Ok(MINUTE);
                }
                Ok(if some_rest { next.min(MINUTE) } else { next })
            }
            Err(MailError::NotFound) => {
                self.missing(mailbox).await?;
                Err(StepError::Missing)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// The mail server has confirmed that nothing there has the address of this mailbox any
    /// more. `false`: it is not free yet.
    async fn free_address(&self, mailbox: &Claimed) -> Result<bool, StepError> {
        if mailbox.release_waits_for_mail && !self.nobody_gets_its_mail(mailbox).await? {
            return Ok(false);
        }
        let mut tx = self.result_of(mailbox).await?;
        // Whoever took it back meanwhile, or changed anything, has raised the revision.
        let freed = sqlx::query!(
            "UPDATE mail.mailboxes SET address_free_at = now()
             WHERE id = $1 AND release_requested_at IS NOT NULL AND address_free_at IS NULL
               AND revision = $2 AND leased_until = $3 AND status = 'active'",
            mailbox.id,
            mailbox.revision,
            mailbox.leased_until
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
        if freed == 0 {
            return Ok(false);
        }
        sqlx::query!(
            "INSERT INTO mail.former_names
                 (mailbox_id, domain_id, customer_id, local_part, alias, reason, returns)
             SELECT m.id, m.domain_id, m.customer_id, a.local_part, a.alias, 'released', true
             FROM mail.addresses a JOIN mail.mailboxes m ON m.id = a.mailbox_id
             WHERE m.id = $1 AND NOT a.mirrored",
            mailbox.id
        )
        .execute(tx.conn())
        .await?;
        sqlx::query!(
            "DELETE FROM mail.addresses WHERE mailbox_id = $1",
            mailbox.id
        )
        .execute(tx.conn())
        .await?;
        give_to_colleagues(&mut tx, mailbox.id).await?;
        let resource = ("mailbox", mailbox.id);
        let (customer, address) = (mailbox.customer_id, &mailbox.address);
        let action = Action::MailboxAddressReleased;
        record(&mut tx, action, resource, customer, address).await?;
        tx.commit().await?;
        tracing::info!(mailbox_id = %mailbox.id, "address given away");
        Ok(true)
    }

    /// Whether somebody else can have the addresses of this mailbox without getting any of its
    /// mail. The mail server has to refuse that mail already.
    ///
    /// Transfers that began before end first (see `mail.name_rest`). Then no mail may wait:
    /// whoever has the address at the next attempt gets it. The server refuses it then, so it
    /// goes back to its sender.
    async fn nobody_gets_its_mail(&self, mailbox: &Claimed) -> Result<bool, StepError> {
        if !self.names_rested(mailbox).await? {
            return Ok(false);
        }
        let mut waiting = Vec::new();
        for address in self.addresses_of(mailbox).await? {
            waiting.extend(self.waiting_for(&address).await?);
        }
        let mut tx = self.result_of(mailbox).await?;
        let gone = sqlx::query_scalar!(
            r#"UPDATE mail.mailboxes SET waited_for = coalesce(waited_for, $3)
               WHERE id = $1 AND leased_until = $2
               RETURNING NOT waited_for && $3 AS "gone!""#,
            mailbox.id,
            mailbox.leased_until,
            &waiting
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(gone.unwrap_or(false))
    }

    /// Messages in the queue that may be for this address. The server also finds longer ones that
    /// contain it, and does not say which of its people a message still waits for. So nothing is
    /// taken off here, and the caller counts only what was there when the name had rested. A
    /// message keeps its number until it leaves the queue, also when the server starts again.
    async fn waiting_for(&self, address: &str) -> Result<Vec<String>, StepError> {
        let found = self.engine.waiting_to(address).await?;
        Ok(found.iter().map(|id| id.as_str().to_owned()).collect())
    }

    /// The same as [`Self::nobody_gets_its_mail`] for old addresses that were taken away from a
    /// mailbox, one by one. Those that nobody waits for are free. `true`: some still rest.
    async fn old_names_rest(&self, mailbox: &Claimed) -> Result<bool, StepError> {
        let mut tx = self.result_of(mailbox).await?;
        let names = sqlx::query!(
            r#"UPDATE mail.resting_names n
               SET rest_seen_at = CASE WHEN p.takes THEN NULL ELSE now() END,
                   rested = CASE WHEN p.takes THEN interval '0'
                                 ELSE n.rested + least(interval '2 minutes',
                                     greatest(interval '0', now() - coalesce(n.rest_seen_at, now())))
                                 END,
                   waited_for = CASE WHEN NOT p.takes THEN n.waited_for END
               FROM (SELECT r.domain_id, r.local_part,
                            mail.still_passed_on(m.id, r.local_part) OR m.status <> 'purging'
                                AND m.applied_revision IS DISTINCT FROM greatest(m.applied_revision, r.revision)
                                AS takes
                     FROM mail.resting_names r JOIN mail.mailboxes m ON m.id = r.mailbox_id
                     WHERE m.id = $1 AND m.leased_until = $2) p
               WHERE n.domain_id = p.domain_id AND n.local_part = p.local_part
               RETURNING n.local_part, NOT p.takes AND n.rested >= mail.name_rest() AS "rested!",
                   ARRAY(SELECT n.local_part || '@' || d.name FROM mail.domains d
                         WHERE n.domain_id IN (d.id, d.main_domain_id) AND d.status <> 'deleted')
                       AS "addresses!""#,
            mailbox.id,
            mailbox.leased_until
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        let mut left = false;
        for name in names {
            if !name.rested {
                left = true;
                continue;
            }
            let mut waiting = Vec::new();
            for address in &name.addresses {
                waiting.extend(self.waiting_for(address).await?);
            }
            left |= !self
                .free_old_name(mailbox, &name.local_part, &waiting)
                .await?;
        }
        Ok(left)
    }

    /// `false`: something still waits for it, or somebody else does this work.
    async fn free_old_name(
        &self,
        mailbox: &Claimed,
        name: &str,
        waiting: &[String],
    ) -> Result<bool, StepError> {
        let mut tx = self.result_of(mailbox).await?;
        let gone = sqlx::query_scalar!(
            r#"UPDATE mail.resting_names n SET waited_for = coalesce(n.waited_for, $4)
               FROM mail.mailboxes m
               WHERE m.id = $1 AND m.leased_until = $2 AND n.mailbox_id = m.id AND n.local_part = $3
                 AND n.rested >= mail.name_rest()
               RETURNING NOT n.waited_for && $4 AS "gone!""#,
            mailbox.id,
            mailbox.leased_until,
            name,
            waiting
        )
        .fetch_optional(tx.conn())
        .await?;
        let free = gone == Some(true);
        if free {
            sqlx::query!(
                "WITH freed AS (
                     DELETE FROM mail.resting_names WHERE mailbox_id = $1 AND local_part = $2)
                 UPDATE mail.former_names SET until = now()
                 WHERE id = (SELECT id FROM mail.former_names
                             WHERE mailbox_id = $1 AND local_part = $2 AND reason = 'released'
                               AND NOT returns
                             ORDER BY until DESC, id DESC LIMIT 1)",
                mailbox.id,
                name
            )
            .execute(tx.conn())
            .await?;
        }
        tx.commit().await?;
        Ok(free)
    }

    /// Counts the time since the last visit, but at most two minutes of it, because the clock
    /// can have jumped. One that was closed for more than a day has rested long ago: a jump of
    /// that size is noticed.
    async fn names_rested(&self, mailbox: &Claimed) -> Result<bool, StepError> {
        let mut tx = self.result_of(mailbox).await?;
        let rested = sqlx::query_scalar!(
            r#"UPDATE mail.mailboxes m
               SET refused_since = CASE WHEN p.passed_on THEN NULL
                                        ELSE coalesce(m.refused_since, now()) END,
                   rest_seen_at = CASE WHEN p.passed_on THEN NULL ELSE now() END,
                   rested = CASE WHEN p.passed_on THEN interval '0'
                                 ELSE m.rested + least(interval '2 minutes',
                                     greatest(interval '0', now() - coalesce(m.rest_seen_at, now())))
                                 END,
                   waited_for = CASE WHEN NOT p.passed_on THEN m.waited_for END
               FROM (SELECT mail.still_passed_on($1) AS passed_on) p
               WHERE m.id = $1 AND m.leased_until = $2
               RETURNING NOT p.passed_on AND (m.rested >= mail.name_rest()
                   OR (m.refused_since < now() - interval '1 day' - mail.name_rest()
                       AND infrastructure.time_is_sure())) AS "rested!""#,
            mailbox.id,
            mailbox.leased_until
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        // Without a row the work took too long, and somebody else does it.
        Ok(rested.unwrap_or(false))
    }

    /// All that the database knows, also those in second domains.
    async fn addresses_of(&self, mailbox: &Claimed) -> Result<Vec<String>, StepError> {
        let mut tx = self.db.begin_system().await?;
        let addresses = sqlx::query_scalar!(
            r#"SELECT a.local_part || '@' || d.name AS "address!"
               FROM mail.addresses a JOIN mail.domains d ON d.id = a.domain_id
               WHERE a.mailbox_id = $1 ORDER BY 1"#,
            mailbox.id
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(addresses)
    }

    async fn cancel_mail(&self, mailbox: &Claimed) -> Result<(), StepError> {
        let addresses = self.addresses_of(mailbox).await?;
        let at = (&*self.engine, &*self.node);
        match cancel_mail_of(&self.db, at, mailbox.id, &addresses).await {
            Ok(()) => Ok(()),
            Err(CancelError::Database(error)) => Err(error.into()),
            Err(CancelError::Mail(error)) => Err(error.into()),
        }
    }

    async fn store_account(
        &self,
        mailbox: &Claimed,
        account: &AccountRef,
    ) -> Result<(), StepError> {
        let mut tx = self.result_of(mailbox).await?;
        sqlx::query!(
            "UPDATE mail.mailboxes SET engine_id = $2 WHERE id = $1 AND leased_until = $3",
            mailbox.id,
            account.id,
            mailbox.leased_until
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        tracing::info!(mailbox_id = %mailbox.id, "mailbox created on the mail server");
        Ok(())
    }

    /// The server has everything that was claimed. Later changes stay pending.
    async fn applied(&self, mailbox: &Claimed, state: AccountState) -> Result<(), StepError> {
        if state.changed && !mailbox.server_work {
            tracing::warn!(mailbox_id = %mailbox.id,
                "the mail server had other settings than the platform; corrected");
        }
        let changed = state.changed;
        let used = i64::try_from(state.used_bytes).unwrap_or(i64::MAX);
        let credentials: Vec<_> = state
            .credentials
            .into_iter()
            .map(AppPassword::from)
            .collect();
        let mut tx = self.result_of(mailbox).await?;
        let locked = sqlx::query_scalar!(
            "SELECT two_step_locked FROM mail.mailboxes WHERE id = $1 FOR NO KEY UPDATE",
            mailbox.id
        )
        .fetch_one(tx.conn())
        .await?;
        let stored = sqlx::query!(
            "UPDATE mail.mailboxes SET
                 status = 'active', applied_revision = $2, used_bytes = $3, checked_at = now(),
                 missing_since = NULL, credentials = $5, two_step = $6,
                 -- Its days may have begun again meanwhile, see `first_password`.
                 two_step_locked = $12 AND (two_step_due_at > now()
                     AND two_step_due_at IS DISTINCT FROM $13::timestamptz) IS NOT TRUE,
                 revoke_requested_at = CASE WHEN revoke_requested_at = $7 THEN NULL
                                            ELSE revoke_requested_at END,
                 remove_two_step = remove_two_step AND password_hash IS DISTINCT FROM $4,
                 password_hash = CASE WHEN password_hash = $4 THEN NULL ELSE password_hash END,
                 cancel_mail_requested_at = CASE WHEN cancel_mail_requested_at = $9 THEN NULL
                                                 ELSE cancel_mail_requested_at END,
                 -- If the server had something else until now, it perhaps took mail.
                 refused_since = CASE WHEN r.refuses AND NOT $11 THEN coalesce(refused_since, now())
                                      WHEN r.refuses THEN now() END,
                 rest_seen_at = CASE WHEN r.refuses AND NOT $11 THEN rest_seen_at END,
                 rested = CASE WHEN r.refuses AND NOT $11 THEN rested ELSE interval '0' END,
                 waited_for = CASE WHEN r.refuses AND NOT $11 THEN waited_for END,
                 urgent = urgent AND (revision <> $2
                     OR (password_hash IS NOT NULL AND password_hash IS DISTINCT FROM $4))
             FROM (SELECT $10 AND NOT mail.still_passed_on($1) AS refuses) r
             WHERE id = $1 AND status IN ('provisioning', 'active') AND leased_until = $8",
            mailbox.id,
            mailbox.revision,
            used,
            mailbox.password_hash,
            sqlx::types::Json(credentials) as _,
            state.two_step,
            mailbox.revoke_requested_at,
            mailbox.leased_until,
            mailbox.cancel_mail_requested_at,
            mailbox.access == "refused",
            changed,
            state.locked,
            mailbox.two_step_due_at
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
        if stored == 0 {
            tracing::warn!(mailbox_id = %mailbox.id, "the work took too long; its result is not used");
            return Ok(());
        }
        if locked != state.locked {
            let action = if state.locked {
                Action::MailboxLocked
            } else {
                Action::MailboxUnlocked
            };
            let resource = ("mailbox", mailbox.id);
            let (customer, address) = (mailbox.customer_id, &mailbox.address);
            record(&mut tx, action, resource, customer, address).await?;
        }
        if changed {
            // It perhaps still had the name until now.
            sqlx::query!(
                "UPDATE mail.resting_names
                 SET rest_seen_at = NULL, rested = '0', waited_for = NULL WHERE mailbox_id = $1",
                mailbox.id
            )
            .execute(tx.conn())
            .await?;
        }
        sqlx::query!(
            "INSERT INTO mail.mailbox_usage_snapshots
                 (mailbox_id, customer_id, day, used_bytes, quota_bytes)
             VALUES ($1, $2, (now() AT TIME ZONE 'UTC')::date, $3, $4)
             ON CONFLICT (mailbox_id, day) DO UPDATE
                 SET used_bytes = excluded.used_bytes, quota_bytes = excluded.quota_bytes",
            mailbox.id,
            mailbox.customer_id,
            used,
            mailbox.quota_bytes
        )
        .execute(tx.conn())
        .await?;
        sqlx::query!(
            "DELETE FROM mail.mailbox_usage_snapshots
             WHERE mailbox_id = $1 AND day < (now() AT TIME ZONE 'UTC')::date - $2::int
               AND (SELECT infrastructure.time_is_sure())",
            mailbox.id,
            SNAPSHOT_DAYS
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn missing(&self, mailbox: &Claimed) -> Result<(), StepError> {
        let mut tx = self.result_of(mailbox).await?;
        tracing::error!(mailbox_id = %mailbox.id, "the mail server no longer has this mailbox");
        sqlx::query!(
            "UPDATE mail.mailboxes SET missing_since = coalesce(missing_since, now())
             WHERE id = $1 AND leased_until = $2",
            mailbox.id,
            mailbox.leased_until
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn destroy(&self, mailbox: &Claimed) -> Result<(), StepError> {
        let domain = mailbox.domain()?;
        let account = match &mailbox.engine_id {
            Some(id) => Some(mailbox.account(id)),
            // Perhaps created by an attempt that was interrupted.
            None => {
                let name = mailbox.new_name();
                self.engine
                    .find_new_account(&domain, &name, mailbox.id)
                    .await?
            }
        };
        if let Some(account) = account {
            self.engine.delete_account(&domain, &account).await?;
        }
        Ok(())
    }

    async fn purge(&self, mailbox: &Claimed) -> Result<f64, StepError> {
        if !mailbox.purging {
            // From here on nobody can take the deletion back.
            let mut tx = self.result_of(mailbox).await?;
            let begun = sqlx::query!(
                "UPDATE mail.mailboxes SET status = 'purging'
                 WHERE id = $1 AND status IN ('provisioning', 'active') AND purge_at <= now()
                   AND (destroy_at_once OR infrastructure.time_is_sure()) AND leased_until = $2",
                mailbox.id,
                mailbox.leased_until
            )
            .execute(tx.conn())
            .await?
            .rows_affected();
            tx.commit().await?;
            if begun == 0 {
                // Restored at the last moment.
                return Ok(0.0);
            }
        }
        match self.destroy(mailbox).await {
            // Nor is its domain there, which is nothing new.
            Err(StepError::Mail(MailError::NotFound)) if mailbox.gone_from_server => {}
            result => result?,
        }
        mailbox.unconfirmed.settle(self.engine.refresh()).await?;
        // The mail is gone. The names stay taken for a while, unless they were given away before.
        let some_rest = self.old_names_rest(mailbox).await?;
        if !mailbox.address_free && !self.nobody_gets_its_mail(mailbox).await? || some_rest {
            return Ok(MINUTE);
        }
        let mut tx = self.result_of(mailbox).await?;
        let ended = sqlx::query!(
            "UPDATE mail.mailboxes
             SET status = 'deleted', deleted_at = now(), password_hash = NULL,
                 remove_two_step = false, credentials = '[]', urgent = false
             WHERE id = $1 AND status = 'purging' AND leased_until = $2",
            mailbox.id,
            mailbox.leased_until
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
        if ended > 0 {
            sqlx::query!(
                "DELETE FROM mail.addresses WHERE mailbox_id = $1",
                mailbox.id
            )
            .execute(tx.conn())
            .await?;
            sqlx::query!(
                "DELETE FROM mail.mailbox_usage_snapshots WHERE mailbox_id = $1",
                mailbox.id
            )
            .execute(tx.conn())
            .await?;
            let resource = ("mailbox", mailbox.id);
            let (customer, address) = (mailbox.customer_id, &mailbox.address);
            record(&mut tx, Action::MailboxDeleted, resource, customer, address).await?;
        }
        tx.commit().await?;
        tracing::info!(mailbox_id = %mailbox.id, "mailbox destroyed");
        Ok(DAY)
    }

    // Forwarding addresses --------------------------------------------------

    async fn run_forwarder(&self) -> Result<bool, sqlx::Error> {
        let Some(forwarder) = self.claim_forwarder().await? else {
            return Ok(false);
        };
        let step = self.step_forwarder(&forwarder);
        let result = self.attempt(&forwarder.unconfirmed, step).await;
        let unconfirmed = result.as_ref().is_err_and(StepError::cut_off);
        let (next, error) = match result {
            Ok(()) => (DAY, None),
            Err(error) => {
                tracing::warn!(forwarder_id = %forwarder.id, %error,
                    failures = forwarder.failures + 1, "forwarding address step failed");
                let next = backoff(forwarder.failures, &error, !forwarder.wanted());
                (next, Some(error.kind()))
            }
        };
        let Some(mut tx) = self
            .still_here(forwarder.domain_id, forwarder.domain_engine_id.as_deref())
            .await?
        else {
            return Ok(true);
        };
        sqlx::query!(
            "UPDATE mail.mail_forwarders SET
                 leased_until = NULL,
                 next_run_at = CASE WHEN next_run_at = $2
                                    THEN now() + make_interval(secs => $3) ELSE next_run_at END,
                 failures = CASE WHEN $4::text IS NULL THEN 0 ELSE least(failures + 1, 1000) END,
                 last_error = $4, unconfirmed = $6
             WHERE id = $1 AND leased_until = $5",
            forwarder.id,
            forwarder.next_run_at,
            next,
            error,
            forwarder.leased_until,
            unconfirmed || forwarder.unconfirmed.get()
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    async fn claim_forwarder(&self) -> Result<Option<ClaimedForwarder>, sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        let found = sqlx::query!(
            "WITH due AS (
                 SELECT f.id FROM mail.mail_forwarders f
                 JOIN mail.domains d ON d.id = f.domain_id
                 JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
                 WHERE n.name = $1
                   AND (d.moving_since IS NULL OR (f.server_work AND f.status = 'active'))
                   AND f.status <> 'deleted' AND f.next_run_at <= now()
                   AND (f.leased_until IS NULL OR f.leased_until <= now())
                 ORDER BY f.server_work DESC, f.next_run_at
                 LIMIT 1 FOR UPDATE OF f SKIP LOCKED
             )
             UPDATE mail.mail_forwarders f
             SET leased_until = now() + make_interval(secs => $2), unconfirmed = true
             FROM due WHERE f.id = due.id RETURNING f.id, old.unconfirmed",
            &*self.node,
            LEASE_SECONDS
        )
        .fetch_optional(tx.conn())
        .await?;
        let claimed = match found {
            Some(found) => {
                sqlx::query_as!(
                    ClaimedForwarder,
                    r#"
                    SELECT f.id, f.domain_id, f.customer_id, f.local_part || '@' || d.name AS "address!",
                        f.kind = 'list' AS "is_list!", f.hidden_name,
                        CASE WHEN f.internal_only THEN ARRAY(
                            SELECT o.name FROM mail.domains o
                            WHERE o.customer_id = f.customer_id AND o.status = 'active'
                            ORDER BY 1) END AS writers, f.everyone,
                        ARRAY(SELECT a.local_part || '@' || o.name FROM mail.addresses a
                              JOIN mail.domains o ON o.id = a.domain_id
                              WHERE a.forwarder_id = f.id AND a.mirrored
                              ORDER BY 1) AS "other_addresses!",
                        d.name AS domain, f.local_part,
                        mail.recipients(f.id) AS "destinations!",
                        mail.left_out(f.customer_id, f.destinations) AS "left_out!",
                        f.status = 'deleting' AS "deleting!",
                        NOT mail.customer_forwards(c.status, c.suspension_reason, c.sending_blocked_at, f.automatic)
                            AS "refused!",
                        d.engine_id AS "domain_engine_id?", f.engine_id, f.on_server, f.revision,
                        f.failures, $3::boolean AS "unconfirmed!", f.next_run_at, f.leased_until AS "leased_until!"
                    FROM mail.mail_forwarders f
                    JOIN mail.domains d ON d.id = f.domain_id
                    JOIN customer.customers c ON c.id = f.customer_id
                    JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
                    WHERE f.id = $1 AND n.name = $2
                    "#,
                    found.id,
                    &*self.node,
                    found.unconfirmed
                )
                .fetch_optional(tx.conn())
                .await?
            }
            None => None,
        };
        tx.commit().await?;
        Ok(claimed)
    }

    async fn step_forwarder(&self, forwarder: &ClaimedForwarder) -> Result<(), StepError> {
        let wanted = forwarder.wanted();
        if wanted || (forwarder.on_server != Some(false) && forwarder.engine_id.is_none()) {
            // From here on the state is unknown until the server confirms it. If
            // the answer to an earlier call was lost, repeating it is the way to
            // learn the ID, also of an address that has to go. That one gets a
            // destination that the server cannot refuse.
            self.store_forwarder(forwarder, None).await?;
            if wanted {
                self.set_writers(forwarder, true).await?;
            }
            let request = ForwarderRequest {
                domain: domain_ref(forwarder.domain_id, forwarder.domain_engine_id.as_deref())?,
                local_part: forwarder.local_part.clone(),
                owner_ref: forwarder.id,
                list: forwarder
                    .is_list
                    .then(|| HiddenName::new(forwarder.hidden_name)),
                destinations: if wanted {
                    forwarder.destinations.clone()
                } else {
                    // Not a name that can be the address itself.
                    vec![format!("nobody@gone.{}", forwarder.domain)]
                },
                mirrored: if wanted {
                    self.mirrored(None, Some(forwarder.id)).await?
                } else {
                    Vec::new()
                },
            };
            match self.engine.provide_forwarder(request).await {
                Ok(id) => {
                    self.store_forwarder(forwarder, Some(&id)).await?;
                    if wanted {
                        forwarder.unconfirmed.settle(self.engine.refresh()).await?;
                        self.forwarder_applied(forwarder, true).await?;
                        return Ok(());
                    }
                    self.engine.delete_forwarder(&id, forwarder.id).await?;
                }
                // Somebody else has the address, so ours is not there.
                Err(MailError::Conflict(_)) if !wanted => {}
                Err(error) => return Err(error.into()),
            }
        } else if let Some(id) = &forwarder.engine_id {
            let id = EngineForwarderId(id.clone());
            self.engine.delete_forwarder(&id, forwarder.id).await?;
        }
        self.set_writers(forwarder, false).await?;
        forwarder.unconfirmed.settle(self.engine.refresh()).await?;
        if !forwarder.deleting {
            self.forwarder_applied(forwarder, false).await?;
            return Ok(());
        }
        let mut tx = self.result_for(forwarder).await?;
        let ended = sqlx::query!(
            "UPDATE mail.mail_forwarders
             SET status = 'deleted', deleted_at = now(), engine_id = NULL, on_server = false
             WHERE id = $1 AND status = 'deleting' AND leased_until = $2",
            forwarder.id,
            forwarder.leased_until
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
        if ended > 0 {
            sqlx::query!(
                "DELETE FROM mail.addresses WHERE forwarder_id = $1",
                forwarder.id
            )
            .execute(tx.conn())
            .await?;
            let action = if forwarder.is_list {
                Action::ListDeleted
            } else {
                Action::ForwarderDeleted
            };
            let resource = ("forwarder", forwarder.id);
            let (customer, address) = (forwarder.customer_id, &forwarder.address);
            record(&mut tx, action, resource, customer, address).await?;
        }
        tx.commit().await?;
        self.tell_others(forwarder).await?;
        Ok(())
    }

    /// Who may write to a list. The mail server knows that before it has the list, and until
    /// it no longer has it.
    async fn set_writers(
        &self,
        forwarder: &ClaimedForwarder,
        exists: bool,
    ) -> Result<(), StepError> {
        if !forwarder.is_list {
            return Ok(());
        }
        let writers = match &forwarder.writers {
            Some(domains) => ListWriters::Only(domains.iter().cloned().collect()),
            None => ListWriters::Everybody,
        };
        let mut names = forwarder.other_addresses.clone();
        names.push(forwarder.address.clone());
        if !exists {
            // After a restore an old list can end while a newer one has its name.
            let mut tx = self.db.begin_system().await?;
            let taken = sqlx::query_scalar!(
                r#"SELECT a.local_part || '@' || d.name AS "name!"
                   FROM mail.addresses a JOIN mail.domains d ON d.id = a.domain_id
                   JOIN mail.mail_forwarders f ON f.id = a.forwarder_id
                   WHERE f.kind = 'list' AND f.status = 'active' AND f.id <> $1
                     AND a.local_part || '@' || d.name = ANY($2)"#,
                forwarder.id,
                &names
            )
            .fetch_all(tx.conn())
            .await?;
            tx.commit().await?;
            names.retain(|name| !taken.contains(name));
        }
        let own = names.contains(&forwarder.address);
        for address in &names {
            match self
                .engine
                .set_list(address, exists.then_some(&writers))
                .await
            {
                // A key from before there were lists: it has never made such an entry.
                Err(MailError::Forbidden(_)) if !exists => {}
                result => result?,
            }
        }
        if !own {
            return Ok(());
        }
        let everyone = exists && forwarder.everyone;
        match self.engine.set_everyone(&forwarder.address, everyone).await {
            Err(MailError::Forbidden(_)) if !exists => Ok(()),
            result => Ok(result?),
        }
    }

    /// `None` before a call whose answer may get lost.
    async fn store_forwarder(
        &self,
        forwarder: &ClaimedForwarder,
        id: Option<&EngineForwarderId>,
    ) -> Result<(), StepError> {
        let mut tx = self.result_for(forwarder).await?;
        sqlx::query!(
            "UPDATE mail.mail_forwarders
             SET on_server = NULL, engine_id = coalesce($2, engine_id)
             WHERE id = $1 AND leased_until = $3",
            forwarder.id,
            id.map(|id| id.0.as_str()),
            forwarder.leased_until
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn forwarder_applied(
        &self,
        forwarder: &ClaimedForwarder,
        on_server: bool,
    ) -> Result<(), StepError> {
        let mut tx = self.result_for(forwarder).await?;
        sqlx::query!(
            "UPDATE mail.mail_forwarders
             SET on_server = $2, engine_id = CASE WHEN $2 THEN engine_id END, applied_revision = $3,
                 left_out = $5
             WHERE id = $1 AND leased_until = $4",
            forwarder.id,
            on_server,
            forwarder.revision,
            forwarder.leased_until,
            &forwarder.left_out
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        self.tell_others(forwarder).await?;
        Ok(())
    }

    /// Addresses of other customers may lead to this one. When it becomes a list, nothing is
    /// passed on to it any more, and again once it is none. In a transaction of its own, so
    /// that two customers never wait for each other. If it is lost, the next daily look
    /// at those addresses finds it.
    async fn tell_others(&self, forwarder: &ClaimedForwarder) -> Result<(), sqlx::Error> {
        if !forwarder.is_list {
            return Ok(());
        }
        let mut names = forwarder.other_addresses.clone();
        names.push(forwarder.address.clone());
        let mut tx = self.db.begin_system().await?;
        sqlx::query!(
            "WITH others AS (
                 SELECT id FROM mail.mail_forwarders
                 WHERE status = 'active' AND customer_id <> $1
                   AND mail.without_extensions(destinations) && $2
                   AND left_out <> mail.left_out(customer_id, destinations)
                 ORDER BY id FOR NO KEY UPDATE
             )
             UPDATE mail.mail_forwarders f SET revision = revision + 1, next_run_at = now()
             FROM others WHERE f.id = others.id",
            forwarder.customer_id,
            &names
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await
    }

    // Comparison ------------------------------------------------------------

    /// Looks once a day for mailboxes that only the mail server knows.
    async fn run_comparison(&self) -> Result<bool, sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        // After a failure it is due again in an hour.
        let domain = sqlx::query!(
            r#"WITH due AS (
                   SELECT d.id FROM mail.domains d
                   JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
                   WHERE n.name = $1 AND d.moving_since IS NULL AND d.status = 'active'
                     AND (d.mailboxes_compared_at IS NULL
                          OR d.mailboxes_compared_at <= now() - interval '1 day')
                   ORDER BY d.mailboxes_compared_at NULLS FIRST
                   LIMIT 1 FOR NO KEY UPDATE OF d SKIP LOCKED
               )
               UPDATE mail.domains d SET mailboxes_compared_at = now() - interval '23 hours'
               FROM due WHERE d.id = due.id
               RETURNING d.id, d.name, d.engine_id AS "engine_id!""#,
            &*self.node
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        let Some(domain) = domain else {
            return Ok(false);
        };
        // Known before or after: mailboxes come and go meanwhile.
        let mut known = self.known(domain.id).await?;
        let own = DomainRef {
            id: EngineDomainId(domain.engine_id),
            owner_ref: domain.id,
        };
        let listing = self.engine.list_accounts(&own);
        let listed = match tokio::time::timeout(STEP_TIMEOUT, listing).await {
            Ok(Ok(listed)) => listed,
            Ok(Err(error)) => {
                tracing::warn!(domain_id = %domain.id, %error, "cannot compare mailboxes");
                return Ok(true);
            }
            Err(_) => {
                tracing::warn!(domain_id = %domain.id, "comparing mailboxes took too long");
                return Ok(true);
            }
        };
        known.extend(self.known(domain.id).await?);
        let unknown = listed
            .iter()
            .filter(|address| {
                let name = address
                    .rsplit_once('@')
                    .map_or(address.as_str(), |(name, _)| name);
                !known.contains(name)
            })
            .count();
        if unknown > 0 {
            tracing::error!(domain_id = %domain.id, unknown,
                "the mail server has mailboxes that the platform does not know");
        }
        if let Err(error) = self.forget_lists(domain.id, &domain.name).await {
            tracing::warn!(domain_id = %domain.id, %error, "cannot compare lists");
        }
        let mut tx = self.db.begin_system().await?;
        sqlx::query!(
            "UPDATE mail.domains d SET unknown_mailboxes = $2, mailboxes_compared_at = now()
             FROM infrastructure.mail_nodes n
             WHERE d.id = $1 AND n.id = d.mail_node_id AND n.name = $3 AND d.engine_id = $4",
            domain.id,
            i32::try_from(unknown).unwrap_or(i32::MAX),
            &*self.node,
            own.id.0
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Removes what the mail server still says about lists that are gone from the domain, as
    /// when it is no second domain any more.
    async fn forget_lists(&self, domain: Uuid, name: &str) -> Result<(), StepError> {
        let lists = match tokio::time::timeout(STEP_TIMEOUT, self.engine.lookups()).await {
            Ok(Ok(lookups)) => lookups,
            // A key from before there were lists.
            Ok(Err(MailError::Forbidden(_))) => return Ok(()),
            Ok(Err(error)) => return Err(error.into()),
            Err(_) => return Err(StepError::Timeout),
        };
        let end = format!("@{name}");
        for address in lists.lists.into_keys() {
            let Some(local_part) = address.strip_suffix(&end) else {
                continue;
            };
            let mut tx = self.db.begin_system().await?;
            // Nobody makes a new list of this name meanwhile.
            sqlx::query!(
                "SELECT id FROM mail.domains WHERE id = $1 FOR UPDATE",
                domain
            )
            .fetch_optional(tx.conn())
            .await?;
            let known = sqlx::query_scalar!(
                r#"SELECT EXISTS (SELECT 1 FROM mail.addresses a
                       JOIN mail.mail_forwarders f ON f.id = a.forwarder_id AND f.kind = 'list'
                       WHERE a.domain_id = $1 AND a.local_part = $2) AS "known!""#,
                domain,
                local_part
            )
            .fetch_one(tx.conn())
            .await?;
            if !known {
                self.engine.set_list(&address, None).await?;
                if lists.everyone.contains(&address) {
                    self.engine.set_everyone(&address, false).await?;
                }
            }
            tx.commit().await?;
        }
        Ok(())
    }

    async fn known(&self, domain: Uuid) -> Result<BTreeSet<String>, sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        let known = sqlx::query_scalar!(
            // One that gets another name at this moment can still have the one before.
            r#"SELECT x.name AS "name!" FROM mail.mailboxes m CROSS JOIN LATERAL (
                   SELECT m.local_part
                   UNION ALL SELECT mail.closed_name(m.id) WHERE m.release_requested_at IS NOT NULL
                   UNION ALL SELECT n.local_part FROM mail.former_names n
                             WHERE n.mailbox_id = m.id AND NOT n.alias AND m.server_work) x(name)
               WHERE m.domain_id = $1 AND m.status <> 'deleted'"#,
            domain
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(known.into_iter().collect())
    }
}

pub(crate) async fn record(
    tx: &mut SystemTx,
    action: Action,
    resource: (&'static str, Uuid),
    customer: Uuid,
    address: &str,
) -> Result<(), sqlx::Error> {
    let event = Event {
        action,
        actor: None,
        resource,
        tenant: Tenant::Customer(CustomerId::from_uuid(customer)),
        client: None,
        detail: json!({"address": address}),
    };
    resellermail_audit::record(tx.conn(), event).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_longer_after_each_failure_up_to_an_hour() {
        let down = StepError::Mail(MailError::Unavailable(String::new()));
        let waits = |error: &StepError, urgent| {
            [0, 1, 2, 8, 9, 1000].map(|failures| backoff(failures, error, urgent))
        };
        let long = [10.0, 20.0, 40.0, 2560.0, 3600.0, 3600.0];
        assert_eq!(waits(&down, false), long);
        assert_eq!(waits(&down, true), [10.0, 20.0, 40.0, 60.0, 60.0, 60.0]);
        assert_eq!(waits(&StepError::Missing, true), long);
    }
}
