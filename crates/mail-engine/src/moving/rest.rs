//! Everything except mail: contacts, calendars, files, sender identities,
//! filters, settings and shares.
//!
//! Each object is turned into a text that is the same on both servers if the
//! object is: IDs are replaced by what they stand for. Copying and comparing use
//! the same texts, so what one of them cannot see, the other cannot hide.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    time::{Duration, Instant},
};

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{
    StalwartMover,
    items::Account,
    mail::{Side, paths},
};
use crate::{Comparison, MailError, MoveItem, MoveWhat};

/// Files can take long. Those that are there stay for the next attempt.
const COPYING: Duration = Duration::from_secs(5 * 60);

const CREATED_AT_ONCE: usize = 200;
const REQUEST_BYTES: usize = 4_000_000;

/// The server makes these two scripts itself, out of the rules and the holiday
/// reply. They can only be switched on and off.
const MADE_SCRIPTS: [&str; 2] = ["managed", "vacation"];

/// An ID that no folder has. For scripts that name a folder which is gone.
const NO_FOLDER: &str = "9999";

/// For an event that does not say when it was made or changed.
const UNKNOWN_TIME: &str = "1970-01-01T00:00:00Z";

/// Objects that are inside others.
struct Kind {
    container: &'static str,
    object: &'static str,
    inside: &'static str,
    /// Set by the server.
    dropped: &'static [&'static str],
    /// Further arguments of every change.
    arguments: &'static [(&'static str, bool)],
}

const KINDS: [Kind; 2] = [
    Kind {
        container: "AddressBook",
        object: "ContactCard",
        inside: "addressBookIds",
        dropped: &["id"],
        arguments: &[],
    },
    Kind {
        container: "Calendar",
        object: "CalendarEvent",
        inside: "calendarIds",
        dropped: &["id", "updated", "isOrigin", "baseEventId"],
        // Nobody gets an invitation or a refusal because of a move.
        arguments: &[("sendSchedulingMessages", false)],
    },
];

/// An object with its text.
struct Entry {
    id: String,
    text: String,
    value: Value,
}

/// What exists only on one side. Equal objects may exist several times.
struct Difference<'a> {
    missing: Vec<&'a Entry>,
    extra: Vec<&'a Entry>,
}

impl<'a> Difference<'a> {
    fn between(source: &'a [Entry], target: &'a [Entry]) -> Self {
        let mut there: HashMap<&str, Vec<&Entry>> = HashMap::new();
        for entry in target {
            there.entry(&entry.text).or_default().push(entry);
        }
        let missing = source
            .iter()
            .filter(|entry| {
                there
                    .get_mut(entry.text.as_str())
                    .and_then(Vec::pop)
                    .is_none()
            })
            .collect();
        Self {
            missing,
            extra: there.into_values().flatten().collect(),
        }
    }

    fn is_empty(&self) -> bool {
        self.missing.is_empty() && self.extra.is_empty()
    }

    /// An object that differs is missing in one form and extra in the other.
    fn add_to(&self, result: &mut Comparison, item: &MoveItem, what: &str) {
        if self.is_empty() {
            return;
        }
        let (missing, extra) = (self.missing.len() as u64, self.extra.len() as u64);
        tracing::warn!(item = %item.id, what, missing, extra, "the copies differ");
        let different = missing.min(extra);
        result.different += different;
        result.missing += missing - different;
        result.extra += extra - different;
    }
}

struct Group {
    containers: Vec<Entry>,
    objects: Vec<Entry>,
    /// Text of the container that new objects go to.
    default: Option<String>,
}

