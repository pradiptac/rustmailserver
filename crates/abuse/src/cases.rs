//! What signed-in users see and do. Customers see only the figures of their mailboxes.

use std::{collections::BTreeMap, sync::Arc};

use ipnetwork::IpNetwork;
use resellermail_audit::Action;
use resellermail_auth::Auth;
use resellermail_core::{Client, Page, PageRequest};
use resellermail_rbac::{Identity, Permission, ScopedTx, Tenant};
use resellermail_tenants::{resolve_customer, resolve_reseller};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::types::Json;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{
    AbuseError, BlocklistEntry, BlocklistState,
    block::{self, Actor, Block, Entry, Outbox, PLATFORM},
    judge::Signs,
};

macro_rules! words {
    ($(#[$meta:meta])* $name:ident, $what:literal { $($(#[$doc:meta])* $variant:ident = $text:literal),+ }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
        $(#[$meta])*
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($(#[$doc])* $variant),+ }

        impl $name {
            const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }
            fn parse(text: &str) -> Result<Self, AbuseError> {
                match text {
                    $($text => Ok(Self::$variant),)+
                    _ => Err(AbuseError::Data($what)),
                }
            }
        }
    };
}

words! {
    #[schema(as = AbuseCaseKind)]
    CaseKind, "kind of a case" {
        /// The figures of a mailbox look as if it was stolen, or somebody blocked it.
        Sending = "sending",
        /// Others complained about mail. Anybody can invent a complaint.
        Complaint = "complaint"
    }
}
words! {
    #[schema(as = AbuseCaseState)]
    CaseState, "state of a case" {
        /// Somebody should look at it. Nothing is blocked.
        Open = "open",
        /// The mailbox cannot send, or no mailbox at all if it is about the whole customer.
        Blocked = "blocked",
        Closed = "closed"
    }
}
words! {
    #[schema(as = AbuseSeverity)]
    Severity, "severity of a case" {
        Low = "low",
        Medium = "medium",
        High = "high"
    }
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = AbuseCaseCustomer)]
pub struct CaseCustomer {
    pub id: Uuid,
    pub name: String,
    /// Absent: a customer of the platform itself.
    pub reseller: Option<Uuid>,
    /// As in the customer itself. If all of its mail is abuse, suspend it there with the
    /// reason `abuse`.
    pub status: String,
    pub suspension_reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = AbuseCaseMailbox)]
pub struct CaseMailbox {
    pub id: Uuid,
    pub address: String,
    /// It was destroyed. The case can be closed; a new mailbox with the same address
    /// begins blocked.
    pub deleted: bool,
    /// Absent if it may send.
    #[serde(with = "time::serde::rfc3339::option")]
    pub sending_blocked_at: Option<OffsetDateTime>,
    /// It has a new password since then. Without one the block cannot be ended.
    pub password_changed: bool,
}

/// Something looks wrong with a mailbox, or with a customer as a whole.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = AbuseCase)]
pub struct Case {
    pub id: Uuid,
    pub kind: CaseKind,
    pub state: CaseState,
    pub severity: Severity,
    pub customer: CaseCustomer,
    /// Absent: the customer as a whole.
    pub mailbox: Option<CaseMailbox>,
    /// Figures by the name of the sign: `hours_at_limit`, `hourly_limit`,
    /// `refused_recipients`, `refused_percent`, `networks_in_an_hour`,
    /// `recipients_in_a_day`, `recipients_elsewhere_in_a_day`, `complaints`. Empty if
    /// somebody blocked the mailbox without any. Of a customer as a whole:
    /// `stolen_mailboxes`, `mailboxes`, `within_hours`.
    pub signs: BTreeMap<String, i64>,
    /// Only the platform ends the block.
    pub platform_only: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub opened_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub closed_at: Option<OffsetDateTime>,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = AbuseCaseEvent)]
pub struct CaseEvent {
    pub id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    /// `opened`, `sign`, `blocked`, `unblocked`, `note`, `platform_only`, `complaint` or
    /// `closed`.
    pub kind: String,
    /// Nobody did it: the platform decided by the figures.
    pub automatic: bool,
    /// Absent if it is somebody outside your scope, such as the platform.
    pub by: Option<String>,
    pub text: Option<String>,
    #[schema(value_type = Option<BTreeMap<String, i64>>)]
    pub signs: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = AbuseCaseDetail)]
