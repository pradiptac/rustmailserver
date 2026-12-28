//! [`OldMail`] for Stalwart.
//!
//! The worker signs in as the closed account, with a password that it makes up and never stores,
//! and imports each message by the ID of its content. So nothing is downloaded, and no key is
//! needed that could open other mailboxes: the account can do nothing but this, and sees nothing
//! but itself and the one shared mailbox.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use secrecy::SecretString;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use super::{
    lost::{digests, flags, provide_folder},
    mail::{DEEPEST, Folder, Message, Side, from_the_top, refusal},
};
use crate::{
    AccountAccess, AccountRef, AccountUses, Copied, MailEngine, MailError, OldMail, OldMailBatch,
    OldMailCount, OldMailPart, OldMessage, StalwartEngine,
    client::{JmapClient, SetResponse},
    stalwart::Permissions,
};

/// Messages in one request. The server takes its time for each.
const BATCH: usize = 200;
const PART_BYTES: u64 = 100_000_000;
const PAGE: usize = 5000;
const OBJECTS: usize = 500;
/// How often a request is sent again that the server has turned away at the door, and the pause.
const ATTEMPTS: usize = 10;
const PAUSE: std::time::Duration = std::time::Duration::from_secs(1);
/// Junk and what the person has deleted are not old mail that somebody needs.
const LEFT_OUT: [&str; 2] = ["junk", "trash"];
/// Parts of the content type of messages that only the person can open.
const ENCRYPTED: [&str; 2] = ["pkcs7-mime", "encrypted"];

struct StalwartOldMail {
    /// Signed in as the person.
    from: Side,
    to: Side,
    /// With the key of the platform.
    engine: JmapClient,
    /// The place in the shared mailbox for each folder that is copied.
    places: HashMap<String, String>,
    /// Folders of the person that are not.
    left_out: Vec<String>,
}

impl StalwartEngine {
    pub(crate) async fn is_encrypted(&self, account: &AccountRef) -> Result<bool, MailError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Settings {
            encryption_at_rest: Value,
        }
        self.own_account(account).await?;
        let found: Settings = self
            .client
            .get("Account", &account.id, &["encryptionAtRest"])
            .await?;
        // Whatever is not known here counts as encrypted.
        Ok(found.encryption_at_rest["@type"] != "Disabled")
    }

    /// Everything in one request, so that it is never open in another way.
    async fn enter(
        &self,
        account: &AccountRef,
        permissions: Permissions,
        groups: Value,
        password: &SecretString,
    ) -> Result<(), MailError> {
        let current = self.own_account(account).await?;
        let mut patch = current.only_password(password)?;
        patch.insert("permissions".into(), json!(permissions));
        patch.insert("memberGroupIds".into(), groups);
        self.client
            .update("Account", &account.id, Value::Object(patch))
            .await
    }

    pub(crate) async fn open_for_copy(
        &self,
        from: &AccountRef,
        to: &AccountRef,
        folder: &str,
    ) -> Result<Box<dyn OldMail>, MailError> {
        let shared = self.own_account(to).await?;
        let closed = self.own_account(from).await?;
        if !shared.is_group() || closed.is_group() || shared.domain_id != closed.domain_id {
            return Err(MailError::Conflict(
                "old mail goes from a person to a shared mailbox of the same domain".into(),
            ));
        }
        let password = made_up();
        let groups = json!({to.id.as_str(): true});
        self.enter(from, Permissions::copying(), groups, &password)
            .await?;
        let client = std::sync::Arc::new(self.client.signed_in(&closed.email_address, password));
        let side = |account: &AccountRef| Side {
            client: client.clone(),
            account: account.id.clone(),
        };
        let mut session = StalwartOldMail {
            from: side(from),
            to: side(to),
            engine: self.client.clone(),
            places: HashMap::new(),
            left_out: Vec::new(),
        };
        session.prepare(folder).await?;
        Ok(Box::new(session))
    }

    pub(crate) async fn close_after_copy(&self, from: &AccountRef) -> Result<(), MailError> {
        let closed = Permissions::Inherit.with_access(AccountAccess::Refused, AccountUses::ALL);
        match self.enter(from, closed, json!({}), &made_up()).await {
            // What is gone is not open.
            Err(MailError::NotFound) => {}
            done => done?,
        }
        self.refresh().await
    }
}

