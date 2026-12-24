//! Short-lived keys with the smallest rights, made by the permanent one.

use std::{collections::BTreeMap, sync::Arc};

use secrecy::SecretString;
use serde::Deserialize;
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::sync::Mutex;
use uuid::Uuid;

use super::{Node, StalwartMover};
use crate::{MailError, client::JmapClient};

/// Begins the description of every key that is made for a move, and of no other.
const MOVE: &str = "ResellerMail move ";
/// The same for lost mail. A move worker that starts destroys the other ones only.
const LOST_MAIL: &str = "ResellerMail lost mail ";

fn is_ours(description: &str) -> bool {
    [MOVE, LOST_MAIL]
        .iter()
        .any(|start| description.starts_with(start))
}

/// How long a key works, and when it is replaced before its end: no method of a
/// mover takes longer than that.
const LIFETIME: Duration = Duration::minutes(60);
const RESERVE: Duration = Duration::minutes(15);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Purpose {
    /// Reads mailboxes at the source.
    Read,
    /// Reads and writes mailboxes at the target.
    Write,
    /// Reads password hashes and signing keys, for seconds.
    Reveal,
    /// The redirection, and what waits in the queue.
    Route,
    /// Reads messages in the copy of a server from the backup.
    Look,
    /// Reads messages and adds more. Cannot change or delete any.
    Add,
}

const READ: &[&str] = &[
    "authenticate",
    "impersonate",
    "unlimitedRequests",
    "jmapMailboxGet",
    "jmapEmailGet",
    "jmapEmailQuery",
    "jmapBlobGet",
    "jmapAddressBookGet",
    "jmapContactCardGet",
    "jmapContactCardQuery",
    "jmapCalendarGet",
    "jmapCalendarEventGet",
    "jmapCalendarEventQuery",
    "jmapFileNodeGet",
    "jmapFileNodeQuery",
    "jmapIdentityGet",
    "jmapSieveScriptGet",
    "jmapVacationResponseGet",
    "sysMailRuleGet",
    "sysBlockedSenderGet",
    "sysSafeSenderGet",
    "sysCalendarSettingsGet",
    "sysAccountSettingsGet",
    "sysPublicKeyGet",
    "sysMaskedEmailGet",
];

/// Besides [`READ`].
const WRITE: &[&str] = &[
    "unlimitedUploads",
    "jmapMailboxCreate",
    "jmapMailboxUpdate",
    "jmapMailboxDestroy",
    "jmapEmailImport",
    "jmapEmailUpdate",
    "jmapEmailDestroy",
    "jmapAddressBookCreate",
    "jmapAddressBookUpdate",
    "jmapAddressBookDestroy",
    "jmapContactCardCreate",
    "jmapContactCardDestroy",
    "jmapCalendarCreate",
    "jmapCalendarUpdate",
    "jmapCalendarDestroy",
    "jmapCalendarEventCreate",
    "jmapCalendarEventDestroy",
    "jmapFileNodeCreate",
    "jmapFileNodeUpdate",
    "jmapFileNodeDestroy",
    "jmapIdentityCreate",
    "jmapIdentityDestroy",
    "jmapSieveScriptCreate",
    "jmapSieveScriptDestroy",
    "jmapVacationResponseUpdate",
    "sysMailRuleCreate",
    "sysMailRuleDestroy",
    "sysBlockedSenderCreate",
    "sysBlockedSenderDestroy",
    "sysSafeSenderCreate",
    "sysSafeSenderDestroy",
    "sysCalendarSettingsUpdate",
    "sysAccountSettingsUpdate",
    "sysPublicKeyCreate",
];

const REVEAL: &[&str] = &[
    "authenticate",
    "sysSystemSettingsUpdate",
    "sysActionCreate",
    "actionReloadSettings",
    "sysAccountGet",
    "sysDkimSignatureGet",
    "sysDkimSignatureQuery",
];

const ROUTE: &[&str] = &[
    "authenticate",
    "sysActionCreate",
    "actionReloadLookupStores",
    "sysMemoryLookupKeyValueGet",
    "sysMemoryLookupKeyValueQuery",
    "sysMemoryLookupKeyValueCreate",
    "sysMemoryLookupKeyValueDestroy",
    "sysMtaRouteGet",
    "sysMtaOutboundStrategyGet",
    "sysMtaStageRcptGet",
    "sysQueuedMessageGet",
    "sysQueuedMessageQuery",
];