fn string(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn without(value: &Value, dropped: &[&str]) -> Value {
    let mut value = value.clone();
    if let Some(value) = value.as_object_mut() {
        value.retain(|name, _| !dropped.contains(&name.as_str()));
    }
    value
}

/// The server adds this to an object that is made by JMAP, but not to one that came by CalDAV,
/// CardDAV or ActiveSync. So it is there before the copy is made, or the two would differ for ever.
fn complete(value: &mut Value, object: &str) {
    if object == "CalendarEvent" {
        if value["created"].is_null() {
            let known = value["updated"].as_str().unwrap_or(UNKNOWN_TIME);
            value["created"] = json!(known);
        }
        return;
    }
    let ordered = |part: &mut Value| {
        if part["components"].is_array() && part["isOrdered"].is_null() {
            part["isOrdered"] = json!(true);
        }
    };
    if let Some(name) = value.get_mut("name") {
        ordered(name);
    }
    let addresses = value.get_mut("addresses").and_then(Value::as_object_mut);
    if let Some(addresses) = addresses {
        addresses.values_mut().for_each(ordered);
    }
}

/// All `blobId` in an object, however deep.
fn blobs<'a>(value: &'a mut Value, found: &mut Vec<(&'a mut Value, Option<String>)>) {
    match value {
        Value::Object(object) => {
            let kind = ["mediaType", "contentType"]
                .iter()
                .find_map(|name| object.get(*name)?.as_str())
                .map(str::to_owned);
            for (name, value) in object {
                if name == "blobId" && value.is_string() {
                    found.push((value, kind.clone()));
                } else {
                    blobs(value, found);
                }
            }
        }
        Value::Array(list) => {
            for value in list {
                blobs(value, found);
            }
        }
        _ => {}
    }
}

/// Replaces the IDs of blobs by the digests of their content.
async fn with_digests(side: &Side, mut values: Vec<Value>) -> Result<Vec<Value>, MailError> {
    let mut found = Vec::new();
    for value in &mut values {
        blobs(value, &mut found);
    }
    let ids: Vec<String> = found.iter().map(|(id, _)| string(id)).collect();
    let ids: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
    let digests = side.digests(&ids.into_iter().collect::<Vec<_>>()).await?;
    for (id, _) in found {
        // A lost content has the ID as its text, so it is always a difference.
        if let Some(digest) = id.as_str().and_then(|id| digests.get(id)) {
            *id = digest.as_str().into();
        }
    }
    Ok(values)
}

/// Uploads the contents that an object names to the target.
async fn carry_blobs(source: &Side, target: &Side, value: &mut Value) -> Result<(), MailError> {
    let mut found = Vec::new();
    blobs(value, &mut found);
    for (id, kind) in found {
        let content = source
            .client
            .download(&source.account, &string(id))
            .await?
            // Deleted meanwhile, or lost. The comparison tells.
            .ok_or(MailError::Busy)?;
        let kind = kind.as_deref().unwrap_or("application/octet-stream");
        *id = target
            .client
            .upload(&target.account, content, kind)
            .await?
            .into();
    }
    Ok(())
}

/// Lists by pages: one answer holds only 500.
async fn list_all(side: &Side, object: &str) -> Result<Vec<Value>, MailError> {
    #[derive(Deserialize)]
    struct Page {
        ids: Vec<String>,
    }
    let mut ids: BTreeSet<String> = BTreeSet::new();
    let mut position = 0;
    loop {
        let arguments = json!({"accountId": side.account, "position": position, "limit": 5000});
        let page: Page = side
            .client
            .call(&format!("{object}/query"), arguments)
            .await?;
        if page.ids.is_empty() {
            break;
        }
        position += page.ids.len();
        ids.extend(page.ids);
    }
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let mut all = Vec::new();
    for ids in ids.chunks(500) {
        all.extend(side.get_all(object, Some(ids)).await?);
    }
    Ok(all)
}

async fn create_all(
    target: &Side,
    object: &str,
    arguments: &Map<String, Value>,
    values: Vec<Value>,
) -> Result<(), MailError> {
    let mut waiting = values.into_iter().peekable();
    while waiting.peek().is_some() {
        let mut batch = Map::new();
        let mut bytes = 0;
        while let Some(value) = waiting.next_if(|value| {
            bytes += value.to_string().len();
            batch.is_empty() || (batch.len() < CREATED_AT_ONCE && bytes < REQUEST_BYTES)
        }) {
            batch.insert(format!("{:03}", batch.len()), value);
        }
        let count = batch.len();
        let mut arguments = arguments.clone();
        arguments.insert("create".into(), batch.into());
        let done = target.change(object, arguments.into()).await?;
        if done.created.len() != count {
            return Err(MailError::Protocol(format!(
                "{object} neither created nor refused"
            )));
        }
    }
    Ok(())
}

async fn destroy_all(
    target: &Side,
    object: &str,
    arguments: &Map<String, Value>,
    entries: &[&Entry],
) -> Result<(), MailError> {
    for entries in entries.chunks(500) {
        let ids: Vec<&str> = entries.iter().map(|entry| entry.id.as_str()).collect();
        let mut arguments = arguments.clone();
        arguments.insert("destroy".into(), json!(ids));
        target.change(object, arguments.into()).await?;
    }
    Ok(())
}

impl Kind {
    fn arguments(&self) -> Map<String, Value> {
        self.arguments
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).into()))
            .collect()
    }

    async fn read(&self, side: &Side) -> Result<Group, MailError> {
        let mut listed = side.get_all(self.container, None).await?;
        // Two may be alike. The number tells them apart, on both sides.
        listed.sort_by_key(|value| {
            let id = string(&value["id"]);
            (id.len(), id)
        });
        let mut default = None;
        let mut containers: Vec<Entry> = Vec::new();
        for value in listed {
            let id = string(&value["id"]);
            let is_default = value["isDefault"] == true;
            let value = without(&value, &["id", "myRights", "isDefault", "shareWith"]);
            let alike = containers.iter().filter(|c| c.value == value).count();
            let text = format!("{alike} {value}");
            if is_default {
                default = Some(text.clone());
            }
            containers.push(Entry { id, text, value });
        }
        let texts: HashMap<&str, &str> = containers
            .iter()
            .map(|c| (c.id.as_str(), c.text.as_str()))
            .collect();
        let mut values = list_all(side, self.object).await?;
        for value in &mut values {
            complete(value, self.object);
        }
        let compared = values
            .iter()
            .map(|value| {
                let mut compared = without(value, self.dropped);
                let inside = value[self.inside].as_object().ok_or(MailError::Busy)?;
                let mut inside: Vec<&str> = inside
                    .keys()
                    .map(|id| texts.get(id.as_str()).copied().ok_or(MailError::Busy))
                    .collect::<Result<_, _>>()?;
                inside.sort_unstable();
                compared[self.inside] = json!(inside);
                Ok(compared)
            })
            .collect::<Result<_, MailError>>()?;
        let compared = with_digests(side, compared).await?;
        let objects = values
            .into_iter()
            .zip(compared)
            .map(|(value, compared)| Entry {
                id: string(&value["id"]),
                text: compared.to_string(),
                value: without(&value, self.dropped),
            })
            .collect();
        Ok(Group {
            containers,
            objects,
            default,
        })
    }

    async fn copy(&self, source: &Side, target: &Side) -> Result<(), MailError> {
        let from = self.read(source).await?;
        let to = self.read(target).await?;
        let objects = Difference::between(&from.objects, &to.objects);
        let containers = Difference::between(&from.containers, &to.containers);
        // A container that differs is made anew. All that is in it differs too.
        destroy_all(target, self.object, &self.arguments(), &objects.extra).await?;
        let none = Map::new();
        destroy_all(target, self.container, &none, &containers.extra).await?;
        let missing = containers.missing.iter().map(|c| c.value.clone()).collect();
        create_all(target, self.container, &none, missing).await?;

        let now = self.read(target).await?;
        let at_target: HashMap<&str, &str> = now
            .containers
            .iter()
            .map(|c| (c.text.as_str(), c.id.as_str()))
            .collect();
        if from.default != now.default
            && let Some(default) = &from.default
        {
            let id = at_target.get(default.as_str()).ok_or(MailError::Busy)?;
            target
                .change(self.container, json!({"onSuccessSetIsDefault": id}))
                .await?;
        }
        let ids: HashMap<&str, &str> = from
            .containers
            .iter()
            .filter_map(|c| Some((c.id.as_str(), *at_target.get(c.text.as_str())?)))
            .collect();
        let mut values = Vec::new();
        for entry in objects.missing {
            let mut value = entry.value.clone();
            let inside = value[self.inside].as_object().ok_or(MailError::Busy)?;
            let inside: BTreeMap<&str, bool> = inside
                .keys()
                .map(|id| Some((*ids.get(id.as_str())?, true)))
                .collect::<Option<_>>()
                .ok_or(MailError::Busy)?;
            value[self.inside] = json!(inside);
            carry_blobs(source, target, &mut value).await?;
            values.push(value);
        }
        create_all(target, self.object, &self.arguments(), values).await
    }
}