pub struct CaseDetail {
    #[serde(flatten)]
    pub case: Case,
    /// Oldest first.
    pub history: Vec<CaseEvent>,
    /// Of the mailbox, for the last three days. Hours without anything are absent.
    pub hours: Vec<SendingHour>,
    /// Networks (`/24` or `/48`) from which mail programs signed in within the last three
    /// days, the latest first. Sign-ins to the webmail are not known.
    pub networks: Vec<String>,
}

/// What a mailbox did in an hour.
#[derive(Clone, Copy, Debug, Serialize, utoipa::ToSchema)]
pub struct SendingHour {
    #[serde(with = "time::serde::rfc3339")]
    pub start: OffsetDateTime,
    #[serde(flatten)]
    pub counts: SendingCounts,
}

#[derive(Clone, Copy, Debug, Serialize, utoipa::ToSchema)]
pub struct SendingCounts {
    pub messages: i64,
    pub recipients: i64,
    /// Of these, outside the platform.
    pub recipients_elsewhere: i64,
    /// The receiving servers refused them for good.
    pub refused: i64,
    /// Addresses in domains of the platform that do not exist. Not known for the webmail.
    pub unknown: i64,
    /// The mail server said that a limit is reached. Not known for the webmail.
    pub limit_reached: bool,
    pub sign_ins: i64,
    pub failed_sign_ins: i64,
}

#[derive(Clone, Copy, Debug, Serialize, utoipa::ToSchema)]
pub struct SendingDay {
    /// In UTC.
    #[schema(value_type = String, format = Date)]
    #[serde(serialize_with = "day")]
    pub day: Date,
    #[serde(flatten)]
    pub counts: SendingCounts,
}

fn day<S: serde::Serializer>(day: &Date, serializer: S) -> Result<S::Ok, S::Error> {
    // Its text is that of ISO 8601.
    serializer.collect_str(day)
}

/// What a mailbox sent. Counted from the reports of the mail server, a few seconds late.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Sending {
    /// The last 24 hours, oldest first. Hours without anything are absent.
    pub hours: Vec<SendingHour>,
    /// The last 30 days, oldest first. Days without anything are absent.
    pub days: Vec<SendingDay>,
}

/// What other mail providers report about mail with a domain as its sender.
#[derive(Clone, Copy, Debug, Serialize, utoipa::ToSchema)]
pub struct DmarcDay {
    #[schema(value_type = String, format = Date)]
    #[serde(serialize_with = "day")]
    pub day: Date,
    /// Messages from our mail servers, and how many of them failed the check.
    pub ours: i64,
    pub ours_failed: i64,
    /// From elsewhere: other services of the customer, or forgeries.
    pub others: i64,
    pub others_failed: i64,
}

#[derive(Debug, Default)]
pub struct CaseFilter {
    pub state: Option<CaseState>,
    pub kind: Option<CaseKind>,
    pub severity: Option<Severity>,
    pub customer: Option<Uuid>,
    pub reseller: Option<Uuid>,
    pub mailbox: Option<Uuid>,
}

#[derive(Debug, Default)]
pub struct CaseChange {
    pub note: Option<String>,
    pub platform_only: Option<bool>,
}

#[derive(Debug)]
pub struct NewBlock {
    pub reason: String,
    pub platform_only: bool,
}

struct Row {
    id: Uuid,
    kind: String,
    state: String,
    severity: String,
    customer_id: Uuid,
    customer: String,
    reseller_id: Option<Uuid>,
    customer_status: String,
    customer_reason: Option<String>,
    mailbox_id: Option<Uuid>,
    address: Option<String>,
    deleted: Option<bool>,
    sending_blocked_at: Option<OffsetDateTime>,
    password_changed: bool,
    signs: Json<BTreeMap<String, i64>>,
    platform_only: bool,
    opened_at: OffsetDateTime,
    updated_at: OffsetDateTime,
    closed_at: Option<OffsetDateTime>,
}

impl TryFrom<Row> for Case {
    type Error = AbuseError;

