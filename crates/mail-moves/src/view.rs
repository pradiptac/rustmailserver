use resellermail_core::{Page, PageRequest};
use resellermail_mail_engine::Comparison;
use resellermail_rbac::{Identity, Permission, ScopedTx};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{MoveError, Moves, SILENCE_SECONDS};

/// - `planned`: nothing happened yet
/// - `copying`: copied again and again while people work, until `close_at`
/// - `closing`: nobody can sign in; the last copy is made and compared
/// - `redirecting`: the old server passes on what arrives; no way back from here
/// - `opened`: people work on the new server; the old copy is kept, closed
/// - `finished`: the old copy is deleted
/// - `cancelled`: everything is as before
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = MailMoveStatus)]
pub enum MoveStatus {
    Planned,
    Copying,
    Closing,
    Redirecting,
    Opened,
    Finished,
    Cancelled,
}

impl MoveStatus {
    const ALL: [Self; 7] = [
        Self::Planned,
        Self::Copying,
        Self::Closing,
        Self::Redirecting,
        Self::Opened,
        Self::Finished,
        Self::Cancelled,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Copying => "copying",
            Self::Closing => "closing",
            Self::Redirecting => "redirecting",
            Self::Opened => "opened",
            Self::Finished => "finished",
            Self::Cancelled => "cancelled",
        }
    }

    pub(crate) fn parse(text: &str) -> Result<Self, MoveError> {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == text)
            .ok_or(MoveError::Data("status of a move"))
    }
}

/// What a move does while it is `redirecting`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = MailMoveStep)]
pub enum MoveStep {
    /// The new server takes the mail for the domain, and the old one passes on
    /// what still arrives there.
    Redirect,
    /// Everything on both servers is compared, and what differs copied again.
    Compare,
}

/// One of the domains that move together.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailMoveDomain)]
pub struct MoveDomain {
    pub id: Uuid,
    pub name: String,
    /// The others are second domains of this one.
    pub main: bool,
    /// The same for all until they have opened. After that the old copy of each is
    /// deleted by itself. `cancelled` alone: it left the main domain during the copy.
    pub status: MoveStatus,
    #[serde(with = "time::serde::rfc3339::option")]
    pub clean_at: Option<OffsetDateTime>,
    /// `no_second_domain`, `domain_deleted`, or as for the whole move.
    pub cancel_reason: Option<String>,
    pub failures: i16,
    pub last_error: Option<String>,
}

/// How many moves there are, for the first page of the portal.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailMoveCounts)]
pub struct MoveCounts {
    /// Nothing happened yet.
    pub planned: i64,
    /// Being copied, compared or redirected.
    pub running: i64,
    /// Moves with `waits_for_worker`, whatever their status is.
    pub waiting_for_worker: i64,
}

/// A mail server in a move.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailMoveNode)]
pub struct MoveNode {
    pub id: Uuid,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailMove)]
pub struct Move {
    pub id: Uuid,
    pub domain: Uuid,
    pub domain_name: String,
    /// Names of its second domains, which move with it.
    pub second_domains: Vec<String>,
    pub customer: Uuid,
    pub customer_name: String,
    pub source: MoveNode,
    pub target: MoveNode,
    pub status: MoveStatus,
    /// Only while the status is `redirecting`.
    pub step: Option<MoveStep>,
    /// When the mailboxes are closed, as the customer was told.
    #[serde(with = "time::serde::rfc3339")]
    pub close_at: OffsetDateTime,
    /// The customer agreed to less than a day of notice.
    pub short_notice: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub closed_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub opened_at: Option<OffsetDateTime>,
    /// When the copy on the old server is deleted. On a cancelled move: the copy
    /// on the new server has not been deleted yet.
    #[serde(with = "time::serde::rfc3339::option")]
    pub clean_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub ended_at: Option<OffsetDateTime>,
    /// `person`, `not_ready` (the copy was not ready in time), `took_too_long`
    /// (closed for more than an hour), `domain_deleted`, or why something in the
    /// domain cannot move: see `problem` of the items.
    pub cancel_reason: Option<String>,
    /// Messages found on the old server, and how many of them are copied.
    pub messages_found: i64,
    pub messages_copied: i64,
    /// Failures in a row, and the kind of the latest one.
    pub failures: i16,
    pub last_error: Option<String>,
    /// When the move worker works on it next.
    #[serde(with = "time::serde::rfc3339")]
    pub next_run_at: OffsetDateTime,
    /// There is work, but the move worker does not run. Somebody has to start it.
    pub waits_for_worker: bool,
    /// The platform does not write its own DNS entries: right after the domain has
    /// opened, a person has to change the address of its permanent name.
    pub dns_by_hand: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = MailMoveItemKind)]