// Files -------------------------------------------------------------------

struct Files {
    entries: Vec<Entry>,
    /// Of each entry, the names from the top down.
    paths: Vec<Vec<String>>,
}

async fn read_files(side: &Side) -> Result<Files, MailError> {
    let mut waiting = list_all(side, "FileNode").await?;
    let mut known: HashMap<String, Vec<String>> = HashMap::new();
    let mut sorted = Vec::new();
    while !waiting.is_empty() {
        let (ready, rest): (Vec<Value>, Vec<Value>) = waiting
            .into_iter()
            .partition(|f| f["parentId"].as_str().is_none_or(|p| known.contains_key(p)));
        if ready.is_empty() {
            return Err(MailError::Busy);
        }
        for file in ready {
            let above = file["parentId"].as_str().and_then(|p| known.get(p));
            let mut path = above.cloned().unwrap_or_default();
            path.push(string(&file["name"]));
            known.insert(string(&file["id"]), path.clone());
            sorted.push((path, file));
        }
        waiting = rest;
    }
    let (paths, values): (Vec<_>, Vec<_>) = sorted.into_iter().unzip();
    let dropped = ["id", "myRights", "accessed", "changed", "shareWith"];
    let compared = values
        .iter()
        .zip(&paths)
        .map(|(value, path)| {
            let mut compared = without(value, &dropped);
            compared["parentId"] = json!(path);
            compared
        })
        .collect();
    let compared = with_digests(side, compared).await?;
    let entries = values
        .into_iter()
        .zip(compared)
        .map(|(value, compared)| Entry {
            id: string(&value["id"]),
            text: compared.to_string(),
            value,
        })
        .collect();
    Ok(Files { entries, paths })
}