/// 244 random bits.
fn made_up() -> SecretString {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple()).into()
}

fn at(text: &str) -> Result<OffsetDateTime, MailError> {
    OffsetDateTime::parse(text, &Rfc3339)
        .map_err(|_| MailError::Protocol("unexpected form of a time".into()))
}

fn written(at: OffsetDateTime) -> Result<String, MailError> {
    at.format(&Rfc3339)
        .map_err(|_| MailError::Protocol("a time that cannot be written".into()))
}

/// Up to this second.
fn before(last: OffsetDateTime) -> Result<Value, MailError> {
    Ok(json!({"before": written(last + Duration::SECOND)?}))
}

fn all_of(mut conditions: Vec<Value>) -> Value {
    match conditions.len() {
        0 => Value::Null,
        1 => conditions.remove(0),
        _ => json!({"operator": "AND", "conditions": conditions}),
    }
}

/// These folders and all below them.
fn with_those_below(folders: &[Folder], roles: &[&str]) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    // Those above come first.
    for folder in folders {
        let role = folder.role.as_deref();
        let below = |parent: &String| found.contains(parent);
        if role.is_some_and(|role| roles.contains(&role))
            || folder.parent_id.as_ref().is_some_and(below)
        {
            found.insert(folder.id.clone());
        }
    }
    found
}

/// The missing messages in requests of a size that the server can do in time.
fn parts(missing: Vec<OldMessage>) -> Vec<OldMailPart> {
    let mut parts: Vec<OldMailPart> = Vec::new();
    let mut bytes = 0;
    for message in missing {
        bytes += message.size;
        match parts.last_mut() {
            Some(last) if last.0.len() < BATCH && bytes <= PART_BYTES => last.0.push(message),
            _ => {
                bytes = message.size;
                parts.push(OldMailPart(vec![message]));
            }
        }
    }
    parts
}

async fn call<T: DeserializeOwned>(
    side: &Side,
    method: &str,
    mut arguments: Value,
) -> Result<T, MailError> {
    arguments["accountId"] = side.account.as_str().into();
    let mut left = ATTEMPTS;
    loop {
        match side.client.call(method, arguments.clone()).await {
            // Too many requests: nothing has happened.
            Err(MailError::Unreached(_)) if left > 1 => {
                left -= 1;
                tokio::time::sleep(PAUSE).await;
            }
            answer => return answer,
        }
    }
}

#[derive(Deserialize)]
struct Page {
    ids: Vec<String>,
    total: Option<u64>,
}

async fn query(side: &Side, filter: &Value, from: usize, limit: usize) -> Result<Page, MailError> {
    let arguments = json!({
        "filter": filter,
        // The order in which mail programs show the copies.
        "sort": [{"property": "receivedAt", "isAscending": true}],
        "position": from,
        "limit": limit,
        "calculateTotal": true,
    });
    call(side, "Email/query", arguments).await
}

async fn messages(side: &Side, ids: &[String]) -> Result<Vec<Message>, MailError> {
    #[derive(Deserialize)]
    struct Listed {
        list: Vec<Message>,
    }
    let mut found = Vec::with_capacity(ids.len());
    for ids in ids.chunks(OBJECTS) {
        let arguments = json!({
            "ids": ids,
            "properties": ["id", "blobId", "threadId", "mailboxIds", "keywords", "receivedAt",
                "size"],
        });
        let listed: Listed = call(side, "Email/get", arguments).await?;
        found.extend(listed.list);
    }
    Ok(found)
}

async fn all_messages(side: &Side, filter: &Value) -> Result<Vec<Message>, MailError> {
    let mut ids: Vec<String> = Vec::new();
    loop {
        let page = query(side, filter, ids.len(), PAGE).await?;
        if page.ids.is_empty() {
            return messages(side, &ids).await;
        }
        ids.extend(page.ids);
    }
}

