//! Resellers and customers inside a tenant scope.
//!
//! Every operation checks the permission first, then finds the tenant through
//! the caller's scope. One outside it is "not found", never "forbidden".
//!
//! Locks are taken from the bottom up: the tenant itself, then its parent. A
//! shared lock on the parent keeps it from being closed in the meantime.

mod customers;
mod export;
mod forget;
mod moving;
mod own;
mod resellers;
mod search;
mod summary;
mod support;
mod usage;

use std::sync::Arc;

pub use customers::{Customer, CustomerFilter, NewCustomer, SubscriptionState};
pub use export::{ExportError, export_customer};
pub use forget::{erase_customers, forget_old};
pub use moving::refuse_while_moving;
pub use own::{BillingState, OwnTenant};
pub use resellers::{NewReseller, Reseller, ResellerFilter, ResellerKind};
pub use search::{DomainHit, MailboxHit, Named, SearchHits};
pub use summary::Summary;
pub use support::{NameFilter, SupportGrant, SupportName};
pub use usage::{
    MOST_ON_A_PAGE, TenantUsage, UsageFilter, UsageOf, UsagePage, UsagePeriod, UsagePoint,
    record_usage,
};

use resellermail_auth::{Auth, normalize_email};
use resellermail_core::{Client, CsvError, CustomerId, Page, Refusal, ResellerId};
use resellermail_rbac::{Identity, Permission, RbacError, ScopedTx, Tenant, TenantKind};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

/// Rank of the administrators of the platform.
pub(crate) const PLATFORM: i16 = 90;

