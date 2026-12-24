//! Moving domains from one mail server to another: planning, the workflow, and
//! what customers are told. The copying itself is behind
//! [`resellermail_mail_engine::Mover`].
//!
//! Only one thing decides where a domain lives: `mail.domains.mail_node_id`. The
//! workflow changes it in one transaction, after everything was compared.

mod change;
mod emails;
mod plan;
mod view;
mod work;

pub use plan::{Drain, Drained, Left, NewMove};
pub use view::{Compared, ItemKind, Move, MoveDetail, MoveFilter, MoveItemView, MoveStatus};
pub use work::{Pace, Worker};

use std::sync::Arc;

use resellermail_auth::Auth;
use resellermail_notifications::QueueError;
use resellermail_rbac::{Identity, Permission, RbacError, ScopedTx};

/// A move that keeps a domain closed for longer is cancelled.
pub(crate) const CLOSED_MINUTES: i32 = 60;
/// How long the copy at the source is kept.
pub(crate) const KEEP_DAYS: i32 = 7;
/// Without a sign of life for this long, a worker counts as stopped.
pub(crate) const SILENCE_SECONDS: f64 = 120.0;

#[derive(Debug, thiserror::Error)]
pub enum MoveError {
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    Conflict(String),
    #[error("{message}")]
    Invalid {
        field: &'static str,
        message: &'static str,
    },
    #[error(transparent)]
    Rbac(#[from] RbacError),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Queue(#[from] QueueError),
    #[error("unexpected value in the database: {0}")]
    Data(&'static str),
}

fn conflict(message: impl Into<String>) -> MoveError {
    MoveError::Conflict(message.into())
}

/// What administrators of the platform can see and do.
#[derive(Clone)]
pub struct Moves {
    auth: Arc<Auth>,
    /// Of the permanent names. Without one no domain can move.
    zone: Option<Arc<str>>,
}

impl Moves {
    pub fn new(auth: Arc<Auth>, zone: Option<&str>) -> Self {
        Self {
            auth,
            zone: zone.map(Into::into),
        }
    }

    async fn begin(&self, actor: &Identity, needs: Permission) -> Result<ScopedTx, MoveError> {
        actor.require(needs)?;
        Ok(self.auth.db().begin(actor.scope()).await?)
    }
}
