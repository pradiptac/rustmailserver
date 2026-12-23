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
pub mod emails;
pub mod money;
pub mod period;
pub mod prices;
pub mod quote;
pub mod renew;
pub mod requests;
pub mod subscriptions;
pub mod tax;
pub mod tenants;
pub mod wallet;
pub mod wallets;
pub mod work;

use resellermail_auth::AuthError;
use resellermail_rbac::RbacError;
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
    /// Its seller does not offer this to the buyer. The same care applies.
    #[error("not for sale")]
    NoPrice(Buyer),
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
