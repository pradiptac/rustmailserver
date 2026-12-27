//! Copies what one old mailbox has, for a short while. `notes.rs` says why nothing comes twice.

use std::collections::{BTreeMap, HashMap, HashSet};

use resellermail_mail_engine::{
    ImportFolder, ImportMessage, Importer, Stamp, Taken, fit_to_import,
};
use resellermail_mail_source::{
    Folder, Limit, Listed, Mailbox, MessageId, MessageProblem, Role, SourceError,
};
use resellermail_rbac::SystemTx;
use time::OffsetDateTime;
use tokio::time::Instant;
use uuid::Uuid;

use crate::{
    notes::{Entry, Fate, Notes, Spot, digest, number, settle},
    place::{Place, by_label, keywords, place},
    work::{Claimed, HOUR, Part, StepError, Worker, limit_of_the_day, rules, within},
};

/// Messages in one page of a folder, in one batch, and bytes in one batch.
const PAGE: usize = 200;
const BATCH: usize = 50;
const BATCH_BYTES: u64 = 20_000_000;
/// Messages in one page while they come one by one: POP3 can have to read all for their dates.
const SMALL_PAGE: usize = 10;
/// After so many attempts in a row a message is left out that never comes, and a folder that
/// never opens. Both are named to the customer.
const GIVE_UP: i16 = 5;
/// For a folder, if the customer waits for the end.
const GIVE_UP_AT_THE_END: i16 = 2;
/// Larger ones are left out and named to the customer.
const MESSAGE_BYTES: u64 = 75 * 1024 * 1024;
/// A full mailbox refuses new mail, so the import leaves room for it.
const FULL_PERCENT: u64 = 90;

struct Row {
    id: Uuid,
    folder: Folder,
    place: Place,
    generation: i64,
    cursor: Option<i64>,
    done: bool,
    /// Opened in this round already.
    begun: bool,
    tries: i16,
}

/// A message that is due, with its time of arrival.
struct Due {
    listed: Listed,
    at: OffsetDateTime,
}

pub(crate) struct Turn<'a> {
    worker: &'a Worker,
    claimed: &'a Claimed,
    importer: &'a dyn Importer,
    source: &'a mut dyn Mailbox,
    folders: Vec<Row>,
    /// The one that the old server has open, and its generation.
    open: Option<(usize, i64)>,
    /// POP3 shows one folder, and the same messages as long as the connection lasts.
    pop3: HashSet<i64>,
    notes: Notes,
    until: Instant,
    bytes_left: i64,
    /// Without one done in it, a turn would never get further.
    batches: usize,
    /// What goes wrong now has to do with this folder, not with a message in it.
    at_folder: bool,
}