pub enum ItemKind {
    Mailbox,
    SharedMailbox,
    Forwarder,
    List,
}

/// The two servers compared, in numbers. They agree if the last three are 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[schema(as = MailMoveComparison)]
pub struct Compared {
    pub messages: u64,
    pub folders: u64,
    /// Filters, signatures, calendars, contacts, files and the like.
    pub others: u64,
    /// Only on the old server.
    pub missing: u64,
    /// On both, but not the same.
    pub different: u64,
    /// Only on the new server.
    pub extra: u64,
}

impl From<Comparison> for Compared {
    fn from(of: Comparison) -> Self {
        Self {
            messages: of.messages,
            folders: of.folders,
            others: of.others,
            missing: of.missing,
            different: of.different,
            extra: of.extra,
        }
    }
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailMoveItem)]
pub struct MoveItemView {
    pub id: Uuid,
    pub kind: ItemKind,
    pub address: String,
    pub messages_found: i64,
    pub messages_copied: i64,
    /// End of the last complete copy.
    #[serde(with = "time::serde::rfc3339::option")]
    pub copied_at: Option<OffsetDateTime>,
    pub comparison: Option<Compared>,
    /// The comparison after the redirection agreed; nothing is copied any more.
    pub compared: bool,
    /// Why this mailbox cannot move: `encrypted_mailbox` (the key cannot be read),
    /// `folders_too_deep` (more than 10 levels), `unknown_kind_of_mailbox` or
    /// `refused_message` (the new server does not accept one).
    pub problem: Option<String>,
    /// Of `refused_message`: its ID on the old server. The owner has to delete it.
    pub problem_message: Option<String>,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailMoveDetail)]
pub struct MoveDetail {
    #[serde(flatten)]
    pub summary: Move,
    /// Of all mailboxes together, once the domain is closed.
    pub comparison: Option<Compared>,
    /// The main domain first.
    pub domains: Vec<MoveDomain>,
    /// Mailboxes, forwarding addresses and lists of all these domains, by address.
    pub items: Vec<MoveItemView>,
}

#[derive(Clone, Debug, Default)]
pub struct MoveFilter {
    pub status: Option<MoveStatus>,
    /// Old or new server.
    pub node: Option<Uuid>,
    /// Also as a second domain.
    pub domain: Option<Uuid>,
    /// Part of the name of the domain.
    pub search: Option<String>,
}

struct Row {
    id: Uuid,
    domain_id: Uuid,
    domain_name: String,
    second_domains: Vec<String>,
    customer_id: Uuid,
    customer_name: String,
    source_node_id: Uuid,
    source_name: String,
    target_node_id: Uuid,
    target_name: String,
    status: String,
    redirected: bool,
    close_at: OffsetDateTime,
    short_notice: bool,
    created_at: OffsetDateTime,
    closed_at: Option<OffsetDateTime>,
    opened_at: Option<OffsetDateTime>,
    clean_at: Option<OffsetDateTime>,
    ended_at: Option<OffsetDateTime>,
    cancel_reason: Option<String>,
    messages_found: i64,
    messages_copied: i64,
    failures: i16,
    last_error: Option<String>,
    next_run_at: OffsetDateTime,
    waits_for_worker: bool,
    dns_by_hand: bool,
    comparison: Option<serde_json::Value>,
}

impl TryFrom<Row> for Move {
    type Error = MoveError;
    fn try_from(row: Row) -> Result<Self, MoveError> {
        let status = MoveStatus::parse(&row.status)?;
        let step = if row.redirected {
            MoveStep::Compare
        } else {
            MoveStep::Redirect
        };
        Ok(Self {
            id: row.id,
            domain: row.domain_id,
            domain_name: row.domain_name,
            second_domains: row.second_domains,
            customer: row.customer_id,
            customer_name: row.customer_name,
            source: MoveNode {
                id: row.source_node_id,
                name: row.source_name,
            },
            target: MoveNode {
                id: row.target_node_id,
                name: row.target_name,
            },
            status,
            step: (status == MoveStatus::Redirecting).then_some(step),
            close_at: row.close_at,
            short_notice: row.short_notice,
            created_at: row.created_at,
            closed_at: row.closed_at,
            opened_at: row.opened_at,
            clean_at: row.clean_at,
            ended_at: row.ended_at,
            cancel_reason: row.cancel_reason,
            messages_found: row.messages_found,
            messages_copied: row.messages_copied,
            failures: row.failures,
            last_error: row.last_error,
            next_run_at: row.next_run_at,
            waits_for_worker: row.waits_for_worker,
            dns_by_hand: row.dns_by_hand,
        })
    }
}

