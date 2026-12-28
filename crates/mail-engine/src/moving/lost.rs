//! [`LostMailbox`] for Stalwart.
//!
//! What is lost is found by content alone and never remembered, so a second run or one
//! after a kill sees for itself what is there. The key for the server that people use has
//! no right to change or delete anything.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use serde_json::json;
use uuid::Uuid;

use super::{
    MoveNode, Node,
    items::changes_what_is_added,
    keys::{Purpose, ShortKeys},
    mail::{self, Changes, DEEPEST, Folder, HASHED_BYTES, Listing, Message, Parcel, Side},
};
use crate::{
    AccountRef, Brought, DomainRef, Lost, LostMailbox, MailError, RESTORED,
    stalwart::{RawAccount, read_marker},
};

/// Not brought back: a program would remove a message with the first one at once, and the
/// second one says nothing any more.
const DROPPED: [&str; 2] = ["$deleted", "$recent"];
/// Marks of a move that was going on then.
const MOVING: &str = "rmv-";

pub struct StalwartLostMailbox {
    copy: Arc<Node>,
    live: Arc<Node>,
    domain: DomainRef,
    mailbox: AccountRef,
    /// What it was called in the copy.
    then: AccountRef,
    keys: ShortKeys,
    brought: AtomicU64,
    stopped: AtomicBool,
}

impl StalwartLostMailbox {
    /// `domain` and `mailbox` are those on the server that people use. `then` has the address and
    /// the mark at the time of the copy; its ID there is not known.
    pub async fn open(
        copy: MoveNode,
        live: MoveNode,
        domain: DomainRef,
        mailbox: AccountRef,
        then: AccountRef,
    ) -> Result<Self, MailError> {
        let live = Node::new(live)?;
        live.destroy_lost_mail_keys().await?;
        Ok(Self {
            copy: Arc::new(Node::new(copy)?),
            live: Arc::new(live),
            domain,
            mailbox,
            then,
            keys: ShortKeys::new(),
            brought: AtomicU64::new(0),
            stopped: AtomicBool::new(false),
        })
    }

    /// Domain and mailbox in the copy. IDs may differ from those of today.
    async fn then(&self) -> Result<Option<(Option<Uuid>, RawAccount)>, MailError> {
        let address = &self.then.address;
        let (local_part, domain) = address.split_once('@').ok_or(MailError::NotFound)?;
        let engine = &self.copy.engine;
        let Some(domain) = engine.lookup_domain(domain).await? else {
            return Ok(None);
        };
        let account = engine.lookup_account(&domain.id, local_part).await?;
        Ok(account
            // Never one that had the address only as an alias.
            .filter(|account| account.email_address == *address)
            // Nor one of somebody else who had this address.
            .filter(|account| account.is(&self.then))
            .map(|account| (read_marker(domain.description.as_deref()), account)))
    }

    async fn old_side(&self) -> Result<Side, MailError> {
        let (_, account) = self.then().await?.ok_or(MailError::NotFound)?;
        Ok(Side {
            client: self.keys.client(&self.copy, Purpose::Look).await?,
            account: account.id,
        })
    }

    async fn live_side(&self) -> Result<Side, MailError> {
        // The server gives the ID of a deleted mailbox to a new one.
        let account = self.live.engine.own_account(&self.mailbox).await?;
        let side = Side {
            client: self.keys.client(&self.live, Purpose::Add).await?,
            account: self.mailbox.id.clone(),
        };
        // A shared mailbox has no settings for encryption, and cannot have any.
        if !account.is_group() && changes_what_is_added(&side).await? {
            return Err(MailError::Conflict("encrypted_mailbox".into()));
        }
        Ok(side)
    }

    async fn compare(&self) -> Result<Compared, MailError> {
        self.live.engine.own_domain(&self.domain).await?;
        let (old, live) = tokio::try_join!(self.old_side(), self.live_side())?;
        let (then, now) = tokio::try_join!(whole(&old), whole(&live))?;
        let mut lost = missing(&then, &now)?;
        drop_known(&old, &live, &then, &now, &mut lost).await?;
        Ok(Compared {
            old,
            live,
            then,
            lost,
        })
    }