async fn copy_files(source: &Side, target: &Side, end: Instant) -> Result<(), MailError> {
    let from = read_files(source).await?;
    let to = read_files(target).await?;
    let extra: BTreeSet<&str> = Difference::between(&from.entries, &to.entries)
        .extra
        .iter()
        .map(|entry| entry.id.as_str())
        .collect();
    let wrong: Vec<&Vec<String>> = to
        .entries
        .iter()
        .zip(&to.paths)
        .filter(|(entry, _)| extra.contains(entry.id.as_str()))
        .map(|(_, path)| path)
        .collect();
    // Whatever is in a folder that goes, goes too. From the bottom, because the
    // server keeps folders that are not empty.
    let mut going: Vec<(&Entry, usize)> = to
        .entries
        .iter()
        .zip(&to.paths)
        .filter(|(_, path)| wrong.iter().any(|wrong| path.starts_with(wrong)))
        .map(|(entry, path)| (entry, path.len()))
        .collect();
    going.sort_by_key(|(_, depth)| std::cmp::Reverse(*depth));
    let none = Map::new();
    for level in going.chunk_by(|a, b| a.1 == b.1) {
        let level: Vec<&Entry> = level.iter().map(|(entry, _)| *entry).collect();
        destroy_all(target, "FileNode", &none, &level).await?;
    }

    let gone: BTreeSet<&str> = going.iter().map(|(entry, _)| entry.id.as_str()).collect();
    let mut there: HashMap<&[String], String> = to
        .entries
        .iter()
        .zip(&to.paths)
        .filter(|(entry, _)| !gone.contains(entry.id.as_str()))
        .map(|(entry, path)| (path.as_slice(), entry.id.clone()))
        .collect();
    for (entry, path) in from.entries.iter().zip(&from.paths) {
        if there.contains_key(path.as_slice()) {
            continue;
        }
        if Instant::now() > end {
            return Err(MailError::Busy);
        }
        let above = &path[..path.len() - 1];
        let mut value = without(
            &entry.value,
            &[
                "id",
                "myRights",
                "accessed",
                "changed",
                "shareWith",
                "size",
                "type",
                "parentId",
            ],
        );
        if let Some(value) = value.as_object_mut() {
            value.retain(|name, value| {
                !value.is_null() && (name != "isSubscribed" || above.is_empty())
            });
        }
        if !above.is_empty() {
            value["parentId"] = there.get(above).ok_or(MailError::Busy)?.as_str().into();
        }
        carry_blobs(source, target, &mut value).await?;
        let id = target.create("FileNode", value).await?;
        there.insert(path, id);
    }
    Ok(())
}

// Filters -----------------------------------------------------------------

/// Rules, holiday reply and scripts share one place where only one is active, so
/// they are written together, always in the same order.
struct Filters {
    rules: Vec<Value>,
    holiday: Value,
    scripts: BTreeMap<String, String>,
    active: Option<String>,
    /// Texts of all of it.
    entries: Vec<Entry>,
}

/// Folders of one mailbox: the ID of each with that of the same one at the target.
struct FolderIds {
    at_target: HashMap<String, String>,
    inbox: String,
}

impl FolderIds {
    async fn read(source: &Side, target: &Side) -> Result<(Self, Self), MailError> {
        let from = paths(source.folders().await?)?;
        let to = paths(target.folders().await?)?;
        let inbox = to
            .iter()
            .find(|(_, folder)| folder.role.as_deref() == Some("inbox"))
            .map(|(_, folder)| folder.id.clone())
            .ok_or(MailError::Busy)?;
        let same = to.iter().map(|(_, f)| (f.id.clone(), f.id.clone()));
        let own = Self {
            at_target: same.collect(),
            inbox: inbox.clone(),
        };
        let to: HashMap<String, String> = to.into_iter().map(|(p, f)| (p, f.id)).collect();
        let at_target = from
            .into_iter()
            .map(|(path, folder)| Some((folder.id, to.get(&path)?.clone())))
            .collect::<Option<_>>()
            .ok_or(MailError::Busy)?;
        Ok((Self { at_target, inbox }, own))
    }

    /// For a folder that is gone the server takes the inbox. Its old number could
    /// belong to another folder at the target.
    fn in_rule(&self, rule: &mut Value) {
        for name in ["moveTo", "copyTo"] {
            let Some(folders) = rule["actions"][name].as_object() else {
                continue;
            };
            let folders: BTreeMap<&str, bool> = folders
                .keys()
                .map(|id| (self.at_target.get(id).unwrap_or(&self.inbox).as_str(), true))
                .collect();
            rule["actions"][name] = json!(folders);
        }
    }