const LOOK: &[&str] = &[
    "authenticate",
    "impersonate",
    "unlimitedRequests",
    "jmapMailboxGet",
    "jmapEmailGet",
    "jmapEmailQuery",
    "jmapBlobGet",
];

/// Besides [`LOOK`].
const ADD: &[&str] = &[
    "unlimitedUploads",
    "jmapMailboxCreate",
    "jmapEmailImport",
    "sysAccountSettingsGet",
];

impl Purpose {
    pub fn permissions(self) -> BTreeMap<&'static str, bool> {
        let lists: &[&[&str]] = match self {
            Self::Read => &[READ],
            Self::Write => &[READ, WRITE],
            Self::Reveal => &[REVEAL],
            Self::Route => &[ROUTE],
            Self::Look => &[LOOK],
            Self::Add => &[LOOK, ADD],
        };
        let names = lists.iter().copied().flatten();
        names.map(|name| (*name, true)).collect()
    }
}

pub(super) struct ShortKey {
    node: String,
    purpose: Purpose,
    expires_at: OffsetDateTime,
    pub description: String,
    pub client: Arc<JmapClient>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Keys {
    account_id: String,
    list: Vec<RawKey>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawKey {
    id: String,
    description: String,
    #[serde(default, with = "time::serde::rfc3339::option")]
    expires_at: Option<OffsetDateTime>,
    #[serde(default)]
    allowed_ips: Value,
}

impl Node {
    async fn keys(&self) -> Result<Keys, MailError> {
        self.permanent
            .call("x:ApiKey/get", json!({"ids": null}))
            .await
    }

    /// The account of the permanent key.
    pub(super) async fn own_account(&self) -> Result<String, MailError> {
        self.keys().await.map(|keys| keys.account_id)
    }

    /// Whether this server knows a key with this description.
    pub(super) async fn has_key(&self, description: &str) -> Result<bool, MailError> {
        let keys = self.keys().await?;
        Ok(keys.list.iter().any(|key| key.description == description))
    }

    /// The server uses the IDs of keys again, so keys are only known by their
    /// description.
    async fn destroy_keys(&self, which: impl Fn(&RawKey) -> bool) -> Result<(), MailError> {
        let keys = self.keys().await?;
        let ours = keys
            .list
            .iter()
            .filter(|key| is_ours(&key.description) && which(key));
        let ids: Vec<&str> = ours.map(|key| key.id.as_str()).collect();
        if ids.is_empty() {
            return Ok(());
        }
        let arguments = json!({"destroy": ids});
        let done = self
            .permanent
            .change("x:ApiKey", &keys.account_id, arguments)
            .await?;
        match done.not_destroyed.into_values().next() {
            Some(refused) if refused.kind != "notFound" => Err(refused.into()),
            _ => Ok(()),
        }
    }

    pub(super) async fn destroy_move_keys(&self) -> Result<(), MailError> {
        self.destroy_keys(|key| key.description.starts_with(MOVE))
            .await
    }

    /// Those of a search for lost mail that was killed.
    pub(super) async fn destroy_lost_mail_keys(&self) -> Result<(), MailError> {
        self.destroy_keys(|key| key.description.starts_with(LOST_MAIL))
            .await
    }

    pub(super) async fn destroy_key(&self, description: &str) -> Result<(), MailError> {
        self.destroy_keys(|key| key.description == description)
            .await
    }

    pub(super) async fn create_key(
        &self,
        tag: &str,
        purpose: Purpose,
    ) -> Result<ShortKey, MailError> {
        let keys = self.keys().await?;
        // A restriction of the permanent key is not inherited. With several keys the
        // server does not say which one is ours: a key without the restriction must
        // never be made, so they have to agree.
        let mut restrictions = keys
            .list
            .iter()
            .filter(|key| !is_ours(&key.description))
            .map(|key| match &key.allowed_ips {
                Value::Null => json!({}),
                some => some.clone(),
            });
        let allowed_ips = restrictions.next().unwrap_or_else(|| json!({}));
        if restrictions.any(|other| other != allowed_ips) {
            return Err(MailError::Conflict(
                "the account for moves has permanent keys with different addresses".into(),
            ));
        }
        let start = match purpose {
            Purpose::Look | Purpose::Add => LOST_MAIL,
            _ => MOVE,
        };
        let description = format!("{start}{tag} {}", Uuid::new_v4().simple());
        let expires_at = OffsetDateTime::now_utc() + LIFETIME;
        let until = expires_at
            .replace_nanosecond(0)
            .unwrap_or(expires_at)
            .format(&Rfc3339)
            .map_err(|_| MailError::Protocol("cannot format a time".into()))?;
        let create = || {
            let key = json!({
                "description": description,
                "expiresAt": until,
                "allowedIps": allowed_ips,
                "permissions": {"@type": "Replace", "permissions": purpose.permissions()},
            });
            self.permanent.change(
                "x:ApiKey",
                &keys.account_id,
                json!({"create": {"new": key}}),
            )
        };
        let mut done = create().await?;
        if done.not_created.values().any(|e| e.kind == "overQuota") {
            // Keys that have ended still count.
            let now = OffsetDateTime::now_utc();
            self.destroy_keys(|key| key.expires_at.is_some_and(|end| end < now))
                .await?;
            done = create().await?;
        }
        if let Some(refused) = done.not_created.remove("new") {
            return Err(match refused.kind.as_str() {
                "overQuota" => MailError::Busy,
                _ => refused.into(),
            });
        }
        #[derive(Deserialize)]
        struct Created {
            secret: SecretString,
        }
        let created: Created = done
            .created
            .remove("new")
            .and_then(|created| serde_json::from_value(created).ok())
            .ok_or_else(|| MailError::Protocol("a key without its secret".into()))?;
        let ca = self.ca_certificate.as_deref();
        Ok(ShortKey {
            node: self.name.clone(),
            purpose,
            expires_at,
            description,
            client: Arc::new(JmapClient::for_content(&self.base_url, created.secret, ca)?),
        })
    }
}

/// The short-lived keys of one job.
pub(super) struct ShortKeys {
    /// In the names of all of them.
    pub tag: String,
    keys: Mutex<Vec<ShortKey>>,
}

impl ShortKeys {
    pub fn new() -> Self {
        Self {
            tag: Uuid::new_v4().simple().to_string(),
            keys: Mutex::default(),
        }
    }

    pub async fn client(
        &self,
        node: &Node,
        purpose: Purpose,
    ) -> Result<Arc<JmapClient>, MailError> {
        let mut keys = self.keys.lock().await;
        let known = keys
            .iter()
            .position(|key| key.node == node.name && key.purpose == purpose);
        if let Some(index) = known {
            if keys[index].expires_at - OffsetDateTime::now_utc() > RESERVE {
                return Ok(keys[index].client.clone());
            }
            node.destroy_key(&keys[index].description).await?;
            keys.remove(index);
        }
        let key = node.create_key(&self.tag, purpose).await?;
        let client = key.client.clone();
        keys.push(key);
        Ok(client)
    }

    pub async fn end(&self, nodes: [&Node; 2]) -> Result<(), MailError> {
        self.keys.lock().await.clear();
        // By the tag: a key also exists if the answer to its creation was lost.
        let ours = [MOVE, LOST_MAIL].map(|start| format!("{start}{} ", self.tag));
        let mut result = Ok(());
        for node in nodes {
            let which = |key: &RawKey| ours.iter().any(|start| key.description.starts_with(start));
            result = result.and(node.destroy_keys(which).await);
        }
        result
    }
}

impl StalwartMover {
    pub(super) async fn client(
        &self,
        node: &Node,
        purpose: Purpose,
    ) -> Result<Arc<JmapClient>, MailError> {
        self.keys.client(node, purpose).await
    }

    /// Two names in the settings for one server would make the source its own
    /// target, and the end of the move would delete everything.
    pub(super) async fn check_servers_differ(&self) -> Result<(), MailError> {
        let same = || MailError::Conflict("both names belong to one mail server".into());
        if self.source.name == self.target.name {
            return Err(same());
        }
        self.client(&self.source, Purpose::Read).await?;
        let keys = self.keys.keys.lock().await;
        for key in keys.iter() {
            if self.target.has_key(&key.description).await? {
                return Err(same());
            }
        }
        Ok(())
    }

    pub(super) async fn end_keys(&self) -> Result<(), MailError> {
        self.keys.end([&self.source, &self.target]).await
    }
}