    async fn too_much(&self, bytes: u64) -> Result<u64, MailError> {
        let account = self.live.engine.own_account(&self.mailbox).await?;
        let quota = account.quotas.get("maxDiskQuota").copied();
        // Without one there is no limit.
        Ok(quota.map_or(0, |quota| {
            (account.used_disk_quota + bytes).saturating_sub(quota)
        }))
    }
}

/// Both mailboxes, and what is lost: number of a message in the copy, and the old folders
/// in which its content was.
struct Compared {
    old: Side,
    live: Side,
    then: Listing,
    lost: BTreeMap<u32, BTreeSet<String>>,
}

impl Compared {
    fn messages(&self) -> impl Iterator<Item = &Message> {
        self.lost.keys().filter_map(|n| self.then.messages.get(n))
    }

    fn bytes(&self) -> u64 {
        self.messages().map(|message| message.size).sum()
    }
}

/// A list that lacks a message would make it look lost.
async fn whole(side: &Side) -> Result<Listing, MailError> {
    for _ in 0..10 {
        let listing = side.list().await?;
        if listing.complete {
            return Ok(listing);
        }
    }
    Err(MailError::Busy)
}

/// The ID of a message's content begins with one byte for the kind of ID and 32 for the
/// hash, in base 32. The next letter already depends on whose it is.
fn content(message: &Message) -> Result<&str, MailError> {
    const LETTERS: usize = 33 * 8 / 5;
    message
        .blob_id
        .get(..LETTERS)
        .ok_or_else(|| MailError::Protocol("unexpected form of a blob ID".into()))
}

fn missing(then: &Listing, now: &Listing) -> Result<BTreeMap<u32, BTreeSet<String>>, MailError> {
    let mut known: HashMap<&str, Option<u32>> = HashMap::new();
    for message in now.messages.values() {
        known.insert(content(message)?, None);
    }
    let mut lost: BTreeMap<u32, BTreeSet<String>> = BTreeMap::new();
    for (number, message) in &then.messages {
        // Twice in the old mailbox: one message, in both folders.
        if let Some(first) = known.entry(content(message)?).or_insert(Some(*number)) {
            let folders = lost.entry(*first).or_default();
            folders.extend(message.mailbox_ids.keys().cloned());
        }
    }
    Ok(lost)
}

/// The form of an ID is a matter of the server, and another version could have another. If
/// that made the whole mailbox look lost, everything would be there twice. So what has the
/// size of a message that is there is compared by a hash that the server computes.
async fn drop_known(
    old: &Side,
    live: &Side,
    then: &Listing,
    now: &Listing,
    lost: &mut BTreeMap<u32, BTreeSet<String>>,
) -> Result<(), MailError> {
    let mut sizes: HashSet<u64> = now.messages.values().map(|m| m.size).collect();
    let suspects: Vec<(u32, &Message)> = lost
        .keys()
        .filter_map(|number| Some((*number, then.messages.get(number)?)))
        .filter(|(_, message)| sizes.contains(&message.size))
        .collect();
    sizes = suspects.iter().map(|(_, message)| message.size).collect();
    let mut there: Vec<&Message> = now.messages.values().collect();
    there.retain(|message| sizes.contains(&message.size));
    let asked: Vec<&Message> = suspects.iter().map(|(_, message)| *message).collect();
    let (theirs, ours) = tokio::try_join!(digests(old, &asked), digests(live, &there))?;
    let ours: HashSet<&String> = ours.values().collect();
    for (number, message) in suspects {
        if theirs
            .get(&message.blob_id)
            .is_some_and(|digest| ours.contains(digest))
        {
            lost.remove(&number);
        }
    }
    Ok(())
}

