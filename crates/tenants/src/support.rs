//! Support access: who is there by name, and one customer for an hour after giving a
//! reason. The customer and its resellers find the reason in their security log.

use resellermail_audit::{Action, Event, record};
use resellermail_core::{Client, CustomerId, Page, PageRequest};
use resellermail_rbac::{Identity, Permission, SystemTx, Tenant};
use serde::Serialize;
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{TenantError, TenantStatus, Tenants, page_of};

const REASON: std::ops::RangeInclusive<usize> = 10..=500;

/// A reseller or customer, and nothing but its name.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct SupportName {
    pub id: Uuid,
    pub name: String,
    pub status: TenantStatus,
    /// The reseller above. Absent below the platform.
    pub reseller: Option<Uuid>,
    pub reseller_name: Option<String>,
}

struct NameRow {
    id: Uuid,
    name: String,
    status: String,
    reseller: Option<Uuid>,
    reseller_name: Option<String>,
}

impl TryFrom<NameRow> for SupportName {
    type Error = TenantError;
    fn try_from(row: NameRow) -> Result<Self, TenantError> {
        Ok(Self {
            id: row.id,
            name: row.name,
            status: TenantStatus::parse(&row.status)?,
            reseller: row.reseller,
            reseller_name: row.reseller_name,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct NameFilter {
    pub status: Option<TenantStatus>,
    /// Only those directly below it.
    pub reseller: Option<Uuid>,
    /// Part of the name.
    pub search: Option<String>,
}

/// One customer, opened for support.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct SupportGrant {
    /// Send it as `X-Support-Grant` with every request about this customer.
    pub id: Uuid,
    pub customer: Uuid,
    pub customer_name: String,
    pub reason: String,
    pub user: Uuid,
    /// Absent for your own, because support staff see no other users.
    pub user_name: Option<String>,
    /// Still works, for the session that opened it.
    pub open: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
    /// When it was ended earlier.
    #[serde(with = "time::serde::rfc3339::option")]
    pub ended_at: Option<OffsetDateTime>,
}

/// `user`: only if it is theirs.
async fn find(
    tx: &mut SystemTx,
    id: Uuid,
    user: Option<Uuid>,
) -> Result<SupportGrant, TenantError> {
    sqlx::query_as!(
        SupportGrant,
        r#"SELECT g.id, g.customer_id AS customer, c.name AS customer_name, g.reason,
                  g.user_id AS "user", NULL::text AS user_name,
                  g.ended_at IS NULL AND g.expires_at > now() AS "open!",
                  g.created_at, g.expires_at, g.ended_at
           FROM identity.support_grants g JOIN customer.customers c ON c.id = g.customer_id
           WHERE g.id = $1 AND ($2::uuid IS NULL OR g.user_id = $2)"#,
        id,
        user
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(TenantError::NotFound)
}

fn event<'a>(
    actor: &Identity,
    action: Action,
    grant: &SupportGrant,
    client: &'a Client,
) -> Event<'a> {
    Event {
        action,
        actor: Some(actor.user_id),
        resource: ("customer", grant.customer),
        tenant: Tenant::Customer(CustomerId::from_uuid(grant.customer)),
        client: Some(client),
        detail: json!({"name": grant.customer_name, "reason": grant.reason}),
    }
}

impl Tenants {
    pub async fn support_customers(
        &self,
        actor: &Identity,
        filter: &NameFilter,
        page: PageRequest,
    ) -> Result<Page<SupportName>, TenantError> {
        let mut tx = self.begin(actor, Permission::SupportAccess).await?;
        let rows = sqlx::query_as!(
            NameRow,
            r#"SELECT c.id, c.name, c.status, c.reseller_id AS reseller,
                      r.name AS "reseller_name?"
               FROM customer.customers c
               LEFT JOIN reseller.resellers r ON r.id = c.reseller_id
               WHERE $1 AND ($2::text IS NULL OR c.status = $2)
                 AND ($3::uuid IS NULL OR c.reseller_id = $3)
                 AND ($4::text IS NULL OR strpos(lower(c.name), lower($4)) > 0)
                 AND ($5::uuid IS NULL OR c.id < $5)
               ORDER BY c.id DESC LIMIT $6"#,
            tx.scope().sees_names(),
            filter.status.map(TenantStatus::as_str),
            filter.reseller,
            filter.search.as_deref(),
            page.before,
            page.limit + 1
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        page_of(Page::from_rows(rows, page.limit, |row| row.id))
    }

    pub async fn support_resellers(
        &self,
        actor: &Identity,
        filter: &NameFilter,
        page: PageRequest,
    ) -> Result<Page<SupportName>, TenantError> {
        let mut tx = self.begin(actor, Permission::SupportAccess).await?;
        let rows = sqlx::query_as!(
            NameRow,
            r#"SELECT r.id, r.name, r.status, r.parent_id AS reseller,
                      p.name AS "reseller_name?"
               FROM reseller.resellers r LEFT JOIN reseller.resellers p ON p.id = r.parent_id
               WHERE $1 AND ($2::text IS NULL OR r.status = $2)
                 AND ($3::uuid IS NULL OR r.parent_id = $3)
                 AND ($4::text IS NULL OR strpos(lower(r.name), lower($4)) > 0)
                 AND ($5::uuid IS NULL OR r.id < $5)
               ORDER BY r.id DESC LIMIT $6"#,
            tx.scope().sees_names(),
            filter.status.map(TenantStatus::as_str),
            filter.reseller,
            filter.search.as_deref(),
            page.before,
            page.limit + 1
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        page_of(Page::from_rows(rows, page.limit, |row| row.id))
    }

    /// Newest first. Support staff see their own, the platform's administrators all.
    pub async fn support_grants(
        &self,
        actor: &Identity,
        customer: Option<Uuid>,
        page: PageRequest,
    ) -> Result<Page<SupportGrant>, TenantError> {
        let mut tx = self.begin(actor, Permission::SupportAccess).await?;
        let rows = sqlx::query_as!(
            SupportGrant,
            r#"SELECT g.id, g.customer_id AS customer, c.name AS customer_name, g.reason,
                      g.user_id AS "user", u.display_name AS "user_name?",
                      g.ended_at IS NULL AND g.expires_at > now() AS "open!",
                      g.created_at, g.expires_at, g.ended_at
               FROM identity.support_grants g
               JOIN customer.customers c ON c.id = g.customer_id
               LEFT JOIN identity.users u ON u.id = g.user_id
               WHERE ($1 OR g.user_id = $2) AND ($3::uuid IS NULL OR g.customer_id = $3)
                 AND ($4::uuid IS NULL OR g.id < $4)
               ORDER BY g.id DESC LIMIT $5"#,
            tx.scope().filter().all,
            actor.user_id.as_uuid(),
            customer,
            page.before,
            page.limit + 1
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(Page::from_rows(rows, page.limit, |grant| grant.id))
    }

    /// For an hour and for this session. `per_day` counts for support staff, by days
    /// in India.
    pub async fn open_support(
        &self,
        actor: &Identity,
        customer: Uuid,
        reason: &str,
        per_day: u32,
        client: &Client,
    ) -> Result<SupportGrant, TenantError> {
        actor.require(Permission::SupportAccess)?;
        let Some(session) = actor.session() else {
            return Err(TenantError::Forbidden("Sign in for this."));
        };
        let reason = reason.trim();
        // The rest can be dots, or characters that nobody sees.
        let readable = reason.chars().filter(|c| c.is_alphanumeric()).count() >= 5;
        if !REASON.contains(&reason.chars().count()) || !readable || reason.contains('\0') {
            return Err(TenantError::Invalid {
                field: "reason",
                message: "Say in 10 to 500 characters why. The customer can read it.",
            });
        }
        let (user, id) = (actor.user_id.as_uuid(), Uuid::now_v7());
        let mut tx = self.auth.db().begin_system().await?;
        // One after the other, so that nobody opens more than allowed.
        sqlx::query!(
            "SELECT id FROM identity.users WHERE id = $1 FOR NO KEY UPDATE",
            user
        )
        .fetch_optional(tx.conn())
        .await?;
        // Whoever ends the session or closes the customer now waits, and then finds
        // the grant.
        let alive = sqlx::query_scalar!(
            "SELECT 1 FROM identity.user_sessions
             WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL FOR SHARE",
            session.as_uuid(),
            user
        )
        .fetch_optional(tx.conn())
        .await?;
        if alive.is_none() {
            return Err(TenantError::Forbidden(
                "Your session has ended. Sign in again.",
            ));
        }
        let status = sqlx::query_scalar!(
            "SELECT status FROM customer.customers WHERE id = $1 FOR SHARE",
            customer
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(TenantError::NotFound)?;
        if TenantStatus::parse(&status)? == TenantStatus::Closed {
            return Err(TenantError::Conflict("This customer is closed."));
        }
        if actor.is_support() {
            let opened = sqlx::query_scalar!(
                r#"SELECT count(*) AS "count!" FROM identity.support_grants
                   WHERE user_id = $1
                     AND created_at >= date_trunc('day', now(), 'Asia/Kolkata')"#,
                user
            )
            .fetch_one(tx.conn())
            .await?;
            if opened >= i64::from(per_day) {
                return Err(TenantError::Conflict(
                    "You have opened as many customers today as you may. Ask an administrator, \
                     or go on tomorrow.",
                ));
            }
        }
        sqlx::query!(
            "INSERT INTO identity.support_grants
                 (id, user_id, session_id, customer_id, reason, expires_at)
             VALUES ($1, $2, $3, $4, $5, now() + interval '1 hour')",
            id,
            user,
            session.as_uuid(),
            customer,
            reason
        )
        .execute(tx.conn())
        .await?;
        let grant = find(&mut tx, id, Some(user)).await?;
        record(
            tx.conn(),
            event(actor, Action::SupportOpened, &grant, client),
        )
        .await?;
        tx.commit().await?;
        Ok(grant)
    }

    /// One's own, from any session. Administrators of the platform end those of others
    /// as well. Nothing happens if it has ended already.
    pub async fn end_support(
        &self,
        actor: &Identity,
        id: Uuid,
        client: &Client,
    ) -> Result<(), TenantError> {
        actor.require(Permission::SupportAccess)?;
        let user = actor.is_support().then_some(actor.user_id.as_uuid());
        let mut tx = self.auth.db().begin_system().await?;
        let ended = sqlx::query!(
            "UPDATE identity.support_grants SET ended_at = now()
             WHERE id = $1 AND ($2::uuid IS NULL OR user_id = $2)
               AND ended_at IS NULL AND expires_at > now()",
            id,
            user
        )
        .execute(tx.conn())
        .await?;
        let grant = find(&mut tx, id, user).await?;
        if ended.rows_affected() > 0 {
            record(
                tx.conn(),
                event(actor, Action::SupportEnded, &grant, client),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}
