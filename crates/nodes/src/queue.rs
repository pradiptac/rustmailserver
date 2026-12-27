use resellermail_audit::{Action, Event};
use resellermail_core::{Client, MailNodeId};
use resellermail_mail_engine::{self as engine, MailError, MailQueue, QueuedMessageId};
use resellermail_rbac::{Identity, Permission, Tenant};
use serde::Serialize;
use serde_json::json;
use time::OffsetDateTime;

use crate::{Failure, NodeError, Nodes, within};

/// Longest address that SMTP allows.
const MAX_ADDRESS: usize = 254;

pub struct QueueFilter {
    /// Part of the sender or of a recipient.
    pub address: Option<String>,
    pub limit: i64,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailQueue)]
pub struct Queue {
    pub messages: Vec<QueuedMessage>,
    /// Number of all matching messages.
    pub total: u64,
    /// False if the queue was too long to search as a whole. There may then be
    /// further matches; the domain in `address` narrows the search.
    pub complete: bool,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct QueuedMessage {
    pub id: String,
    /// `<>` for bounces and other automatic messages.
    pub sender: String,
    /// Bytes.
    pub size: u64,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub next_attempt_at: Option<OffsetDateTime>,
    pub recipients: Vec<QueuedRecipient>,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct QueuedRecipient {
    pub address: String,
    pub status: DeliveryStatus,
    pub attempts: u64,
    /// Answer of the other server, or the reason why none was reached.
    pub last_error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum DeliveryStatus {
    Waiting,
    /// Failed and will be tried again.
    Delayed,
    Delivered,
    Failed,
}

impl From<engine::QueuePage> for Queue {
    fn from(page: engine::QueuePage) -> Self {
        Self {
            messages: page.messages.into_iter().map(Into::into).collect(),
            total: page.total,
            complete: page.complete,
        }
    }
}

impl From<engine::QueuedMessage> for QueuedMessage {
    fn from(message: engine::QueuedMessage) -> Self {
        Self {
            id: message.id.as_str().to_owned(),
            sender: message.sender,
            size: message.size,
            created_at: message.created_at,
            next_attempt_at: message.next_attempt_at,
            recipients: message
                .recipients
                .into_iter()
                .map(|recipient| QueuedRecipient {
                    address: recipient.address,
                    status: match recipient.status {
                        engine::DeliveryStatus::Waiting => DeliveryStatus::Waiting,
                        engine::DeliveryStatus::Delayed => DeliveryStatus::Delayed,
                        engine::DeliveryStatus::Delivered => DeliveryStatus::Delivered,
                        engine::DeliveryStatus::Failed => DeliveryStatus::Failed,
                    },
                    attempts: recipient.attempts,
                    last_error: recipient.last_error,
                })
                .collect(),
        }
    }
}

fn valid_address(text: &str) -> Result<Option<&str>, NodeError> {
    let text = text.trim();
    if text.chars().count() > MAX_ADDRESS || text.chars().any(char::is_control) {
        return Err(NodeError::Invalid {
            field: "address",
            message: "Enter up to 254 characters of an address.",
        });
    }
    Ok(Some(text).filter(|text| !text.is_empty()))
}

/// Who asked for something, for the audit trail.
struct Request<'a> {
    actor: &'a Identity,
    node: MailNodeId,
    client: &'a Client,
}

impl Nodes {
    /// Writes and commits the audit entry and returns the server's name and its queue. There is
    /// no other way to a queue, so nothing happens without an entry.
    async fn announce(
        &self,
        request: &Request<'_>,
        action: Action,
        detail: serde_json::Value,
    ) -> Result<(String, &dyn MailQueue), NodeError> {
        let mut tx = self
            .begin(request.actor, Permission::MailQueueManage)
            .await?;
        let scope = tx.scope().filter();
        let name = sqlx::query_scalar!(
            "SELECT name FROM infrastructure.mail_nodes WHERE $1 AND id = $2
                 AND status <> 'removed'",
            scope.all,
            request.node.as_uuid(),
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(NodeError::NotFound)?;
        // A node that was removed keeps its row.
        let queue = self.queues.get(&name).ok_or(NodeError::Conflict(
            "The queue of this mail server cannot be reached from here.",
        ))?;
        resellermail_audit::record(
            tx.conn(),
            Event {
                action,
                actor: Some(request.actor.user_id),
                resource: ("mail_node", request.node.as_uuid()),
                tenant: Tenant::Platform,
                client: Some(request.client),
                detail,
            },
        )
        .await?;
        tx.commit().await?;
        Ok((name, &**queue))
    }

    pub async fn queue(
        &self,
        actor: &Identity,
        node: MailNodeId,
        filter: QueueFilter,
        client: &Client,
    ) -> Result<Queue, NodeError> {
        actor.require(Permission::MailQueueManage)?;
        let address = filter
            .address
            .as_deref()
            .map(valid_address)
            .transpose()?
            .flatten();
        let limit = u32::try_from(filter.limit).map_err(|_| NodeError::Invalid {
            field: "limit",
            message: "Must be a positive number.",
        })?;
        let request = Request {
            actor,
            node,
            client,
        };
        // The address itself is personal data and stays out of the log.
        let detail = json!({"filtered": address.is_some()});
        let (_, queue) = self
            .announce(&request, Action::MailQueueViewed, detail)
            .await?;
        let page = within(self.timeout, queue.queued_messages(address, limit)).await?;
        Ok(page.into())
    }

    /// Moves the next delivery attempt to now.
    pub async fn retry(
        &self,
        actor: &Identity,
        node: MailNodeId,
        message: &str,
        client: &Client,
    ) -> Result<(), NodeError> {
        actor.require(Permission::MailQueueManage)?;
        let message = QueuedMessageId::parse(message).ok_or(NodeError::NotFound)?;
        let request = Request {
            actor,
            node,
            client,
        };
        let detail = json!({"message": message.as_str()});
        let (_, queue) = self
            .announce(&request, Action::MailQueueRetryRequested, detail)
            .await?;
        let result = within(self.timeout, queue.retry_message(&message)).await;
        self.report(&request, "retry", &message, result).await
    }

    /// Removes a message for good.
    pub async fn cancel(
        &self,
        actor: &Identity,
        node: MailNodeId,
        message: &str,
        client: &Client,
    ) -> Result<(), NodeError> {
        actor.require(Permission::MailQueueManage)?;
        let message = QueuedMessageId::parse(message).ok_or(NodeError::NotFound)?;
        let request = Request {
            actor,
            node,
            client,
        };
        let detail = json!({"message": message.as_str()});
        let (name, queue) = self
            .announce(&request, Action::MailQueueCancelRequested, detail)
            .await?;
        // The mail server does not report it.
        let ids = std::slice::from_ref(&message);
        let left = resellermail_mail_log::cancelling(&self.db, &name, ids, None).await;
        let result = within(self.timeout, queue.cancel_message(&message)).await;
        match &result {
            Ok(()) => resellermail_mail_log::cancelled(&self.db, &name, ids).await,
            // Taken out by an attempt before this one, which had no answer.
            Err(MailError::NotFound) if !left.is_empty() => {
                resellermail_mail_log::cancelled(&self.db, &name, ids).await;
            }
            Err(MailError::NotFound | MailError::Busy) => {
                resellermail_mail_log::not_cancelled(&self.db, &name, ids).await;
            }
            // Perhaps it was done.
            Err(_) => {}
        }
        self.report(&request, "cancel", &message, result).await
    }

    /// Adds a second entry when the mail server did not do what the first says.
    async fn report(
        &self,
        request: &Request<'_>,
        what: &'static str,
        message: &QueuedMessageId,
        result: Result<(), MailError>,
    ) -> Result<(), NodeError> {
        let Err(error) = result else { return Ok(()) };
        let detail = json!({
            "request": what,
            "message": message.as_str(),
            "error": Failure::from(&error).as_str(),
        });
        if let Err(audit) = self
            .announce(request, Action::MailQueueRequestFailed, detail)
            .await
        {
            // The caller still learns why the request itself failed.
            tracing::error!(error = %audit, "cannot record a failed mail queue request");
        }
        Err(error.into())
    }
}

#[cfg(test)]
mod tests {
    use super::valid_address;

    #[test]
    fn checks_the_address_filter() {
        assert_eq!(valid_address(" A@b ").unwrap(), Some("A@b"));
        assert_eq!(valid_address("  ").unwrap(), None);
        assert!(valid_address(&"ä".repeat(254)).is_ok());
        assert!(valid_address(&"a".repeat(255)).is_err());
        assert!(valid_address("a\r\nb").is_err());
    }
}