pub(super) async fn digests(
    side: &Side,
    mut left: &[&Message],
) -> Result<HashMap<String, String>, MailError> {
    let mut digests = HashMap::new();
    while let Some((first, mut rest)) = left.split_first() {
        let (mut blobs, mut bytes) = (vec![first.blob_id.as_str()], first.size);
        while let Some((next, after)) = rest.split_first()
            && blobs.len() < 100
            && bytes + next.size <= HASHED_BYTES
        {
            bytes += next.size;
            blobs.push(&next.blob_id);
            rest = after;
        }
        digests.extend(side.digests(&blobs).await?);
        left = rest;
    }
    Ok(digests)
}

pub(super) fn flags(message: &Message) -> BTreeMap<String, bool> {
    let mut keywords = message.keywords.clone();
    keywords.retain(|name, _| !DROPPED.contains(&name.as_str()) && !name.starts_with(MOVING));
    keywords
}

/// From the top of the mailbox to the place for what was in this old folder.
fn place(old: &[String]) -> Vec<String> {
    // What an earlier run has brought back, and got lost again, goes where it was.
    let below = match old.split_first() {
        Some((first, rest)) if first == RESTORED => rest,
        _ => old,
    };
    let mut path = vec![RESTORED.to_owned()];
    path.extend_from_slice(below);
    // The server allows no more.
    path.truncate(DEEPEST);
    path
}

/// ID of the place for each of these old folders. Creates those that are not there.
async fn places(
    old: &Side,
    live: &Side,
    wanted: &BTreeSet<String>,
) -> Result<HashMap<String, String>, MailError> {
    let mut there = live.folders().await?;
    let mut paths: HashMap<String, Vec<String>> = HashMap::new();
    let mut places = HashMap::new();
    for folder in mail::from_the_top(old.folders().await?)? {
        let above = folder.parent_id.as_ref().and_then(|id| paths.get(id));
        let mut path = above.cloned().unwrap_or_default();
        path.push(folder.name);
        if wanted.contains(&folder.id) {
            let mut parent = None;
            for name in place(&path) {
                parent = Some(provide_folder(live, &mut there, parent, &name).await?);
            }
            places.extend(parent.map(|id| (folder.id.clone(), id)));
        }
        paths.insert(folder.id, path);
    }
    Ok(places)
}

pub(super) async fn provide_folder(
    live: &Side,
    there: &mut Vec<Folder>,
    parent: Option<String>,
    name: &str,
) -> Result<String, MailError> {
    let found = there
        .iter()
        .find(|folder| folder.parent_id == parent && folder.name == name);
    if let Some(found) = found {
        return Ok(found.id.clone());
    }
    let value = json!({"name": name, "parentId": parent, "isSubscribed": true});
    let arguments = json!({"create": {"new": value}});
    let mut done = live
        .client
        .change("Mailbox", &live.account, arguments)
        .await?;
    let id = match done.not_created.remove("new") {
        None => mail::created_id("Mailbox", &done, "new")?,
        // The server does not tell capital letters from small ones in names.
        Some(refused) => match refused.existing_id.clone() {
            Some(existing) => existing,
            None => return Err(mail::refusal("Mailbox", refused)),
        },
    };
    there.push(Folder {
        id: id.clone(),
        name: name.to_owned(),
        parent_id: parent,
        ..Folder::default()
    });
    Ok(id)
}

#[async_trait::async_trait]
impl LostMailbox for StalwartLostMailbox {
    async fn domain_then(&self) -> Result<Option<Uuid>, MailError> {
        match self.then().await? {
            Some((None, _)) => Err(MailError::Conflict(
                "the copy does not say whose the domain was".into(),
            )),
            Some((owner, _)) => Ok(owner),
            None => Ok(None),
        }
    }

    async fn find(&self) -> Result<Lost, MailError> {
        let compared = self.compare().await?;
        let bytes = compared.bytes();
        Ok(Lost {
            messages: compared.lost.len() as u64,
            bytes,
            too_much: self.too_much(bytes).await?,
        })
    }

