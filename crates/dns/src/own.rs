//! Entries in a zone of the platform itself, at Cloudflare: one address per
//! customer domain and the list of all mail servers for SPF.
//!
//! Only entries with our comment are changed or deleted. The one exception is
//! an entry that already has the right value: somebody made it by hand, and it is
//! taken over.

use std::{collections::BTreeSet, net::IpAddr};

use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::{
    Cloudflare, CloudflareError, ExpectedRecord, RecordPurpose,
    cloudflare::{PAGES, Record, same_name},
    judge::{self, Judgement, Verdict},
    text,
};

/// How our entries are recognized. Changing it would orphan all of them.
const MARK: &str = "Managed by the mail platform, do not change";
/// Seconds. The shortest that Cloudflare allows, because a domain that moves is
/// out of reach for mail programs that long.
const TTL: u32 = 60;
/// With more names, reading the whole zone takes fewer requests.
const FEW: usize = 10;
/// Enough for 400,000 entries.
const ALL_PAGES: (usize, usize) = (2000, 200);
/// Cloudflare's limit for one batch in a free zone.
const BATCH: usize = 200;
/// After so many entries that Cloudflare refuses, the fault is not in the entries.
const MAX_REFUSED: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "UPPERCASE")]
#[schema(as = MailNameType)]
pub enum OwnType {
    A,
    Aaaa,
    Txt,
}

impl OwnType {
    const ALL: [Self; 3] = [Self::A, Self::Aaaa, Self::Txt];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::Aaaa => "AAAA",
            Self::Txt => "TXT",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }

    /// Number in DNS answers.
    pub(crate) const fn code(self) -> u16 {
        match self {
            Self::A => 1,
            Self::Aaaa => 28,
            Self::Txt => 16,
        }
    }

    fn is_same(self, a: &str, b: &str) -> bool {
        match self {
            Self::A | Self::Aaaa => {
                matches!((a.parse::<IpAddr>(), b.parse::<IpAddr>()), (Ok(a), Ok(b)) if a == b)
            }
            Self::Txt => a == b,
        }
    }
}

