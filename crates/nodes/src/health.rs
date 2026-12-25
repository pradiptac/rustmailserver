use std::time::{Duration, Instant};

use resellermail_audit::{Action, Event};
use resellermail_core::MailNodeId;
use resellermail_mail_engine::{MailError, MailQueue};
use resellermail_rbac::{Db, Identity, Permission, ScopedTx, SystemTx, Tenant};
use serde::Serialize;
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{NodeError, NodeStatus, Nodes, within};

pub const CHECK_INTERVAL: Duration = Duration::from_secs(30);
/// Four intervals without a check: the worker does not run. What happened in
/// such a gap is unknown, so a series of failures starts anew after it.
pub(crate) const STALE_SECONDS: f64 = 120.0;
/// As many failed checks in a row make a node `down`.
const FAILURES: i64 = 3;
const KEEP_DAYS: i32 = 30;
/// While a domain moves, a server shows hashes for a fraction of a second at a time.
/// So one check asks so many times before it believes it.
const LOOKS: u32 = 4;
const LOOK_PAUSE: Duration = Duration::from_millis(if cfg!(test) { 5 } else { 500 });

/// A node as the settings describe it.
#[derive(Clone, Debug)]
pub struct Node {
    pub name: String,
    pub hostname: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = MailNodeState)]
pub enum NodeState {
    /// The latest check succeeded, or it failed at most twice since then.
    Up,
    /// At least three checks in a row failed.
    Down,
    /// Not checked for two minutes, or no success yet to judge by.
    Unknown,
}

/// Why a check or a request failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = MailNodeFailure)]
pub enum Failure {
    /// The server does not accept our key.
    Unauthorized,
    /// Our key lacks a permission.
    Forbidden,
    NotFound,
    Conflict,
    InvalidInput,
    InUse,
    Busy,
    /// No answer, or none in time.
    Unavailable,
    /// An answer that makes no sense.
    Protocol,
}

impl Failure {
    const ALL: [Self; 9] = [
        Self::Unauthorized,
        Self::Forbidden,
        Self::NotFound,
        Self::Conflict,
        Self::InvalidInput,
        Self::InUse,
        Self::Busy,
        Self::Unavailable,
        Self::Protocol,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::Conflict => "conflict",
            Self::InvalidInput => "invalid_input",
            Self::InUse => "in_use",
            Self::Busy => "busy",
            Self::Unavailable => "unavailable",
            Self::Protocol => "protocol",
        }
    }

    fn parse(text: &str) -> Result<Self, NodeError> {
        Self::ALL
            .into_iter()
            .find(|failure| failure.as_str() == text)
            .ok_or(NodeError::Data("check error"))
    }
}

/// Leaves the message behind, which may quote the server.
impl From<&MailError> for Failure {
    fn from(error: &MailError) -> Self {
        match error {
            MailError::Unauthorized => Self::Unauthorized,
            MailError::Forbidden(_) => Self::Forbidden,
            MailError::NotFound => Self::NotFound,
            MailError::Conflict(_) => Self::Conflict,
            MailError::InvalidInput { .. } => Self::InvalidInput,
            MailError::InUse => Self::InUse,
            MailError::Busy => Self::Busy,
            MailError::Unreached(_) | MailError::Unavailable(_) => Self::Unavailable,
            MailError::Protocol(_) => Self::Protocol,
        }
    }
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct MailNode {
    pub id: Uuid,
    pub name: String,
    pub hostname: String,
    pub status: NodeStatus,
    /// Where it stands, for people.
    pub region: Option<String>,
    /// Public addresses, for our own DNS entries.
    pub ipv4: Option<String>,
    pub ipv6: Option<String>,
    /// Limits for taking new domains. Absent: no limit. New mailboxes in domains
    /// that are there already are not refused.
    pub max_domains: Option<i32>,
    pub max_mailboxes: Option<i32>,
    /// What its owner promises to it, not measured.
    pub storage_bytes: Option<i64>,
    pub domains: i64,
    /// Also deleted ones that still have their mail.
    pub mailboxes: i64,
    /// Sum of what its mailboxes used when they were last looked at.
    pub used_bytes: i64,
    /// Whether one more domain fits into the limits.
    pub has_room: bool,
    /// Whether the API has a key for the mail queue of this server.
    pub queue_available: bool,
    pub state: NodeState,
    /// First of the failed checks in a row, only while the state is `down`. At
    /// most 30 days back, because older checks are deleted.
    #[serde(with = "time::serde::rfc3339::option")]
    pub down_since: Option<OffsetDateTime>,
    /// `true`: two checks in a row saw the password hash of our own account, so
    /// every key that may read accounts reads all hashes. Critical: a move was cut
    /// off, and starting the move worker once ends it. Absent: not known, for
    /// example because our key lacks the right to look.
    pub shows_secrets: Option<bool>,
    /// Absent until the first check.
    pub last_check: Option<LastCheck>,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailNodeCheck)]
