use std::time::{Duration, Instant};

use resellermail_core::MailNodeId;
use resellermail_mail_engine::{MailError, MailQueue};
use resellermail_rbac::{Db, Identity, Permission, ScopedTx};
use serde::Serialize;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{NodeError, Nodes, within};

pub const CHECK_INTERVAL: Duration = Duration::from_secs(30);
/// Four intervals without a check: the worker does not run. What happened in
/// such a gap is unknown, so a series of failures starts anew after it.
const STALE_SECONDS: f64 = 120.0;
/// As many failed checks in a row make a node `down`.
const FAILURES: i64 = 3;
const KEEP_DAYS: i32 = 30;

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
            MailError::Unavailable(_) => Self::Unavailable,
            MailError::Protocol(_) => Self::Protocol,
        }
    }
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct MailNode {
    pub id: Uuid,
    pub name: String,
    pub hostname: String,
    pub state: NodeState,
    /// First of the failed checks in a row, only while the state is `down`. At
    /// most 30 days back, because older checks are deleted.
    #[serde(with = "time::serde::rfc3339::option")]
    pub down_since: Option<OffsetDateTime>,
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
            state,
            down_since: row.failing_since.filter(|_| state == NodeState::Down),
            last_check,
        })
    }
}

/// By name. `id` narrows the result to one node.
async fn select(tx: &mut ScopedTx, id: Option<Uuid>) -> Result<Vec<MailNode>, NodeError> {
    let scope = tx.scope().filter();
    sqlx::query_as!(
        Row,
        r#"
        SELECT n.id, n.name, n.hostname,
               latest.checked_at AS "checked_at?", latest.reachable AS "reachable?",
               latest.response_ms, latest.queue_length, latest.error,
               coalesce(latest.checked_at > now() - make_interval(secs => $3), false) AS "fresh!",
               series.failures AS "failures!", series.since AS failing_since,
               series.was_up AS "was_up!"
        FROM infrastructure.mail_nodes n
        LEFT JOIN LATERAL (
            SELECT * FROM monitoring.mail_node_checks c WHERE c.mail_node_id = n.id
            ORDER BY c.checked_at DESC LIMIT 1) latest ON true
        LEFT JOIN LATERAL (
            SELECT max(c.checked_at) AS at FROM monitoring.mail_node_checks c
            WHERE c.mail_node_id = n.id AND c.reachable) success ON true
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
        WHERE $1 AND ($2::uuid IS NULL OR n.id = $2)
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
    pub async fn list(&self, actor: &Identity) -> Result<Vec<MailNode>, NodeError> {
        let mut tx = self.begin(actor, Permission::MailNodesRead).await?;
        let nodes = select(&mut tx, None).await?;
        tx.commit().await?;
        Ok(nodes)
    }

    pub async fn get(&self, actor: &Identity, id: MailNodeId) -> Result<MailNode, NodeError> {
        let mut tx = self.begin(actor, Permission::MailNodesRead).await?;
        let node = select(&mut tx, Some(id.as_uuid())).await?.pop();
        tx.commit().await?;
        node.ok_or(NodeError::NotFound)
    }
}

/// Checks the node once and stores the result, also for a node that is not
/// registered yet or has a new host name. A server that fails is a result, not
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
         WHERE n.hostname <> excluded.hostname",
        MailNodeId::new().as_uuid(),
        node.name,
        node.hostname,
    )
    .execute(tx.conn())
    .await?;
    sqlx::query!(
        "INSERT INTO monitoring.mail_node_checks
             (mail_node_id, reachable, response_ms, queue_length, error)
         SELECT id, $2, $3, $4, $5 FROM infrastructure.mail_nodes WHERE name = $1",
        node.name,
        length.is_some(),
        length.map(|_| response_ms),
        length,
        answer.as_ref().err().map(|e| Failure::from(e).as_str()),
    )
    .execute(tx.conn())
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Deletes checks older than 30 days and returns their number.
pub async fn clean_up(db: &Db) -> Result<u64, NodeError> {
    let mut tx = db.begin_system().await?;
    let deleted = sqlx::query!(
        "DELETE FROM monitoring.mail_node_checks WHERE checked_at < now() - make_interval(days => $1)",
        KEEP_DAYS
    )
    .execute(tx.conn())
    .await?
    .rows_affected();
    tx.commit().await?;
    Ok(deleted)
}