/// What has to be in the zone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnEntry {
    pub name: String,
    pub kind: OwnType,
    /// An address, or an SPF record. None: the entry has to go.
    pub value: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placed {
    Done,
    /// Somebody else made an entry at this name that contradicts it.
    InTheWay,
    /// Cloudflare refuses it.
    Refused,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placement {
    /// In the order of the entries.
    pub results: Vec<Placed>,
    /// Entries with our comment that nobody asked for. They stay: after the loss
    /// of a database, mail of customers may still depend on them.
    pub unknown: usize,
}

enum Edit {
    Delete(String),
    Patch(String, Value),
    Post(Value),
}

impl Cloudflare {
    /// Brings the entries into the wanted state. `complete`: they are all that the
    /// platform wants, and the whole zone is compared. Can be repeated at any time.
    pub async fn place(
        &self,
        token: &SecretString,
        zone: &str,
        entries: &[OwnEntry],
        complete: bool,
    ) -> Result<Placement, CloudflareError> {
        let id = self.find_zone(token, zone).await?.id;
        let path = ["zones", &id, "dns_records"];
        let below = format!(".{zone}");
        let names: BTreeSet<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
        let mut existing: Vec<Record> = Vec::new();
        if complete || names.len() > FEW {
            existing = self
                .list(token, &path, ("name.endswith", &below), ALL_PAGES, true)
                .await?;
        } else {
            for name in &names {
                let filter = ("name.exact", *name);
                existing.extend(
                    self.list::<Record>(token, &path, filter, PAGES, true)
                        .await?,
                );
            }
        }

        let mut results = vec![Placed::Done; entries.len()];
        let mut work = Vec::new();
        for (number, entry) in entries.iter().enumerate() {
            let (edits, placed) = edits(entry, &existing);
            results[number] = placed;
            if !edits.is_empty() {
                work.push((number, edits));
            }
        }
        for number in self.write(token, &id, work).await? {
            results[number] = Placed::Refused;
        }
        let unknown = if complete {
            let ours = existing.iter().filter(|record| is_ours(record));
            let known: BTreeSet<(String, &str)> = entries
                .iter()
                .map(|entry| (entry.name.to_ascii_lowercase(), entry.kind.as_str()))
                .collect();
            ours.filter(|r| !known.contains(&(r.name.to_ascii_lowercase(), r.kind.as_str())))
                .count()
        } else {
            0
        };
        Ok(Placement { results, unknown })
    }

    /// Returns the numbers of the entries that Cloudflare refused. A batch is
    /// written completely or not at all, so one bad entry is searched by halves:
    /// it must not hold up the others.
    async fn write(
        &self,
        token: &SecretString,
        zone: &str,
        work: Vec<(usize, Vec<Edit>)>,
    ) -> Result<Vec<usize>, CloudflareError> {
        let mut batches: Vec<Vec<(usize, Vec<Edit>)>> = vec![Vec::new()];
        let mut size = 0;
        for item in work {
            size += item.1.len();
            if size > BATCH {
                size = item.1.len();
                batches.push(Vec::new());
            }
            if let Some(batch) = batches.last_mut() {
                batch.push(item);
            }
        }
        // The first one first.
        batches.reverse();
        let mut refused = Vec::new();
        while let Some(mut batch) = batches.pop() {
            if batch.is_empty() {
                continue;
            }
            if refused.len() >= MAX_REFUSED {
                refused.extend(batch.iter().map(|(number, _)| *number));
                continue;
            }
            let url = self.url(&["zones", zone, "dns_records", "batch"], &[])?;
            let request = self.http.post(url).json(&body(&batch));
            match self.call::<Value>(request, token, true).await {
                Ok(_) => tracing::info!(entries = batch.len(), "own DNS entries changed"),
                Err(CloudflareError::Refused(message)) if batch.len() == 1 => {
                    tracing::warn!(message, "Cloudflare refuses an entry of ours");
                    refused.extend(batch.iter().map(|(number, _)| *number));
                }
                Err(CloudflareError::Refused(_)) => {
                    let second = batch.split_off(batch.len() / 2);
                    batches.extend([second, batch]);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(refused)
    }
}

fn body(batch: &[(usize, Vec<Edit>)]) -> Value {
    let (mut deletes, mut patches, mut posts) = (Vec::new(), Vec::new(), Vec::new());
    for edit in batch.iter().flat_map(|(_, edits)| edits) {
        match edit {
            Edit::Delete(id) => deletes.push(json!({"id": id})),
            Edit::Patch(id, record) => {
                let mut record = record.clone();
                record["id"] = json!(id);
                patches.push(record);
            }
            Edit::Post(record) => posts.push(record.clone()),
        }
    }
    let mut body = json!({});
    for (name, edits) in [("deletes", deletes), ("patches", patches), ("posts", posts)] {
        if !edits.is_empty() {
            body[name] = json!(edits);
        }
    }
    body
}

fn is_ours(record: &Record) -> bool {
    record.comment.as_deref() == Some(MARK)
}

fn edits(entry: &OwnEntry, existing: &[Record]) -> (Vec<Edit>, Placed) {
    let here = || {
        existing
            .iter()
            .filter(|record| same_name(&record.name, &entry.name))
    };
    let (ours, others): (Vec<&Record>, Vec<&Record>) = here()
        .filter(|record| record.kind == entry.kind.as_str())
        .partition(|record| is_ours(record));
    let Some(value) = &entry.value else {
        let deletes = ours.iter().map(|record| Edit::Delete(record.id.clone()));
        return (deletes.collect(), Placed::Done);
    };
    let is_right = |record: &Record| match entry.kind {
        OwnType::Txt => text::decode(&record.content) == *value,
        kind => kind.is_same(&record.content, value),
    };
    let (right, others): (Vec<&Record>, Vec<&Record>) =
        others.into_iter().partition(|record| is_right(record));
    let contradicts = |record: &Record| {
        entry.kind != OwnType::Txt || text::decode(&record.content).starts_with("v=spf1")
    };
    let in_the_way = others.iter().any(|record| contradicts(record))
        || here().any(|record| record.kind == "CNAME");

    let kept = ours
        .iter()
        .find(|record| is_right(record))
        .or(right.first())
        .or(ours.first());
    let mut edits: Vec<Edit> = ours
        .iter()
        .filter(|record| kept.is_some_and(|kept| kept.id != record.id))
        .map(|record| Edit::Delete(record.id.clone()))
        .collect();
    let content = match entry.kind {
        OwnType::Txt => text::encode(value),
        _ => value.clone(),
    };
    let wanted = json!({
        "type": entry.kind,
        "name": entry.name,
        "content": content,
        "ttl": TTL,
        "proxied": false,
        "comment": MARK,
    });
    match kept {
        Some(kept) => {
            let as_wanted = is_right(kept)
                && is_ours(kept)
                && kept.ttl.is_none_or(|ttl| ttl == TTL)
                && kept.proxied != Some(true);
            if !as_wanted {
                edits.push(Edit::Patch(kept.id.clone(), wanted));
            }
        }
        // Next to the entry of somebody else, both addresses would be used in turn.
        None if in_the_way => {}
        None => edits.push(Edit::Post(wanted)),
    }
    let placed = if in_the_way {
        Placed::InTheWay
    } else {
        Placed::Done
    };
    (edits, placed)
}

/// Whether DNS shows the entry. `answers` are all values of its type at the name.
pub(crate) fn judge_own(entry: &OwnEntry, answers: &[String]) -> Judgement {
    let value = entry.value.clone().unwrap_or_default();
    if entry.kind == OwnType::Txt {
        let expected = ExpectedRecord {
            purpose: RecordPurpose::Spf,
            name: entry.name.clone(),
            value,
        };
        return Judgement {
            suggestion: None,
            ..judge::judge(&expected, answers)
        };
    }
    let verdict = if answers.is_empty() {
        Verdict::Nothing
    } else if answers
        .iter()
        .all(|answer| entry.kind.is_same(answer, &value))
    {
        Verdict::Right
    } else {
        Verdict::Wrong
    };
    Judgement {
        verdict,
        found: text::clean_all(answers.iter().map(String::as_str)),
        suggestion: None,
    }
}