pub struct LastCheck {
    #[serde(with = "time::serde::rfc3339")]
    pub checked_at: OffsetDateTime,
    /// The server answered and accepted our key. If not, `error` says why and
    /// the other fields are absent.
    pub reachable: bool,
    pub response_ms: Option<i32>,
    /// Messages waiting for delivery.
    pub queue_length: Option<i64>,
    pub error: Option<Failure>,
}

struct Row {
    id: Uuid,
    name: String,
    hostname: String,
    status: String,
    region: Option<String>,
    ipv4: Option<String>,
    ipv6: Option<String>,
    max_domains: Option<i32>,
    max_mailboxes: Option<i32>,
    storage_bytes: Option<i64>,
    domains: i64,
    mailboxes: i64,
    used_bytes: i64,
    has_room: bool,
    shows_secrets: Option<bool>,
    checked_at: Option<OffsetDateTime>,
    reachable: Option<bool>,
    response_ms: Option<i32>,
    queue_length: Option<i64>,
    error: Option<String>,
    fresh: bool,
    failures: i64,
    failing_since: Option<OffsetDateTime>,
    was_up: bool,
}

impl TryFrom<Row> for MailNode {
    type Error = NodeError;
    fn try_from(row: Row) -> Result<Self, NodeError> {
        let state = if !row.fresh {
            NodeState::Unknown
        } else if row.failures >= FAILURES {
            NodeState::Down
        } else if row.was_up {
            NodeState::Up
        } else {
            NodeState::Unknown
        };
        let last_check = match (row.checked_at, row.reachable) {
            (Some(checked_at), Some(reachable)) => Some(LastCheck {
                checked_at,
                reachable,
                response_ms: row.response_ms,
                queue_length: row.queue_length,
                error: row.error.as_deref().map(Failure::parse).transpose()?,
            }),
            _ => None,
        };
        Ok(Self {
            id: row.id,
            name: row.name,
            hostname: row.hostname,
            status: NodeStatus::parse(&row.status)?,
            region: row.region,
            ipv4: row.ipv4,
            ipv6: row.ipv6,
            max_domains: row.max_domains,
            max_mailboxes: row.max_mailboxes,
            storage_bytes: row.storage_bytes,
            domains: row.domains,
            mailboxes: row.mailboxes,
            used_bytes: row.used_bytes,
            has_room: row.has_room,
            // Only the caller knows its keys.
            queue_available: false,
            state,
            shows_secrets: row.shows_secrets,
            down_since: row.failing_since.filter(|_| state == NodeState::Down),
            last_check,
        })
    }
}

