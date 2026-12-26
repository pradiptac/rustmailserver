//! Copying and comparing messages and folders.
//!
//! Nothing is remembered about what was copied. Each message carries a mark at
//! the target, a keyword with its number at the source, written together with the
//! message itself. So every run sees for itself what is missing, whatever
//! happened to the one before. Messages without a mark have arrived at the target
//! and are never touched.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
    time::{Duration, Instant},
};

use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::task::JoinSet;

use super::StalwartMover;
use crate::{
    Comparison, CopyStep, MailError, MoveItem, MoveWhat, Progress,
    client::{JmapClient, SetError, SetResponse},
};

/// Objects per request, and message IDs per page.
const OBJECTS: usize = 500;
const PAGE: usize = 5000;
/// Requests at the same time.
const PARALLEL: usize = 6;
/// Messages at the same time. The target waits for its disk after each.
const TRANSFERS: usize = 16;
/// A batch of messages: their number, and what is held in memory. A larger
/// message goes alone.
const BATCH: usize = 200;
const BATCH_BYTES: u64 = 40_000_000;
/// How much the server reads for one request about contents.
pub(super) const HASHED_BYTES: u64 = 200_000_000;

const COPYING: Duration = Duration::from_secs(45);
const COMPARING: Duration = Duration::from_secs(7 * 60);