impl StalwartOldMail {
    /// Makes the folders in the shared mailbox that are not there yet.
    async fn prepare(&mut self, top: &str) -> Result<(), MailError> {
        let folders = from_the_top(self.from.folders().await?)?;
        let left_out = with_those_below(&folders, &LEFT_OUT);
        let mut there = self.to.folders().await?;
        let mut paths: HashMap<String, Vec<String>> = HashMap::new();
        for folder in folders {
            if left_out.contains(&folder.id) {
                continue;
            }
            let above = folder.parent_id.as_ref().and_then(|id| paths.get(id));
            let mut path = above.cloned().unwrap_or_else(|| vec![top.to_owned()]);
            path.push(folder.name);
            // The server allows no more. What is deeper goes to the last one.
            path.truncate(DEEPEST);
            let mut parent = None;
            for name in &path {
                parent = Some(provide_folder(&self.to, &mut there, parent, name).await?);
            }
            self.places
                .extend(parent.map(|place| (folder.id.clone(), place)));
            paths.insert(folder.id, path);
        }
        self.left_out = left_out.into_iter().collect();
        Ok(())
    }

    /// Of the person's mail, what is to be copied.
    fn wanted(&self, mut more: Vec<Value>) -> Value {
        if !self.left_out.is_empty() {
            more.push(json!({"inMailboxOtherThan": self.left_out}));
        }
        all_of(more)
    }

    fn parcel(&self, message: &Message) -> OldMessage {
        let folders = message.mailbox_ids.keys();
        OldMessage {
            blob: message.blob_id.clone(),
            folders: folders
                .filter_map(|id| self.places.get(id).cloned())
                .collect(),
            keywords: flags(message).into_keys().collect(),
            received_at: message.received_at.clone(),
            size: message.size,
        }
    }

    /// Those that the shared mailbox does not have. The same message can be there several times
    /// at both, so they are counted. The ID of the content differs in a copy.
    async fn missing(
        &self,
        batch: Vec<Message>,
        first: OffsetDateTime,
        last: OffsetDateTime,
    ) -> Result<Vec<OldMessage>, MailError> {
        let filter = all_of(vec![json!({"after": written(first)?}), before(last)?]);
        let mut there = all_messages(&self.to, &filter).await?;
        let known = |message: &Message| (message.received_at.clone(), message.size);
        let ours: BTreeSet<_> = batch.iter().map(known).collect();
        there.retain(|message| ours.contains(&known(message)));
        let theirs: BTreeSet<_> = there.iter().map(known).collect();
        let doubtful: Vec<&Message> = batch
            .iter()
            .filter(|m| theirs.contains(&known(m)))
            .collect();
        let in_copy: Vec<&Message> = there.iter().collect();
        let ours = digests(&self.from, &doubtful).await?;
        let theirs = digests(&self.to, &in_copy).await?;
        let mut copies: BTreeMap<(&String, &String), usize> = BTreeMap::new();
        for message in &there {
            if let Some(digest) = theirs.get(&message.blob_id) {
                *copies.entry((&message.received_at, digest)).or_default() += 1;
            }
        }
        let mut missing = Vec::new();
        for message in &batch {
            let copy = ours
                .get(&message.blob_id)
                .and_then(|digest| copies.get_mut(&(&message.received_at, digest)));
            match copy {
                Some(left) if *left > 0 => *left -= 1,
                _ => missing.push(self.parcel(message)),
            }
        }
        Ok(missing)
    }
}

#[async_trait::async_trait]
impl OldMail for StalwartOldMail {
    async fn count(&self) -> Result<OldMailCount, MailError> {
        let total = async |filter: Value| {
            let page = query(&self.from, &filter, 0, 1).await?;
            page.total
                .ok_or_else(|| MailError::Protocol("Email query without total".into()))
        };
        let mut unreadable = 0;
        for kind in ENCRYPTED {
            let header = json!({"header": ["Content-Type", kind]});
            unreadable += total(self.wanted(vec![header])).await?;
        }
        Ok(OldMailCount {
            messages: total(self.wanted(Vec::new())).await?,
            unreadable,
        })
    }

    async fn next(&self, after: Option<OffsetDateTime>) -> Result<Option<OldMailBatch>, MailError> {
        let mut since = Vec::new();
        if let Some(after) = after {
            // The server counts this second as well.
            since.push(json!({"after": written(after + Duration::SECOND)?}));
        }
        let page = query(&self.from, &self.wanted(since.clone()), 0, BATCH).await?;
        let mut batch = messages(&self.from, &page.ids).await?;
        let mut times = Vec::with_capacity(batch.len());
        for message in &batch {
            times.push(at(&message.received_at)?);
        }
        let (Some(first), Some(last)) = (times.iter().min(), times.iter().max()) else {
            return Ok(None);
        };
        let (first, last) = (*first, *last);
        if page.ids.len() >= BATCH {
            since.push(before(last)?);
            batch = all_messages(&self.from, &self.wanted(since)).await?;
        }
        batch.sort_by(|a, b| (&a.received_at, &a.id).cmp(&(&b.received_at, &b.id)));
        let messages = batch.len() as u64;
        let missing = self.missing(batch, first, last).await?;
        Ok(Some(OldMailBatch {
            until: last,
            messages,
            bytes: missing.iter().map(|message| message.size).sum(),
            parts: parts(missing),
        }))
    }