#[derive(Debug, thiserror::Error)]
pub enum TenantError {
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    Forbidden(&'static str),
    #[error("{0}")]
    Conflict(&'static str),
    /// Another customer or reseller has this number of the other portal. This is its ID.
    #[error("the external ID is taken")]
    ExternalIdTaken(Uuid),
    /// A limit, with an error code of its own.
    #[error(transparent)]
    Limit(#[from] Refusal),
    /// Closed for the move to another mail server.
    #[error("{0}")]
    Moving(String),
    #[error("{message}")]
    Invalid {
        field: &'static str,
        message: &'static str,
    },
    #[error(transparent)]
    Rbac(#[from] RbacError),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("unexpected value in the database: {0}")]
    Data(&'static str),
}

/// Names a tenant. In a request it says where to act; whether the caller may
/// act there is decided by their scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct TenantRef {
    pub kind: TenantKind,
    /// Reseller or customer ID; absent for the platform.
    pub id: Option<Uuid>,
}

impl From<CsvError> for TenantError {
    fn from(error: CsvError) -> Self {
        match error {
            CsvError::TooManyLines => Self::Invalid {
                field: "limit",
                message: "This would be more than 100,000 lines. Choose a filter.",
            },
            CsvError::Write(_) => Self::Data("a file of a list"),
        }
    }
}

impl From<Tenant> for TenantRef {
    fn from(tenant: Tenant) -> Self {
        Self {
            kind: tenant.kind(),
            id: tenant.reseller_id().or(tenant.customer_id()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum TenantStatus {
    Active,
    /// Nobody in this tenant or below it can sign in.
    Suspended,
    /// Like suspended, but final in intent. All data is kept.
    Closed,
}

impl TenantStatus {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Suspended => "suspended",
            Self::Closed => "closed",
        }
    }
    fn parse(text: &str) -> Result<Self, TenantError> {
        [Self::Active, Self::Suspended, Self::Closed]
            .into_iter()
            .find(|status| status.as_str() == text)
            .ok_or(TenantError::Data("status"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SuspensionReason {
    Billing,
    Abuse,
    Admin,
}

impl SuspensionReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Billing => "billing",
            Self::Abuse => "abuse",
            Self::Admin => "admin",
        }
    }
    pub fn parse(text: &str) -> Result<Self, TenantError> {
        [Self::Billing, Self::Abuse, Self::Admin]
            .into_iter()
            .find(|reason| reason.as_str() == text)
            .ok_or(TenantError::Data("suspension reason"))
    }

    /// Why another reason cannot take the place of this one. Otherwise whoever
    /// lifts the new one would free somebody who was blocked for abuse.
    pub fn stays(self, next: Self) -> Option<&'static str> {
        (self == Self::Abuse && next != Self::Abuse).then_some(
            "This is suspended for abuse, and another reason cannot replace that. Restore it \
             first.",
        )
    }

    /// Why `actor` cannot end a suspension for this reason. As with
    /// [`Permission::AbuseManage`], a program or a stolen key must not.
    pub fn needs_a_person(self, actor: &Identity) -> Option<&'static str> {
        (self == Self::Abuse && actor.session().is_none()).then_some(
            "This is suspended for abuse. Only somebody who is signed in can end that, not an API \
             key.",
        )
    }
}

/// Fields to change; `None` leaves one as it is and an empty contact removes it.
#[derive(Clone, Debug, Default)]
pub struct Changes {
    pub name: Option<String>,
    pub contact_email: Option<String>,
    pub contact_phone: Option<String>,
    /// Number of another portal. `Some(None)` removes it.
    pub external_id: Option<Option<String>>,
}

impl Changes {
    fn validate(self) -> Result<Self, TenantError> {
        Ok(Self {
            name: self.name.as_deref().map(valid_name).transpose()?,
            contact_email: self.contact_email.as_deref().map(valid_email).transpose()?,
            contact_phone: self.contact_phone.as_deref().map(valid_phone).transpose()?,
            external_id: self
                .external_id
                .map(|id| id.as_deref().map(valid_external_id).transpose())
                .transpose()?,
        })
    }
}

fn valid_name(name: &str) -> Result<String, TenantError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 200 || name.chars().any(char::is_control) {
        return Err(TenantError::Invalid {
            field: "name",
            message: "Enter a name of up to 200 characters.",
        });
    }
    Ok(name.to_owned())
}

fn valid_email(email: &str) -> Result<String, TenantError> {
    if email.trim().is_empty() {
        return Ok(String::new());
    }
    normalize_email(email).ok_or(TenantError::Invalid {
        field: "contact_email",
        message: "Enter a valid email address.",
    })
}

fn valid_external_id(id: &str) -> Result<String, TenantError> {
    if (1..=100).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Ok(id.to_owned());
    }
    Err(TenantError::Invalid {
        field: "external_id",
        message: "Use 1 to 100 letters, digits and signs without spaces.",
    })
}

/// Numbers of another portal are the platform's own. A reseller could otherwise find out which
/// exist.
fn may_use_external_ids(actor: &Identity) -> Result<(), TenantError> {
    if actor.tenant == Tenant::Platform {
        return Ok(());
    }
    Err(TenantError::Forbidden(
        "Only the platform uses external IDs.",
    ))
}

/// Why nothing was stored: the number was taken at the same moment.
fn is_taken(error: &sqlx::Error) -> bool {
    error.as_database_error().is_some_and(|error| {
        matches!(
            error.constraint(),
            Some("customers_external_id" | "resellers_external_id")
        )
    })
}

fn valid_phone(phone: &str) -> Result<String, TenantError> {
    let phone = phone.trim();
    let digits = phone.chars().filter(char::is_ascii_digit).count();
    let known = phone
        .chars()
        .all(|c| c.is_ascii_digit() || "+-() ./".contains(c));
    if phone.is_empty() || (known && digits >= 5 && phone.len() <= 30) {
        return Ok(phone.to_owned());
    }
    Err(TenantError::Invalid {
        field: "contact_phone",
        message: "Enter a phone number of up to 30 characters.",
    })
}

/// Status of a tenant that is locked for a change.
struct Current {
    status: TenantStatus,
    /// Authority of whoever suspended or closed it.
    rank: Option<i16>,
    /// Also kept by a customer that was closed afterwards.
    reason: Option<SuspensionReason>,
}

impl Current {
    fn read(status: &str, rank: Option<i16>, reason: Option<&str>) -> Result<Self, TenantError> {
        Ok(Self {
            status: TenantStatus::parse(status)?,
            rank,
            reason: reason.map(SuspensionReason::parse).transpose()?,
        })
    }

    /// Whether `actor` may replace this status.
    fn may_change(&self, actor: &Identity) -> Result<(), TenantError> {
        if self.rank.is_some_and(|rank| rank > actor.authority()) {
            return Err(TenantError::Forbidden(
                "This was suspended or closed by someone above you. Ask them to change it.",
            ));
        }
        Ok(())
    }

    fn may_suspend(&self, actor: &Identity, next: SuspensionReason) -> Result<(), TenantError> {
        if self.status == TenantStatus::Closed {
            return Err(TenantError::Conflict("This is closed. Restore it first."));
        }
        self.may_change(actor)?;
        match self.reason.and_then(|reason| reason.stays(next)) {
            Some(why) => Err(TenantError::Conflict(why)),
            None => Ok(()),
        }
    }

    fn may_restore(&self, actor: &Identity) -> Result<(), TenantError> {
        self.may_change(actor)?;
        match self.reason.and_then(|reason| reason.needs_a_person(actor)) {
            Some(why) => Err(TenantError::Forbidden(why)),
            None => Ok(()),
        }
    }
}

/// Checks that a tenant named in a request exists inside the scope.
pub async fn resolve(tx: &mut ScopedTx, wanted: TenantRef) -> Result<Tenant, TenantError> {
    let scope = tx.scope().filter();
    match (wanted.kind, wanted.id) {
        (TenantKind::Platform, None) if scope.all => Ok(Tenant::Platform),
        (TenantKind::Platform, _) => Err(TenantError::NotFound),
        (_, None) => Err(TenantError::Invalid {
            field: "tenant",
            message: "The tenant ID is missing.",
        }),
        (TenantKind::Customer, Some(id)) => resolve_customer(tx, id).await.map(Tenant::Customer),
        (kind, Some(id)) => {
            let tenant = resolve_reseller(tx, id).await?;
            if tenant.kind() == kind {
                Ok(tenant)
            } else {
                Err(TenantError::NotFound)
            }
        }
    }
}

pub async fn resolve_customer(tx: &mut ScopedTx, id: Uuid) -> Result<CustomerId, TenantError> {
    let scope = tx.scope().filter();
    sqlx::query_scalar!(
        "SELECT c.id FROM customer.customers c
         WHERE c.id = $4 AND ($1 OR c.id = $3
             OR c.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                  WHERE ancestor_id = $2))",
        scope.all,
        scope.reseller,
        scope.customer,
        id
    )
    .fetch_optional(tx.conn())
    .await?
    .map(CustomerId::from_uuid)
    .ok_or(TenantError::NotFound)
}

/// A master or a reseller.
pub async fn resolve_reseller(tx: &mut ScopedTx, id: Uuid) -> Result<Tenant, TenantError> {
    let scope = tx.scope().filter();
    let kind = sqlx::query_scalar!(
        "SELECT r.kind FROM reseller.resellers r
         WHERE r.id = $3 AND ($1 OR r.id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                             WHERE ancestor_id = $2))",
        scope.all,
        scope.reseller,
        id
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(TenantError::NotFound)?;
    let id = ResellerId::from_uuid(id);
    match kind.as_str() {
        "master" => Ok(Tenant::Master(id)),
        "reseller" => Ok(Tenant::Reseller(id)),
        _ => Err(TenantError::Data("reseller kind")),
    }
}

/// Finds the reseller that something is put into and keeps it from being
/// closed until the transaction ends. The statement after the lock sees the
/// status that is valid now.
async fn lock_parent(tx: &mut ScopedTx, id: Uuid) -> Result<Tenant, TenantError> {
    sqlx::query!(
        "SELECT id FROM reseller.resellers WHERE id = $1 FOR SHARE",
        id
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(TenantError::NotFound)?;
    resolve_reseller(tx, id).await
}

/// New things go only below resellers that work, all the way up.
async fn active_parent(tx: &mut ScopedTx, id: Uuid) -> Result<Tenant, TenantError> {
    let tenant = lock_parent(tx, id).await?;
    let active = sqlx::query_scalar!(
        r#"SELECT identity.tenant_active($1, NULL) AS "active!""#,
        id
    )
    .fetch_one(tx.conn())
    .await?;
    if active {
        Ok(tenant)
    } else {
        Err(TenantError::Conflict(
            "This reseller is suspended or closed.",
        ))
    }
}

/// Something can be reopened only below a reseller that is not closed.
async fn open_parent(tx: &mut ScopedTx, id: Uuid) -> Result<(), TenantError> {
    // The parent may be above the caller's scope, but then the caller could not
    // be signed in if it were closed.
    let status = sqlx::query_scalar!(
        "SELECT status FROM reseller.resellers WHERE id = $1 FOR SHARE",
        id
    )
    .fetch_optional(tx.conn())
    .await?;
    if status.as_deref() == Some("closed") {
        return Err(TenantError::Conflict(
            "The reseller above is closed. Restore or change it first.",
        ));
    }
    Ok(())
}

/// What the billing crate, which depends on this one, does with a tenant. Runs
/// in the transaction of the change, in the system scope, with the tenant
/// locked. An error undoes the change.
#[async_trait::async_trait]
pub trait Billing: Send + Sync {
    /// Ends the subscription.
    async fn customer_closed(
        &self,
        conn: &mut PgConnection,
        customer: Uuid,
    ) -> Result<(), TenantError>;
    /// Before the customer is locked, in the scope of the caller: takes the locks that come before
    /// that one. `to` is its new reseller.
    async fn customer_moves(
        &self,
        conn: &mut PgConnection,
        customer: Uuid,
        to: Option<Uuid>,
    ) -> Result<(), TenantError>;
    /// The customer already belongs to its new reseller. An error keeps it where it was.
    async fn customer_moved(
        &self,
        conn: &mut PgConnection,
        customer: Uuid,
    ) -> Result<(), TenantError>;
    /// Refuses a reseller that still has money or debts.
    async fn reseller_closed(
        &self,
        conn: &mut PgConnection,
        reseller: Uuid,
    ) -> Result<(), TenantError>;
}

#[derive(Clone)]
pub struct Tenants {
    auth: Arc<Auth>,
    billing: Arc<dyn Billing>,
    elsewhere: bool,
}

impl Tenants {
    pub fn new(auth: Arc<Auth>, billing: Arc<dyn Billing>) -> Self {
        Self {
            auth,
            billing,
            elsewhere: false,
        }
    }

    /// Another portal sells, and closes with an API key whoever leaves.
    #[must_use]
    pub const fn sold_elsewhere(mut self) -> Self {
        self.elsewhere = true;
        self
    }

    /// Closing ends what was paid for, so a program does it only if it is the one that sells.
    fn may_close(&self, actor: &Identity) -> Result<(), TenantError> {
        if self.elsewhere || actor.session().is_some() {
            return Ok(());
        }
        Err(TenantError::Forbidden(
            "An API key can close this only if another portal sells and bills for the platform \
             (BILLING_ELSEWHERE=on).",
        ))
    }

    /// Who has this number, once storing it has failed. The transaction of that is over.
    async fn owner_of_external_id(
        &self,
        actor: &Identity,
        of: TenantKind,
        id: Option<&str>,
    ) -> Result<TenantError, TenantError> {
        let mut tx = self.auth.db().begin(actor.scope()).await?;
        let owner = with_external_id(&mut tx, of, id).await?;
        tx.commit().await?;
        // Free again in this moment.
        Ok(owner.map_or(
            TenantError::Conflict("Somebody else used this external ID just now. Try again."),
            TenantError::ExternalIdTaken,
        ))
    }

    async fn begin(&self, actor: &Identity, needs: Permission) -> Result<ScopedTx, TenantError> {
        actor.require(needs)?;
        Ok(self.auth.db().begin(actor.scope()).await?)
    }
}

/// A customer or, for any other kind, a reseller.
async fn with_external_id(
    tx: &mut ScopedTx,
    of: TenantKind,
    id: Option<&str>,
) -> Result<Option<Uuid>, sqlx::Error> {
    if of == TenantKind::Customer {
        sqlx::query_scalar!(
            "SELECT id FROM customer.customers WHERE external_id = $1",
            id
        )
        .fetch_optional(tx.conn())
        .await
    } else {
        sqlx::query_scalar!(
            "SELECT id FROM reseller.resellers WHERE external_id = $1",
            id
        )
        .fetch_optional(tx.conn())
        .await
    }
}

/// For a new tenant: its number, if nobody has it yet. Two at the same moment both get past
/// this; the index stops the second one.
async fn free_external_id(
    tx: &mut ScopedTx,
    actor: &Identity,
    of: TenantKind,
    id: Option<String>,
) -> Result<Option<String>, TenantError> {
    let Some(id) = id else { return Ok(None) };
    may_use_external_ids(actor)?;
    let id = valid_external_id(&id)?;
    match with_external_id(tx, of, Some(&id)).await? {
        Some(owner) => Err(TenantError::ExternalIdTaken(owner)),
        None => Ok(Some(id)),
    }
}

/// Everything an audit entry needs besides the action.
struct Entry<'a> {
    actor: &'a Identity,
    resource: (&'static str, Uuid),
    tenant: Tenant,
    client: &'a Client,
}

impl Entry<'_> {
    async fn record(
        &self,
        tx: &mut ScopedTx,
        action: resellermail_audit::Action,
        detail: serde_json::Value,
    ) -> Result<(), sqlx::Error> {
        resellermail_audit::record(
            tx.conn(),
            resellermail_audit::Event {
                action,
                actor: Some(self.actor.user_id),
                resource: self.resource,
                tenant: self.tenant,
                client: Some(self.client),
                detail,
            },
        )
        .await
    }
}

/// Converts the rows of a page.
fn page_of<R, T>(page: Page<R>) -> Result<Page<T>, TenantError>
where
    T: TryFrom<R, Error = TenantError>,
{
    Ok(Page {
        items: page
            .items
            .into_iter()
            .map(T::try_from)
            .collect::<Result<_, _>>()?,
        next: page.next,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_names_and_contacts() {
        assert_eq!(valid_name("  Acme  ").unwrap(), "Acme");
        assert!(valid_name(" ").is_err());
        assert!(valid_name("a\nb").is_err());
        assert!(valid_name(&"ä".repeat(201)).is_err());
        assert_eq!(valid_email(" ").unwrap(), "");
        assert_eq!(valid_email("A@Example.com").unwrap(), "a@example.com");
        assert!(valid_email("nonsense").is_err());
        assert_eq!(valid_phone("").unwrap(), "");
        assert_eq!(
            valid_phone("+91 (22) 1234-5678").unwrap(),
            "+91 (22) 1234-5678"
        );
        for bad in ["123", "call me", "+91<script>12345", &"1".repeat(31)] {
            assert!(valid_phone(bad).is_err(), "{bad}");
        }
    }
}