/// One mailbox on one of the servers.
#[derive(Clone)]
pub(crate) struct Side {
    pub client: Arc<JmapClient>,
    pub account: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Message {
    pub id: String,
    pub blob_id: String,
    pub thread_id: String,
    pub mailbox_ids: BTreeMap<String, bool>,
    pub keywords: BTreeMap<String, bool>,
    pub received_at: String,
    pub size: u64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Folder {
    pub id: String,
    pub name: String,
    pub parent_id: Option<String>,
    pub role: Option<String>,
    pub sort_order: u64,
    pub is_subscribed: bool,
    #[serde(default)]
    pub share_with: Value,
}

pub(super) struct Listing {
    /// By document number. The ID of a message changes when conversations merge,
    /// but its lower half is this number.
    pub messages: BTreeMap<u32, Message>,
    /// Nothing has changed while the list was read.
    pub stable: bool,
    /// Every message was there to be read. New ones may have come meanwhile.
    pub complete: bool,
}

/// Something at the target that answers "not found" or "in use" has changed
/// since it was listed, and the next run sees it as it is now.
#[derive(Default)]
pub(super) struct Changes {
    pub count: u64,
    /// Messages whose copy was refused, by ID.
    pub refused: Vec<(String, MailError)>,
}

impl Side {
    /// All objects of a kind that allows no more than fit into one answer, or
    /// those with these IDs.
    pub async fn get_all(
        &self,
        object: &str,
        ids: Option<&[&str]>,
    ) -> Result<Vec<Value>, MailError> {
        #[derive(Deserialize)]
        struct Listed {
            list: Vec<Value>,
        }
        let arguments = json!({"accountId": self.account, "ids": ids});
        let listed: Listed = self
            .client
            .call(&format!("{object}/get"), arguments)
            .await?;
        Ok(listed.list)
    }

    /// Fails if anything of it is refused.
    pub async fn change(&self, object: &str, arguments: Value) -> Result<SetResponse, MailError> {
        let mut done = self.client.change(object, &self.account, arguments).await?;
        let refused = done
            .not_created
            .drain()
            .chain(done.not_updated.drain())
            .chain(done.not_destroyed.drain())
            .map(|(_, refused)| refused)
            .find(|refused| refused.kind != "notFound");
        match refused {
            Some(refused) => Err(refusal(object, refused)),
            None => Ok(done),
        }
    }

    pub async fn create(&self, object: &str, value: Value) -> Result<String, MailError> {
        let done = self
            .change(object, json!({"create": {"new": value}}))
            .await?;
        created_id(object, &done, "new")
    }

    pub async fn folders(&self) -> Result<Vec<Folder>, MailError> {
        #[derive(Deserialize)]
        struct Listed {
            list: Vec<Folder>,
        }
        let arguments = json!({"accountId": self.account, "ids": null});
        let listed: Listed = self.client.call("Mailbox/get", arguments).await?;
        Ok(listed.list)
    }

    /// SHA-256 of what a download would return, computed by the server.
    pub async fn digests(&self, blobs: &[&str]) -> Result<HashMap<String, String>, MailError> {
        #[derive(Deserialize)]
        struct Listed {
            list: Vec<Digest>,
        }
        #[derive(Deserialize)]
        struct Digest {
            id: String,
            #[serde(rename = "digest:sha-256")]
            sha256: String,
        }
        let mut digests = HashMap::new();
        for ids in blobs.chunks(100) {
            let arguments = json!({
                "accountId": self.account,
                "ids": ids,
                "properties": ["id", "digest:sha-256"],
            });
            let listed: Listed = self.client.call("Blob/get", arguments).await?;
            digests.extend(listed.list.into_iter().map(|d| (d.id, d.sha256)));
        }
        Ok(digests)
    }

    async fn query(&self, more: Value) -> Result<Page, MailError> {
        let mut arguments = json!({
            "accountId": self.account,
            // The order in which the target gives numbers to mail programs.
            "sort": [{"property": "receivedAt", "isAscending": true}],
        });
        if let (Some(arguments), Value::Object(more)) = (arguments.as_object_mut(), more) {
            arguments.extend(more);
        }
        self.client.call("Email/query", arguments).await
    }

    pub(super) async fn list(&self) -> Result<Listing, MailError> {
        for _ in 0..5 {
            match self.try_list().await {
                // The message at the end of a page was deleted meanwhile.
                Err(MailError::Protocol(text)) if text.starts_with("anchorNotFound") => {}
                result => return result,
            }
        }
        Err(MailError::Busy)
    }

    async fn try_list(&self) -> Result<Listing, MailError> {
        let mut ids: Vec<String> = Vec::new();
        let mut states = BTreeSet::new();
        loop {
            let page = self
                .query(match ids.last() {
                    Some(last) => json!({"limit": PAGE, "anchor": last, "anchorOffset": 1}),
                    None => json!({"limit": PAGE}),
                })
                .await?;
            states.insert(page.query_state);
            if page.ids.is_empty() {
                break;
            }
            ids.extend(page.ids);
        }
        let mut messages = BTreeMap::new();
        let mut reading = JoinSet::new();
        let mut chunks = ids.chunks(OBJECTS);
        loop {
            while reading.len() < PARALLEL
                && let Some(ids) = chunks.next()
            {
                let (side, ids) = (self.clone(), ids.to_vec());
                reading.spawn(async move { side.messages(&ids).await });
            }
            let Some(found) = reading.join_next().await else {
                break;
            };
            for message in joined(found)? {
                messages.insert(document_number(&message.id)?, message);
            }
        }
        states.insert(self.query(json!({"limit": 1})).await?.query_state);
        let complete = messages.len() == ids.len();
        Ok(Listing {
            stable: states.len() == 1 && complete,
            complete,
            messages,
        })
    }

    async fn messages(&self, ids: &[String]) -> Result<Vec<Message>, MailError> {
        #[derive(Deserialize)]
        struct Listed {
            list: Vec<Message>,
        }
        let arguments = json!({
            "accountId": self.account,
            "ids": ids,
            "properties": ["id", "blobId", "threadId", "mailboxIds", "keywords",
                "receivedAt", "size"],
        });
        let listed: Listed = self.client.call("Email/get", arguments).await?;
        Ok(listed.list)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    ids: Vec<String>,
    query_state: String,
    total: Option<u64>,
}

fn joined<T>(result: Result<Result<T, MailError>, tokio::task::JoinError>) -> Result<T, MailError> {
    result.map_err(|_| MailError::Protocol("a request ended unexpectedly".into()))?
}

/// The texts of the server could repeat what the owner has written.
pub(crate) fn refusal(object: &str, refused: SetError) -> MailError {
    // For example because the server still works on what a cut-off copy had sent.
    let again = |text: &String| text.ends_with("please try again.");
    match refused.kind.as_str() {
        "forbidden" if refused.description.as_ref().is_some_and(again) => MailError::Busy,
        "overQuota" => MailError::Unavailable(format!("{object}: the mailbox is full")),
        "forbidden" => MailError::Forbidden(format!("{object}/set")),
        kind => MailError::InvalidInput {
            message: format!("{object}: {kind}"),
            properties: refused.properties,
        },
    }
}

pub(crate) fn created_id(object: &str, done: &SetResponse, key: &str) -> Result<String, MailError> {
    done.created
        .get(key)
        .and_then(|created| created["id"].as_str())
        .map(str::to_owned)
        .ok_or_else(|| MailError::Protocol(format!("{object} neither created nor refused")))
}

/// The lower 32 bits of an ID, which the server writes in base 32.
fn document_number(id: &str) -> Result<u32, MailError> {
    const DIGITS: &str = "abcdefghijklmnopqrstuvwxyz792013";
    let number = id.chars().try_fold(0_u64, |number, digit| {
        let digit = DIGITS.find(digit)? as u64;
        Some((number << 5) | digit)
    });
    match number {
        Some(number) if !id.is_empty() => Ok(number as u32),
        _ => Err(MailError::Protocol("unexpected form of an ID".into())),
    }
}

/// The marks of one message.
fn marked(message: &Message, mark: &str) -> Vec<u32> {
    message
        .keywords
        .keys()
        .filter_map(|keyword| keyword.strip_prefix(mark)?.parse().ok())
        .collect()
}

/// Folders and keywords that a message of the source shall have at the target.
/// `None` if one of its folders is not known there yet.
fn wanted(
    number: u32,
    message: &Message,
    folders: &HashMap<String, String>,
    mark: &str,
) -> Option<(BTreeMap<String, bool>, BTreeMap<String, bool>)> {
    let mailboxes = message
        .mailbox_ids
        .keys()
        .map(|id| Some((folders.get(id)?.clone(), true)))
        .collect::<Option<_>>()?;
    let mut keywords = message.keywords.clone();
    keywords.insert(format!("{mark}{number}"), true);
    Some((mailboxes, keywords))
}

/// Which target messages go, which change, and which are missing.
struct Plan {
    destroy: Vec<String>,
    update: Vec<(String, Value)>,
    missing: Vec<u32>,
    /// Number at the source, and the message that has its mark.
    present: BTreeMap<u32, u32>,
    unknown_folder: bool,
}

fn plan(source: &Listing, target: &Listing, folders: &HashMap<String, String>, mark: &str) -> Plan {
    let mut plan = Plan {
        destroy: Vec::new(),
        update: Vec::new(),
        missing: Vec::new(),
        present: BTreeMap::new(),
        unknown_folder: false,
    };
    for (own, message) in &target.messages {
        let Some(number) = marked(message, mark).first().copied() else {
            continue;
        };
        let Some(original) = source.messages.get(&number) else {
            // Perhaps only the list was wrong, because it changed meanwhile.
            if source.stable {
                plan.destroy.push(message.id.clone());
            }
            continue;
        };
        let other = original.received_at != message.received_at || original.size != message.size;
        if other || plan.present.contains_key(&number) {
            plan.destroy.push(message.id.clone());
            continue;
        }
        plan.present.insert(number, *own);
        match wanted(number, original, folders, mark) {
            Some((mailboxes, keywords))
                if mailboxes != message.mailbox_ids || keywords != message.keywords =>
            {
                let patch = json!({"mailboxIds": mailboxes, "keywords": keywords});
                plan.update.push((message.id.clone(), patch));
            }
            Some(_) => {}
            None => plan.unknown_folder = true,
        }
    }
    let mut missing: Vec<(&String, u32)> = source
        .messages
        .iter()
        .filter(|(number, _)| !plan.present.contains_key(number))
        .map(|(number, message)| (&message.received_at, *number))
        .collect();
    missing.sort();
    plan.missing = missing.into_iter().map(|(_, number)| number).collect();
    plan
}

pub(super) async fn count(side: &Side) -> Result<u64, MailError> {
    let page = side
        .query(json!({"limit": 1, "calculateTotal": true}))
        .await?;
    page.total
        .ok_or_else(|| MailError::Protocol("Email query without total".into()))
}

pub(super) async fn remove_marks(side: &Side, mark: &str) -> Result<(), MailError> {
    // IDs may change meanwhile, so it ends when a complete list has none.
    for _ in 0..10 {
        let listing = side.list().await?;
        let updates: Vec<(String, Value)> = listing
            .messages
            .values()
            .filter_map(|message| {
                let marks: Map<String, Value> = marked(message, mark)
                    .iter()
                    .map(|number| (format!("keywords/{mark}{number}"), Value::Null))
                    .collect();
                (!marks.is_empty()).then(|| (message.id.clone(), Value::Object(marks)))
            })
            .collect();
        // Whatever arrives has no mark, and may do so all the time.
        if updates.is_empty() && listing.complete {
            return Ok(());
        }
        update(side, &updates).await?;
    }
    Err(MailError::Busy)
}

async fn update(side: &Side, updates: &[(String, Value)]) -> Result<(), MailError> {
    for updates in updates.chunks(OBJECTS) {
        let updates: Map<String, Value> = updates.iter().cloned().collect();
        side.change("Email", json!({"update": updates})).await?;
    }
    Ok(())
}

async fn destroy(side: &Side, ids: &[String]) -> Result<(), MailError> {
    for ids in ids.chunks(OBJECTS) {
        side.change("Email", json!({"destroy": ids})).await?;
    }
    Ok(())
}

/// Copies one batch. Returns how many the target has taken.
async fn import(
    source: &Side,
    target: &Side,
    batch: Vec<(u32, &Message)>,
    folders: &HashMap<String, String>,
    mark: &str,
    changes: &mut Changes,
) -> Result<u64, MailError> {
    let mut parcels = Vec::with_capacity(batch.len());
    for (number, message) in batch {
        match wanted(number, message, folders, mark) {
            Some((mailboxes, keywords)) => {
                parcels.push(Parcel::new(message, &mailboxes, &keywords))
            }
            None => changes.count += 1,
        }
    }
    transfer(source, target, parcels, changes).await
}

/// A message on its way: where it is at the source, and what the target shall make of it.
pub(super) struct Parcel {
    id: String,
    blob_id: String,
    email: Value,
}

impl Parcel {
    pub fn new(
        message: &Message,
        mailboxes: &BTreeMap<String, bool>,
        keywords: &BTreeMap<String, bool>,
    ) -> Self {
        Self {
            id: message.id.clone(),
            blob_id: message.blob_id.clone(),
            email: json!({
                "mailboxIds": mailboxes,
                "keywords": keywords,
                "receivedAt": message.received_at,
            }),
        }
    }
}

/// Returns how many the target has taken.
pub(super) async fn transfer(
    source: &Side,
    target: &Side,
    parcels: Vec<Parcel>,
    changes: &mut Changes,
) -> Result<u64, MailError> {
    let ids: Vec<String> = parcels.iter().map(|parcel| parcel.id.clone()).collect();
    let mut waiting = parcels.into_iter().enumerate();
    let mut copying = JoinSet::new();
    // The keys keep the order, because JSON objects are sorted by them here.
    let mut emails = Map::new();
    loop {
        while copying.len() < TRANSFERS
            && let Some((index, parcel)) = waiting.next()
        {
            let (source, target) = (source.clone(), target.clone());
            copying.spawn(async move {
                let Parcel {
                    blob_id, mut email, ..
                } = parcel;
                let content = source.client.download(&source.account, &blob_id).await?;
                let Some(content) = content else {
                    return Ok((index, None));
                };
                let uploaded = target
                    .client
                    .upload(&target.account, content, "message/rfc822")
                    .await?;
                email["blobId"] = uploaded.into();
                Ok((index, Some(email)))
            });
        }
        let Some(copied) = copying.join_next().await else {
            break;
        };
        match joined(copied)? {
            (index, Some(email)) => {
                emails.insert(format!("{index:06}"), email);
            }
            // Deleted at the source meanwhile.
            (_, None) => changes.count += 1,
        }
    }
    if emails.is_empty() {
        return Ok(0);
    }
    let arguments = json!({"accountId": target.account, "emails": emails});
    let done: SetResponse = target.client.call("Email/import", arguments).await?;
    changes.count += emails.len() as u64;
    for (index, refused) in done.not_created {
        match refused.kind.as_str() {
            "overQuota" => return Err(refusal("Email", refused)),
            "blobNotFound" => {}
            // A folder that was deleted meanwhile.
            "invalidProperties" if refused.properties.iter().any(|p| p == "mailboxIds") => {}
            // The others are still copied, and then this is reported. The ID
            // helps to find the one that has to be deleted or changed by hand.
            _ => {
                let id = index.parse().ok().and_then(|index: usize| ids.get(index));
                let id = id.cloned().unwrap_or_default();
                let error = refusal(&format!("Email {id}"), refused);
                changes.refused.push((id, error));
            }
        }
    }
    Ok(done.created.len() as u64)
}

/// The next batch: always at least one message.
pub(super) fn next_batch<'a>(missing: &mut &[u32], source: &'a Listing) -> Vec<(u32, &'a Message)> {
    let mut batch = Vec::new();
    let mut bytes = 0;
    while let Some((number, rest)) = missing.split_first() {
        let Some(message) = source.messages.get(number) else {
            *missing = rest;
            continue;
        };
        bytes += message.size;
        if !batch.is_empty() && (batch.len() == BATCH || bytes > BATCH_BYTES) {
            break;
        }
        batch.push((*number, message));
        *missing = rest;
    }
    batch
}

// Folders -----------------------------------------------------------------

/// Folders with those above first. `Busy` if one above is missing, because then
/// the list has changed while it was read.
pub(super) fn from_the_top(folders: Vec<Folder>) -> Result<Vec<Folder>, MailError> {
    let mut sorted: Vec<Folder> = Vec::with_capacity(folders.len());
    let mut placed = HashSet::new();
    let mut waiting = folders;
    while !waiting.is_empty() {
        let (ready, rest): (Vec<_>, Vec<_>) = waiting.into_iter().partition(|folder| {
            folder
                .parent_id
                .as_ref()
                .is_none_or(|parent| placed.contains(parent))
        });
        if ready.is_empty() {
            return Err(MailError::Busy);
        }
        placed.extend(ready.iter().map(|folder| folder.id.clone()));
        sorted.extend(ready);
        waiting = rest;
    }
    Ok(sorted)
}

/// The default of `x:Email.maxMailboxDepth`.
pub(crate) const DEEPEST: usize = 10;

/// Whether the target would refuse to create some of the folders. They can only
/// get so deep when one with others inside is moved.
pub(super) fn are_too_deep(folders: Vec<Folder>) -> Result<bool, MailError> {
    let mut depths: HashMap<String, usize> = HashMap::new();
    for folder in from_the_top(folders)? {
        let above = folder.parent_id.as_ref().and_then(|id| depths.get(id));
        depths.insert(folder.id, above.unwrap_or(&0) + 1);
    }
    Ok(depths.values().any(|depth| *depth > DEEPEST))
}

/// ID of each folder, with the names from the top down to it.
pub(super) fn paths(folders: Vec<Folder>) -> Result<Vec<(String, Folder)>, MailError> {
    let mut paths: HashMap<String, Vec<String>> = HashMap::new();
    let folders = from_the_top(folders)?;
    folders
        .into_iter()
        .map(|folder| {
            let mut path = match &folder.parent_id {
                Some(parent) => paths.get(parent).cloned().unwrap_or_default(),
                None => Vec::new(),
            };
            path.push(folder.name.clone());
            // As JSON, because a name can hold any separator.
            let text = json!(path).to_string();
            paths.insert(folder.id.clone(), path);
            Ok((text, folder))
        })
        .collect()
}

/// Makes the folders at the target like those of the source, except that further
/// ones stay for now. Returns the ID at the target for each of the source.
async fn copy_folders(
    source: &Side,
    target: &Side,
    changes: &mut Changes,
) -> Result<HashMap<String, String>, MailError> {
    let wanted = from_the_top(source.folders().await?)?;
    let mut there = target.folders().await?;
    let mut map: HashMap<String, String> = HashMap::new();
    for folder in &wanted {
        let same_role = |other: &&Folder| folder.role.is_some() && other.role == folder.role;
        if let Some(found) = there.iter().find(same_role) {
            map.insert(folder.id.clone(), found.id.clone());
        }
    }
    let mut finished: HashSet<String> = HashSet::new();
    for folder in &wanted {
        let parent = folder
            .parent_id
            .as_ref()
            .and_then(|id| map.get(id))
            .cloned();
        let taken: HashSet<&String> = map.values().collect();
        let known = map.get(&folder.id).cloned().or_else(|| {
            let same = |other: &&Folder| {
                other.name == folder.name && other.parent_id == parent && !taken.contains(&other.id)
            };
            there.iter().find(same).map(|other| other.id.clone())
        });
        let mut value = json!({
            "name": folder.name,
            "parentId": parent,
            "role": folder.role,
            "sortOrder": folder.sort_order,
            "isSubscribed": folder.is_subscribed,
        });
        let id = match known {
            None => create_folder(target, &mut there, &finished, &map, &value, changes).await?,
            Some(id) => {
                let current = there.iter().find(|other| other.id == id);
                if let (Some(current), Some(value)) = (current, value.as_object_mut()) {
                    let subscribed = folder.is_subscribed == current.is_subscribed;
                    value.retain(|name, wanted| {
                        let current = match name.as_str() {
                            "name" => json!(current.name),
                            "parentId" => json!(current.parent_id),
                            "role" => json!(current.role),
                            // Alone, `isSubscribed` would be set for the
                            // account of the key and not for the owner.
                            "sortOrder" if !subscribed => return true,
                            "sortOrder" => json!(current.sort_order),
                            _ => json!(current.is_subscribed),
                        };
                        *wanted != current
                    });
                }
                if value.as_object().is_some_and(|value| !value.is_empty()) {
                    changes.count += 1;
                    update_folder(target, &mut there, &finished, &id, &value).await?;
                }
                id
            }
        };
        for other in &mut there {
            if other.id == id {
                other.name.clone_from(&folder.name);
                other.parent_id.clone_from(&parent);
            }
        }
        finished.insert(id.clone());
        map.insert(folder.id.clone(), id);
    }
    Ok(map)
}

async fn create_folder(
    target: &Side,
    there: &mut Vec<Folder>,
    finished: &HashSet<String>,
    map: &HashMap<String, String>,
    value: &Value,
    changes: &mut Changes,
) -> Result<String, MailError> {
    changes.count += 1;
    for _ in 0..2 {
        let arguments = json!({"create": {"new": value}});
        let mut done = target
            .client
            .change("Mailbox", &target.account, arguments)
            .await?;
        let Some(refused) = done.not_created.remove("new") else {
            let id = created_id("Mailbox", &done, "new")?;
            there.push(Folder {
                id: id.clone(),
                name: value["name"].as_str().unwrap_or_default().to_owned(),
                parent_id: value["parentId"].as_str().map(str::to_owned),
                role: value["role"].as_str().map(str::to_owned),
                sort_order: 0,
                is_subscribed: false,
                share_with: Value::Null,
            });
            return Ok(id);
        };
        if refused.properties.iter().any(|p| p == "parentId") {
            // The one above has just gone.
            return Err(MailError::Busy);
        }
        let Some(existing) = refused.existing_id.clone() else {
            return Err(refusal("Mailbox", refused));
        };
        // The server does not tell capital letters from small ones in names.
        if !finished.contains(&existing) && !map.values().any(|id| *id == existing) {
            update_folder(target, there, finished, &existing, value).await?;
            return Ok(existing);
        }
        make_room(target, there, finished, &existing).await?;
    }
    Err(MailError::Busy)
}

async fn update_folder(
    target: &Side,
    there: &mut [Folder],
    finished: &HashSet<String>,
    id: &str,
    value: &Value,
) -> Result<(), MailError> {
    for _ in 0..2 {
        let arguments = json!({"update": {id: value}});
        let mut done = target
            .client
            .change("Mailbox", &target.account, arguments)
            .await?;
        let Some(refused) = done.not_updated.remove(id) else {
            return Ok(());
        };
        if refused.properties.iter().any(|p| p == "parentId") {
            // The one above has just gone.
            return Err(MailError::Busy);
        }
        let Some(existing) = refused.existing_id.clone() else {
            return Err(refusal("Mailbox", refused));
        };
        make_room(target, there, finished, &existing).await?;
    }
    Err(MailError::Busy)
}

/// Another folder has the name now, but will not keep it: names at the source are
/// unique. It gets its own when its turn comes, or it goes.
async fn make_room(
    target: &Side,
    there: &mut [Folder],
    finished: &HashSet<String>,
    id: &str,
) -> Result<(), MailError> {
    if finished.contains(id) {
        return Err(MailError::Busy);
    }
    let name = format!("rmv {id}");
    let arguments = json!({"update": {id: {"name": name}}});
    target.change("Mailbox", arguments).await?;
    for folder in there {
        if folder.id == id {
            folder.name.clone_from(&name);
        }
    }
    Ok(())
}

/// Folders that the source has no more. Their messages are elsewhere by now;
/// where one is still inside, the server refuses, and so the folder stays.
async fn remove_folders(
    target: &Side,
    map: &HashMap<String, String>,
    changes: &mut Changes,
) -> Result<(), MailError> {
    let known: HashSet<&String> = map.values().collect();
    let mut sorted = from_the_top(target.folders().await?)?;
    sorted.reverse();
    for folder in sorted.iter().filter(|folder| !known.contains(&folder.id)) {
        let arguments = json!({"destroy": [folder.id], "onDestroyRemoveEmails": false});
        let done = target
            .client
            .change("Mailbox", &target.account, arguments)
            .await?;
        changes.count += done.destroyed.len() as u64;
    }
    Ok(())
}

// The two methods ----------------------------------------------------------

impl StalwartMover {
    /// Not guessable, so that no filter of the owner can set it.
    pub(super) fn mark(&self) -> String {
        let id = self.job.move_id.simple().to_string();
        format!("rmv-{}-", &id[20..])
    }

    pub(super) async fn copy_mail(&self, item: &MoveItem) -> Result<CopyStep, MailError> {
        let mut step = CopyStep {
            progress: Progress(json!({})),
            done: true,
            found: 0,
            copied: 0,
        };
        if matches!(item.what, MoveWhat::Forwarder(_)) {
            return Ok(step);
        }
        let (source, target) = self.sides(item).await?;
        let mark = self.mark();
        // From then on nobody can change the source, and whatever else is at the
        // target was made by the filters of the owner, for mail that arrives.
        let redirected = self.redirected(self.domain(item.domain)?).await?;
        let mut end = None;
        loop {
            let mut changes = Changes::default();
            let folders = copy_folders(&source, &target, &mut changes).await?;
            let from = source.list().await?;
            let to = target.list().await?;
            let plan = plan(&from, &to, &folders, &mark);
            step.found = from.messages.len() as u64;
            step.copied = plan.present.len() as u64;
            // Reading the lists does not count, so that every slice gets on.
            let end = *end.get_or_insert_with(|| Instant::now() + COPYING);

            changes.count += (plan.destroy.len() + plan.update.len()) as u64;
            destroy(&target, &plan.destroy).await?;
            update(&target, &plan.update).await?;
            let mut missing = plan.missing.as_slice();
            while !missing.is_empty() {
                let batch = next_batch(&mut missing, &from);
                step.copied +=
                    import(&source, &target, batch, &folders, &mark, &mut changes).await?;
                if Instant::now() > end {
                    break;
                }
            }
            if let Some((_, refused)) = changes.refused.pop() {
                return Err(refused);
            }
            let mut complete = missing.is_empty();
            if complete {
                if !redirected {
                    remove_folders(&target, &folders, &mut changes).await?;
                }
                let pairs = pairs(&from, &to, &plan.present);
                match self.verify(item, &source, &target, pairs, end).await? {
                    None => complete = false,
                    Some(wrong) => {
                        // They are copied again.
                        changes.count += wrong.len() as u64;
                        destroy(&target, &wrong).await?;
                    }
                }
            }
            // Only this process changes copies at the target. Mail that arrives there
            // all the time must not keep the domain closed.
            step.done = complete
                && changes.count == 0
                && from.stable
                && to.complete
                && !plan.unknown_folder;
            if step.done || Instant::now() > end {
                return Ok(step);
            }
        }
    }

    /// Compares the content of messages that were never compared before. Returns
    /// the target messages that differ, or `None` if the time was not enough.
    async fn verify(
        &self,
        item: &MoveItem,
        source: &Side,
        target: &Side,
        pairs: Vec<(&Message, &Message)>,
        end: Instant,
    ) -> Result<Option<Vec<String>>, MailError> {
        let mut verified = {
            let mut all = self.verified.lock().await;
            all.entry(item.id).or_default().clone()
        };
        let mut open: Vec<Pair> = pairs
            .into_iter()
            .map(|(a, b)| Pair {
                fingerprint: fingerprint(&[
                    &source.account,
                    &a.blob_id,
                    &target.account,
                    &b.blob_id,
                ]),
                source: a.blob_id.clone(),
                target: b.blob_id.clone(),
                target_id: b.id.clone(),
                size: a.size,
            })
            .collect();
        // Only pairs that still exist are kept.
        let current: HashSet<u128> = open.iter().map(|pair| pair.fingerprint).collect();
        verified.retain(|known| current.contains(known));
        open.retain(|pair| !verified.contains(&pair.fingerprint));
        let mut wrong = Vec::new();
        let mut waiting = open.into_iter().peekable();
        let mut hashing = JoinSet::new();
        let mut in_time = true;
        loop {
            in_time &= Instant::now() < end;
            while in_time && hashing.len() < PARALLEL / 2 && waiting.peek().is_some() {
                let mut chunk = Vec::new();
                let mut bytes = 0;
                while let Some(pair) = waiting.next_if(|pair| {
                    chunk.is_empty() || (chunk.len() < BATCH && bytes + pair.size <= HASHED_BYTES)
                }) {
                    bytes += pair.size;
                    chunk.push(pair);
                }
                let (source, target) = (source.clone(), target.clone());
                hashing.spawn(async move { compare_contents(&source, &target, chunk).await });
            }
            let Some(result) = hashing.join_next().await else {
                break;
            };
            for (pair, same) in joined(result)? {
                if same {
                    verified.insert(pair.fingerprint);
                } else {
                    wrong.push(pair.target_id);
                }
            }
        }
        let complete = waiting.peek().is_none();
        self.verified.lock().await.insert(item.id, verified);
        Ok(complete.then_some(wrong))
    }

    /// The part of [`Comparison`] about mail. Changes nothing.
    pub(super) async fn compare_mail(&self, item: &MoveItem) -> Result<Comparison, MailError> {
        let end = Instant::now() + COMPARING;
        let (source, target) = self.sides(item).await?;
        let mark = self.mark();
        let mut result = Comparison::default();
        let folders = compare_folders(&source, &target, &mut result).await?;
        if self.redirected(self.domain(item.domain)?).await? {
            // As in `copy_mail`.
            result.extra = 0;
        }
        let from = source.list().await?;
        let to = target.list().await?;
        if !(from.stable && to.complete) {
            return Err(MailError::Busy);
        }
        result.messages = from.messages.len() as u64;
        let plan = plan(&from, &to, &folders, &mark);
        result.missing += plan.missing.len() as u64;
        result.extra += plan.destroy.len() as u64;

        let mut different: HashSet<&str> = plan.update.iter().map(|(id, _)| id.as_str()).collect();
        let pairs = pairs(&from, &to, &plan.present);
        for (a, b) in &pairs {
            if !a.mailbox_ids.keys().all(|id| folders.contains_key(id)) {
                different.insert(&b.id);
            }
        }
        warn_about_conversations(item, &pairs);
        let wrong = self
            .verify(item, &source, &target, pairs, end)
            .await?
            // The next comparison goes on from here.
            .ok_or(MailError::Busy)?;
        different.extend(wrong.iter().map(String::as_str));
        result.different += different.len() as u64;
        result.extra += unmarked_copies(&source, &target, &from, &to, &mark).await?;
        Ok(result)
    }
}

struct Pair {
    fingerprint: u128,
    source: String,
    target: String,
    target_id: String,
    size: u64,
}

fn fingerprint(parts: &[&str]) -> u128 {
    let half = |seed: u8| {
        let mut hasher = DefaultHasher::new();
        (seed, parts).hash(&mut hasher);
        u128::from(hasher.finish())
    };
    (half(0) << 64) | half(1)
}

async fn compare_contents(
    source: &Side,
    target: &Side,
    pairs: Vec<Pair>,
) -> Result<Vec<(Pair, bool)>, MailError> {
    let sources: Vec<&str> = pairs.iter().map(|pair| pair.source.as_str()).collect();
    let targets: Vec<&str> = pairs.iter().map(|pair| pair.target.as_str()).collect();
    let (a, b) = tokio::join!(source.digests(&sources), target.digests(&targets));
    let (a, b) = (a?, b?);
    Ok(pairs
        .into_iter()
        .filter_map(|pair| match (a.get(&pair.source), b.get(&pair.target)) {
            (Some(x), Some(y)) => {
                let same = x == y;
                Some((pair, same))
            }
            // Deleted meanwhile. Not verified, so it is looked at again.
            (None, _) => None,
            (Some(_), None) => Some((pair, false)),
        })
        .collect())
}

fn pairs<'a>(
    source: &'a Listing,
    target: &'a Listing,
    present: &BTreeMap<u32, u32>,
) -> Vec<(&'a Message, &'a Message)> {
    present
        .iter()
        .filter_map(|(a, b)| Some((source.messages.get(a)?, target.messages.get(b)?)))
        .collect()
}

/// Messages at the target without a mark that are nevertheless copies. Mail that
/// the source has passed on differs in its headers.
async fn unmarked_copies(
    source: &Side,
    target: &Side,
    from: &Listing,
    to: &Listing,
    mark: &str,
) -> Result<u64, MailError> {
    let mut originals: HashMap<(&str, u64), Vec<&str>> = HashMap::new();
    for message in from.messages.values() {
        originals
            .entry((&message.received_at, message.size))
            .or_default()
            .push(&message.blob_id);
    }
    let suspects: Vec<(&str, &Vec<&str>)> = to
        .messages
        .values()
        .filter(|message| marked(message, mark).is_empty())
        .filter_map(|message| {
            let same = originals.get(&(message.received_at.as_str(), message.size))?;
            Some((message.blob_id.as_str(), same))
        })
        .collect();
    let mut copies = 0;
    for (blob, originals) in suspects {
        let own = target.digests(&[blob]).await?;
        let theirs = source.digests(originals).await?;
        let own = own.get(blob);
        copies += u64::from(own.is_some_and(|own| theirs.values().any(|other| other == own)));
    }
    Ok(copies)
}

/// The servers form conversations by themselves, some seconds later. Nothing is
/// lost if they do not agree.
fn warn_about_conversations(item: &MoveItem, pairs: &[(&Message, &Message)]) {
    let mut forward: HashMap<&str, &str> = HashMap::new();
    let mut backward: HashMap<&str, &str> = HashMap::new();
    let differ = pairs
        .iter()
        .filter(|(a, b)| {
            *forward.entry(&a.thread_id).or_insert(&b.thread_id) != b.thread_id
                || *backward.entry(&b.thread_id).or_insert(&a.thread_id) != a.thread_id
        })
        .count();
    if differ > 0 {
        tracing::warn!(item = %item.id, messages = differ, "conversations differ");
    }
}

/// Counts differences, and returns the folders that both have.
async fn compare_folders(
    source: &Side,
    target: &Side,
    result: &mut Comparison,
) -> Result<HashMap<String, String>, MailError> {
    let from = paths(source.folders().await?)?;
    let mut to: HashMap<String, Folder> = paths(target.folders().await?)?.into_iter().collect();
    result.folders = from.len() as u64;
    let mut map = HashMap::new();
    for (path, folder) in from {
        let Some(other) = to.remove(&path) else {
            result.missing += 1;
            continue;
        };
        let same = folder.role == other.role
            && folder.sort_order == other.sort_order
            && folder.is_subscribed == other.is_subscribed;
        result.different += u64::from(!same);
        map.insert(folder.id, other.id);
    }
    result.extra += to.len() as u64;
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MARK: &str = "rmv-0123456789ab-";

    #[test]
    fn numbers_come_from_the_lower_half_of_an_id() {
        assert_eq!(document_number("d0aaaae2i").unwrap(), 5000);
        assert_eq!(document_number("a").unwrap(), 0);
        for wrong in ["", "A", "4", "a-b"] {
            assert!(document_number(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_message_that_somebody_else_changes_is_busy_and_not_forbidden() {
        for (text, expected) in [
            // Both as Stalwart says them.
            (
                "Another process modified this message, please try again.",
                MailError::Busy,
            ),
            (
                "You are not allowed to modify keywords.",
                MailError::Forbidden("Email/set".into()),
            ),
        ] {
            let refused = json!({"type": "forbidden", "description": text});
            let refused = serde_json::from_value(refused).unwrap();
            assert_eq!(refusal("Email", refused), expected);
        }
    }

    fn message(id: &str, folders: &[&str], keywords: &[&str]) -> Message {
        let set = |names: &[&str]| names.iter().map(|n| ((*n).to_owned(), true)).collect();
        Message {
            id: id.into(),
            blob_id: id.into(),
            thread_id: "t".into(),
            mailbox_ids: set(folders),
            keywords: set(keywords),
            received_at: "2026-01-01T00:00:00Z".into(),
            size: 10,
        }
    }

    fn listing(messages: Vec<(u32, Message)>, stable: bool) -> Listing {
        Listing {
            messages: messages.into_iter().collect(),
            stable,
            complete: true,
        }
    }

    #[test]
    fn a_plan_repairs_whatever_state_the_target_is_in() {
        let folders = HashMap::from([("in".to_owned(), "IN".to_owned())]);
        let source = |stable| {
            listing(
                vec![
                    (1, message("s1", &["in"], &["$seen"])),
                    (2, message("s2", &["in"], &[])),
                    (3, message("s3", &["in"], &[])),
                ],
                stable,
            )
        };
        let mark = |number: u32| format!("{MARK}{number}");
        let target = listing(
            vec![
                (1, message("own", &["IN"], &["rmv-1"])),
                (2, message("same", &["IN"], &["$seen", &mark(1)])),
                (3, message("twice", &["IN"], &["$seen", &mark(1)])),
                (4, message("flags", &["IN"], &["$seen", &mark(2)])),
                (5, message("gone", &["IN"], &[&mark(9)])),
                (
                    6,
                    Message {
                        received_at: "2020-01-01T00:00:00Z".into(),
                        ..message("other", &["IN"], &[&mark(3)])
                    },
                ),
            ],
            true,
        );
        let found = plan(&source(true), &target, &folders, MARK);
        assert_eq!(found.destroy, ["twice", "gone", "other"]);
        assert_eq!(found.missing, [3]);
        assert_eq!(found.present, BTreeMap::from([(1, 2), (2, 4)]));
        let (id, patch) = &found.update[0];
        assert_eq!((found.update.len(), id.as_str()), (1, "flags"));
        assert_eq!(patch["keywords"], json!({mark(2): true}));

        // A list that changed while it was read proves no deletion.
        let found = plan(&source(false), &target, &folders, MARK);
        assert_eq!(found.destroy, ["twice", "other"]);
    }

    #[test]
    fn a_large_message_goes_alone() {
        let sized = |size| Message {
            size,
            ..message("m", &[], &[])
        };
        let source = listing(
            vec![
                (1, sized(10)),
                (2, sized(BATCH_BYTES * 2)),
                (3, sized(10)),
                (4, sized(10)),
            ],
            true,
        );
        let mut missing: &[u32] = &[1, 2, 3, 4];
        let mut numbers = || -> Vec<u32> {
            let batch = next_batch(&mut missing, &source);
            batch.into_iter().map(|(number, _)| number).collect()
        };
        assert_eq!(numbers(), [1]);
        assert_eq!(numbers(), [2]);
        assert_eq!(numbers(), [3, 4]);
        assert!(numbers().is_empty());
    }
}
