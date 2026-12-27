//! The worker: takes one mailbox at a time for a short while, so that others get their turn.
//! Whatever a turn stores, it stores under its lease, so somebody who lost it changes nothing
//! any more.

use std::{sync::Arc, time::Duration};

use resellermail_config::Portals;
use resellermail_crypto::{Sealer, sha256};
use resellermail_mail_engine::{ImportPlace, Importer, Importers, MailError};
use resellermail_mail_source::{
    Folder, Limit, Mailbox, MessageId, Protocol, Secret, Server, SignIn, SignInProblem,
    SourceError, Sources, microsoft::Tokens, presets,
};
use resellermail_notifications::QueueError;
use resellermail_rbac::{Db, SystemTx};
use secrecy::{ExposeSecret, SecretBox, SecretString};
use time::OffsetDateTime;
use tokio::time::Instant;
use uuid::Uuid;

use crate::{
    SILENCE_SECONDS,
    look_after::FOR_A_PERSON,
    password_context,
    patience::{Patient, by},
    place::{Rules, place},
    turn::Turn,
};

const CALL_TIMEOUT: Duration = Duration::from_secs(600);
/// Mailboxes at the same time. Each has the content of one message in memory, or of a few small
/// ones: 75 MB at most, twice while it is prepared. The container has 1 GB.
pub const PLACES: usize = 4;
const PER_CUSTOMER: i64 = 2;
const PER_HOST: i64 = 3;
/// The last place is for a customer that has none yet: two slow servers of two customers would
/// keep all others waiting.
const SHARED_PLACES: i64 = PLACES as i64 - 1;
/// Failed sign-ins in an hour.
const FAILED_PER_SOURCE: i64 = 5;
const FAILED_PER_CUSTOMER: i64 = 20;
/// For one old mailbox, by all customers together. More than for one, or a stranger who guesses
/// would keep the owner out as soon.
const FAILED_PER_SOURCE_BY_ALL: i64 = 15;
/// By all customers of a reseller and of those below it.
const FAILED_PER_RESELLER: i64 = 100;
/// A check that failed is tried again so often within minutes, because somebody waits.
const ATTEMPTS_AT_ONCE: i16 = 2;
/// Other servers that never got as far as a password, for one customer and for all of a reseller.
/// The next one waits, or somebody could search networks through us.
const UNREACHED_PER_CUSTOMER: i64 = 20;
const UNREACHED_PER_RESELLER: i64 = 100;
/// Attempts at the same one in 15 minutes, by one customer.
const UNREACHED_HERE: i64 = 30;
/// For one of our mail servers: its backups grow as well.
const NODE_BYTES_A_DAY: i64 = 50_000_000_000;

pub(crate) const MINUTE: Duration = Duration::from_secs(60);
pub(crate) const HOUR: Duration = Duration::from_secs(3600);