    /// Scripts can name folders by their ID: `:mailboxid "abc"`.
    fn in_script(&self, script: &str) -> String {
        const TAG: &str = ":mailboxid";
        let mut result = String::with_capacity(script.len());
        let mut rest = script;
        while let Some(found) = rest.to_ascii_lowercase().find(TAG) {
            let (before, after) = rest.split_at(found + TAG.len());
            result.push_str(before);
            rest = after;
            let trimmed = after.trim_start();
            let Some((id, _)) = trimmed
                .strip_prefix('"')
                .and_then(|text| text.split_once('"'))
            else {
                continue;
            };
            let space = after.len() - trimmed.len();
            result.push_str(&after[..space]);
            let id_at_target = self.at_target.get(id).map_or(NO_FOLDER, String::as_str);
            result.push_str(&format!("\"{id_at_target}\""));
            rest = &after[space + id.len() + 2..];
        }
        result + rest
    }
}

impl Filters {
    async fn read(side: &Side, folders: &FolderIds) -> Result<Self, MailError> {
        let mut rules = side.get_all("x:MailRule", None).await?;
        rules.sort_by_key(|rule| {
            let id = string(&rule["id"]);
            (rule["position"].as_u64(), id.len(), id)
        });
        let mut entries = Vec::new();
        for (index, rule) in rules.iter_mut().enumerate() {
            let id = string(&rule["id"]);
            *rule = without(rule, &["id"]);
            folders.in_rule(rule);
            entries.push(Entry {
                id,
                text: format!("rule {index} {rule}"),
                value: Value::Null,
            });
        }
        let holiday = side
            .get_all("VacationResponse", None)
            .await?
            .first()
            .map(|holiday| without(holiday, &["id"]))
            .ok_or(MailError::Busy)?;
        let mut entry = |text: String| {
            entries.push(Entry {
                id: String::new(),
                text,
                value: Value::Null,
            });
        };
        entry(format!("holiday {holiday}"));
        let mut scripts = BTreeMap::new();
        let mut active = None;
        for script in side.get_all("SieveScript", None).await? {
            let name = string(&script["name"]);
            if script["isActive"] == true {
                active = Some(name.clone());
            }
            if MADE_SCRIPTS.contains(&name.as_str()) {
                continue;
            }
            let content = side
                .client
                .download(&side.account, &string(&script["blobId"]))
                .await?
                .ok_or(MailError::Busy)?;
            let content = String::from_utf8(content)
                .map_err(|_| MailError::Protocol("a script that is no text".into()))?;
            let content = folders.in_script(&content);
            entry(format!("script {name:?} {content}"));
            scripts.insert(name, content);
        }
        entry(format!("active {active:?}"));
        Ok(Self {
            rules,
            holiday,
            scripts,
            active,
            entries,
        })
    }

    async fn write(&self, target: &Side) -> Result<(), MailError> {
        let none = Map::new();
        target
            .change("SieveScript", json!({"onSuccessDeactivateScript": true}))
            .await?;
        for object in ["SieveScript", "x:MailRule"] {
            let ids: Vec<Value> = target
                .get_all(object, None)
                .await?
                .iter()
                .filter(|o| {
                    !MADE_SCRIPTS.contains(&o["name"].as_str().unwrap_or_default())
                        || object != "SieveScript"
                })
                .map(|object| object["id"].clone())
                .collect();
            if !ids.is_empty() {
                target.change(object, json!({"destroy": ids})).await?;
            }
        }
        // One by one: rules with the same position run in the order of creation.
        for rule in &self.rules {
            create_all(target, "x:MailRule", &none, vec![rule.clone()]).await?;
        }
        target
            .change(
                "VacationResponse",
                json!({"update": {"singleton": self.holiday}}),
            )
            .await?;
        for (name, content) in &self.scripts {
            let blob = target
                .client
                .upload(
                    &target.account,
                    content.clone().into_bytes(),
                    "application/sieve",
                )
                .await?;
            let value = json!({"name": name, "blobId": blob});
            create_all(target, "SieveScript", &none, vec![value]).await?;
        }
        let there = target.get_all("SieveScript", None).await?;
        let active = there.iter().find(|s| s["isActive"] == true);
        if active.and_then(|s| s["name"].as_str()) == self.active.as_deref() {
            return Ok(());
        }
        let wanted = there
            .iter()
            .find(|s| s["name"].as_str() == self.active.as_deref());
        let arguments = match wanted {
            Some(script) => json!({"onSuccessActivateScript": script["id"]}),
            None => json!({"onSuccessDeactivateScript": true}),
        };
        target.change("SieveScript", arguments).await.map(drop)
    }
}

// Lists and settings --------------------------------------------------------

fn plain(values: Vec<Value>, dropped: &[&str]) -> Vec<Entry> {
    values
        .into_iter()
        .map(|value| {
            let id = string(&value["id"]);
            let value = without(&value, dropped);
            Entry {
                id,
                text: value.to_string(),
                value,
            }
        })
        .collect()
}

