//! Roles, permissions and tenant scopes.
//!
//! Handlers cannot build a [`Scope`]: it comes from an [`Identity`], which is
//! read from the session or API key in the database. Repositories take a [`ScopedTx`], so
//! a query without a scope does not compile.

mod db;
mod identity;
mod role;
mod support;
mod whom;

pub use db::{Db, Scope, ScopeFilter, ScopedTx, SystemTx};
pub use identity::{Access, Credential, Identity, Stage, mfa_required};
pub use role::{ForSupport, Permission, Role, Tenant, TenantKind};
pub use whom::whom_to_ask;

#[derive(Debug, thiserror::Error)]
pub enum RbacError {
    #[error("permission {} is missing", .0.as_str())]
    MissingPermission(Permission),
    /// The person or key is right, but the company does not allow this place.
    #[error("the company does not allow this network")]
    NetworkNotAllowed {
        /// Whoever sells to the company, with the contact. See [`whom_to_ask`].
        ask: String,
    },
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("unexpected value in the database: {0}")]
    Data(&'static str),
}