/// How patient the worker is. Tests are not.
#[derive(Clone, Copy, Debug)]
pub struct Pace {
    /// After this time a mailbox makes room for others.
    pub turn: Duration,
    /// The old server has no longer than this in one turn, whatever it does. The largest
    /// message has to come in this time.
    pub longest: Duration,
    pub heartbeat: Duration,
    /// Longer than any single request to a mail server, so that nobody else copies into a
    /// mailbox while the last request of a killed process still runs there.
    pub lease: Duration,
    /// Until the next round, soon after the change of the MX record and later.
    pub often: Duration,
    pub seldom: Duration,
    /// After an error; twice as long after each further one.
    pub retry: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            turn: MINUTE,
            longest: 10 * MINUTE,
            heartbeat: Duration::from_secs(15),
            lease: Duration::from_secs(180),
            often: 3 * HOUR,
            seldom: 24 * HOUR,
            retry: MINUTE,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum StepError {
    #[error(transparent)]
    Mail(#[from] MailError),
    #[error(transparent)]
    Source(#[from] SourceError),
    #[error("no result in time")]
    Timeout,
    /// Nothing went wrong: something has to happen first.
    #[error("waits: {why}")]
    Wait { why: &'static str, pause: Duration },
    #[error("needs a person: {0}")]
    Person(&'static str),
    /// Blocked because of abuse.
    #[error("the mailbox is blocked")]
    Blocked,
    /// The platform has stopped all imports.
    #[error("all imports are stopped")]
    Halted,
    /// Stopped, or somebody else works on it.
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

/// How a turn ended, for the database.
#[derive(Debug, Default)]
struct Ending {
    problem: Option<&'static str>,
    names: Option<Vec<String>>,
    error: Option<&'static str>,
    pause: Duration,
    /// The old provider does not accept the password.
    refused: bool,
    /// Counts against somebody who looks for servers.
    unreached: bool,
    /// Our mail server refused the last request, so nothing of it is still under way.
    answered: bool,
}

impl Ending {
    fn of(error: &StepError, claimed: &Claimed, pace: &Pace) -> Self {
        let later = |first: Duration, longest: Duration| {
            first
                .saturating_mul(1 << claimed.failures.clamp(0, 9))
                .min(longest)
        };
        match error {
            StepError::Source(error) => {
                let refused = matches!(error, SourceError::SignIn(problem)
                    if !matches!(problem, SignInProblem::NoWay | SignInProblem::NotPermitted));
                Self {
                    problem: Some(error.as_str()),
                    names: match error {
                        SourceError::Certificate { names } => Some(names.clone()),
                        _ => None,
                    },
                    error: Some(error.as_str()),
                    pause: if error.needs_a_person() {
                        6 * HOUR
                    } else if matches!(error, SourceError::Throttled) {
                        later(15 * pace.retry, 6 * HOUR)
                    } else if matches!(error, SourceError::TooMuch(_)) {
                        // It costs us the most of all.
                        later(15 * pace.retry, 24 * HOUR)
                    } else {
                        later(pace.retry, 6 * HOUR)
                    },
                    refused,
                    unreached: claimed.state == "checking" && unreached(error.as_str()).is_some(),
                    answered: false,
                }
            }
            StepError::Mail(MailError::Busy) => Self {
                problem: Some("mail_server"),
                error: Some("busy"),
                answered: true,
                pause: later(pace.retry / 6, pace.retry),
                ..Self::default()
            },
            StepError::Mail(_) | StepError::Timeout => Self {
                problem: Some("mail_server"),
                error: Some("mail_server"),
                // The request may still run on the server.
                pause: later(pace.retry, HOUR).max(pace.lease),
                ..Self::default()
            },
            StepError::Wait { why, pause } => Self {
                problem: Some(why),
                pause: *pause,
                ..Self::default()
            },
            StepError::Person(why) => Self {
                problem: Some(why),
                pause: 6 * HOUR,
                ..Self::default()
            },
            StepError::Halted => Self::default(),
            StepError::Blocked | StepError::Lost | StepError::Queue(_) => Self {
                error: Some("internal"),
                pause: later(pace.retry, HOUR),
                ..Self::default()
            },
        }
    }
}

/// Those of [`SourceError`] that come before the password.
fn unreached(word: &str) -> Option<&'static str> {
    const WORDS: [&str; 11] = [
        "address_invalid",
        "address_unknown",
        "address_refused",
        "unreachable",
        "timeout",
        "connection_lost",
        "certificate",
        "no_encryption",
        "no_sign_in_method",
        "throttled",
        "protocol",
    ];
    WORDS.into_iter().find(|known| *known == word)
}

/// One mailbox, and what is known about its import.
#[derive(Clone)]
pub(crate) struct Claimed {
    pub id: Uuid,
    pub lease: Uuid,
    pub customer_id: Uuid,
    pub state: String,
    pub provider: String,
    pub protocol: String,
    pub host: String,
    pub port: i32,
    pub microsoft_tenant: Option<Uuid>,
    pub include_junk: bool,
    pub include_trash: bool,
    pub pop3_seen: bool,
    /// Mail that arrived later waits.
    pub hold_after: Option<OffsetDateTime>,
    pub job_created_at: OffsetDateTime,
    pub source_user: String,
    /// For Microsoft 365: its address is in a domain that the customer still has here.
    pub own_source: bool,
    pub last_error: Option<String>,
    pub password_sealed: Option<Vec<u8>>,
    /// How often its server was corrected.
    pub server_changes: i32,
    pub careful: bool,
    pub by_content: bool,
    /// The customer waits for the end.
    pub finishing: bool,
    pub rounds: i32,
    /// A round has begun and is not done.
    pub round_open: bool,
    pub failures: i16,
    pub address: String,
    pub aliases: Vec<String>,
    pub engine_id: Option<String>,
    pub node: Option<String>,
    pub hindrance: Option<String>,
    pub day_bytes: i64,
    pub node_day_bytes: i64,
    /// Under 20 % of what the mail server is meant to hold are free.
    pub node_full: bool,
    pub failed_by_source: i64,
    pub failed_by_customer: i64,
    pub failed_by_all: i64,
    pub failed_by_reseller: i64,
    /// Attempts at this server in the last 15 minutes that did not get as far as the password, and
    /// why.
    pub unreached_here: i64,
    pub unreached_why: Option<String>,
    /// Other servers with such attempts.
    pub unreached_by_customer: i64,
    pub unreached_by_reseller: i64,
}

impl Claimed {
    fn source(&self) -> Vec<u8> {
        let text = format!("{}\n{}", self.host, self.source_user.to_lowercase());
        sha256(text.as_bytes()).to_vec()
    }

    fn server(&self) -> Vec<u8> {
        sha256(format!("{}:{}", self.host, self.port).as_bytes()).to_vec()
    }

    /// Why this server is not contacted now. What was found out about it says more than that it
    /// was tried too often.
    fn too_many_servers(&self) -> Option<&'static str> {
        let known = self.unreached_why.as_deref().and_then(unreached);
        let others = self.unreached_by_customer >= UNREACHED_PER_CUSTOMER
            || self.unreached_by_reseller >= UNREACHED_PER_RESELLER;
        if self.state != "checking" {
            None
        } else if known.is_some() {
            // Trying the same one again finds nothing new.
            known.filter(|_| self.unreached_here >= UNREACHED_HERE)
        } else {
            others.then_some("too_many_servers")
        }
    }

    /// After an answer that broke off: maybe because of one message, and the others can come.
    pub fn one_by_one(&self) -> bool {
        const BROKEN: [&str; 4] = ["wrong_sizes", "timeout", "connection_lost", "protocol"];
        let last = self.last_error.as_deref();
        self.failures > 0 && last.is_some_and(|last| BROKEN.contains(&last))
    }

    pub fn is_pop3(&self) -> bool {
        self.protocol == "pop3"
    }

    /// Bytes that may still come today.
    pub fn budget(&self) -> i64 {
        let node = NODE_BYTES_A_DAY - self.node_day_bytes;
        // Also if somebody entered the server of Google by hand.
        let provider = if self.host == "imap.gmail.com" {
            "google"
        } else {
            &*self.provider
        };
        let limit = presets::find(provider).and_then(|preset| preset.daily_bytes);
        limit.map_or(node, |limit| {
            node.min(i64::try_from(limit).unwrap_or(i64::MAX) - self.day_bytes)
        })
    }
}

/// Until the next day of UTC, by which the limits are counted.
pub(crate) fn limit_of_the_day() -> StepError {
    let now = OffsetDateTime::now_utc();
    let passed = Duration::from_secs(now.unix_timestamp().unsigned_abs() % 86_400);
    StepError::Wait {
        why: "provider_limit",
        pause: 24 * HOUR - passed + MINUTE,
    }
}

/// Brings old mail along. Several loops share one.
#[derive(Clone)]
pub struct Worker {
    pub(crate) db: Db,
    parts: Arc<Parts>,
    pub(crate) pace: Pace,
    /// This process.
    instance: Uuid,
}

/// What a [`Worker`] works with.
pub struct Parts {
    pub importers: Arc<dyn Importers>,
    pub sources: Arc<dyn Sources>,
    /// Absent: the platform has no app at Microsoft.
    pub tokens: Option<Arc<Tokens>>,
    /// Opens the passwords of the old mailboxes.
    pub passwords: Sealer,
    /// Seals emails.
    pub emails: Sealer,
    pub portals: Portals,
    /// Mail servers in the settings of this process.
    pub nodes: Vec<String>,
}

pub(crate) async fn within<T>(
    call: impl Future<Output = Result<T, MailError>>,
) -> Result<T, StepError> {
    match tokio::time::timeout(CALL_TIMEOUT, call).await {
        Ok(result) => Ok(result?),
        Err(_) => Err(StepError::Timeout),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    Done,
    /// Out of time.
    More,
}

impl Worker {
    pub fn new(db: Db, parts: Parts, pace: Pace) -> Self {
        Self {
            db,
            parts: Arc::new(parts),
            pace,
            instance: Uuid::now_v7(),
        }
    }

    pub(crate) fn parts(&self) -> &Parts {
        &self.parts
    }

    // The process -----------------------------------------------------------

    /// Sign of life, and the right to work: `false` while another process has it.
    /// Repeat it well within two minutes.
    pub async fn hold(&self) -> Result<bool, sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        let held = sqlx::query!(
            "INSERT INTO imports.worker (instance, seen_at, nodes) VALUES ($1, now(), $2)
             ON CONFLICT (single) DO UPDATE
                 SET instance = excluded.instance, seen_at = now(), nodes = excluded.nodes
                 WHERE worker.instance IS NULL OR worker.instance = $1
                    OR worker.seen_at < now() - make_interval(secs => $3)",
            self.instance,
            &self.parts.nodes,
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
            "UPDATE imports.worker SET instance = NULL WHERE instance = $1",
            self.instance
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await
    }

    // One turn --------------------------------------------------------------

    /// `false` if nothing is due. `Err` means that the result could not be stored; the
    /// mailbox comes back when its lease has ended.
    pub async fn run_once(&self) -> Result<bool, sqlx::Error> {
        let Some(claimed) = self.claim().await? else {
            return Ok(false);
        };
        let result = tokio::select! {
            result = self.step(&claimed) => result,
            error = self.lose(&claimed) => Err(error),
        };
        match result {
            Ok(()) => {}
            Err(StepError::Lost) => {
                tracing::warn!(import_mailbox = %claimed.id, "an import was stopped or taken over");
            }
            Err(StepError::Blocked) => self.block(&claimed).await?,
            Err(error) => {
                if matches!(error, StepError::Wait { .. } | StepError::Halted) {
                    tracing::info!(import_mailbox = %claimed.id, %error, "an import waits");
                } else {
                    tracing::warn!(import_mailbox = %claimed.id, %error,
                        failures = claimed.failures + 1, "a turn of an import failed");
                }
                let ending = Ending::of(&error, &claimed, &self.pace);
                self.release(&claimed, ending).await?;
            }
        }
        Ok(true)
    }

    async fn claim(&self) -> Result<Option<Claimed>, sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        // One at a time, or two claims would not see each other in the limits.
        sqlx::query!("SELECT pg_advisory_xact_lock(hashtext('imports.claim'))::text AS locked")
            .fetch_one(tx.conn())
            .await?;
        let claimed = sqlx::query_as!(
            Claimed,
            r#"
            WITH busy AS MATERIALIZED (
                SELECT i.customer_id, j.host FROM imports.mailboxes i
                JOIN imports.jobs j ON j.id = i.job_id WHERE i.leased_until > now()
            ), due AS (
                SELECT i.id FROM imports.mailboxes i
                JOIN imports.jobs j ON j.id = i.job_id
                JOIN mail.mailboxes m ON m.id = i.mailbox_id
                JOIN mail.domains d ON d.id = m.domain_id
                WHERE NOT imports.stopped() AND i.ended_at IS NULL AND i.next_run_at <= now()
                  AND (i.leased_until IS NULL OR i.leased_until <= now())
                  AND i.refused_at IS NULL
                  AND (i.password_sealed IS NOT NULL OR j.microsoft_tenant IS NOT NULL)
                  AND (i.state = 'checking'
                       OR i.state = 'running' AND j.state IN ('running', 'waiting_for_mx', 'finishing'))
                  AND (SELECT count(*) FROM busy WHERE busy.customer_id = i.customer_id) < $3
                  AND (SELECT count(*) FROM busy WHERE busy.host = j.host) < $4
                  AND ((SELECT count(*) FROM busy) < $5
                       OR NOT EXISTS (SELECT 1 FROM busy WHERE busy.customer_id = i.customer_id))
                -- A customer with hundreds of mailboxes does not come before all others.
                -- Somebody waits for the answer of a check.
                ORDER BY EXISTS (SELECT 1 FROM busy WHERE busy.customer_id = i.customer_id),
                    i.state = 'checking' DESC, i.next_run_at
                -- The domain as well: whoever closes it for a move waits for this, or was first,
                -- and then the statement below sees it.
                LIMIT 1 FOR UPDATE OF i SKIP LOCKED FOR SHARE OF d SKIP LOCKED
            )
            UPDATE imports.mailboxes i
            SET lease_id = $1, leased_until = now() + make_interval(secs => $2)
            FROM due, imports.jobs j, mail.mailboxes m, mail.domains d
            LEFT JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
            WHERE i.id = due.id AND j.id = i.job_id AND m.id = i.mailbox_id AND d.id = m.domain_id
            RETURNING i.id, i.lease_id AS "lease!", i.customer_id, i.state, j.provider,
                j.protocol, j.host, j.port, j.microsoft_tenant, j.include_junk, j.include_trash,
                j.pop3_seen,
                CASE WHEN j.hold_days > 0 AND j.switched_at IS NULL AND j.finish_requested_at IS NULL
                     THEN now() - make_interval(days => j.hold_days) END AS hold_after,
                j.created_at AS job_created_at, i.source_user, i.last_error,
                -- What it was proven with can be gone by now, and belong to somebody else.
                (j.microsoft_tenant IS NULL OR EXISTS (
                    SELECT 1 FROM mail.domains o WHERE o.customer_id = i.customer_id
                      AND o.status = 'active' AND i.source_user LIKE '%@%'
                      AND o.name = lower(split_part(i.source_user, '@', -1)))) AS "own_source!",
                i.password_sealed, i.server_changes, i.careful,
                i.by_content, j.finish_requested_at IS NOT NULL AS "finishing!",
                i.rounds,
                coalesce(i.round_started_at > coalesce(i.round_done_at, '-infinity'), false)
                    AS "round_open!",
                i.failures, m.local_part || '@' || d.name AS "address!",
                ARRAY(SELECT a.local_part || '@' || d.name FROM mail.addresses a
                      WHERE a.mailbox_id = m.id AND a.alias) AS "aliases!",
                m.engine_id, n.name AS "node?", imports.hindrance(m.id) AS hindrance,
                CASE WHEN i.day = (now() AT TIME ZONE 'UTC')::date THEN i.day_bytes ELSE 0 END
                    AS "day_bytes!",
                (SELECT coalesce(sum(o.day_bytes), 0)::bigint FROM imports.mailboxes o
                 JOIN mail.mailboxes om ON om.id = o.mailbox_id
                 JOIN mail.domains od ON od.id = om.domain_id
                 WHERE o.day = (now() AT TIME ZONE 'UTC')::date
                   AND od.mail_node_id = d.mail_node_id) AS "node_day_bytes!",
                coalesce(n.storage_bytes * 0.8 < (
                    SELECT sum(om.used_bytes) FROM mail.mailboxes om
                    JOIN mail.domains od ON od.id = om.domain_id
                    WHERE od.mail_node_id = n.id AND om.status <> 'deleted'), false) AS "node_full!",
                (SELECT count(*) FROM imports.failed_sign_ins f
                 WHERE f.customer_id = i.customer_id AND f.at > now() - interval '1 hour'
                   AND f.unreached IS NULL
                   AND f.source = sha256(convert_to(j.host || E'\n' || lower(i.source_user), 'UTF8')))
                    AS "failed_by_source!",
                (SELECT count(*) FROM imports.failed_sign_ins f
                 WHERE f.customer_id = i.customer_id AND f.at > now() - interval '1 hour'
                   AND f.unreached IS NULL) AS "failed_by_customer!",
                (SELECT count(*) FROM imports.failed_sign_ins f WHERE f.at > now() - interval '1 hour'
                   AND f.unreached IS NULL
                   AND f.source = sha256(convert_to(j.host || E'\n' || lower(i.source_user), 'UTF8')))
                    AS "failed_by_all!",
                (SELECT count(*) FROM customer.customers c
                 JOIN reseller.reseller_hierarchy up ON up.descendant_id = c.reseller_id
                 JOIN reseller.resellers top ON top.id = up.ancestor_id AND top.parent_id IS NULL
                 JOIN reseller.reseller_hierarchy down ON down.ancestor_id = top.id
                 JOIN customer.customers other ON other.reseller_id = down.descendant_id
                 JOIN imports.failed_sign_ins f ON f.customer_id = other.id
                 WHERE c.id = i.customer_id AND f.at > now() - interval '1 hour'
                   AND f.unreached IS NULL) AS "failed_by_reseller!",
                (SELECT count(*) FROM imports.failed_sign_ins f
                 WHERE f.customer_id = i.customer_id AND f.at > now() - interval '15 minutes'
                   AND f.unreached IS NOT NULL
                   AND f.source = sha256(convert_to(j.host || ':' || j.port, 'UTF8')))
                    AS "unreached_here!",
                (SELECT f.unreached FROM imports.failed_sign_ins f
                 WHERE f.customer_id = i.customer_id AND f.at > now() - interval '1 hour'
                   AND f.unreached IS NOT NULL
                   AND f.source = sha256(convert_to(j.host || ':' || j.port, 'UTF8'))
                 ORDER BY f.at DESC LIMIT 1) AS unreached_why,
                (SELECT count(DISTINCT f.source) FROM imports.failed_sign_ins f
                 WHERE f.customer_id = i.customer_id AND f.at > now() - interval '1 hour'
                   AND f.unreached IS NOT NULL) AS "unreached_by_customer!",
                (SELECT count(DISTINCT f.source) FROM customer.customers c
                 JOIN reseller.reseller_hierarchy up ON up.descendant_id = c.reseller_id
                 JOIN reseller.resellers top ON top.id = up.ancestor_id AND top.parent_id IS NULL
                 JOIN reseller.reseller_hierarchy down ON down.ancestor_id = top.id
                 JOIN customer.customers other ON other.reseller_id = down.descendant_id
                 JOIN imports.failed_sign_ins f ON f.customer_id = other.id
                 WHERE c.id = i.customer_id AND f.at > now() - interval '1 hour'
                   AND f.unreached IS NOT NULL) AS "unreached_by_reseller!"
            "#,
            Uuid::new_v4(),
            self.pace.lease.as_secs_f64(),
            PER_CUSTOMER,
            PER_HOST,
            SHARED_PLACES
        )
        .fetch_optional(tx.conn())
        .await?;
        let Some(mut claimed) = claimed else {
            return Ok(None);
        };
        // Somebody may have corrected the server while the statement above ran, which then still
        // saw the former one. From here on such a change waits for this transaction.
        let server = sqlx::query!(
            "SELECT protocol, host, port FROM imports.jobs
             WHERE id = (SELECT job_id FROM imports.mailboxes WHERE id = $1)",
            claimed.id
        )
        .fetch_one(tx.conn())
        .await?;
        claimed.protocol = server.protocol;
        claimed.host = server.host;
        claimed.port = server.port;
        tx.commit().await?;
        Ok(Some(claimed))
    }

    /// Ends when the turn must not go on.
    async fn lose(&self, claimed: &Claimed) -> StepError {
        let mut sure_until = Instant::now() + self.pace.lease;
        loop {
            tokio::time::sleep(self.pace.heartbeat).await;
            match self.begin(claimed).await {
                Ok(tx) => {
                    if tx.commit().await.is_ok() {
                        sure_until = Instant::now() + self.pace.lease;
                    }
                }
                Err(StepError::Queue(error)) => {
                    tracing::warn!(import_mailbox = %claimed.id, %error, "no heartbeat");
                }
                Err(error) => return error,
            }
            if Instant::now() + self.pace.heartbeat >= sure_until {
                return StepError::Lost;
            }
        }
    }

    /// Every transaction of a turn begins here: with a longer lease, and only if nothing keeps
    /// the mail out.
    pub(crate) async fn begin(&self, claimed: &Claimed) -> Result<SystemTx, StepError> {
        let mut tx = self.db.begin_system().await?;
        let ours = sqlx::query!(
            r#"UPDATE imports.mailboxes SET leased_until = now() + make_interval(secs => $3)
             WHERE id = $1 AND lease_id = $2 AND ended_at IS NULL
             RETURNING imports.stopped() AS "halted!", imports.hindrance(mailbox_id) AS hindrance"#,
            claimed.id,
            claimed.lease,
            self.pace.lease.as_secs_f64()
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(StepError::Lost)?;
        if ours.halted {
            return Err(StepError::Halted);
        }
        hindered(ours.hindrance.as_deref())?;
        Ok(tx)
    }

    async fn release(&self, claimed: &Claimed, ending: Ending) -> Result<(), sqlx::Error> {
        // Somebody waits for the answer of a check, so it is tried a few times at once. After that
        // more slowly, but a check that failed never counts as one that worked.
        let again = claimed.state == "checking"
            && ending.error.is_some()
            && !ending.refused
            && ending.pause < 6 * HOUR
            && claimed.failures < ATTEMPTS_AT_ONCE;
        let pause = if again {
            self.pace.retry / 6
        } else {
            ending.pause
        };
        let mut tx = self.db.begin_system().await?;
        // Corrected in the meantime by a person: then this result is of no more interest, and
        // it is due at once.
        let released = sqlx::query!(
            "UPDATE imports.mailboxes SET
                 -- As in `give_back`.
                 leased_until = CASE WHEN $12 AND EXISTS (SELECT 1 FROM imports.batches b
                         WHERE b.import_mailbox_id = mailboxes.id AND b.done_at IS NULL)
                     THEN leased_until END,
                 lease_id = NULL,
                 next_run_at = now() + make_interval(secs => $4),
                 problem = $5, problem_names = $6,
                 -- An error that goes by is no reason to tell of unread folders once more.
                 told_at = CASE WHEN problem IS DISTINCT FROM $5
                         AND NOT coalesce(problem = 'folders_unread' AND $5 <> ALL($10), false)
                     THEN NULL ELSE told_at END,
                 refused_at = CASE WHEN $7 THEN now() ELSE refused_at END,
                 failures = CASE WHEN $8::text IS NULL THEN failures ELSE least(failures + 1, 1000) END,
                 last_error = $8
             WHERE id = $1 AND lease_id = $2 AND ended_at IS NULL
               AND password_sealed IS NOT DISTINCT FROM $3 AND source_user = $9
               AND server_changes = $11",
            claimed.id,
            claimed.lease,
            claimed.password_sealed,
            pause.as_secs_f64(),
            ending.problem,
            ending.names.as_deref(),
            ending.refused,
            ending.error,
            claimed.source_user,
            &FOR_A_PERSON.map(str::to_owned),
            claimed.server_changes,
            !ending.answered
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
        if released == 0 {
            give_back(&mut tx, claimed).await?;
        }
        if ending.refused || ending.unreached {
            let source = if ending.refused {
                claimed.source()
            } else {
                claimed.server()
            };
            sqlx::query!(
                "INSERT INTO imports.failed_sign_ins (customer_id, source, unreached)
                 VALUES ($1, $2, $3)",
                claimed.customer_id,
                source,
                ending.error.filter(|_| ending.unreached)
            )
            .execute(tx.conn())
            .await?;
        }
        tx.commit().await
    }

    /// Its password is gone as well.
    async fn block(&self, claimed: &Claimed) -> Result<(), sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        sqlx::query!(
            "UPDATE imports.mailboxes SET state = 'stopped', problem = 'blocked', ended_at = now(),
                 password_sealed = NULL
             WHERE id = $1 AND lease_id = $2 AND ended_at IS NULL",
            claimed.id,
            claimed.lease
        )
        .execute(tx.conn())
        .await?;
        give_back(&mut tx, claimed).await?;
        tx.commit().await?;
        tracing::warn!(import_mailbox = %claimed.id, "stopped, because the new mailbox is blocked");
        Ok(())
    }

    async fn step(&self, claimed: &Claimed) -> Result<(), StepError> {
        hindered(claimed.hindrance.as_deref())?;
        if claimed.failed_by_source >= FAILED_PER_SOURCE
            || claimed.failed_by_customer >= FAILED_PER_CUSTOMER
            || claimed.failed_by_all >= FAILED_PER_SOURCE_BY_ALL
            || claimed.failed_by_reseller >= FAILED_PER_RESELLER
        {
            return Err(StepError::Wait {
                why: "too_many_sign_ins",
                pause: 15 * MINUTE,
            });
        }
        if let Some(why) = claimed.too_many_servers() {
            return Err(StepError::Wait {
                why,
                pause: 15 * MINUTE,
            });
        }
        if !claimed.own_source {
            return Err(StepError::Person("microsoft_domain"));
        }
        let node = claimed.node.as_ref();
        let node = node.filter(|node| self.parts.nodes.contains(node));
        let (Some(node), Some(account)) = (node, &claimed.engine_id) else {
            return Err(StepError::Wait {
                why: "mail_server",
                pause: 10 * MINUTE,
            });
        };
        let mut addresses = claimed.aliases.clone();
        addresses.push(claimed.address.clone());
        let place = ImportPlace {
            node: node.clone(),
            account: account.clone(),
            addresses,
        };
        let importer = within(self.parts.importers.open(&place)).await?;
        if within(importer.encrypts()).await? {
            return Err(StepError::Person("encrypted_mailbox"));
        }
        let is_check = claimed.state == "checking";
        if !is_check {
            // What was begun comes first: it needs nothing from the old server.
            self.finish_batch(claimed, claimed.id, &*importer).await?;
            self.finish_earlier(claimed, &*importer).await?;
            if claimed.budget() <= 0 {
                return Err(limit_of_the_day());
            }
            if claimed.node_full {
                return Err(StepError::Wait {
                    why: "mail_server",
                    pause: 6 * HOUR,
                });
            }
        }
        let began = Instant::now();
        let until = began + self.pace.longest;
        let mut source: Box<dyn Mailbox> = Box::new(Patient {
            inner: self.connect(claimed, until).await?,
            until,
        });
        if is_check {
            self.check(claimed, &mut *source, began).await?;
        } else {
            self.copy(claimed, &*importer, &mut *source, began).await?;
        }
        source.close().await;
        Ok(())
    }

    /// An import before this one that was stopped in the middle of a batch. It is known only later
    /// what of it arrived, and then those messages do not come twice.
    async fn finish_earlier(
        &self,
        claimed: &Claimed,
        importer: &dyn Importer,
    ) -> Result<(), StepError> {
        let mut tx = self.begin(claimed).await?;
        let open = sqlx::query!(
            r#"SELECT o.id, coalesce(o.leased_until > now(), false) AS "busy!"
               FROM imports.mailboxes i JOIN imports.mailboxes o ON o.mailbox_id = i.mailbox_id
               JOIN imports.batches b ON b.import_mailbox_id = o.id AND b.done_at IS NULL
               WHERE i.id = $1 AND o.id <> i.id ORDER BY o.id"#,
            claimed.id
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        if open.iter().any(|earlier| earlier.busy) {
            return Err(StepError::Wait {
                why: "earlier_import",
                pause: self.pace.retry / 2,
            });
        }
        for earlier in open {
            self.finish_batch(claimed, earlier.id, importer).await?;
        }
        Ok(())
    }

    async fn connect(
        &self,
        claimed: &Claimed,
        until: Instant,
    ) -> Result<Box<dyn Mailbox>, StepError> {
        let secret = match (claimed.microsoft_tenant, &claimed.password_sealed) {
            (Some(tenant), _) => {
                let tokens = self.parts.tokens.as_ref();
                let tokens = tokens.ok_or(StepError::Person("microsoft_app"))?;
                let token = tokens.get(tenant).await?;
                Secret::Token(token)
            }
            (None, Some(sealed)) => Secret::Password(self.password(claimed, sealed)?),
            (None, None) => return Err(StepError::Person("password_gone")),
        };
        let server = Server {
            protocol: if claimed.is_pop3() {
                Protocol::Pop3
            } else {
                Protocol::Imap
            },
            host: claimed.host.clone(),
            port: u16::try_from(claimed.port).unwrap_or_default(),
        };
        let sign_in = SignIn {
            user: claimed.source_user.clone(),
            secret,
        };
        let connected = by(until, self.parts.sources.connect(&server, &sign_in)).await;
        if let (Err(SourceError::SignIn(_)), Some(tenant), Some(tokens)) =
            (&connected, claimed.microsoft_tenant, &self.parts.tokens)
        {
            // The rights are inside: one of before does not know those that come now.
            tokens.forget(tenant);
        }
        Ok(connected?)
    }

    fn password(&self, claimed: &Claimed, sealed: &[u8]) -> Result<SecretString, StepError> {
        let context = password_context(claimed.id);
        let opened = self.parts.passwords.open(&context, sealed);
        // In a box that is overwritten afterwards.
        let opened = opened.map(|bytes| SecretBox::new(Box::new(bytes)));
        let text = opened.ok().and_then(|bytes| {
            let text = std::str::from_utf8(bytes.expose_secret());
            text.ok().map(SecretString::from)
        });
        // Sealed with a key that is gone. The person has to enter it again.
        text.ok_or_else(|| {
            tracing::error!(import_mailbox = %claimed.id, "a password cannot be opened");
            StepError::Person("password_gone")
        })
    }

    /// The sign-in works. Counts what is there, if that is quickly done: nobody needs the number.
    async fn check(
        &self,
        claimed: &Claimed,
        source: &mut dyn Mailbox,
        began: Instant,
    ) -> Result<(), StepError> {
        let all = source.folders().await?;
        let found = match self.count_old(claimed, source, &all, began).await {
            Ok(found) => found,
            // Then it cannot be copied either.
            Err(error @ SourceError::TooMuch(limit)) if limit != Limit::Bytes => {
                return Err(error.into());
            }
            // A server that only stopped for a moment can still say how much it is.
            Err(error)
                if claimed.failures < ATTEMPTS_AT_ONCE && unreached(error.as_str()).is_some() =>
            {
                return Err(error.into());
            }
            // The sign-in works, and the import has its own ways around this.
            Err(error) => {
                tracing::info!(import_mailbox = %claimed.id, %error, "old mail was not counted");
                None
            }
        };
        let mut tx = self.begin(claimed).await?;
        // Corrected since: then it is checked once more.
        sqlx::query!(
            "UPDATE imports.mailboxes i SET
                 state = CASE WHEN j.state = 'checking' THEN 'ready' ELSE 'running' END,
                 problem = NULL, problem_names = NULL, told_at = NULL, checked_at = now(),
                 found_messages = $3, found_bytes = $4, failures = 0, last_error = NULL,
                 next_run_at = now()
             FROM imports.jobs j
             WHERE i.id = $1 AND i.lease_id = $2 AND j.id = i.job_id
               AND i.password_sealed IS NOT DISTINCT FROM $5 AND i.source_user = $6
               AND i.server_changes = $7",
            claimed.id,
            claimed.lease,
            found.map(|(messages, _)| messages),
            found.map(|(_, bytes)| bytes),
            claimed.password_sealed,
            claimed.source_user,
            claimed.server_changes
        )
        .execute(tx.conn())
        .await?;
        give_back(&mut tx, claimed).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Messages and bytes. `None`: it takes too long.
    async fn count_old(
        &self,
        claimed: &Claimed,
        source: &mut dyn Mailbox,
        all: &[Folder],
        began: Instant,
    ) -> Result<Option<(i64, i64)>, SourceError> {
        let rules = rules(claimed);
        let (mut messages, mut bytes) = (0_i64, 0_i64);
        for folder in all.iter().filter(|f| place(f, all, rules).is_some()) {
            if began.elapsed() >= self.pace.turn {
                return Ok(None);
            }
            source.open(folder).await?;
            let mut after: Option<MessageId> = None;
            loop {
                let page = source.list(after.as_ref(), 1000).await?;
                let Some(last) = page.last() else { break };
                after = Some(last.id.clone());
                for message in page.iter().filter(|message| !message.flags.deleted) {
                    messages += 1;
                    bytes = bytes.saturating_add(i64::try_from(message.bytes).unwrap_or(i64::MAX));
                }
                if began.elapsed() >= self.pace.turn {
                    return Ok(None);
                }
            }
        }
        Ok(Some((messages, bytes)))
    }

    async fn copy(
        &self,
        claimed: &Claimed,
        importer: &dyn Importer,
        source: &mut dyn Mailbox,
        began: Instant,
    ) -> Result<(), StepError> {
        let mut fresh = claimed.clone();
        if !claimed.round_open {
            let mut tx = self.begin(claimed).await?;
            // Signing in takes a while, and somebody can have asked for the end meanwhile. Both
            // answers come from the same moment, or a last round would leave mail waiting.
            let now = sqlx::query!(
                r#"UPDATE imports.mailboxes i SET
                     -- Always later than the end of the round before.
                     round_started_at = greatest(now(), round_done_at + interval '1 millisecond'),
                     last_round = j.finish_requested_at IS NOT NULL
                 FROM imports.jobs j WHERE i.id = $1 AND j.id = i.job_id
                 RETURNING j.finish_requested_at IS NOT NULL AS "finishing!",
                     CASE WHEN j.hold_days > 0 AND j.switched_at IS NULL AND j.finish_requested_at IS NULL
                          THEN now() - make_interval(days => j.hold_days) END AS hold_after"#,
                claimed.id
            )
            .fetch_one(tx.conn())
            .await?;
            tx.commit().await?;
            fresh.hold_after = now.hold_after;
            fresh.finishing = now.finishing;
        }
        let claimed = &fresh;
        let turn = Turn::begin(self, claimed, importer, source, began).await?;
        let part = turn.run().await?;
        let mut tx = self.begin(claimed).await?;
        if part == Part::Done {
            self.end_round(&mut tx, claimed).await?;
        } else {
            // One that kept its place for long leaves it to others for as long.
            let took = began.elapsed();
            let rest = if took > self.pace.turn + MINUTE {
                took
            } else {
                Duration::ZERO
            };
            sqlx::query!(
                "UPDATE imports.mailboxes SET next_run_at = now() + make_interval(secs => $2),
                     problem = CASE WHEN unread.any THEN 'folders_unread' END,
                     told_at = CASE WHEN unread.any AND (problem = 'folders_unread'
                         OR NOT coalesce(problem = ANY($3), false)) THEN told_at END,
                     problem_names = NULL, failures = 0, last_error = NULL
                 FROM (SELECT EXISTS (SELECT 1 FROM imports.folders WHERE import_mailbox_id = $1
                                      AND problem IS NOT NULL) AS any) unread
                 WHERE id = $1",
                claimed.id,
                rest.as_secs_f64(),
                &FOR_A_PERSON.map(str::to_owned)
            )
            .execute(tx.conn())
            .await?;
        }
        give_back(&mut tx, claimed).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn end_round(&self, tx: &mut SystemTx, claimed: &Claimed) -> Result<(), StepError> {
        // Ended: this round began after a person, or the time, asked for the last one, and nothing
        // waits. Whatever was not read is named, or it would look complete.
        let ended = sqlx::query_scalar!(
            r#"UPDATE imports.mailboxes i SET
                 rounds = rounds + 1, round_done_at = greatest(now(), round_started_at),
                 held_messages = held.messages,
                 -- What waits has not been compared yet.
                 careful = careful AND held.messages > 0,
                 problem = CASE WHEN unread.any THEN 'folders_unread' END,
                 told_at = CASE WHEN unread.any AND (problem = 'folders_unread'
                     OR NOT coalesce(problem = ANY($4), false)) THEN told_at END,
                 problem_names = NULL, failures = 0, last_error = NULL,
                 next_run_at = now() + make_interval(secs => CASE
                     WHEN j.finish_requested_at IS NOT NULL THEN 0
                     WHEN i.round_started_at < j.switched_at THEN 0
                     WHEN j.switched_at IS NOT NULL AND held.messages > 0 THEN 0
                     WHEN j.switched_at > now() - interval '3 days' THEN $2::float8
                     ELSE $3::float8 END),
                 state = CASE WHEN last.is_last THEN 'ended' ELSE i.state END,
                 ended_at = CASE WHEN last.is_last THEN now() END,
                 password_sealed = CASE WHEN NOT last.is_last THEN password_sealed END
             FROM imports.jobs j,
                 LATERAL (SELECT coalesce(sum(f.held), 0)::bigint AS messages
                          FROM imports.folders f WHERE f.import_mailbox_id = $1) held,
                 LATERAL (SELECT EXISTS (SELECT 1 FROM imports.folders f
                          WHERE f.import_mailbox_id = $1 AND f.problem IS NOT NULL) AS any) unread,
                 LATERAL (SELECT EXISTS (SELECT 1 FROM imports.mailboxes o WHERE o.id = $1
                          AND o.last_round AND j.finish_requested_at IS NOT NULL
                          AND held.messages = 0) AS is_last) last
             WHERE i.id = $1 AND j.id = i.job_id
             RETURNING i.ended_at IS NOT NULL AS "ended!""#,
            claimed.id,
            self.pace.often.as_secs_f64(),
            self.pace.seldom.as_secs_f64(),
            &FOR_A_PERSON.map(str::to_owned)
        )
        .fetch_one(tx.conn())
        .await?;
        tracing::info!(import_mailbox = %claimed.id, round = claimed.rounds + 1, ended,
            "round of an import done");
        Ok(())
    }
}

/// With a batch without an answer the mailbox stays taken until the lease ends, as after a kill.
/// The request can still run, and for five seconds the mail server does not count what a request
/// brought that was broken off while it was stored. Whoever counts at once sends it all again.
async fn give_back(tx: &mut SystemTx, claimed: &Claimed) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE imports.mailboxes i SET lease_id = NULL,
             leased_until = CASE WHEN EXISTS (SELECT 1 FROM imports.batches b
                     WHERE b.import_mailbox_id = i.id AND b.done_at IS NULL)
                 THEN i.leased_until END
         WHERE i.id = $1 AND i.lease_id = $2",
        claimed.id,
        claimed.lease
    )
    .execute(tx.conn())
    .await
    .map(drop)
}

pub(crate) fn rules(claimed: &Claimed) -> Rules {
    Rules {
        junk: claimed.include_junk,
        trash: claimed.include_trash,
    }
}

/// As `imports.hindrance` says it.
fn hindered(why: Option<&str>) -> Result<(), StepError> {
    let (why, pause) = match why {
        None => return Ok(()),
        Some("blocked") => return Err(StepError::Blocked),
        Some("suspended") => ("suspended", 10 * MINUTE),
        Some("domain_moving") => ("domain_moving", MINUTE),
        Some(_) => ("mail_server", 5 * MINUTE),
    };
    Err(StepError::Wait { why, pause })
}