/// Lists of addresses.
const SENDERS: [&str; 2] = ["x:BlockedSender", "x:SafeSender"];

async fn senders(side: &Side, object: &str) -> Result<Vec<Entry>, MailError> {
    let values = side.get_all(object, None).await?;
    let addresses = values
        .iter()
        .map(|value| json!({"id": value["id"], "address": value["address"]}))
        .collect();
    Ok(plain(addresses, &["id"]))
}

async fn working_hours(side: &Side, item: &MoveItem) -> Result<Value, MailError> {
    // Only a person has them.
    if matches!(item.what, MoveWhat::Shared(_)) {
        return Ok(Value::Null);
    }
    let settings = side
        .get_all("x:CalendarSettings", Some(&["singleton"]))
        .await?;
    let hours = settings.first().map(|all| all["workingHours"].clone());
    hours.ok_or_else(|| MailError::Protocol("a mailbox without settings".into()))
}

/// Sender identities. `owner` is the mailbox at the target: the server refuses an
/// identity with an address that it does not have, and there may be such from
/// former times.
async fn identities(
    side: &Side,
    names: &BTreeSet<String>,
    item: &MoveItem,
) -> Result<Vec<Entry>, MailError> {
    let mut values = side.get_all("Identity", None).await?;
    values.retain(|identity| {
        let email = identity["email"].as_str().unwrap_or_default();
        let Some((local, at)) = email.rsplit_once('@') else {
            return true;
        };
        let base = local.split('+').next().unwrap_or_default();
        let own = names.contains(email) || names.contains(&format!("{base}@{at}"));
        if !own {
            tracing::warn!(item = %item.id, "an identity with a former address stays behind");
        }
        own
    });
    Ok(plain(values, &["id", "mayDelete"]))
}

async fn copy_list(
    target: &Side,
    object: &str,
    from: &[Entry],
    to: &[Entry],
) -> Result<(), MailError> {
    let difference = Difference::between(from, to);
    let none = Map::new();
    destroy_all(target, object, &none, &difference.extra).await?;
    let missing = difference.missing.iter().map(|e| e.value.clone()).collect();
    create_all(target, object, &none, missing).await
}

// Shares ------------------------------------------------------------------

/// IDs of the mailboxes of all domains that move together, on both servers.
struct Accounts {
    source: BTreeMap<String, String>,
    target: BTreeMap<String, String>,
}

/// One object that is or can be shared.
struct Share {
    /// Kind and name, the same on both servers.
    key: String,
    object: &'static str,
    id: String,
    /// Rights by address.
    rights: BTreeMap<String, BTreeSet<String>>,
}

fn rights(
    shares: &Value,
    accounts: &BTreeMap<String, String>,
    item: &MoveItem,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut result = BTreeMap::new();
    for (account, rights) in shares.as_object().into_iter().flatten() {
        let Some(address) = accounts.get(account) else {
            tracing::warn!(item = %item.id, "a share with a mailbox that does not move is lost");
            continue;
        };
        let rights = rights.as_object().into_iter().flatten();
        let rights: BTreeSet<String> = rights
            .filter(|(_, granted)| **granted == true)
            .map(|(name, _)| name.clone())
            .collect();
        if !rights.is_empty() {
            result.insert(address.clone(), rights);
        }
    }
    result
}

async fn shares(
    side: &Side,
    accounts: &BTreeMap<String, String>,
    item: &MoveItem,
) -> Result<Vec<Share>, MailError> {
    let mut all = Vec::new();
    for (path, folder) in paths(side.folders().await?)? {
        all.push(Share {
            key: path,
            object: "Mailbox",
            id: folder.id,
            rights: rights(&folder.share_with, accounts, item),
        });
    }
    for kind in &KINDS {
        // Read once more for the shares, which are no part of the texts.
        let listed = side.get_all(kind.container, None).await?;
        let shared: HashMap<String, Value> = listed
            .into_iter()
            .map(|mut c| (string(&c["id"]), c["shareWith"].take()))
            .collect();
        for container in kind.read(side).await?.containers {
            let shared = shared.get(&container.id).ok_or(MailError::Busy)?;
            all.push(Share {
                key: container.text,
                object: kind.container,
                rights: rights(shared, accounts, item),
                id: container.id,
            });
        }
    }
    let files = read_files(side).await?;
    for (entry, path) in files.entries.into_iter().zip(files.paths) {
        all.push(Share {
            key: json!(path).to_string(),
            object: "FileNode",
            rights: rights(&entry.value["shareWith"], accounts, item),
            id: entry.id,
        });
    }
    Ok(all)
}