    fn try_from(row: Row) -> Result<Self, AbuseError> {
        let mailbox = row.mailbox_id.zip(row.address);
        Ok(Self {
            id: row.id,
            kind: CaseKind::parse(&row.kind)?,
            state: CaseState::parse(&row.state)?,
            severity: Severity::parse(&row.severity)?,
            customer: CaseCustomer {
                id: row.customer_id,
                name: row.customer,
                reseller: row.reseller_id,
                status: row.customer_status,
                suspension_reason: row.customer_reason,
            },
            mailbox: mailbox.map(|(id, address)| CaseMailbox {
                id,
                address,
                deleted: row.deleted.unwrap_or_default(),
                sending_blocked_at: row.sending_blocked_at,
                password_changed: row.password_changed,
            }),
            signs: row.signs.0,
            platform_only: row.platform_only,
            opened_at: row.opened_at,
            updated_at: row.updated_at,
            closed_at: row.closed_at,
        })
    }
}

/// Newest first, within the scope. `id` finds a single one.
async fn select(
    tx: &mut ScopedTx,
    filter: &CaseFilter,
    id: Option<Uuid>,
    page: PageRequest,
) -> Result<Vec<Row>, sqlx::Error> {
    let scope = tx.scope().filter();
    sqlx::query_as!(
        Row,
        r#"
        SELECT k.id, k.kind, k.state, k.severity, k.customer_id, c.name AS customer,
               c.reseller_id, c.status AS customer_status, c.suspension_reason AS customer_reason,
               k.mailbox_id, m.local_part || '@' || d.name AS address,
               m.status = 'deleted' AS deleted,
               m.sending_blocked_at AS "sending_blocked_at?",
               coalesce(m.kind = 'shared' OR m.password_changed_at > m.sending_blocked_at, false)
                   AS "password_changed!",
               k.signs AS "signs: Json<BTreeMap<String, i64>>", k.platform_only, k.opened_at,
               k.updated_at, k.closed_at
        FROM abuse.cases k
        JOIN customer.customers c ON c.id = k.customer_id
        LEFT JOIN mail.mailboxes m ON m.id = k.mailbox_id
        LEFT JOIN mail.domains d ON d.id = m.domain_id
        WHERE ($1 OR c.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                       WHERE ancestor_id = $2))
          AND ($3::uuid IS NULL OR k.id = $3)
          AND ($4::text IS NULL OR k.state = $4)
          AND ($5::text IS NULL OR k.kind = $5)
          AND ($6::uuid IS NULL OR k.customer_id = $6)
          AND ($7::uuid IS NULL OR c.reseller_id IN (
                  SELECT descendant_id FROM reseller.reseller_hierarchy WHERE ancestor_id = $7))
          AND ($8::uuid IS NULL OR k.mailbox_id = $8)
          AND ($9::uuid IS NULL OR k.id < $9)
          AND ($11::text IS NULL OR k.severity = $11)
        ORDER BY k.id DESC LIMIT $10
        "#,
        scope.all,
        scope.reseller,
        id,
        filter.state.map(CaseState::as_str),
        filter.kind.map(CaseKind::as_str),
        filter.customer,
        filter.reseller,
        filter.mailbox,
        page.before,
        page.limit + 1,
        filter.severity.map(Severity::as_str)
    )
    .fetch_all(tx.conn())
    .await
}

async fn find(tx: &mut ScopedTx, id: Uuid) -> Result<Case, AbuseError> {
    let one = PageRequest {
        limit: 1,
        before: None,
    };
    let rows = select(tx, &CaseFilter::default(), Some(id), one).await?;
    rows.into_iter()
        .next()
        .ok_or(AbuseError::NotFound)?
        .try_into()
}

/// Checks that the mailbox is in the scope. Row-level security alone would do it too.
async fn mailbox_in_scope(tx: &mut ScopedTx, id: Uuid) -> Result<(), AbuseError> {
    let customer = sqlx::query_scalar!(
        "SELECT customer_id FROM mail.mailboxes WHERE id = $1 AND status <> 'deleted'",
        id
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(AbuseError::NotFound)?;
    match resolve_customer(tx, customer).await {
        Ok(_) => Ok(()),
        Err(resellermail_tenants::TenantError::NotFound) => Err(AbuseError::NotFound),
        Err(error) => Err(error.into()),
    }
}

async fn hours(
    tx: &mut ScopedTx,
    mailbox: Uuid,
    days: i32,
) -> Result<Vec<SendingHour>, sqlx::Error> {
    let rows = sqlx::query!(
        "SELECT hour, messages, recipients, outside, refused, unknown, limited, sign_ins,
                failed_sign_ins
         FROM abuse.sending_counts
         WHERE mailbox_id = $1 AND hour > now() - make_interval(days => $2) ORDER BY hour",
        mailbox,
        days
    )
    .fetch_all(tx.conn())
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| SendingHour {
            start: row.hour,
            counts: SendingCounts {
                messages: row.messages.into(),
                recipients: row.recipients.into(),
                recipients_elsewhere: row.outside.into(),
                refused: row.refused.into(),
                unknown: row.unknown.into(),
                limit_reached: row.limited > 0,
                sign_ins: row.sign_ins.into(),
                failed_sign_ins: row.failed_sign_ins.into(),
            },
        })
        .collect())
}