impl<'a> Turn<'a> {
    pub async fn begin(
        worker: &'a Worker,
        claimed: &'a Claimed,
        importer: &'a dyn Importer,
        source: &'a mut dyn Mailbox,
        began: Instant,
    ) -> Result<Self, StepError> {
        let all = source.folders().await?;
        let rules = rules(claimed);
        let mut folders = Vec::new();
        let mut tx = worker.begin(claimed).await?;
        for folder in &all {
            let Some(place) = place(folder, &all, rules) else {
                continue;
            };
            let row = sqlx::query!(
                "INSERT INTO imports.folders (import_mailbox_id, customer_id, name, path, generation, round)
                 VALUES ($1, $2, $3, $4, -1, $5)
                 ON CONFLICT (import_mailbox_id, name) DO UPDATE SET path = excluded.path
                 RETURNING id, generation, round, cursor, begun, tries",
                claimed.id,
                claimed.customer_id,
                folder.name,
                &folder.path,
                claimed.rounds
            )
            .fetch_one(tx.conn())
            .await?;
            folders.push(Row {
                id: row.id,
                folder: folder.clone(),
                place,
                generation: row.generation,
                cursor: row.cursor,
                done: row.round > claimed.rounds,
                begun: row.begun > claimed.rounds,
                tries: row.tries,
            });
        }
        // Those with trouble do not keep the others waiting.
        folders.sort_by_key(|row: &Row| row.tries);
        // Nothing waits any more in a folder that is gone.
        let ids: Vec<Uuid> = folders.iter().map(|row| row.id).collect();
        sqlx::query!(
            "UPDATE imports.folders SET held = 0, problem = NULL, tries = 0
             WHERE import_mailbox_id = $1 AND (held > 0 OR problem IS NOT NULL) AND NOT (id = ANY($2))",
            claimed.id,
            &ids
        )
        .execute(tx.conn())
        .await?;
        let batches = sqlx::query!(
            r#"SELECT b.import_mailbox_id = $1 AS "ours!", folder_id, generation, ids, times, sizes,
                   digests, results
             FROM imports.batches b JOIN imports.mailboxes i ON i.id = b.import_mailbox_id
             WHERE b.done_at IS NOT NULL AND (b.import_mailbox_id = $1
                 OR $2 AND i.mailbox_id = (SELECT mailbox_id FROM imports.mailboxes WHERE id = $1))"#,
            claimed.id,
            claimed.careful
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        let (batches, earlier): (Vec<_>, Vec<_>) = batches.into_iter().partition(|row| row.ours);
        let earlier = earlier.iter().flat_map(|row| {
            entries(
                (row.folder_id, row.generation),
                (&row.ids, &row.times, &row.sizes),
                &row.digests,
                &row.results,
            )
        });
        let noted = batches.iter().flat_map(|row| {
            entries(
                (row.folder_id, row.generation),
                (&row.ids, &row.times, &row.sizes),
                &row.digests,
                &row.results,
            )
        });
        Ok(Self {
            worker,
            claimed,
            importer,
            source,
            folders,
            open: None,
            pop3: HashSet::new(),
            notes: Notes::new(noted).with_earlier(earlier),
            until: began + worker.pace.turn,
            bytes_left: claimed.budget(),
            batches: 0,
            at_folder: false,
        })
    }

    pub async fn run(mut self) -> Result<Part, StepError> {
        let mut one_done = false;
        let mut refused = None;
        for index in 0..self.folders.len() {
            if self.folders[index].done {
                continue;
            }
            // Without one done, a turn would never get further.
            if one_done && Instant::now() >= self.until {
                return Ok(Part::More);
            }
            self.at_folder = true;
            match self.folder(index).await {
                Ok(Part::Done) => one_done = true,
                Ok(Part::More) => return Ok(Part::More),
                Err(StepError::Source(error)) if self.at_folder => {
                    let is_open = error == SourceError::FolderRefused;
                    let word = match &error {
                        SourceError::FolderRefused
                        | SourceError::Protocol
                        | SourceError::TooMuch(_) => error.as_str(),
                        _ => return Err(error.into()),
                    };
                    match (self.fault(index, word, is_open).await?, is_open) {
                        (true, true) => {}
                        // The connection may be in the middle of an answer.
                        (true, false) => return Ok(Part::More),
                        // The others first.
                        (false, true) => refused = Some(error),
                        (false, false) => return Err(error.into()),
                    }
                }
                Err(error) => return Err(error),
            }
        }
        match refused {
            Some(error) => Err(error.into()),
            None => Ok(Part::Done),
        }
    }

    /// One more attempt that did not get through this folder. `true`: it is left out in this
    /// round, and the customer hears of it. Each later round tries it once more.
    async fn fault(&mut self, index: usize, why: &str, soon: bool) -> Result<bool, StepError> {
        let row = &mut self.folders[index];
        row.tries = row.tries.saturating_add(1);
        let most = if soon && self.claimed.finishing {
            GIVE_UP_AT_THE_END
        } else {
            GIVE_UP
        };
        let given_up = row.tries >= most;
        let mut tx = self.worker.begin(self.claimed).await?;
        sqlx::query!(
            "UPDATE imports.folders SET tries = $2,
                 problem = CASE WHEN $3 THEN $4 ELSE problem END,
                 round = CASE WHEN $3 THEN $5 ELSE round END,
                 cursor = CASE WHEN $3 THEN NULL ELSE cursor END,
                 held = CASE WHEN $3 THEN 0 ELSE held END
             WHERE id = $1",
            row.id,
            row.tries,
            given_up,
            why,
            self.claimed.rounds + 1
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        tracing::warn!(import_mailbox = %self.claimed.id, folder = %row.id, why, given_up,
            "a folder of an old mailbox cannot be read");
        Ok(given_up)
    }

    /// `None`: it is not there any more.
    async fn open(&mut self, index: usize) -> Result<Option<i64>, StepError> {
        if let Some((open, generation)) = self.open
            && open == index
        {
            return Ok(Some(generation));
        }
        self.open = None;
        match self.source.open(&self.folders[index].folder).await {
            Ok(opened) => {
                let generation = i64::from(opened.generation);
                self.open = Some((index, generation));
                Ok(Some(generation))
            }
            // Servers also say so about folders that they only cannot open. What counts is
            // whether it is in their list, or its mail would be missing and nobody told.
            Err(SourceError::FolderGone | SourceError::FolderRefused) => {
                let name = &self.folders[index].folder.name;
                let there = self.source.folders().await?;
                if there.iter().any(|folder| folder.name == *name) {
                    Err(SourceError::FolderRefused.into())
                } else {
                    Ok(None)
                }
            }
            Err(error) => Err(error.into()),
        }
    }

    async fn folder(&mut self, index: usize) -> Result<Part, StepError> {
        let id = self.folders[index].id;
        let Some(generation) = self.open(index).await? else {
            // Deleted just now. Its messages are somewhere else or gone.
            return self.end_folder(id, 0).await;
        };
        let anew = self.folders[index].generation != generation;
        // Once can happen. Some servers do it at each connection, and then nobody gets through a
        // folder that takes longer than one.
        if anew && self.folders[index].begun && self.fault(index, "folder_changes", true).await? {
            return Ok(Part::Done);
        }
        if anew || self.claimed.is_pop3() {
            self.folders[index].cursor = None;
        }
        let row = &self.folders[index];
        let mut after = row
            .cursor
            .and_then(|uid| u32::try_from(uid).ok())
            .map(MessageId::Uid);
        let mut tx = self.worker.begin(self.claimed).await?;
        if anew {
            // Its messages have other numbers now, and those that failed are tried again.
            sqlx::query!(
                "WITH former AS (DELETE FROM imports.failures WHERE folder_id = $1 RETURNING 1)
                 UPDATE imports.mailboxes
                 SET failed_messages = greatest(failed_messages - (SELECT count(*) FROM former), 0)
                 WHERE id = $2",
                id,
                self.claimed.id
            )
            .execute(tx.conn())
            .await?;
        }
        sqlx::query!(
            "UPDATE imports.folders SET generation = $2, cursor = $3, begun = $4,
                 held = CASE WHEN $3::bigint IS NULL THEN 0 ELSE held END WHERE id = $1",
            id,
            generation,
            row.cursor,
            self.claimed.rounds + 1
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;

        let seen = self.notes.in_folder(id, generation);
        let mut messages = 0;
        let (page, batch) = if self.claimed.one_by_one() {
            (SMALL_PAGE, 1)
        } else {
            (PAGE, BATCH)
        };
        if self.claimed.is_pop3() {
            self.pop3.clear();
        }
        loop {
            let page = self.source.list(after.as_ref(), page).await?;
            let Some(last) = page.last().map(|last| last.id.clone()) else {
                break;
            };
            messages += page.len();
            if self.claimed.is_pop3() {
                self.pop3
                    .extend(page.iter().map(|listed| number(&listed.id)));
            }
            let new = page.into_iter();
            let new = new.filter(|m| !m.flags.deleted && !seen.contains(&number(&m.id)));
            let (due, held) = self.due(new.collect()).await?;
            for batch in batches(due, batch) {
                if self.batches > 0 && Instant::now() >= self.until {
                    return Ok(Part::More);
                }
                self.at_folder = false;
                if self.batch(index, generation, batch).await? == Part::More {
                    return Ok(Part::More);
                }
                self.at_folder = true;
                self.batches += 1;
            }
            let cursor = match &last {
                MessageId::Uid(uid) => Some(i64::from(*uid)),
                // Its numbers have no order, so a turn begins at the start again.
                MessageId::Uidl(_) => None,
            };
            after = Some(last);
            let mut tx = self.worker.begin(self.claimed).await?;
            sqlx::query!(
                "UPDATE imports.folders SET cursor = $2, held = held + $3 WHERE id = $1",
                id,
                cursor,
                held
            )
            .execute(tx.conn())
            .await?;
            tx.commit().await?;
            // POP3 begins at the start again, so something has to be done by then.
            if (cursor.is_some() || self.batches > 0) && Instant::now() >= self.until {
                return Ok(Part::More);
            }
        }
        self.end_folder(id, messages).await
    }

    async fn end_folder(&mut self, id: Uuid, messages: usize) -> Result<Part, StepError> {
        let mut tx = self.worker.begin(self.claimed).await?;
        sqlx::query!(
            "UPDATE imports.folders SET round = $2, cursor = NULL, tries = 0, problem = NULL,
                 messages = greatest($3, copied),
                 held = CASE WHEN $3 = 0 THEN 0 ELSE held END
             WHERE id = $1",
            id,
            self.claimed.rounds + 1,
            i64::try_from(messages).unwrap_or(i64::MAX)
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(Part::Done)
    }

    /// With times, and without those that wait, which are counted.
    async fn due(&mut self, listed: Vec<Listed>) -> Result<(Vec<Due>, i64), StepError> {
        let unknown: Vec<MessageId> = listed
            .iter()
            .filter(|message| message.date.is_none())
            .map(|message| message.id.clone())
            .collect();
        let mut dates = HashMap::new();
        if !unknown.is_empty() {
            dates.extend(self.source.dates(&unknown).await?);
        }
        let now = OffsetDateTime::now_utc();
        let mut held = 0;
        let mut due = Vec::new();
        for listed in listed {
            let found = listed.date.or_else(|| dates.remove(&listed.id).flatten());
            let known =
                found.filter(|at| (0..=now.unix_timestamp()).contains(&at.unix_timestamp()));
            // Always the same for the same message, or it could not be found again.
            let at = known.unwrap_or(self.claimed.job_created_at);
            if self.claimed.hold_after.is_some_and(|after| at > after) {
                held += 1;
            } else {
                due.push(Due { listed, at });
            }
        }
        Ok((due, held))
    }

    /// Which of these are still there. A folder that shows new numbers has none of them.
    async fn still_there(&mut self, spots: HashSet<Spot>) -> Result<HashSet<Spot>, StepError> {
        let mut there = HashSet::new();
        if self.claimed.is_pop3() {
            there.extend(
                spots
                    .into_iter()
                    .filter(|spot| self.pop3.contains(&spot.id)),
            );
            return Ok(there);
        }
        let mut by_folder: BTreeMap<Uuid, Vec<Spot>> = BTreeMap::new();
        for spot in spots {
            by_folder.entry(spot.folder).or_default().push(spot);
        }
        for (folder, spots) in by_folder {
            let Some(index) = self.folders.iter().position(|row| row.id == folder) else {
                continue;
            };
            let generation = match self.open(index).await {
                Ok(Some(generation)) => generation,
                Ok(None) => continue,
                // Nobody can look, so they count as other copies.
                Err(StepError::Source(SourceError::FolderRefused)) => {
                    there.extend(spots);
                    continue;
                }
                Err(error) => return Err(error),
            };
            for spot in spots.iter().filter(|spot| spot.generation == generation) {
                let Ok(uid) = u32::try_from(spot.id) else {
                    continue;
                };
                let before = uid.checked_sub(1).filter(|uid| *uid > 0);
                let before = before.map(MessageId::Uid);
                let next = self.source.list(before.as_ref(), 1).await?;
                if let Some(next) = next.first()
                    && next.id == MessageId::Uid(uid)
                    && !next.flags.deleted
                {
                    there.insert(*spot);
                }
            }
        }
        Ok(there)
    }

    /// `More`: the connection is of no more use.
    async fn batch(
        &mut self,
        index: usize,
        generation: i64,
        due: Vec<Due>,
    ) -> Result<Part, StepError> {
        let bytes: u64 = due.iter().map(|m| m.listed.bytes).filter(fits).sum();
        if self.bytes_left <= 0 {
            return Err(limit_of_the_day());
        }
        let full = StepError::Wait {
            why: "mailbox_full",
            pause: 6 * HOUR,
        };
        let room = within(self.importer.room()).await?;
        let limit = room.limit.map(|limit| limit / 100 * FULL_PERCENT);
        if limit.is_some_and(|limit| room.used.saturating_add(bytes) > limit) {
            return Err(full);
        }
        let mut entries = Vec::with_capacity(due.len());
        let mut contents = Vec::with_capacity(due.len());
        let (mut fetched, given_up) = match self.fetch(index, generation, &due).await {
            Ok(fetched) => (fetched, None),
            Err(error) => (HashMap::new(), Some(self.give_up(&due, error)?)),
        };
        for due in &due {
            let content = match given_up {
                // Not tried again, or the rest would wait for it in every round.
                Some(_) => Some(Err(MessageProblem::Unreadable)),
                None => fetched.remove(&due.listed.id),
            };
            let at = due.at.unix_timestamp();
            let (fate, digest, content, bytes) = match content {
                // Deleted since.
                None | Some(Err(MessageProblem::Gone)) => continue,
                Some(Err(MessageProblem::TooBig)) => {
                    (Fate::TooBig, [0; 16], Vec::new(), due.listed.bytes)
                }
                Some(Err(MessageProblem::Unreadable)) => {
                    let fate = given_up.unwrap_or(Fate::Unreadable);
                    (fate, [0; 16], Vec::new(), due.listed.bytes)
                }
                Some(Ok(content)) => {
                    let digest = digest(&content);
                    let content = fit_to_import(content, at);
                    let bytes = u64::try_from(content.len()).unwrap_or(u64::MAX);
                    (Fate::Open, digest, content, bytes)
                }
            };
            entries.push(Entry {
                spot: Spot {
                    folder: self.folders[index].id,
                    generation,
                    id: number(&due.listed.id),
                },
                stamp: Stamp { at, bytes },
                digest,
                fate,
            });
            contents.push((due, content));
        }
        let spots = entries.iter().flat_map(|e| self.notes.spots(&e.digest));
        let there = self.still_there(spots.collect()).await?;
        self.notes.recognise(&mut entries, &there);

        let earlier = if self.claimed.careful {
            self.notes.earlier_stamps(&entries)
        } else {
            Vec::new()
        };
        let at_server = count(self.importer, &entries, earlier).await?;
        if self.claimed.careful {
            let by_content = self.claimed.by_content;
            self.notes.find(&mut entries, &at_server, by_content);
        }
        let before = of_each(&entries, &at_server);
        if entries.iter().any(|entry| entry.fate == Fate::Open) {
            let full_now = self.send(index, &mut entries, contents, &before).await?;
            self.notes.add(&entries);
            if full_now {
                return Err(full);
            }
        } else if !entries.is_empty() {
            let mut tx = self.worker.begin(self.claimed).await?;
            let batch = store_open(&mut tx, self.claimed, &entries, &before).await?;
            store_done(&mut tx, self.claimed.id, batch, &entries).await?;
            tx.commit().await?;
            self.notes.add(&entries);
        }
        Ok(if given_up.is_some() {
            Part::More
        } else {
            Part::Done
        })
    }

    /// One message that always breaks the connection does not keep the others here.
    fn give_up(&self, due: &[Due], error: StepError) -> Result<Fate, StepError> {
        let StepError::Source(problem) = &error else {
            return Err(error);
        };
        if due.len() != 1 || !self.claimed.one_by_one() {
            return Err(error);
        }
        match problem {
            // More than twice the largest that we take.
            SourceError::TooMuch(Limit::Bytes) => Ok(Fate::TooBig),
            SourceError::TooMuch(_)
            | SourceError::Timeout
            | SourceError::Lost
            | SourceError::Protocol
                if self.claimed.failures >= GIVE_UP =>
            {
                Ok(Fate::Refused)
            }
            _ => Err(error),
        }
    }

    async fn fetch(
        &mut self,
        index: usize,
        generation: i64,
        due: &[Due],
    ) -> Result<HashMap<MessageId, Result<Vec<u8>, MessageProblem>>, StepError> {
        let ids: Vec<MessageId> = due
            .iter()
            .filter(|message| fits(&message.listed.bytes))
            .map(|message| message.listed.id.clone())
            .collect();
        // Another one may be open since the batch before.
        if self.open(index).await? != Some(generation) {
            // Made anew in this moment. The next turn sees it from the start.
            return Err(SourceError::FolderGone.into());
        }
        let mut found = HashMap::new();
        for message in due.iter().filter(|message| !fits(&message.listed.bytes)) {
            found.insert(message.listed.id.clone(), Err(MessageProblem::TooBig));
        }
        if !ids.is_empty() {
            let fetched = self.source.fetch(&ids).await?;
            found.extend(fetched.into_iter().map(|one| (one.id, one.content)));
        }
        Ok(found)
    }

    /// `true`: the mailbox is full.
    async fn send(
        &mut self,
        index: usize,
        entries: &mut [Entry],
        contents: Vec<(&Due, Vec<u8>)>,
        before: &[u32],
    ) -> Result<bool, StepError> {
        let mut messages = Vec::new();
        let is_archive = self.folders[index].folder.role == Some(Role::AllMail);
        for (entry, (due, content)) in entries.iter().zip(contents) {
            if entry.fate != Fate::Open {
                continue;
            }
            let wanted = match &self.folders[index].place {
                Place::To(folder) => vec![folder.clone()],
                Place::ByLabel => by_label(&due.listed.labels),
            };
            debug_assert!(is_archive || wanted.len() == 1);
            messages.push(ImportMessage {
                stamp: entry.stamp,
                content,
                folders: self.targets(&wanted).await?,
                keywords: keywords(
                    &due.listed,
                    self.claimed.is_pop3() && self.claimed.pop3_seen,
                ),
            });
        }
        let mut tx = self.worker.begin(self.claimed).await?;
        let batch = store_open(&mut tx, self.claimed, entries, before).await?;
        tx.commit().await?;

        let taken = within(self.importer.add(messages)).await?;
        let open = entries.iter_mut().filter(|entry| entry.fate == Fate::Open);
        let mut full = false;
        for (entry, taken) in open.zip(taken) {
            match taken {
                Taken::Yes => entry.fate = Fate::Copied,
                Taken::Refused => entry.fate = Fate::Refused,
                Taken::Full => full = true,
            }
        }
        let mut tx = self.worker.begin(self.claimed).await?;
        self.bytes_left -= store_done(&mut tx, self.claimed.id, batch, entries).await?;
        tx.commit().await?;
        Ok(full)
    }

    async fn targets(&mut self, wanted: &[ImportFolder]) -> Result<Vec<String>, StepError> {
        let mut ids = Vec::with_capacity(wanted.len());
        for folder in wanted {
            let id = within(self.importer.folder(folder)).await?;
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        Ok(ids)
    }
}

const fn fits(bytes: &u64) -> bool {
    *bytes <= MESSAGE_BYTES
}

/// In their order, each small enough for the memory of the process.
fn batches(due: Vec<Due>, most: usize) -> Vec<Vec<Due>> {
    let mut batches: Vec<Vec<Due>> = Vec::new();
    let mut bytes = 0;
    for message in due {
        // One that is too big is not read.
        let more = if fits(&message.listed.bytes) {
            message.listed.bytes
        } else {
            0
        };
        match batches.last_mut() {
            Some(last) if last.len() < most && bytes + more <= BATCH_BYTES => {
                bytes += more;
                last.push(message);
            }
            _ => {
                bytes = more;
                batches.push(vec![message]);
            }
        }
    }
    batches
}

/// How many messages at our mail server have the stamp of each open entry, and of these others.
async fn count(
    importer: &dyn Importer,
    entries: &[Entry],
    others: Vec<Stamp>,
) -> Result<HashMap<Stamp, u32>, StepError> {
    let mut stamps: Vec<Stamp> = entries
        .iter()
        .filter(|entry| entry.fate == Fate::Open)
        .map(|entry| entry.stamp)
        .chain(others)
        .collect();
    stamps.sort_unstable_by_key(|stamp| (stamp.at, stamp.bytes));
    stamps.dedup();
    let found = within(importer.count(&stamps)).await?;
    Ok(stamps.into_iter().zip(found).collect())
}

/// 0 for those that are not open.
fn of_each(entries: &[Entry], found: &HashMap<Stamp, u32>) -> Vec<u32> {
    let of = |entry: &Entry| match entry.fate {
        Fate::Open => found.get(&entry.stamp).copied().unwrap_or_default(),
        _ => 0,
    };
    entries.iter().map(of).collect()
}

/// Of a row of `imports.batches`.
fn entries<'a>(
    (folder, generation): (Uuid, i64),
    (ids, times, sizes): (&'a [i64], &'a [i64], &'a [i64]),
    digests: &'a [u8],
    results: &'a str,
) -> impl Iterator<Item = Entry> + 'a {
    let numbers = ids.iter().zip(times).zip(sizes);
    let rest = digests.chunks_exact(16).zip(results.bytes());
    numbers
        .zip(rest)
        .map(move |(((id, at), bytes), (digest, letter))| {
            let mut copy = [0; 16];
            copy.copy_from_slice(digest);
            Entry {
                spot: Spot {
                    folder,
                    generation,
                    id: *id,
                },
                stamp: Stamp {
                    at: *at,
                    bytes: bytes.unsigned_abs(),
                },
                digest: copy,
                fate: Fate::from_letter(letter),
            }
        })
}

fn results(entries: &[Entry]) -> String {
    entries.iter().map(|entry| entry.fate.letter()).collect()
}

fn size(bytes: u64) -> i64 {
    i64::try_from(bytes).unwrap_or(i64::MAX)
}

async fn store_open(
    tx: &mut SystemTx,
    claimed: &Claimed,
    entries: &[Entry],
    before: &[u32],
) -> Result<Uuid, StepError> {
    let first = entries.first().map(|entry| entry.spot);
    let Some(spot) = first else {
        return Err(StepError::Lost);
    };
    let ids: Vec<i64> = entries.iter().map(|entry| entry.spot.id).collect();
    let times: Vec<i64> = entries.iter().map(|entry| entry.stamp.at).collect();
    let sizes: Vec<i64> = entries.iter().map(|e| size(e.stamp.bytes)).collect();
    let digests: Vec<u8> = entries.iter().flat_map(|entry| entry.digest).collect();
    let before: Vec<i32> = before
        .iter()
        .map(|count| i32::try_from(*count).unwrap_or(i32::MAX))
        .collect();
    let id = sqlx::query_scalar!(
        "INSERT INTO imports.batches
             (folder_id, import_mailbox_id, customer_id, generation, round, ids, times, sizes,
              digests, results, before)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING id",
        spot.folder,
        claimed.id,
        claimed.customer_id,
        spot.generation,
        claimed.rounds + 1,
        &ids,
        &times,
        &sizes,
        digests,
        results(entries),
        &before
    )
    .fetch_one(tx.conn())
    .await?;
    Ok(id)
}

/// With all counts that follow from it. Returns the bytes that came.
async fn store_done(
    tx: &mut SystemTx,
    import: Uuid,
    batch: Uuid,
    entries: &[Entry],
) -> Result<i64, StepError> {
    let folder = sqlx::query_scalar!(
        "UPDATE imports.batches SET results = $2, before = NULL, done_at = now()
         WHERE id = $1 AND done_at IS NULL RETURNING folder_id",
        batch,
        results(entries)
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(StepError::Lost)?;
    let count = |of: fn(Fate) -> bool| -> i64 {
        let some = entries.iter().filter(|entry| of(entry.fate)).count();
        i64::try_from(some).unwrap_or(i64::MAX)
    };
    let copied = count(|fate| fate == Fate::Copied);
    let bytes: i64 = entries
        .iter()
        .filter(|entry| entry.fate == Fate::Copied)
        .map(|entry| size(entry.stamp.bytes))
        .sum();
    let mut failed = 0;
    // The old server hands some of them out now.
    let read: Vec<i64> = entries
        .iter()
        .filter(|entry| !entry.fate.failed() && entry.fate != Fate::Open)
        .map(|entry| entry.spot.id)
        .collect();
    let better = sqlx::query!(
        "DELETE FROM imports.failures
         WHERE folder_id = $1 AND message = ANY($2) AND kind = 'unreadable'",
        folder,
        &read
    )
    .execute(tx.conn())
    .await?
    .rows_affected();
    for entry in entries.iter().filter(|entry| entry.fate.failed()) {
        let sent_at = OffsetDateTime::from_unix_timestamp(entry.stamp.at).ok();
        let kind = match entry.fate {
            Fate::TooBig => "too_big",
            Fate::Unreadable => "unreadable",
            _ => "refused",
        };
        failed += sqlx::query!(
            "INSERT INTO imports.failures
                 (folder_id, message, import_mailbox_id, customer_id, sent_at, bytes, kind)
             SELECT $1, $2, id, customer_id, $4, $5, $6 FROM imports.mailboxes WHERE id = $3
             ON CONFLICT DO NOTHING",
            folder,
            entry.spot.id,
            import,
            sent_at,
            size(entry.stamp.bytes),
            kind
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
    }
    sqlx::query!(
        "UPDATE imports.folders SET copied = copied + $2 WHERE id = $1",
        folder,
        copied
    )
    .execute(tx.conn())
    .await?;
    sqlx::query!(
        "UPDATE imports.mailboxes SET
             copied_messages = copied_messages + $2, copied_bytes = copied_bytes + $3,
             known_messages = known_messages + $4, failed_messages = greatest(failed_messages + $5 - $6, 0),
             day_bytes = $3 + CASE WHEN day = (now() AT TIME ZONE 'UTC')::date THEN day_bytes
                                   ELSE 0 END,
             day = (now() AT TIME ZONE 'UTC')::date
         WHERE id = $1",
        import,
        copied,
        bytes,
        count(|fate| matches!(fate, Fate::Known | Fate::Found)),
        i64::try_from(failed).unwrap_or(i64::MAX),
        i64::try_from(better).unwrap_or_default()
    )
    .execute(tx.conn())
    .await?;
    Ok(bytes)
}

impl Worker {
    /// A batch that was begun and whose end nobody knows: the server says how much of it is
    /// there. The lease of whoever sent it has ended, so nothing more arrives. `import`: this one,
    /// or one before it.
    pub(crate) async fn finish_batch(
        &self,
        claimed: &Claimed,
        import: Uuid,
        importer: &dyn Importer,
    ) -> Result<(), StepError> {
        let mut tx = self.begin(claimed).await?;
        let open = sqlx::query!(
            r#"SELECT id, folder_id, generation, ids, times, sizes, digests, results,
                      before AS "before!"
               FROM imports.batches WHERE import_mailbox_id = $1 AND done_at IS NULL"#,
            import
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        let Some(open) = open else { return Ok(()) };
        let mut entries: Vec<Entry> = entries(
            (open.folder_id, open.generation),
            (&open.ids, &open.times, &open.sizes),
            &open.digests,
            &open.results,
        )
        .collect();
        let before: Vec<u32> = open.before.iter().map(|n| n.unsigned_abs()).collect();
        let now = of_each(&entries, &count(importer, &entries, Vec::new()).await?);
        settle(&mut entries, &before, &now);
        let mut tx = self.begin(claimed).await?;
        store_done(&mut tx, import, open.id, &entries).await?;
        tx.commit().await?;
        tracing::info!(import_mailbox = %import, results = results(&entries),
            "a batch that was cut off is counted");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn due(bytes: u64) -> Due {
        Due {
            listed: Listed {
                id: MessageId::Uid(1),
                bytes,
                date: None,
                flags: resellermail_mail_source::Flags::default(),
                keywords: Vec::new(),
                labels: Vec::new(),
            },
            at: OffsetDateTime::UNIX_EPOCH,
        }
    }

    #[test]
    fn batches_have_a_size() {
        let sizes = |bytes: &[u64]| -> Vec<usize> {
            let due = bytes.iter().map(|bytes| due(*bytes)).collect();
            batches(due, BATCH).iter().map(Vec::len).collect()
        };
        assert_eq!(sizes(&[1; 120]), [50, 50, 20]);
        assert_eq!(
            sizes(&[15_000_000, 6_000_000, 1, 70_000_000, 1]),
            [1, 2, 1, 1]
        );
        // Not read, so it needs no memory.
        assert_eq!(sizes(&[1, MESSAGE_BYTES + 1, 1]), [3]);
        assert!(sizes(&[]).is_empty());
    }
}