async fn copy_shares(
    source: &Side,
    target: &Side,
    accounts: &Accounts,
    item: &MoveItem,
) -> Result<(), MailError> {
    let ids: HashMap<&str, &str> = accounts
        .target
        .iter()
        .map(|(id, address)| (address.as_str(), id.as_str()))
        .collect();
    let wanted: HashMap<(&str, String), Share> = shares(source, &accounts.source, item)
        .await?
        .into_iter()
        .map(|share| ((share.object, share.key.clone()), share))
        .collect();
    for share in shares(target, &accounts.target, item).await? {
        let Some(wanted) = wanted.get(&(share.object, share.key)) else {
            continue;
        };
        if wanted.rights == share.rights {
            continue;
        }
        let rights: BTreeMap<&str, BTreeMap<&str, bool>> = wanted
            .rights
            .iter()
            // Not there yet. The comparison tells if it stays so.
            .filter_map(|(address, rights)| {
                let rights = rights.iter().map(|right| (right.as_str(), true)).collect();
                Some((*ids.get(address.as_str())?, rights))
            })
            .collect();
        let patch = json!({"update": {share.id: {"shareWith": rights}}});
        target.change(share.object, patch).await?;
    }
    Ok(())
}

fn share_entries(shares: Vec<Share>) -> Vec<Entry> {
    shares
        .into_iter()
        .filter(|share| !share.rights.is_empty())
        .map(|share| Entry {
            text: format!("{} {} {:?}", share.object, share.key, share.rights),
            id: share.id,
            value: Value::Null,
        })
        .collect()
}

impl StalwartMover {
    async fn both_accounts(&self) -> Result<Accounts, MailError> {
        let mut accounts = Accounts {
            source: BTreeMap::new(),
            target: BTreeMap::new(),
        };
        for of in &self.job.domains {
            let source = Self::accounts(&self.source.engine.client, &of.source.0);
            accounts.source.extend(source.await?);
            let target = self.own_target(of).await?.id.0;
            let target = Self::accounts(&self.target.engine.client, &target);
            accounts.target.extend(target.await?);
        }
        Ok(accounts)
    }

    /// Everything that somebody may write as, at the target.
    async fn own_names(&self, owner: &Account) -> Result<BTreeSet<String>, MailError> {
        let mut names = BTreeSet::from([owner.email_address.clone()]);
        for of in &self.job.domains {
            let id = self.own_target(of).await?.id.0;
            let aliases = owner.aliases.values();
            // Without the mark, which is switched off.
            let aliases = aliases.filter(|a| a.enable && a.domain_id == id);
            names.extend(aliases.map(|a| format!("{}@{}", a.name, of.name)));
        }
        Ok(names)
    }

    pub(super) async fn copy_others(&self, item: &MoveItem) -> Result<(), MailError> {
        if matches!(item.what, MoveWhat::Forwarder(_)) {
            return Ok(());
        }
        let end = Instant::now() + COPYING;
        let (source, target) = self.sides(item).await?;
        for kind in &KINDS {
            kind.copy(&source, &target).await?;
        }
        copy_files(&source, &target, end).await?;

        let owner = self.target_owner(item).await?;
        let from = identities(&source, &self.own_names(&owner).await?, item).await?;
        // Whatever is at the target belongs to it, whoever made it.
        let to = plain(
            target.get_all("Identity", None).await?,
            &["id", "mayDelete"],
        );
        copy_list(&target, "Identity", &from, &to).await?;
        for object in SENDERS {
            let from = senders(&source, object).await?;
            let to = senders(&target, object).await?;
            copy_list(&target, object, &from, &to).await?;
        }
        let hours = working_hours(&source, item).await?;
        if hours != working_hours(&target, item).await? {
            let patch = json!({"update": {"singleton": {"workingHours": hours}}});
            target.change("x:CalendarSettings", patch).await?;
        }

        let (folders, own) = FolderIds::read(&source, &target).await?;
        let from = Filters::read(&source, &folders).await?;
        let to = Filters::read(&target, &own).await?;
        if !Difference::between(&from.entries, &to.entries).is_empty() {
            from.write(&target).await?;
        }
        copy_shares(&source, &target, &self.both_accounts().await?, item).await
    }

