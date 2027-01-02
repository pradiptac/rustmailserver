//! Plans, prices, subscriptions, wallets and invoices.
//!
//! The platform and masters sell to resellers, who prepay a wallet. The platform
//! also sells to its direct customers, who pay online. What a reseller takes
//! from its own customers happens outside.
//!
//! What a signed-in user does starts in the scope of that user, where
//! permission and ownership are checked. Only then the transaction continues in
//! the system scope ([`resellermail_rbac::ScopedTx::into_system`]), because
//! buying also charges resellers above the user.

pub mod charge;
pub mod credit_notes;
pub mod documents;
pub mod elsewhere;
pub mod emails;
pub mod files;
pub mod given;
pub mod gstin;
pub mod money;
pub mod orders;
pub mod period;
pub mod plans;
pub mod prices;
pub mod profiles;
pub mod quote;
pub mod renew;
pub mod requests;
pub mod settings;
pub mod statements;
pub mod subscriptions;
mod summaries;
pub mod tax;
pub mod tenants;
pub mod totals;
pub mod wallet;
pub mod wallets;
pub mod work;

use std::sync::Arc;

use resellermail_audit::Action;
use resellermail_auth::{Auth, AuthError};
use resellermail_core::{Client, Refusal};
use resellermail_rbac::{Identity, Permission, RbacError, ScopedTx, Tenant};
use resellermail_tenants::TenantError;
use sqlx::PgConnection;
use uuid::Uuid;

use charge::Buyer;

#[derive(Debug, thiserror::Error)]
pub enum BillingError {
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    Forbidden(&'static str),
    #[error("{0}")]
    Conflict(&'static str),
    /// A limit, with an error code of its own.
    #[error(transparent)]
    Limit(#[from] Refusal),
    #[error("{message}")]
    Invalid {
        field: &'static str,
        message: &'static str,
    },
    /// The buyer has no billing address. If it is above the user, only say that
    /// the seller has to complete something.
    #[error("the billing address is missing")]
    NoProfile(Buyer),
    /// Its seller does not offer this to the buyer. The same care applies.
    #[error("not for sale")]
    NoPrice(Buyer),
    /// Another portal sells, so nothing is ordered, priced or paid here.
    #[error("another portal sells and bills")]
    Elsewhere,
    /// The PDF file of a document.
    #[error("the file is not written yet")]
    NotWritten,
    #[error(transparent)]
    Rbac(#[from] RbacError),
    #[error(transparent)]
    Auth(#[from] AuthError),
    #[error(transparent)]
    Email(#[from] resellermail_notifications::QueueError),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("unexpected value in the database: {0}")]
    Data(&'static str),
}

/// For what others may not even see, although their role has the permission for
/// their own business.
pub(crate) fn only_platform(actor: &Identity) -> Result<(), BillingError> {
    if actor.tenant == Tenant::Platform {
        Ok(())
    } else {
        Err(BillingError::Forbidden("Only the platform can do this."))
    }
}

impl From<TenantError> for BillingError {
    fn from(error: TenantError) -> Self {
        match error {
            TenantError::NotFound => Self::NotFound,
            TenantError::Forbidden(message) => Self::Forbidden(message),
            TenantError::Conflict(message) => Self::Conflict(message),
            TenantError::Limit(refusal) => Self::Limit(refusal),
            TenantError::Moving(_) => Self::Conflict(
                "A domain of this customer is being moved to another server. Try again in an hour.",
            ),
            TenantError::Invalid { field, message } => Self::Invalid { field, message },
            TenantError::Rbac(error) => Self::Rbac(error),
            TenantError::Database(error) => Self::Database(error),
            // Only creating or changing a tenant ends like this.
            TenantError::ExternalIdTaken(_) => Self::Data("external ID of a tenant"),
            TenantError::Data(what) => Self::Data(what),
        }
    }
}

/// The same for a plan that does not exist and one that is not offered here.
pub(crate) const NOT_FOR_SALE: BillingError = BillingError::Invalid {
    field: "plan",
    message: "This plan is not for sale here with this interval and these further mailboxes.",
};

/// What signed-in users can see and do.
#[derive(Clone)]
pub struct Billing {
    auth: Arc<Auth>,
    online: bool,
    elsewhere: bool,
}

/// What another portal does must not change under our own billing, or the other way round.
pub(crate) const ONLY_ELSEWHERE: BillingError = BillingError::Conflict(
    "This is only possible with BILLING_ELSEWHERE=on: until then this platform bills itself.",
);

/// Asked after the permission, so whoever may not do it anyway hears only that.
pub(crate) fn sold_here(elsewhere: bool) -> Result<(), BillingError> {
    if elsewhere {
        Err(BillingError::Elsewhere)
    } else {
        Ok(())
    }
}

/// Said before somebody is asked for money that could not arrive.
pub const PAYMENT_IS_OFF: BillingError =
    BillingError::Conflict("Online payment is not set up on this platform.");

impl Billing {
    pub const fn new(auth: Arc<Auth>) -> Self {
        Self {
            auth,
            online: false,
            elsewhere: false,
        }
    }

    /// Lets direct customers order.
    #[must_use]
    pub const fn with_online_payment(mut self) -> Self {
        self.online = true;
        self
    }

    /// Another portal sells and bills: nothing can be ordered here, and plans can be given.
    #[must_use]
    pub const fn sold_elsewhere(mut self) -> Self {
        self.elsewhere = true;
        self
    }

    /// For what would order, price or cancel something. See [`sold_here`].
    async fn begin_sale(
        &self,
        actor: &Identity,
        needs: Permission,
    ) -> Result<ScopedTx, BillingError> {
        let tx = self.begin(actor, needs).await?;
        sold_here(self.elsewhere)?;
        Ok(tx)
    }

    /// For what only another portal decides. Asked after the tenant was found.
    pub(crate) fn require_elsewhere(&self) -> Result<(), BillingError> {
        self.elsewhere.then_some(()).ok_or(ONLY_ELSEWHERE)
    }

    fn require_online(&self) -> Result<(), BillingError> {
        self.online.then_some(()).ok_or(PAYMENT_IS_OFF)
    }

    async fn begin(&self, actor: &Identity, needs: Permission) -> Result<ScopedTx, BillingError> {
        actor.require(needs)?;
        Ok(self.auth.db().begin(actor.scope()).await?)
    }

    /// An audit entry of the user's own tenant, which nobody below it can read.
    async fn record(
        &self,
        conn: &mut PgConnection,
        actor: &Identity,
        action: Action,
        resource: (&'static str, Uuid),
        client: &Client,
        detail: serde_json::Value,
    ) -> Result<(), sqlx::Error> {
        let event = resellermail_audit::Event {
            action,
            actor: Some(actor.user_id),
            resource,
            tenant: actor.tenant,
            client: Some(client),
            detail,
        };
        resellermail_audit::record(conn, event).await
    }
}
