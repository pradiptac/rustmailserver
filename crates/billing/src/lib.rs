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
pub mod gstin;
pub mod money;
pub mod period;
pub mod prices;
pub mod profiles;
pub mod requests;
pub mod settings;
pub mod statements;
pub mod tax;
pub mod wallet;

use resellermail_auth::AuthError;
use resellermail_rbac::{Identity, RbacError, Tenant};
use resellermail_tenants::TenantError;

use charge::Buyer;

#[derive(Debug, thiserror::Error)]
pub enum BillingError {
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    Forbidden(&'static str),
    #[error("{0}")]
    Conflict(&'static str),
    #[error("{message}")]
    Invalid {
        field: &'static str,
        message: &'static str,
    },
    /// The buyer has no billing address. If it is above the user, only say that
    /// the seller has to complete something.
    #[error("the billing address is missing")]
    NoProfile(Buyer),
    #[error(transparent)]
    Rbac(#[from] RbacError),
    #[error(transparent)]
    Auth(#[from] AuthError),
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
            TenantError::Invalid { field, message } => Self::Invalid { field, message },
            TenantError::Rbac(error) => Self::Rbac(error),
            TenantError::Database(error) => Self::Database(error),
            TenantError::Data(what) => Self::Data(what),
        }
    }
}