/// By name, without removed ones. `id` narrows the result to one node.
async fn select(tx: &mut ScopedTx, id: Option<Uuid>) -> Result<Vec<MailNode>, NodeError> {
    let scope = tx.scope().filter();
    sqlx::query_as!(
        Row,
        r#"
        SELECT n.id, n.name, n.hostname, n.status, n.region,
               host(n.ipv4) AS ipv4, host(n.ipv6) AS ipv6,
               n.max_domains, n.max_mailboxes, n.storage_bytes,
               usage.domains AS "domains!", usage.mailboxes AS "mailboxes!",
               usage.used_bytes AS "used_bytes!", usage.has_room AS "has_room!",
               monitoring.shows_secrets(n.id) AS shows_secrets,
               latest.checked_at AS "checked_at?", latest.reachable AS "reachable?",
               latest.response_ms, latest.queue_length, latest.error,
               coalesce(latest.checked_at > now() - make_interval(secs => $3), false) AS "fresh!",
               series.failures AS "failures!", series.since AS failing_since,
               series.was_up AS "was_up!"
        FROM infrastructure.mail_nodes n
        JOIN infrastructure.mail_node_usage usage ON usage.id = n.id
        LEFT JOIN LATERAL (
            SELECT * FROM monitoring.mail_node_checks c WHERE c.mail_node_id = n.id
            ORDER BY c.checked_at DESC LIMIT 1) latest ON true
        LEFT JOIN LATERAL (
            -- Not max(): then all checks would be read below, and not only the later ones.
            SELECT c.checked_at AS at FROM monitoring.mail_node_checks c
            WHERE c.mail_node_id = n.id AND c.reachable
            ORDER BY c.checked_at DESC LIMIT 1) success ON true
        -- Failures since the last success, or since the last gap after it.
        CROSS JOIN LATERAL (
            SELECT count(*) FILTER (WHERE f.gaps = 0) AS failures,
                   min(f.checked_at) FILTER (WHERE f.gaps = 0) AS since,
                   success.at IS NOT NULL AND coalesce(max(f.all_gaps), 0) = 0 AS was_up
            FROM (
                SELECT g.checked_at,
                       count(*) FILTER (WHERE g.after_gap) OVER (
                           ORDER BY g.checked_at DESC
                           ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING) AS gaps,
                       count(*) FILTER (WHERE g.after_gap) OVER () AS all_gaps
                FROM (
                    SELECT c.checked_at,
                           c.checked_at - lag(c.checked_at, 1, success.at) OVER (ORDER BY c.checked_at)
                               > make_interval(secs => $3) AS after_gap
                    FROM monitoring.mail_node_checks c
                    WHERE c.mail_node_id = n.id
                      AND c.checked_at > coalesce(success.at, '-infinity')) g) f) series
        WHERE $1 AND n.status <> 'removed' AND ($2::uuid IS NULL OR n.id = $2)
        ORDER BY n.name
        "#,
        scope.all,
        id,
        STALE_SECONDS,
    )
    .fetch_all(tx.conn())
    .await?
    .into_iter()
    .map(TryInto::try_into)
    .collect()
}

impl Nodes {
    /// [`select`] with what this process has keys for.
    pub(crate) async fn select(
        &self,
        tx: &mut ScopedTx,
        id: Option<Uuid>,
    ) -> Result<Vec<MailNode>, NodeError> {
        let mut nodes = select(tx, id).await?;
        for node in &mut nodes {
            node.queue_available = self.queues.contains_key(&node.name);
        }
        Ok(nodes)
    }

    pub async fn list(&self, actor: &Identity) -> Result<Vec<MailNode>, NodeError> {
        let mut tx = self.begin(actor, Permission::MailNodesRead).await?;
        let nodes = self.select(&mut tx, None).await?;
        tx.commit().await?;
        Ok(nodes)
    }

    pub async fn get(&self, actor: &Identity, id: MailNodeId) -> Result<MailNode, NodeError> {
        let mut tx = self.begin(actor, Permission::MailNodesRead).await?;
        let node = self.select(&mut tx, Some(id.as_uuid())).await?.pop();
        tx.commit().await?;
        node.ok_or(NodeError::NotFound)
    }
}