fn compared(value: Option<serde_json::Value>) -> Result<Option<Compared>, MoveError> {
    value
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| MoveError::Data("comparison"))
}

/// One move, or a page of them. Only for the platform.
async fn select(
    tx: &mut ScopedTx,
    id: Option<Uuid>,
    filter: &MoveFilter,
    page: PageRequest,
) -> Result<Vec<Row>, sqlx::Error> {
    let all = tx.scope().filter().all;
    sqlx::query_as!(
        Row,
        r#"SELECT m.id, m.domain_id, d.name AS domain_name,
               infrastructure.moves_along(m.id) AS "second_domains!", m.customer_id, c.name AS customer_name,
               m.source_node_id, s.name AS source_name, m.target_node_id, t.name AS target_name,
               m.status, m.redirected_at IS NOT NULL AS "redirected!", m.close_at, m.short_notice, m.created_at, m.closed_at, m.opened_at,
               m.clean_at, m.ended_at, m.cancel_reason, m.messages_found, m.messages_copied,
               m.failures, m.last_error, m.next_run_at, m.comparison,
               (m.next_run_at <= now()
                AND (m.ended_at IS NULL OR (m.status = 'cancelled' AND m.clean_at IS NOT NULL))
                AND NOT EXISTS (SELECT 1 FROM infrastructure.move_worker w
                                WHERE w.instance IS NOT NULL
                                  AND w.seen_at > now() - make_interval(secs => $7)))
                   AS "waits_for_worker!",
               NOT (SELECT automatic FROM infrastructure.mail_zone) AS "dns_by_hand!"
           FROM infrastructure.mail_moves m
           JOIN mail.domains d ON d.id = m.domain_id
           JOIN customer.customers c ON c.id = m.customer_id
           JOIN infrastructure.mail_nodes s ON s.id = m.source_node_id
           JOIN infrastructure.mail_nodes t ON t.id = m.target_node_id
           WHERE $1 AND m.main_move_id IS NULL AND ($2::uuid IS NULL OR m.id = $2)
             AND ($3::text IS NULL OR m.status = $3)
             AND ($4::uuid IS NULL OR $4 IN (m.source_node_id, m.target_node_id))
             AND ($5::uuid IS NULL OR m.domain_id = $5 OR EXISTS (
                      SELECT 1 FROM infrastructure.mail_moves f
                      WHERE f.main_move_id = m.id AND f.domain_id = $5))
             AND ($6::uuid IS NULL OR m.id < $6)
             AND ($9::text IS NULL OR strpos(d.name, lower($9)) > 0
                  OR strpos(array_to_string(infrastructure.moves_along(m.id), ' '), lower($9)) > 0)
           ORDER BY m.id DESC LIMIT $8"#,
        all,
        id,
        filter.status.map(MoveStatus::as_str),
        filter.node,
        filter.domain,
        page.before,
        SILENCE_SECONDS,
        page.limit + 1,
        filter.search.as_deref(),
    )
    .fetch_all(tx.conn())
    .await
}