fn text(field: &'static str, text: &str) -> Result<String, AbuseError> {
    let text = text.trim();
    let long = text.chars().count();
    if long == 0 || long > 2000 || text.contains('\0') {
        return Err(AbuseError::Invalid {
            field,
            message: "Use 1 to 2000 characters.",
        });
    }
    Ok(text.to_owned())
}

#[derive(Clone)]
pub struct Abuse {
    auth: Arc<Auth>,
}

impl Abuse {
    pub fn new(auth: Arc<Auth>) -> Self {
        Self { auth }
    }

    async fn begin(&self, actor: &Identity, needs: Permission) -> Result<ScopedTx, AbuseError> {
        actor.require(needs)?;
        Ok(self.auth.db().begin(actor.scope()).await?)
    }

    pub async fn list(
        &self,
        actor: &Identity,
        filter: &CaseFilter,
        page: PageRequest,
    ) -> Result<Page<Case>, AbuseError> {
        let mut tx = self.begin(actor, Permission::AbuseRead).await?;
        if let Some(customer) = filter.customer {
            resolve_customer(&mut tx, customer).await?;
        }
        if let Some(reseller) = filter.reseller {
            resolve_reseller(&mut tx, reseller).await?;
        }
        let rows = select(&mut tx, filter, None, page).await?;
        tx.commit().await?;
        let page = Page::from_rows(rows, page.limit, |row| row.id);
        Ok(Page {
            items: page
                .items
                .into_iter()
                .map(Case::try_from)
                .collect::<Result<_, _>>()?,
            next: page.next,
        })
    }

    pub async fn get(&self, actor: &Identity, id: Uuid) -> Result<CaseDetail, AbuseError> {
        let mut tx = self.begin(actor, Permission::AbuseRead).await?;
        let detail = detail(&mut tx, id).await?;
        tx.commit().await?;
        Ok(detail)
    }

    /// Adds a note, or says who may end the block.
    pub async fn change(
        &self,
        actor: &Identity,
        id: Uuid,
        change: CaseChange,
        client: &Client,
    ) -> Result<CaseDetail, AbuseError> {
        let mut tx = self.begin(actor, Permission::AbuseManage).await?;
        let note = change
            .note
            .as_deref()
            .map(|note| text("note", note))
            .transpose()?;
        let platform = tx.scope().filter().all;
        let case = find(&mut tx, id).await?;
        // The same order as for a block: the mailbox first.
        if let Some(mailbox) = case.mailbox.as_ref().filter(|mailbox| !mailbox.deleted) {
            block::lock(tx.conn(), mailbox.id).await?;
        }
        if let Some(platform_only) = change.platform_only {
            if !platform {
                return Err(AbuseError::Forbidden(
                    "Only the platform decides who may end the block.",
                ));
            }
            if case.mailbox.is_none() {
                return Err(AbuseError::Conflict(
                    "Only the platform ends the block of a whole customer.",
                ));
            }
            let changed = sqlx::query!(
                "UPDATE abuse.cases SET platform_only = $2, updated_at = now()
                 WHERE id = $1 AND platform_only <> $2 AND state <> 'closed' AND kind = 'sending'",
                id,
                platform_only
            )
            .execute(tx.conn())
            .await?;
            if case.state == CaseState::Closed || case.kind != CaseKind::Sending {
                return Err(AbuseError::Conflict(
                    "There is no block to end in this case.",
                ));
            }
            if changed.rows_affected() > 0 {
                self.set_platform_only(&mut tx, actor, &case, platform_only, client)
                    .await?;
            }
        }
        if let Some(note) = &note {
            sqlx::query!(
                "UPDATE abuse.cases SET updated_at = now() WHERE id = $1",
                id
            )
            .execute(tx.conn())
            .await?;
            let entry = Entry {
                case: id,
                customer: case.customer.id,
                kind: "note",
                actor: Some(actor.user_id),
                text: Some(note),
                signs: None,
            };
            block::note(tx.conn(), entry).await?;
        }
        let detail = detail(&mut tx, id).await?;
        tx.commit().await?;
        Ok(detail)
    }

