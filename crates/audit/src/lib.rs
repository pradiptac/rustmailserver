//! The audit trail. Entries are written in the transaction of the action they
//! describe, so one never exists without the other. The database role of the
//! application can insert and read entries, not change them.

use ipnetwork::IpNetwork;
use resellermail_core::{Client, Page, PageRequest, UserId};
use resellermail_rbac::{ScopedTx, Tenant};
use serde::Serialize;
use sqlx::PgConnection;
use uuid::Uuid;

macro_rules! actions {
    ($($variant:ident = $text:literal, $category:literal;)+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Action { $($variant),+ }
        impl Action {
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }
            const fn category(self) -> &'static str {
                match self { $(Self::$variant => $category),+ }
            }
        }
    };
}

actions! {
    SignedIn = "session.signed_in", "security";
    SignedOut = "session.signed_out", "security";
    SessionEnded = "session.ended", "security";
    RefreshTokenReused = "session.refresh_token_reused", "security";
    MfaGuessingStopped = "session.mfa_guessing_stopped", "security";
    PasswordChanged = "password.changed", "security";
    PasswordReset = "password.reset", "security";
    MfaEnabled = "mfa.enabled", "security";
    MfaDisabled = "mfa.disabled", "security";
    RecoveryCodeUsed = "mfa.recovery_code_used", "security";
    RecoveryCodesReplaced = "mfa.recovery_codes_replaced", "security";
    InvitationAccepted = "user.invitation_accepted", "security";
    UserInvited = "user.invited", "admin";
    UserRenamed = "user.renamed", "admin";
    UserRoleChanged = "user.role_changed", "admin";
    UserBlocked = "user.blocked", "admin";
    UserRestored = "user.restored", "admin";
    UserMfaReset = "user.mfa_reset", "admin";
    UserSessionsEnded = "user.sessions_ended", "admin";
}

pub struct Event<'a> {
    pub action: Action,
    pub actor: Option<UserId>,
    /// For example `("user", id)`.
    pub resource: (&'static str, Uuid),
    /// Tenant the resource belongs to; decides who can read the entry.
    pub tenant: Tenant,
    /// `None` for server commands and workers.
    pub client: Option<&'a Client>,
    /// Never put secrets here.
    pub detail: serde_json::Value,
}

pub async fn record(conn: &mut PgConnection, event: Event<'_>) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO audit.audit_logs (id, category, action, actor_user_id, resource_type,
             resource_id, reseller_id, customer_id, ip, request_id, detail)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        Uuid::now_v7(),
        event.action.category(),
        event.action.as_str(),
        event.actor.map(UserId::as_uuid),
        event.resource.0,
        event.resource.1,
        event.tenant.reseller_id(),
        event.tenant.customer_id(),
        event.client.map(|c| IpNetwork::from(c.ip)),
        event.client.and_then(|c| c.request_id.as_deref()),
        event.detail,
    )
    .execute(conn)
    .await?;
    Ok(())
}

#[derive(Debug, Default)]
pub struct Filter {
    pub action: Option<String>,
    pub actor: Option<Uuid>,
    pub resource: Option<Uuid>,
    pub from: Option<time::OffsetDateTime>,
    pub to: Option<time::OffsetDateTime>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[schema(as = AuditEntry)]
pub struct Entry {
    pub id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: time::OffsetDateTime,
    pub category: String,
    pub action: String,
    /// Absent for the system and for callers who were not signed in.
    pub actor_user_id: Option<Uuid>,
    /// Absent when the actor is outside the reader's scope.
    pub actor_email: Option<String>,
    pub resource_type: String,
    pub resource_id: Uuid,
    pub reseller_id: Option<Uuid>,
    pub customer_id: Option<Uuid>,
    pub ip: Option<String>,
    pub request_id: Option<String>,
    #[schema(value_type = Object)]
    pub detail: serde_json::Value,
}

/// Newest first, limited to the scope of the transaction.
pub async fn search(
    tx: &mut ScopedTx,
    filter: &Filter,
    page: PageRequest,
) -> Result<Page<Entry>, sqlx::Error> {
    let scope = tx.scope().filter();
    // The address of an actor outside the scope, such as platform staff, stays
    // hidden: the join has the same scope filter as the entries.
    let rows = sqlx::query_as!(
        Entry,
        r#"
        SELECT a.id, a.created_at, a.category, a.action, a.actor_user_id,
               u.email AS "actor_email?", a.resource_type, a.resource_id, a.reseller_id,
               a.customer_id, host(a.ip) AS ip, a.request_id, a.detail
        FROM audit.audit_logs a
        LEFT JOIN identity.users u ON u.id = a.actor_user_id
             AND ($1 OR u.customer_id = $3
                  OR u.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                       WHERE ancestor_id = $2)
                  OR u.customer_id IN (SELECT c.id FROM customer.customers c
                                       JOIN reseller.reseller_hierarchy h ON h.descendant_id = c.reseller_id
                                       WHERE h.ancestor_id = $2))
        WHERE ($1 OR a.customer_id = $3
               OR a.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                    WHERE ancestor_id = $2)
               OR a.customer_id IN (SELECT c.id FROM customer.customers c
                                    JOIN reseller.reseller_hierarchy h ON h.descendant_id = c.reseller_id
                                    WHERE h.ancestor_id = $2))
          AND ($4::text IS NULL OR a.action = $4)
          AND ($5::uuid IS NULL OR a.actor_user_id = $5)
          AND ($6::uuid IS NULL OR a.resource_id = $6)
          AND ($7::timestamptz IS NULL OR a.created_at >= $7)
          AND ($8::timestamptz IS NULL OR a.created_at < $8)
          AND ($9::uuid IS NULL OR a.id < $9)
        ORDER BY a.id DESC
        LIMIT $10
        "#,
        scope.all,
        scope.reseller,
        scope.customer,
        filter.action.as_deref(),
        filter.actor,
        filter.resource,
        filter.from,
        filter.to,
        page.before,
        page.limit + 1,
    )
    .fetch_all(tx.conn())
    .await?;
    Ok(Page::from_rows(rows, page.limit, |entry| entry.id))
}