pub(crate) async fn find(tx: &mut ScopedTx, id: Uuid) -> Result<MoveDetail, MoveError> {
    let page = PageRequest {
        limit: 1,
        before: None,
    };
    let mut row = select(tx, Some(id), &MoveFilter::default(), page)
        .await?
        .pop()
        .ok_or(MoveError::NotFound)?;
    let items = sqlx::query!(
        r#"SELECT i.item_id, i.kind, i.messages_found, i.messages_copied, i.copied_at, i.comparison,
               i.problem, i.problem_message,
               i.compared_at IS NOT NULL AS "compared!",
               coalesce(b.local_part, f.local_part) || '@' || d.name AS "address!",
               coalesce(b.kind = 'shared' OR f.kind = 'list', false) AS "of_many!"
           FROM infrastructure.mail_move_items i
           JOIN infrastructure.mail_moves m ON m.id = i.move_id
           JOIN mail.domains d ON d.id = m.domain_id
           LEFT JOIN mail.mailboxes b ON i.kind = 'mailbox' AND b.id = i.item_id
           LEFT JOIN mail.mail_forwarders f ON i.kind = 'forwarder' AND f.id = i.item_id
           WHERE i.move_id = $1 OR m.main_move_id = $1 ORDER BY 10, i.item_id"#,
        id
    )
    .fetch_all(tx.conn())
    .await?
    .into_iter()
    .map(|item| {
        Ok(MoveItemView {
            id: item.item_id,
            kind: match (item.kind.as_str(), item.of_many) {
                ("mailbox", false) => ItemKind::Mailbox,
                ("mailbox", true) => ItemKind::SharedMailbox,
                ("forwarder", false) => ItemKind::Forwarder,
                ("forwarder", true) => ItemKind::List,
                _ => return Err(MoveError::Data("kind of an item")),
            },
            address: item.address,
            messages_found: item.messages_found,
            messages_copied: item.messages_copied,
            copied_at: item.copied_at,
            comparison: compared(item.comparison)?,
            compared: item.compared,
            problem: item.problem,
            problem_message: item.problem_message,
        })
    })
    .collect::<Result<_, MoveError>>()?;
    let domains = sqlx::query!(
        r#"SELECT d.id, d.name, m.main_move_id IS NULL AS "main!", m.status, m.clean_at,
               m.cancel_reason, m.failures, m.last_error
           FROM infrastructure.mail_moves m JOIN mail.domains d ON d.id = m.domain_id
           WHERE m.id = $1 OR m.main_move_id = $1
           ORDER BY m.main_move_id NULLS FIRST, d.name, m.id"#,
        id
    )
    .fetch_all(tx.conn())
    .await?
    .into_iter()
    .map(|row| {
        Ok(MoveDomain {
            id: row.id,
            name: row.name,
            main: row.main,
            status: MoveStatus::parse(&row.status)?,
            clean_at: row.clean_at,
            cancel_reason: row.cancel_reason,
            failures: row.failures,
            last_error: row.last_error,
        })
    })
    .collect::<Result<_, MoveError>>()?;
    Ok(MoveDetail {
        domains,
        comparison: compared(row.comparison.take())?,
        summary: row.try_into()?,
        items,
    })
}

impl Moves {
    /// Newest first.
    pub async fn list(
        &self,
        actor: &Identity,
        filter: &MoveFilter,
        page: PageRequest,
    ) -> Result<Page<Move>, MoveError> {
        let mut tx = self.begin(actor, Permission::MailNodesRead).await?;
        let limit = page.limit;
        let rows = select(&mut tx, None, filter, page)
            .await?
            .into_iter()
            .map(Move::try_from)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Page::from_rows(rows, limit, |found| found.id))
    }

    pub async fn counts(&self, actor: &Identity) -> Result<MoveCounts, MoveError> {
        let mut tx = self.begin(actor, Permission::MailNodesRead).await?;
        // The last one as in the list above.
        let counts = sqlx::query_as!(
            MoveCounts,
            r#"SELECT count(*) FILTER (WHERE m.status = 'planned') AS "planned!",
                   count(*) FILTER (WHERE m.status IN ('copying', 'closing', 'redirecting'))
                       AS "running!",
                   count(*) FILTER (WHERE m.next_run_at <= now() AND NOT EXISTS (
                       SELECT 1 FROM infrastructure.move_worker w
                       WHERE w.instance IS NOT NULL
                         AND w.seen_at > now() - make_interval(secs => $2)))
                       AS "waiting_for_worker!"
               FROM infrastructure.mail_moves m
               WHERE $1 AND m.main_move_id IS NULL AND (m.ended_at IS NULL
                             OR (m.status = 'cancelled' AND m.clean_at IS NOT NULL))"#,
            tx.scope().filter().all,
            SILENCE_SECONDS
        )
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(counts)
    }

    pub async fn get(&self, actor: &Identity, id: Uuid) -> Result<MoveDetail, MoveError> {
        let mut tx = self.begin(actor, Permission::MailNodesRead).await?;
        find(&mut tx, id).await
    }
}