    async fn set_platform_only(
        &self,
        tx: &mut ScopedTx,
        actor: &Identity,
        case: &Case,
        platform_only: bool,
        client: &Client,
    ) -> Result<(), AbuseError> {
        if let Some(mailbox) = &case.mailbox {
            sqlx::query!(
                "UPDATE mail.mailboxes SET sending_block_rank = $2
                 WHERE id = $1 AND sending_blocked_at IS NOT NULL",
                mailbox.id,
                if platform_only {
                    PLATFORM
                } else {
                    block::RESELLER_SIDE
                }
            )
            .execute(tx.conn())
            .await?;
        }
        let signs = json!({"platform_only": i64::from(platform_only)});
        let entry = Entry {
            case: case.id,
            customer: case.customer.id,
            kind: "platform_only",
            actor: Some(actor.user_id),
            text: None,
            signs: Some(&signs),
        };
        block::note(tx.conn(), entry).await?;
        let detail = json!({"platform_only": platform_only});
        self.audit(tx, actor, case, client, Action::AbuseCaseChanged, detail)
            .await
    }

    /// The entry belongs to the reseller, because customers do not see cases.
    async fn audit(
        &self,
        tx: &mut ScopedTx,
        actor: &Identity,
        case: &Case,
        client: &Client,
        action: Action,
        detail: serde_json::Value,
    ) -> Result<(), AbuseError> {
        let tenant = match case.customer.reseller {
            Some(reseller) => resolve_reseller(tx, reseller).await?,
            None => Tenant::Platform,
        };
        let event = resellermail_audit::Event {
            action,
            actor: Some(actor.user_id),
            resource: ("abuse_case", case.id),
            tenant,
            client: Some(client),
            detail,
        };
        resellermail_audit::record(tx.conn(), event).await?;
        Ok(())
    }

    /// Nobody has to look at it any more. What was counted until now opens no new one.
    pub async fn close(
        &self,
        actor: &Identity,
        id: Uuid,
        note: Option<&str>,
        client: &Client,
    ) -> Result<CaseDetail, AbuseError> {
        let mut tx = self.begin(actor, Permission::AbuseManage).await?;
        let note = note.map(|note| text("note", note)).transpose()?;
        let case = find(&mut tx, id).await?;
        if let Some(mailbox) = case.mailbox.as_ref().filter(|mailbox| !mailbox.deleted) {
            block::lock(tx.conn(), mailbox.id).await?;
        }
        // What was read before the lock can be old.
        let closed = sqlx::query!(
            "UPDATE abuse.cases k SET state = 'closed', closed_at = now(), updated_at = now()
             WHERE k.id = $1 AND (k.state = 'open' OR (k.state = 'blocked' AND EXISTS (
                 SELECT 1 FROM mail.mailboxes m
                 WHERE m.id = k.mailbox_id AND m.status = 'deleted')))",
            id
        )
        .execute(tx.conn())
        .await?;
        if closed.rows_affected() == 0 {
            return Err(AbuseError::Conflict(match find(&mut tx, id).await?.state {
                CaseState::Closed => "This case is closed.",
                _ => "Sending is still blocked. Allow it again, which closes the case.",
            }));
        }
        let entry = Entry {
            case: id,
            customer: case.customer.id,
            kind: "closed",
            actor: Some(actor.user_id),
            text: note.as_deref(),
            signs: None,
        };
        block::note(tx.conn(), entry).await?;
        if let (CaseKind::Sending, Some(mailbox)) = (case.kind, &case.mailbox) {
            block::settle(tx.conn(), mailbox.id).await?;
        }
        let kind = json!({"kind": case.kind});
        self.audit(&mut tx, actor, &case, client, Action::AbuseCaseClosed, kind)
            .await?;
        let detail = detail(&mut tx, id).await?;
        tx.commit().await?;
        Ok(detail)
    }

