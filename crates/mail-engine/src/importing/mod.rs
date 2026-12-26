//! [`Importer`] for Stalwart, with one permanent key per server. What it relies on was tried
//! on a running server of version 1.3.2 and is in `docs/08-stalwart-integration.md`,
//! "Bringing old mail along".

mod content;
mod folders;

use std::{collections::BTreeMap, sync::Arc};

use secrecy::SecretString;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::{sync::Mutex, task::JoinSet};

use crate::{
    ImportFolder, ImportMessage, ImportPlace, Importer, Importers, MailError, Room, Stamp, Taken,
    client::{JmapClient, SetResponse},
    moving::{Folder, Side, changes_what_is_added},
};
pub use content::fit_to_import;
use content::keyword;

/// Uploads at the same time.
const UPLOADS: usize = 8;
/// Questions in one request. The server allows 16.
const QUESTIONS: usize = 16;

/// Access to one server.
pub struct ImportNode {
    pub name: String,
    pub base_url: String,
    pub api_key: SecretString,
    /// An extra trusted CA in PEM format.
    pub ca_certificate: Option<Vec<u8>>,
}

pub struct StalwartImporters {
    nodes: BTreeMap<String, Arc<JmapClient>>,
}

impl StalwartImporters {
    pub fn new(nodes: Vec<ImportNode>) -> Result<Self, MailError> {
        let nodes = nodes
            .into_iter()
            .map(|node| {
                let ca = node.ca_certificate.as_deref();
                let client = JmapClient::for_content(&node.base_url, node.api_key, ca)?;
                Ok((node.name, Arc::new(client)))
            })
            .collect::<Result<_, MailError>>()?;
        Ok(Self { nodes })
    }
}

#[derive(Deserialize)]
struct Listed<T> {
    list: Vec<T>,
}

#[async_trait::async_trait]
impl Importers for StalwartImporters {
    async fn open(&self, place: &ImportPlace) -> Result<Box<dyn Importer>, MailError> {
        #[derive(Deserialize)]
        struct Identity {
            email: String,
        }
        let client = self.nodes.get(&place.node).ok_or_else(|| {
            MailError::Conflict(format!("no settings for the mail server {}", place.node))
        })?;
        let importer = StalwartImporter {
            side: Side {
                client: client.clone(),
                account: place.account.clone(),
            },
            folders: Mutex::default(),
        };
        let arguments = json!({"accountId": place.account, "ids": null});
        let whose: Listed<Identity> = client.call("Identity/get", arguments).await?;
        let mut whose = whose.list.iter().map(|identity| &identity.email);
        if !whose.any(|email| {
            place
                .addresses
                .iter()
                .any(|own| own.eq_ignore_ascii_case(email))
        }) {
            return Err(MailError::Conflict(
                "the mailbox there has another address".into(),
            ));
        }
        Ok(Box::new(importer))
    }
}

struct StalwartImporter {
    side: Side,
    /// As last seen, and those that were made since.
    folders: Mutex<Option<Vec<Folder>>>,
}

fn moment(seconds: i64) -> Result<String, MailError> {
    OffsetDateTime::from_unix_timestamp(seconds)
        .ok()
        .and_then(|time| time.format(&Rfc3339).ok())
        .ok_or_else(|| MailError::Protocol("a time that does not exist".into()))
}

/// `before` and `maxSize` do not include their value.
fn filter(stamp: &Stamp) -> Result<Value, MailError> {
    Ok(json!({
        "after": moment(stamp.at)?, "before": moment(stamp.at + 1)?,
        "minSize": stamp.bytes, "maxSize": stamp.bytes + 1,
    }))
}

impl StalwartImporter {
    fn question(&self, filter: &Value) -> Value {
        json!({"accountId": self.side.account, "filter": filter, "limit": 1, "calculateTotal": true})
    }

    async fn totals(&self, filters: &[Value]) -> Result<Vec<u32>, MailError> {
        #[derive(Deserialize)]
        struct Found {
            total: Option<u32>,
        }
        let mut totals = Vec::with_capacity(filters.len());
        for filters in filters.chunks(QUESTIONS) {
            let questions = filters.iter().map(|filter| self.question(filter)).collect();
            let found: Vec<Found> = self.side.client.call_all("Email/query", questions).await?;
            for found in found {
                let total = found.total;
                totals.push(
                    total.ok_or_else(|| MailError::Protocol("Email query without total".into()))?,
                );
            }
        }
        Ok(totals)
    }
}

