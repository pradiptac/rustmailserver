//! Mail servers: their health and the messages waiting on them.
//!
//! The monitoring worker registers the nodes from its settings and stores the
//! result of regular checks. State is never stored; it follows from the latest
//! checks, so a worker that stopped cannot leave a node looking healthy.

mod health;
mod manage;
mod placement;
mod queue;
mod route;

use std::{collections::BTreeMap, future::Future, sync::Arc, time::Duration};

pub use health::{CHECK_INTERVAL, Failure, LastCheck, MailNode, Node, NodeState, check, clean_up};
pub use manage::{NodeChange, NodeStatus};
pub use placement::choose_node;
pub use queue::{DeliveryStatus, Queue, QueueFilter, QueuedMessage, QueuedRecipient};
pub use route::servers_of_domains;

use resellermail_mail_engine::{MailError, MailQueue};
use resellermail_rbac::{Db, Identity, Permission, RbacError, ScopedTx};

#[derive(Debug, thiserror::Error)]
pub enum NodeError {
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    Conflict(&'static str),
    #[error("{message}")]
    Invalid {
        field: &'static str,
        message: &'static str,
    },
    #[error(transparent)]
    Rbac(#[from] RbacError),
    #[error(transparent)]
    Mail(#[from] MailError),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("unexpected value in the database: {0}")]
    Data(&'static str),
}

/// The queue of each node, by the name of the node.
pub type Queues = BTreeMap<String, Arc<dyn MailQueue>>;

/// What signed-in users can see and do.
#[derive(Clone)]
pub struct Nodes {
    db: Db,
    queues: Arc<Queues>,
    timeout: Duration,
    only_public: bool,
}

impl Nodes {
    /// `timeout` limits each call to the mail server.
    pub fn new(db: Db, queues: Queues, timeout: Duration) -> Self {
        Self {
            db,
            queues: Arc::new(queues),
            timeout,
            only_public: false,
        }
    }

    /// Refuses addresses of private networks for mail servers.
    #[must_use]
    pub const fn with_public_addresses_only(mut self) -> Self {
        self.only_public = true;
        self
    }

    async fn begin(&self, actor: &Identity, needs: Permission) -> Result<ScopedTx, NodeError> {
        actor.require(needs)?;
        Ok(self.db.begin(actor.scope()).await?)
    }
}

/// A server that does not answer in time counts as unavailable.
async fn within<T>(
    limit: Duration,
    call: impl Future<Output = Result<T, MailError>>,
) -> Result<T, MailError> {
    tokio::time::timeout(limit, call)
        .await
        .unwrap_or_else(|_| Err(MailError::Unavailable(format!("no answer in {limit:?}"))))
}