    async fn used(&self) -> Result<u64, MailError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Used {
            #[serde(default)]
            used_disk_quota: u64,
        }
        let id = &self.to.account;
        let found: Used = self.engine.get("Account", id, &["usedDiskQuota"]).await?;
        Ok(found.used_disk_quota)
    }

    async fn copy(&self, part: &OldMailPart) -> Result<Copied, MailError> {
        let on = |names: &[String]| -> Map<String, Value> {
            names
                .iter()
                .map(|name| (name.clone(), true.into()))
                .collect()
        };
        // The keys keep the order, because JSON objects are sorted by them here.
        let emails: Map<String, Value> = part
            .0
            .iter()
            .enumerate()
            .map(|(index, message)| {
                let email = json!({
                    "blobId": message.blob,
                    "mailboxIds": on(&message.folders),
                    "keywords": on(&message.keywords),
                    "receivedAt": message.received_at,
                });
                (format!("{index:06}"), email)
            })
            .collect();
        let sent = emails.len();
        let done: SetResponse = call(&self.to, "Email/import", json!({"emails": emails})).await?;
        if done.created.len() + done.not_created.len() != sent {
            return Err(MailError::Protocol(
                "not one answer for each message".into(),
            ));
        }
        let mut copied = Copied::default();
        for (_, refused) in done.not_created {
            let folder = refused.properties.iter().any(|name| name == "mailboxIds");
            match refused.kind.as_str() {
                "overQuota" => copied.full = true,
                // Somebody has deleted a folder of the copy, or the shared mailbox is closed to us
                // since. The next attempt makes both again.
                "forbidden" => return Err(MailError::Busy),
                "invalidProperties" if folder => return Err(MailError::Busy),
                _ => {
                    let error = refusal("Email", refused);
                    tracing::warn!(%error, "the server does not take a copy of a message");
                    copied.refused += 1;
                }
            }
        }
        Ok(copied)
    }
}

#[cfg(test)]
mod tests {
    use secrecy::ExposeSecret;

    use super::*;

    fn message(size: u64) -> OldMessage {
        OldMessage {
            blob: "b".into(),
            folders: vec!["f".into()],
            keywords: Vec::new(),
            received_at: "2026-01-01T00:00:00Z".into(),
            size,
        }
    }

    #[test]
    fn a_request_has_a_size_that_the_server_can_do() {
        let sizes = |all: Vec<u64>| -> Vec<usize> {
            let parts = parts(all.into_iter().map(message).collect());
            parts.iter().map(|part| part.0.len()).collect()
        };
        assert_eq!(sizes(vec![]), [0; 0]);
        assert_eq!(sizes(vec![1; 401]), [200, 200, 1]);
        assert_eq!(sizes(vec![60_000_000, 40_000_000, 1]), [2, 1]);
        // One that is larger than that goes alone.
        assert_eq!(sizes(vec![1, 150_000_000, 1]), [1, 1, 1]);
    }

    #[test]
    fn junk_is_left_out_with_everything_below() {
        let folder = |id: &str, parent: Option<&str>, role: Option<&str>| Folder {
            id: id.into(),
            parent_id: parent.map(Into::into),
            role: role.map(Into::into),
            ..Folder::default()
        };
        let folders = [
            folder("inbox", None, Some("inbox")),
            folder("trash", None, Some("trash")),
            folder("old", Some("trash"), None),
            folder("older", Some("old"), None),
            folder("work", Some("inbox"), None),
        ];
        let found = with_those_below(&folders, &LEFT_OUT);
        assert_eq!(
            found.into_iter().collect::<Vec<_>>(),
            ["old", "older", "trash"]
        );
    }

    #[test]
    fn nobody_can_guess_the_password() {
        let (one, other) = (made_up(), made_up());
        assert_eq!(one.expose_secret().len(), 64);
        assert_ne!(one.expose_secret(), other.expose_secret());
    }
}
