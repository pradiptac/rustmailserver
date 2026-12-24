use std::net::{Ipv4Addr, Ipv6Addr};

use resellermail_audit::{Action, Event};
use resellermail_core::{Client, MailNodeId};
use resellermail_rbac::{Identity, Permission, ScopedTx, Tenant};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{MailNode, NodeError, Nodes, health::STALE_SECONDS};

const MAX_REGION: usize = 100;

/// What an administrator uses a mail server for. A removed one is not shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = MailNodeStatus)]
pub enum NodeStatus {
    /// Found in the settings, and waits for a person.
    New,
    /// Takes new domains while there is room.
    Active,
    /// Takes none, and nobody is alarmed.
    Maintenance,
    /// Takes none, and its domains are to be moved away.
    Draining,
}

impl NodeStatus {
    const ALL: [Self; 4] = [Self::New, Self::Active, Self::Maintenance, Self::Draining];

    const fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Active => "active",
            Self::Maintenance => "maintenance",
            Self::Draining => "draining",
        }
    }

    pub(crate) fn parse(text: &str) -> Result<Self, NodeError> {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == text)
            .ok_or(NodeError::Data("mail node status"))
    }

    fn may_become(self, next: Self) -> bool {
        self == next
            || matches!(
                (self, next),
                (Self::New | Self::Maintenance, Self::Active)
                    | (Self::Active | Self::Draining, Self::Maintenance)
                    | (Self::Maintenance, Self::Draining)
            )
    }
}

/// Outer `None`: leave it as it is. Inner `None`: empty it.
#[derive(Clone, Debug, Default)]
pub struct NodeChange {
    pub region: Option<Option<String>>,
    pub ipv4: Option<Option<String>>,
    pub ipv6: Option<Option<String>>,
    pub max_domains: Option<Option<i32>>,
    pub max_mailboxes: Option<Option<i32>>,
    pub storage_bytes: Option<Option<i64>>,
    pub status: Option<NodeStatus>,
}

const fn invalid(field: &'static str, message: &'static str) -> NodeError {
    NodeError::Invalid { field, message }
}

fn region(text: &str) -> Result<String, NodeError> {
    let text = text.trim();
    if (1..=MAX_REGION).contains(&text.chars().count()) && !text.chars().any(char::is_control) {
        return Ok(text.to_owned());
    }
    Err(invalid("region", "Enter 1 to 100 characters."))
}

/// Whether others on the internet can reach it, as far as the address tells.
fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    let shared = a == 100 && (64..128).contains(&b);
    let reserved = a == 0 || a >= 240;
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_documentation()
        || shared
        || reserved)
}

/// 2000::/3 without the examples of documents.
fn public_v6(ip: Ipv6Addr) -> bool {
    let [a, b, ..] = ip.segments();
    a & 0xe000 == 0x2000 && !(a == 0x2001 && b == 0x0db8)
}

fn ipv4(text: &str, only_public: bool) -> Result<String, NodeError> {
    let ip: Ipv4Addr = text
        .trim()
        .parse()
        .map_err(|_| invalid("ipv4", "Enter an address like 198.51.100.7."))?;
    if only_public && !public_v4(ip) {
        return Err(invalid("ipv4", "Enter a public address."));
    }
    Ok(ip.to_string())
}

fn ipv6(text: &str, only_public: bool) -> Result<String, NodeError> {
    let ip: Ipv6Addr = text
        .trim()
        .parse()
        .map_err(|_| invalid("ipv6", "Enter an address like 2001:db8::7."))?;
    if only_public && !public_v6(ip) {
        return Err(invalid("ipv6", "Enter a public address."));
    }
    Ok(ip.to_string())
}

/// Puts a new value in place, and remembers it for the audit entry.
fn put<T: PartialEq + Serialize>(
    place: &mut T,
    new: Option<T>,
    name: &str,
    detail: &mut Map<String, Value>,
) {
    if let Some(new) = new.filter(|new| *new != *place) {
        detail.insert(name.to_owned(), json!(new));
        *place = new;
    }
}