    /// Stops a mailbox from sending. Somebody has to say why.
    pub async fn block(
        &self,
        actor: &Identity,
        mailbox: Uuid,
        new: NewBlock,
        client: &Client,
    ) -> Result<CaseDetail, AbuseError> {
        let mut tx = self.begin(actor, Permission::AbuseManage).await?;
        let reason = text("reason", &new.reason)?;
        if new.platform_only && !tx.scope().filter().all {
            return Err(AbuseError::Forbidden(
                "Only the platform decides who may end the block.",
            ));
        }
        mailbox_in_scope(&mut tx, mailbox).await?;
        let target = block::lock(tx.conn(), mailbox).await?;
        if target.blocked_at.is_some() {
            return Err(AbuseError::Conflict("This mailbox already cannot send."));
        }
        let outbox = Outbox {
            sealer: self.auth.email_sealer(),
            portals: self.auth.portals(),
        };
        let request = Block {
            actor: Some(Actor {
                identity: actor,
                client,
            }),
            reason: Some(&reason),
            signs: Signs::new(),
            platform_only: new.platform_only,
        };
        let case = block::block(tx.conn(), outbox, &target, request).await?;
        let detail = detail(&mut tx, case).await?;
        tx.commit().await?;
        Ok(detail)
    }

    /// Allows a mailbox to send again and closes its case.
    pub async fn lift(
        &self,
        actor: &Identity,
        mailbox: Uuid,
        reason: Option<&str>,
        client: &Client,
    ) -> Result<(), AbuseError> {
        let mut tx = self.begin(actor, Permission::AbuseManage).await?;
        let reason = reason.map(|reason| text("reason", reason)).transpose()?;
        mailbox_in_scope(&mut tx, mailbox).await?;
        let actor = Actor {
            identity: actor,
            client,
        };
        block::lift(tx.conn(), actor, mailbox, reason.as_deref()).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Whether the customer is in the scope, and the platform asks. Resellers can only read
    /// about these blocks.
    async fn whole(
        &self,
        tx: &mut ScopedTx,
        actor: &Identity,
        customer: Uuid,
    ) -> Result<(), AbuseError> {
        resolve_customer(tx, customer).await?;
        if actor.authority() < PLATFORM {
            return Err(AbuseError::Forbidden(
                "Only the platform stops a whole customer from sending, and allows it again.",
            ));
        }
        Ok(())
    }

    /// Stops everything that leaves a customer: its mailboxes and forwarding addresses.
    pub async fn block_customer(
        &self,
        actor: &Identity,
        customer: Uuid,
        reason: &str,
        client: &Client,
    ) -> Result<CaseDetail, AbuseError> {
        let mut tx = self.begin(actor, Permission::AbuseManage).await?;
        let reason = text("reason", reason)?;
        self.whole(&mut tx, actor, customer).await?;
        let found = block::lock_whole(tx.conn(), customer).await?;
        if found.blocked_at.is_some() {
            return Err(AbuseError::Conflict("This customer already cannot send."));
        }
        let outbox = Outbox {
            sealer: self.auth.email_sealer(),
            portals: self.auth.portals(),
        };
        let who = Some(Actor {
            identity: actor,
            client,
        });
        let signs = Signs::new();
        let case =
            block::block_whole(tx.conn(), outbox, &found, who, Some(&reason), &signs).await?;
        let detail = detail(&mut tx, case).await?;
        tx.commit().await?;
        Ok(detail)
    }

    /// Allows a customer to send again and closes the case.
    pub async fn lift_customer(
        &self,
        actor: &Identity,
        customer: Uuid,
        reason: Option<&str>,
        client: &Client,
    ) -> Result<(), AbuseError> {
        let mut tx = self.begin(actor, Permission::AbuseManage).await?;
        let reason = reason.map(|reason| text("reason", reason)).transpose()?;
        self.whole(&mut tx, actor, customer).await?;
        let actor = Actor {
            identity: actor,
            client,
        };
        block::lift_whole(tx.conn(), actor, customer, reason.as_deref()).await?;
        tx.commit().await?;
        Ok(())
    }

    /// What a mailbox sent, also for its owner.
    pub async fn sending(&self, actor: &Identity, mailbox: Uuid) -> Result<Sending, AbuseError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        mailbox_in_scope(&mut tx, mailbox).await?;
        let hours = hours(&mut tx, mailbox, 1).await?;
        let days = sqlx::query!(
            r#"SELECT (hour AT TIME ZONE 'UTC')::date AS "day!", sum(messages) AS "messages!",
                   sum(recipients) AS "recipients!", sum(outside) AS "outside!",
                   sum(refused) AS "refused!", sum(unknown) AS "unknown!",
                   sum(limited) > 0 AS "limited!", sum(sign_ins) AS "sign_ins!",
                   sum(failed_sign_ins) AS "failed_sign_ins!"
               FROM abuse.sending_counts WHERE mailbox_id = $1 GROUP BY 1 ORDER BY 1"#,
            mailbox
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        let days = days.into_iter().map(|row| SendingDay {
            day: row.day,
            counts: SendingCounts {
                messages: row.messages,
                recipients: row.recipients,
                recipients_elsewhere: row.outside,
                refused: row.refused,
                unknown: row.unknown,
                limit_reached: row.limited,
                sign_ins: row.sign_ins,
                failed_sign_ins: row.failed_sign_ins,
            },
        });
        Ok(Sending {
            hours,
            days: days.collect(),
        })
    }

    /// The last 90 days of a domain, oldest first. Days without a report are absent.
    pub async fn dmarc(&self, actor: &Identity, domain: Uuid) -> Result<Vec<DmarcDay>, AbuseError> {
        let mut tx = self.begin(actor, Permission::DomainsRead).await?;
        let customer = sqlx::query_scalar!(
            "SELECT customer_id FROM mail.domains WHERE id = $1 AND status <> 'deleted'",
            domain
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(AbuseError::NotFound)?;
        resolve_customer(&mut tx, customer).await?;
        let days = sqlx::query_as!(
            DmarcDay,
            "SELECT day, ours, ours_failed, others, others_failed FROM abuse.dmarc_days
             WHERE domain_id = $1 ORDER BY day",
            domain
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(days)
    }

    /// What blocklists say about the mail servers, what is true now first. Only for the
    /// platform.
    pub async fn blocklists(&self, actor: &Identity) -> Result<Vec<BlocklistEntry>, AbuseError> {
        let mut tx = self.begin(actor, Permission::MailNodesRead).await?;
        let rows = sqlx::query!(
            r#"SELECT s.id, n.name AS node, s.address AS "address: IpNetwork", s.list, s.state,
                   s.codes, s.since, s.checked_at, s.ended_at
               FROM abuse.blocklist_states s
               JOIN infrastructure.mail_nodes n ON n.id = s.mail_node_id
               ORDER BY s.ended_at DESC NULLS FIRST, n.name, s.address, s.list LIMIT 1000"#
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        rows.into_iter()
            .map(|row| {
                Ok(BlocklistEntry {
                    id: row.id,
                    node: row.node,
                    address: row.address.ip(),
                    list: row.list,
                    state: BlocklistState::parse(&row.state)
                        .ok_or(AbuseError::Data("state of a blocklist"))?,
                    codes: row.codes,
                    since: row.since,
                    checked_at: row.checked_at,
                    ended_at: row.ended_at,
                })
            })
            .collect()
    }
}

async fn detail(tx: &mut ScopedTx, id: Uuid) -> Result<CaseDetail, AbuseError> {
    let case = find(tx, id).await?;
    let history = sqlx::query_as!(
        CaseEvent,
        r#"SELECT e.id, e.at, e.kind, e.actor_id IS NULL AS "automatic!",
               coalesce(u.display_name, u.email) AS by, e.text, e.signs
           FROM abuse.case_events e LEFT JOIN identity.users u ON u.id = e.actor_id
           WHERE e.case_id = $1 ORDER BY e.id"#,
        id
    )
    .fetch_all(tx.conn())
    .await?;
    let (mut found, mut networks) = (Vec::new(), Vec::new());
    if let Some(mailbox) = &case.mailbox {
        found = hours(tx, mailbox.id, 3).await?;
        networks = sqlx::query_scalar!(
            r#"SELECT network AS "network!: IpNetwork" FROM abuse.sign_in_networks
               WHERE mailbox_id = $1 AND last_at > now() - interval '3 days'
               GROUP BY network ORDER BY max(last_at) DESC LIMIT 100"#,
            mailbox.id
        )
        .fetch_all(tx.conn())
        .await?
        .iter()
        .map(ToString::to_string)
        .collect();
    }
    Ok(CaseDetail {
        case,
        history,
        hours: found,
        networks,
    })
}