/// Checks the node once and stores the result, also for a node that is not
/// registered yet or has a new host name. One that was removed stays removed: its
/// settings were forgotten, and nothing is stored. A server that fails is a result, not
/// an error: `Err` means that the result could not be stored.
pub async fn check(
    db: &Db,
    queue: &dyn MailQueue,
    node: &Node,
    timeout: Duration,
) -> Result<(), NodeError> {
    let started = Instant::now();
    let answer = within(timeout, queue.queue_length()).await;
    let response_ms = i32::try_from(started.elapsed().as_millis()).unwrap_or(i32::MAX);
    if let Err(error) = &answer {
        tracing::warn!(node = node.name, %error, "mail server check failed");
    }
    let shows = match &answer {
        Ok(_) => shows_secrets(queue, node, timeout).await,
        Err(_) => None,
    };
    let length = answer
        .as_ref()
        .ok()
        .map(|length| i64::try_from(*length).unwrap_or(i64::MAX));

    let mut tx = db.begin_system().await?;
    sqlx::query!(
        // The first one is there to be used. Every further one waits for a person,
        // who looks at it first.
        "INSERT INTO infrastructure.mail_nodes AS n (id, name, hostname, status)
         SELECT $1, $2, $3, CASE WHEN EXISTS (SELECT FROM infrastructure.mail_nodes)
                                 THEN 'new' ELSE 'active' END
         ON CONFLICT (name) DO UPDATE SET hostname = excluded.hostname, updated_at = now()
         WHERE n.hostname <> excluded.hostname AND n.status <> 'removed'",
        MailNodeId::new().as_uuid(),
        node.name,
        node.hostname,
    )
    .execute(tx.conn())
    .await?;
    let known = sqlx::query!(
        "SELECT id, monitoring.shows_secrets(id) FROM infrastructure.mail_nodes
         WHERE name = $1 AND status <> 'removed'",
        node.name
    )
    .fetch_optional(tx.conn())
    .await?;
    sqlx::query!(
        "INSERT INTO monitoring.mail_node_checks
             (mail_node_id, reachable, response_ms, queue_length, error, shows_secrets)
         SELECT id, $2, $3, $4, $5, $6 FROM infrastructure.mail_nodes
         WHERE name = $1 AND status <> 'removed'",
        node.name,
        length.is_some(),
        length.map(|_| response_ms),
        length,
        answer.as_ref().err().map(|e| Failure::from(e).as_str()),
        shows,
    )
    .execute(tx.conn())
    .await?;
    if let Some(known) = known {
        report(&mut tx, node, known.id, known.shows_secrets).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// None: the server did not say.
async fn shows_secrets(queue: &dyn MailQueue, node: &Node, timeout: Duration) -> Option<bool> {
    let mut shows = false;
    for look in 0..LOOKS {
        if look > 0 {
            tokio::time::sleep(LOOK_PAUSE).await;
        }
        shows = match within(timeout, queue.shows_secrets()).await {
            Ok(shows) => shows,
            Err(error) => {
                tracing::warn!(node = node.name, %error,
                    "cannot see whether the mail server masks password hashes");
                return None;
            }
        };
        if !shows {
            break;
        }
    }
    Some(shows)
}

/// Writes down when the alarm begins and when it ends. `before`: it was on.
async fn report(
    tx: &mut SystemTx,
    node: &Node,
    id: Uuid,
    before: Option<bool>,
) -> Result<(), sqlx::Error> {
    let now = sqlx::query_scalar!("SELECT monitoring.shows_secrets($1)", id)
        .fetch_one(tx.conn())
        .await?;
    let on = now == Some(true);
    if on {
        tracing::error!(
            node = node.name,
            "the mail server shows password hashes; start the move worker once"
        );
    }
    if on == (before == Some(true)) {
        return Ok(());
    }
    let event = Event {
        action: if on {
            Action::MailNodeShowsSecrets
        } else {
            Action::MailNodeMasksSecrets
        },
        actor: None,
        resource: ("mail_node", id),
        tenant: Tenant::Platform,
        client: None,
        detail: json!({"name": node.name}),
    };
    resellermail_audit::record(tx.conn(), event).await
}

/// Deletes checks older than 30 days and returns their number.
pub async fn clean_up(db: &Db) -> Result<u64, NodeError> {
    let mut tx = db.begin_system().await?;
    let deleted = sqlx::query!(
        "DELETE FROM monitoring.mail_node_checks WHERE checked_at < now() - make_interval(days => $1)
             AND (SELECT infrastructure.time_is_sure())",
        KEEP_DAYS
    )
    .execute(tx.conn())
    .await?
    .rows_affected();
    tx.commit().await?;
    Ok(deleted)
}