async fn record(
    tx: &mut ScopedTx,
    actor: &Identity,
    action: Action,
    id: MailNodeId,
    client: &Client,
    detail: Value,
) -> Result<(), sqlx::Error> {
    let event = Event {
        action,
        actor: Some(actor.user_id),
        resource: ("mail_node", id.as_uuid()),
        tenant: Tenant::Platform,
        client: Some(client),
        detail,
    };
    resellermail_audit::record(tx.conn(), event).await
}

impl Nodes {
    /// Locks the server until the end, also for whoever chooses one for a domain.
    async fn target(&self, tx: &mut ScopedTx, id: MailNodeId) -> Result<MailNode, NodeError> {
        let scope = tx.scope().filter();
        sqlx::query_scalar!(
            "SELECT id FROM infrastructure.mail_nodes
         WHERE $1 AND id = $2 AND status <> 'removed' FOR UPDATE",
            scope.all,
            id.as_uuid()
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(NodeError::NotFound)?;
        let node = self.select(tx, Some(id.as_uuid())).await?.pop();
        node.ok_or(NodeError::NotFound)
    }

    /// Describes a server and says what it is used for.
    pub async fn change(
        &self,
        actor: &Identity,
        id: MailNodeId,
        change: NodeChange,
        client: &Client,
    ) -> Result<MailNode, NodeError> {
        let mut tx = self.begin(actor, Permission::MailNodesManage).await?;
        let mut node = self.target(&mut tx, id).await?;
        let only_public = self.only_public;
        let region = change
            .region
            .map(|new| new.as_deref().map(region).transpose());
        let ipv4 = change
            .ipv4
            .map(|new| new.map(|text| ipv4(&text, only_public)).transpose());
        let ipv6 = change
            .ipv6
            .map(|new| new.map(|text| ipv6(&text, only_public)).transpose());
        for (field, limit) in [
            ("max_domains", change.max_domains),
            ("max_mailboxes", change.max_mailboxes),
        ] {
            if limit.flatten().is_some_and(|limit| limit < 0) {
                return Err(invalid(field, "Enter 0 or more."));
            }
        }
        if change.storage_bytes.flatten().is_some_and(|size| size <= 0) {
            return Err(invalid("storage_bytes", "Enter more than 0."));
        }
        if let Some(next) = change.status
            && !node.status.may_become(next)
        {
            return Err(NodeError::Conflict(match node.status {
                NodeStatus::New => "A new server can only become active.",
                _ if next == NodeStatus::New => "A server that was in use is never new again.",
                _ => "Put this server into maintenance first.",
            }));
        }
        let had_address = node.ipv4.is_some() || node.ipv6.is_some();
        let mut detail = Map::new();
        put(&mut node.region, region.transpose()?, "region", &mut detail);
        put(&mut node.ipv4, ipv4.transpose()?, "ipv4", &mut detail);
        put(&mut node.ipv6, ipv6.transpose()?, "ipv6", &mut detail);
        let domains = &mut node.max_domains;
        put(domains, change.max_domains, "max_domains", &mut detail);
        let mailboxes = &mut node.max_mailboxes;
        put(
            mailboxes,
            change.max_mailboxes,
            "max_mailboxes",
            &mut detail,
        );
        let storage = &mut node.storage_bytes;
        put(storage, change.storage_bytes, "storage_bytes", &mut detail);
        put(&mut node.status, change.status, "status", &mut detail);
        if had_address && node.ipv4.is_none() && node.ipv6.is_none() && node.domains > 0 {
            return Err(NodeError::Conflict(
                "There are domains on this server, and their DNS entries need an address. Enter \
                 another one, or move the domains away first.",
            ));
        }
        if detail.is_empty() {
            return Ok(node);
        }
        sqlx::query!(
            "UPDATE infrastructure.mail_nodes
             SET region = $2, ipv4 = $3::text::inet, ipv6 = $4::text::inet, max_domains = $5,
                 max_mailboxes = $6, storage_bytes = $7, status = $8, updated_at = now()
             WHERE id = $1",
            id.as_uuid(),
            node.region,
            node.ipv4,
            node.ipv6,
            node.max_domains,
            node.max_mailboxes,
            node.storage_bytes,
            node.status.as_str()
        )
        .execute(tx.conn())
        .await?;
        detail.insert("name".into(), json!(node.name));
        let action = Action::MailNodeChanged;
        record(&mut tx, actor, action, id, client, detail.into()).await?;
        // Again, because a limit decides whether there is room.
        let node = self.select(&mut tx, Some(id.as_uuid())).await?.pop();
        tx.commit().await?;
        node.ok_or(NodeError::NotFound)
    }

    /// Ends the use of a server for good. Its row stays as history, and its name
    /// cannot be used again.
    pub async fn remove(
        &self,
        actor: &Identity,
        id: MailNodeId,
        client: &Client,
    ) -> Result<(), NodeError> {
        let mut tx = self.begin(actor, Permission::MailNodesManage).await?;
        let node = self.target(&mut tx, id).await?;
        if !matches!(node.status, NodeStatus::New | NodeStatus::Draining) {
            return Err(NodeError::Conflict(
                "Set this server to draining first, and move its domains away.",
            ));
        }
        if node.domains > 0 {
            return Err(NodeError::Conflict(
                "There are still domains on this server. Move them away first.",
            ));
        }
        let state = sqlx::query!(
            r#"SELECT
                 EXISTS (SELECT FROM infrastructure.mail_moves
                         WHERE (status NOT IN ('finished', 'cancelled')
                                OR status = 'cancelled' AND clean_at IS NOT NULL)
                           AND $1 IN (source_node_id, target_node_id)) AS "moves!",
                 (SELECT queue_length FROM (
                      SELECT checked_at, queue_length FROM monitoring.mail_node_checks
                      WHERE mail_node_id = $1 ORDER BY checked_at DESC LIMIT 1) c
                  WHERE c.checked_at > now() - make_interval(secs => $2)) AS waiting"#,
            id.as_uuid(),
            STALE_SECONDS
        )
        .fetch_one(tx.conn())
        .await?;
        if state.moves {
            return Err(NodeError::Conflict(
                "A move of a domain from or to this server is not finished. The old copy is \
                 deleted some days after the move, and that of a cancelled move when the move \
                 worker runs next.",
            ));
        }
        // Mail to other servers can wait here long after the mailboxes are gone. A new
        // server never had any.
        match state.waiting {
            _ if node.status == NodeStatus::New => {}
            Some(0) => {}
            Some(_) => {
                return Err(NodeError::Conflict(
                    "Mail is still waiting in the queue of this server. Wait until it is \
                     delivered, or remove it from the queue.",
                ));
            }
            None => {
                return Err(NodeError::Conflict(
                    "The last check of this server failed or is too old, so nobody knows whether \
                     mail is still waiting there. It has to answer before it can be removed.",
                ));
            }
        }
        sqlx::query!(
            "UPDATE infrastructure.mail_nodes
             SET status = 'removed', removed_at = now(), updated_at = now() WHERE id = $1",
            id.as_uuid()
        )
        .execute(tx.conn())
        .await?;
        let detail = json!({"name": node.name});
        record(&mut tx, actor, Action::MailNodeRemoved, id, client, detail).await?;
        tx.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn production_takes_only_public_addresses() {
        for (text, public) in [
            ("9.9.9.9", true),
            ("10.0.0.1", false),
            ("172.16.0.1", false),
            ("192.168.1.1", false),
            ("127.0.0.1", false),
            ("169.254.1.1", false),
            ("100.64.0.1", false),
            ("100.128.0.1", true),
            ("0.0.0.0", false),
            ("224.0.0.1", false),
            ("255.255.255.255", false),
            ("203.0.113.7", false),
        ] {
            assert_eq!(ipv4(text, true).is_ok(), public, "{text}");
            assert!(ipv4(text, false).is_ok(), "{text}");
        }
        for (text, public) in [
            ("2606:4700::1111", true),
            ("::1", false),
            ("::", false),
            ("::ffff:10.0.0.1", false),
            ("fe80::1", false),
            ("fd00::1", false),
            ("2001:db8::7", false),
        ] {
            assert_eq!(ipv6(text, true).is_ok(), public, "{text}");
            assert!(ipv6(text, false).is_ok(), "{text}");
        }
    }
}