    async fn bring_back(&self) -> Result<Brought, MailError> {
        // By content, because the next list may show another number.
        let mut refused: HashSet<String> = HashSet::new();
        // The second time is to see that nothing is missing. The others are for messages
        // that the server did not take because something changed at the same time.
        for _ in 0..4 {
            let mut compared = self.compare().await?;
            let then = &compared.then;
            compared.lost.retain(|number, _| {
                let message = then.messages.get(number);
                let known = message.and_then(|message| content(message).ok());
                known.is_some_and(|content| !refused.contains(content))
            });
            if compared.lost.is_empty() {
                return Ok(Brought {
                    messages: self.brought(),
                    refused: refused.len() as u64,
                });
            }
            if self.too_much(compared.bytes()).await? > 0 {
                return Err(MailError::Conflict("the mailbox is full".into()));
            }
            let wanted = compared.lost.values().flatten().cloned().collect();
            let places = places(&compared.old, &compared.live, &wanted).await?;
            let mut order: Vec<(&String, u32)> = compared
                .lost
                .keys()
                .filter_map(|n| Some((&compared.then.messages.get(n)?.received_at, *n)))
                .collect();
            // In which mail programs show them.
            order.sort();
            let numbers: Vec<u32> = order.into_iter().map(|(_, number)| number).collect();
            let mut waiting = numbers.as_slice();
            while !waiting.is_empty() {
                if self.stopped.load(Ordering::Relaxed) {
                    return Err(MailError::Conflict("stopped".into()));
                }
                let parcels: Vec<Parcel> = mail::next_batch(&mut waiting, &compared.then)
                    .into_iter()
                    .map(|(number, message)| {
                        let folders = compared.lost.get(&number).into_iter().flatten();
                        let folders = folders
                            .filter_map(|old| Some((places.get(old)?.clone(), true)))
                            .collect();
                        Parcel::new(message, &folders, &flags(message))
                    })
                    .collect();
                // The keys end during a long run and are replaced.
                let (old, live) = tokio::try_join!(self.old_side(), self.live_side())?;
                let mut changes = Changes::default();
                let done = mail::transfer(&old, &live, parcels, &mut changes).await?;
                self.brought.fetch_add(done, Ordering::Relaxed);
                for (id, error) in changes.refused {
                    tracing::warn!(message = id, %error, "the server does not take a message");
                    let messages = compared.then.messages.values();
                    for message in messages.filter(|message| message.id == id) {
                        refused.insert(content(message)?.to_owned());
                    }
                }
            }
        }
        Err(MailError::Busy)
    }

    fn brought(&self) -> u64 {
        self.brought.load(Ordering::Relaxed)
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }

    async fn end(&self) -> Result<(), MailError> {
        self.keys.end([&self.copy, &self.live]).await
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;
    use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::method};

    use super::*;
    use crate::client::JmapClient;

    /// Blob IDs of two owners of the same content.
    fn message(id: &str, letter: char, owner: &str, folders: &[&str]) -> Message {
        Message {
            id: id.into(),
            blob_id: format!("{}{owner}", letter.to_string().repeat(52)),
            thread_id: "t".into(),
            mailbox_ids: folders.iter().map(|f| ((*f).to_owned(), true)).collect(),
            keywords: BTreeMap::new(),
            received_at: "2026-01-01T00:00:00Z".into(),
            size: 10,
        }
    }

    fn listing(messages: Vec<Message>) -> Listing {
        Listing {
            messages: (0..).zip(messages).collect(),
            stable: true,
            complete: true,
        }
    }