    /// The part of [`Comparison`] about everything but mail. Changes nothing.
    pub(super) async fn compare_others(
        &self,
        item: &MoveItem,
        result: &mut Comparison,
    ) -> Result<(), MailError> {
        let (source, target) = self.sides(item).await?;
        let mut add = |what: &str, from: &[Entry], to: &[Entry]| {
            result.others += from.len() as u64;
            Difference::between(from, to).add_to(result, item, what);
        };
        for kind in &KINDS {
            let (from, to) = (kind.read(&source).await?, kind.read(&target).await?);
            add(kind.container, &from.containers, &to.containers);
            add(kind.object, &from.objects, &to.objects);
            let default = |group: &Group| {
                let text = group.default.clone().unwrap_or_default();
                plain(vec![json!({"default": text})], &[])
            };
            add("default", &default(&from), &default(&to));
        }
        let (from, to) = (read_files(&source).await?, read_files(&target).await?);
        add("FileNode", &from.entries, &to.entries);
        let owner = self.target_owner(item).await?;
        let from = identities(&source, &self.own_names(&owner).await?, item).await?;
        let to = plain(
            target.get_all("Identity", None).await?,
            &["id", "mayDelete"],
        );
        add("Identity", &from, &to);
        for object in SENDERS {
            let (from, to) = (
                senders(&source, object).await?,
                senders(&target, object).await?,
            );
            add(object, &from, &to);
        }
        let from = plain(vec![working_hours(&source, item).await?], &[]);
        let to = plain(vec![working_hours(&target, item).await?], &[]);
        add("working hours", &from, &to);

        match FolderIds::read(&source, &target).await {
            Ok((folders, own)) => {
                let from = Filters::read(&source, &folders).await?;
                let to = Filters::read(&target, &own).await?;
                add("filters", &from.entries, &to.entries);
            }
            // Folders differ, and that is in the result already.
            Err(MailError::Busy) if result.missing + result.different > 0 => return Ok(()),
            Err(error) => return Err(error),
        }
        let accounts = self.both_accounts().await?;
        let from = share_entries(shares(&source, &accounts.source, item).await?);
        let to = share_entries(shares(&target, &accounts.target, item).await?);
        result.others += from.len() as u64;
        Difference::between(&from, &to).add_to(result, item, "shares");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the server answered for objects that came by CalDAV, CardDAV and ActiveSync.
    #[test]
    fn what_the_server_adds_to_a_copy_is_there_before() {
        let mut event = json!({"uid": "a", "updated": "2026-12-29T00:00:00Z"});
        complete(&mut event, "CalendarEvent");
        assert_eq!(event["created"], "2026-12-29T00:00:00Z");
        let mut event = json!({"uid": "a", "created": "2020-01-01T00:00:00Z",
            "updated": "2026-12-29T00:00:00Z"});
        complete(&mut event, "CalendarEvent");
        assert_eq!(event["created"], "2020-01-01T00:00:00Z", "a real one stays");
        let mut event = json!({"uid": "a"});
        complete(&mut event, "CalendarEvent");
        assert_eq!(event["created"], UNKNOWN_TIME);

        let parts = json!([{"kind": "surname", "value": "Bert"}]);
        let mut card = json!({"name": {"full": "Bert", "components": parts},
            "addresses": {"k1": {"components": parts}, "k2": {"full": "Street 1"}}});
        complete(&mut card, "ContactCard");
        assert_eq!(card["name"]["isOrdered"], true);
        assert_eq!(card["addresses"]["k1"]["isOrdered"], true);
        assert!(card["addresses"]["k2"].get("isOrdered").is_none());
        assert!(card.get("created").is_none());
        let mut card = json!({"name": {"full": "Bert"}});
        complete(&mut card, "ContactCard");
        assert_eq!(card, json!({"name": {"full": "Bert"}}));
    }

    #[test]
    fn folder_ids_in_scripts_are_translated() {
        let folders = FolderIds {
            at_target: HashMap::from([("f".to_owned(), "h".to_owned())]),
            inbox: "a".into(),
        };
        let script =
            "fileinto :MailboxId \"f\" \"A\";\r\nfileinto :mailboxid\t\"x\" \"B\"; # :mailboxid";
        assert_eq!(
            folders.in_script(script),
            "fileinto :MailboxId \"h\" \"A\";\r\nfileinto :mailboxid\t\"9999\" \"B\"; # :mailboxid"
        );
        let mut rule = json!({"actions": {"moveTo": {"f": true}, "copyTo": {"x": true}}});
        folders.in_rule(&mut rule);
        let expected = json!({"actions": {"moveTo": {"h": true}, "copyTo": {"a": true}}});
        assert_eq!(rule, expected);
    }

    #[test]
    fn equal_objects_are_counted() {
        let entries = |texts: &[&str]| -> Vec<Entry> {
            let entry = |text: &&str| Entry {
                id: String::new(),
                text: (*text).into(),
                value: Value::Null,
            };
            texts.iter().map(entry).collect()
        };
        let (from, to) = (entries(&["a", "a", "b", "c"]), entries(&["a", "c", "d"]));
        let found = Difference::between(&from, &to);
        assert_eq!((found.missing.len(), found.extra.len()), (2, 1));
        let item = MoveItem {
            id: uuid::Uuid::nil(),
            domain: uuid::Uuid::nil(),
            address: String::new(),
            source_id: String::new(),
            target_id: None,
            what: MoveWhat::Forwarder(crate::MoveForwarder::default()),
        };
        let mut result = Comparison::default();
        found.add_to(&mut result, &item, "test");
        assert_eq!((result.missing, result.different, result.extra), (1, 1, 0));
    }
}