#[async_trait::async_trait]
impl Importer for StalwartImporter {
    async fn room(&self) -> Result<Room, MailError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Quota {
            used: u64,
            hard_limit: u64,
        }
        let arguments = json!({"accountId": self.side.account, "ids": null});
        let quotas: Listed<Quota> = self.side.client.call("Quota/get", arguments).await?;
        // The server shows none if there is no limit.
        Ok(quotas.list.first().map_or(
            Room {
                used: 0,
                limit: None,
            },
            |quota| Room {
                used: quota.used,
                limit: Some(quota.hard_limit),
            },
        ))
    }

    async fn encrypts(&self) -> Result<bool, MailError> {
        changes_what_is_added(&self.side).await
    }

    async fn folder(&self, folder: &ImportFolder) -> Result<String, MailError> {
        let mut known = self.folders.lock().await;
        let there = match &mut *known {
            Some(there) => there,
            none => none.insert(self.side.folders().await?),
        };
        let found = folders::find_or_create(&self.side, there, folder).await;
        if found.is_err() {
            *known = None;
        }
        found
    }

    async fn count(&self, stamps: &[Stamp]) -> Result<Vec<u32>, MailError> {
        let filters: Vec<Value> = stamps.iter().map(filter).collect::<Result<_, _>>()?;
        if filters.is_empty() {
            return Ok(Vec::new());
        }
        // Mostly there is none, and one question is enough.
        let any = json!({"operator": "OR", "conditions": filters});
        if self.totals(&[any]).await? == [0] {
            return Ok(vec![0; stamps.len()]);
        }
        self.totals(&filters).await
    }

    async fn add(&self, messages: Vec<ImportMessage>) -> Result<Vec<Taken>, MailError> {
        let number = messages.len();
        let mut waiting = messages.into_iter().enumerate();
        let mut uploading = JoinSet::new();
        // The server takes them in this order: JSON objects are sorted by their keys here.
        let mut emails = Map::new();
        loop {
            while uploading.len() < UPLOADS
                && let Some((index, message)) = waiting.next()
            {
                let side = self.side.clone();
                uploading.spawn(async move {
                    let folders: Map<String, Value> = message
                        .folders
                        .into_iter()
                        .map(|id| (id, true.into()))
                        .collect();
                    let keywords: Map<String, Value> = message
                        .keywords
                        .iter()
                        .filter_map(|word| keyword(word))
                        .map(|word| (word, true.into()))
                        .collect();
                    let received = moment(message.stamp.at)?;
                    let blob = side
                        .client
                        .upload(&side.account, message.content, "message/rfc822")
                        .await?;
                    let email = json!({"blobId": blob, "mailboxIds": folders,
                        "keywords": keywords, "receivedAt": received});
                    Ok::<_, MailError>((index, email))
                });
            }
            let Some(uploaded) = uploading.join_next().await else {
                break;
            };
            let (index, email) = uploaded
                .map_err(|_| MailError::Protocol("an upload ended unexpectedly".into()))??;
            emails.insert(format!("{index:06}"), email);
        }
        if emails.is_empty() {
            return Ok(Vec::new());
        }
        let arguments = json!({"accountId": self.side.account, "emails": emails});
        let done: SetResponse = self.side.client.call("Email/import", arguments).await?;
        let mut taken = Vec::with_capacity(number);
        for index in 0..number {
            let key = format!("{index:06}");
            taken.push(match done.not_created.get(&key) {
                None if done.created.contains_key(&key) => Taken::Yes,
                None => return Err(MailError::Protocol("an answer is missing".into())),
                Some(refused) => match refused.kind.as_str() {
                    "overQuota" => Taken::Full,
                    "blobNotFound" => return Err(MailError::Busy),
                    // The owner has just deleted the folder. It is made anew.
                    "invalidProperties" if refused.properties.iter().any(|p| p == "mailboxIds") => {
                        *self.folders.lock().await = None;
                        return Err(MailError::Busy);
                    }
                    "forbidden" | "serverFail" | "serverUnavailable" | "rateLimit" => {
                        return Err(MailError::Unavailable(format!("Email: {}", refused.kind)));
                    }
                    _ => Taken::Refused,
                },
            });
        }
        Ok(taken)
    }
}