    #[test]
    fn only_content_that_is_nowhere_any_more_is_lost() {
        let then = listing(vec![
            message("moved", 'a', "old", &["in"]),
            message("lost", 'b', "old", &["in"]),
            message("twice", 'c', "old", &["in"]),
            message("again", 'c', "old", &["work"]),
            message("half", 'd', "old", &["in"]),
            message("other", 'd', "old", &["work"]),
        ]);
        let now = listing(vec![
            message("x", 'a', "new", &["work"]),
            message("y", 'd', "new", &["work"]),
            message("z", 'e', "new", &["in"]),
        ]);
        let set = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect();
        let lost = missing(&then, &now).unwrap();
        assert_eq!(
            lost,
            BTreeMap::from([(1, set(&["in"])), (2, set(&["in", "work"]))])
        );
        assert!(missing(&now, &now).unwrap().is_empty());

        let mut broken = message("b", 'a', "", &[]);
        broken.blob_id.truncate(20);
        assert!(missing(&then, &listing(vec![broken])).is_err());
    }

    /// Another version could write the same content under another ID.
    #[tokio::test]
    async fn the_same_content_with_another_id_is_not_lost() {
        let server = MockServer::start().await;
        let digest = |request: &Request| {
            let body: Value = request.body_json().unwrap();
            let call = &body["methodCalls"][0];
            let ids = call[1]["ids"].as_array().unwrap();
            // The hash is the last letter, and "z" is too large to be hashed.
            let list: Vec<Value> = ids
                .iter()
                .filter_map(|id| id.as_str().filter(|id| !id.ends_with('z')))
                .map(|id| json!({"id": id, "digest:sha-256": &id[id.len() - 1..]}))
                .collect();
            let result = json!({"list": list});
            ResponseTemplate::new(200)
                .set_body_json(json!({"methodResponses": [[call[0], result, "0"]]}))
        };
        Mock::given(method("POST"))
            .respond_with(digest)
            .mount(&server)
            .await;
        let client = JmapClient::for_content(&server.uri(), "key".into(), None).unwrap();
        let side = Side {
            client: Arc::new(client),
            account: "a".into(),
        };
        let then = listing(vec![
            message("same", 'a', "1", &["in"]),
            message("other", 'b', "2", &["in"]),
            message("unknown", 'c', "z", &["in"]),
            Message {
                size: 11,
                ..message("another size", 'd', "1", &["in"])
            },
        ]);
        let now = listing(vec![message("x", 'e', "1", &["in"])]);
        let mut lost = missing(&then, &now).unwrap();
        assert_eq!(lost.len(), 4);
        drop_known(&side, &side, &then, &now, &mut lost)
            .await
            .unwrap();
        assert_eq!(lost.into_keys().collect::<Vec<_>>(), [1, 2, 3]);
    }

    #[test]
    fn old_folders_lie_below_the_new_one() {
        let path = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        assert_eq!(place(&path(&["Inbox"])), path(&["Restored", "Inbox"]));
        assert_eq!(
            place(&path(&["Restored", "Inbox"])),
            path(&["Restored", "Inbox"])
        );
        assert_eq!(place(&path(&["Restored"])), path(&["Restored"]));
        let deep = path(&["1", "2", "3", "4", "5", "6", "7", "8", "9", "10"]);
        assert_eq!(place(&deep).len(), DEEPEST);
        assert_eq!(place(&deep)[9], "9");
    }

    #[test]
    fn flags_that_would_remove_it_again_are_left_out() {
        let mut old = message("m", 'a', "", &[]);
        for flag in ["$seen", "$deleted", "own", "rmv-0123-7"] {
            old.keywords.insert(flag.into(), true);
        }
        let kept: Vec<String> = flags(&old).into_keys().collect();
        assert_eq!(kept, ["$seen", "own"]);
    }

    #[test]
    fn the_key_for_the_mailbox_can_only_add() {
        for name in Purpose::Add.permissions().into_keys() {
            let harmful = ["Update", "Destroy", "Create"]
                .iter()
                .any(|word| name.ends_with(word));
            assert!(!harmful || name == "jmapMailboxCreate", "{name}");
        }
        let look = Purpose::Look.permissions();
        assert!(look.keys().all(|name| !name.contains("Create")
            && !name.contains("Import")
            && !name.ends_with("Update")));
    }
}
