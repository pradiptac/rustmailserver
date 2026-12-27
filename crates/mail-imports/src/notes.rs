//! What is known about the messages of one old mailbox, and what follows from it for the next
//! ones. This is what keeps a message from being lost or coming twice.
//!
//! Before a batch is sent, it is stored as open, together with how many messages of the same
//! second and size are at our mail server. The server takes a batch in its order. So after a
//! kill the difference says how many of the first ones of each kind are there.
//!
//! A message at a new place with content that was copied already can be the same message,
//! moved by its owner, or another copy that was always there. It is the same one if fewer
//! messages with this content are left over there than were copied.

use std::collections::{BTreeMap, HashMap, HashSet};

use resellermail_crypto::sha256;
use resellermail_mail_engine::Stamp;
use resellermail_mail_source::MessageId;
use uuid::Uuid;

pub(crate) type Digest = [u8; 16];

pub(crate) fn digest(content: &[u8]) -> Digest {
    let mut digest = [0; 16];
    digest.copy_from_slice(&sha256(content)[..16]);
    digest
}

/// The number under which a message is noted.
pub(crate) fn number(id: &MessageId) -> i64 {
    match id {
        MessageId::Uid(uid) => i64::from(*uid),
        MessageId::Uidl(text) => {
            let mut first = [0; 8];
            first.copy_from_slice(&sha256(text.as_bytes())[..8]);
            i64::from_be_bytes(first) & i64::MAX
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fate {
    Copied,
    /// Was at our mail server although our notes did not say so.
    Found,
    /// Is there from another place.
    Known,
    Refused,
    TooBig,
    /// The old server does not hand it out.
    Unreadable,
    /// Not decided, or not sent any more.
    Open,
}

impl Fate {
    pub const fn letter(self) -> char {
        match self {
            Self::Copied => 'c',
            Self::Found => 'f',
            Self::Known => 'k',
            Self::Refused => 'r',
            Self::TooBig => 'b',
            Self::Unreadable => 'u',
            Self::Open => 'o',
        }
    }

    pub const fn from_letter(letter: u8) -> Self {
        match letter {
            b'c' => Self::Copied,
            b'f' => Self::Found,
            b'k' => Self::Known,
            b'r' => Self::Refused,
            b'b' => Self::TooBig,
            b'u' => Self::Unreadable,
            _ => Self::Open,
        }
    }

    const fn is_here(self) -> bool {
        matches!(self, Self::Copied | Self::Found)
    }

    pub const fn failed(self) -> bool {
        matches!(self, Self::Refused | Self::TooBig | Self::Unreadable)
    }
}

/// Where a message is or was at the old server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Spot {
    pub folder: Uuid,
    pub generation: i64,
    pub id: i64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Entry {
    pub spot: Spot,
    pub stamp: Stamp,
    pub digest: Digest,
    pub fate: Fate,
}

/// All messages of one mailbox that are dealt with.
#[derive(Debug, Default)]
pub(crate) struct Notes {
    /// By digest.
    stored: Vec<Entry>,
    /// Of this turn, in the order in which they came.
    fresh: HashMap<Digest, Vec<Entry>>,
    /// Copies with each stamp.
    stamps: HashMap<Stamp, u32>,
    /// What imports before this one copied into the same mailbox, as long as it was not met here.
    earlier: HashMap<Digest, Vec<Stamp>>,
    earlier_stamps: HashMap<Stamp, u32>,
}

impl Notes {
    pub fn new(entries: impl Iterator<Item = Entry>) -> Self {
        let mut stored: Vec<Entry> = entries.filter(|e| e.fate != Fate::Open).collect();
        stored.sort_unstable_by_key(|entry| entry.digest);
        let mut stamps = HashMap::new();
        for entry in stored.iter().filter(|entry| entry.fate.is_here()) {
            *stamps.entry(entry.stamp).or_default() += 1;
        }
        Self {
            stored,
            fresh: HashMap::new(),
            stamps,
            ..Self::default()
        }
    }

    pub fn with_earlier(mut self, entries: impl Iterator<Item = Entry>) -> Self {
        for entry in entries.filter(|entry| entry.fate.is_here()) {
            self.earlier
                .entry(entry.digest)
                .or_default()
                .push(entry.stamp);
            *self.earlier_stamps.entry(entry.stamp).or_default() += 1;
        }
        let met: Vec<(Digest, Stamp)> = self
            .stored
            .iter()
            .filter(|entry| entry.fate == Fate::Found)
            .map(|entry| (entry.digest, entry.stamp))
            .collect();
        for (digest, stamp) in met {
            self.meet(&digest, |earlier| *earlier == stamp);
        }
        self
    }

    fn meet(&mut self, digest: &Digest, is_it: impl Fn(&Stamp) -> bool) -> Option<Stamp> {
        let stamps = self.earlier.get_mut(digest)?;
        let stamp = stamps.swap_remove(stamps.iter().position(is_it)?);
        if let Some(count) = self.earlier_stamps.get_mut(&stamp) {
            *count = count.saturating_sub(1);
        }
        Some(stamp)
    }

    /// Under these an earlier import can have copied the same content: POP3 knows another time
    /// for a message than IMAP.
    pub fn earlier_stamps(&self, batch: &[Entry]) -> Vec<Stamp> {
        let open = batch.iter().filter(|entry| entry.fate == Fate::Open);
        open.filter_map(|entry| self.earlier.get(&entry.digest))
            .flatten()
            .copied()
            .collect()
    }

    pub fn add(&mut self, entries: &[Entry]) {
        for entry in entries.iter().filter(|entry| entry.fate != Fate::Open) {
            self.fresh.entry(entry.digest).or_default().push(*entry);
            if entry.fate.is_here() {
                *self.stamps.entry(entry.stamp).or_default() += 1;
            }
        }
    }

    /// Those of a folder that need no second look. What the old server did not hand out is
    /// tried again in each round.
    pub fn in_folder(&self, folder: Uuid, generation: i64) -> HashSet<i64> {
        let all = self.stored.iter().chain(self.fresh.values().flatten());
        all.filter(|entry| entry.fate != Fate::Unreadable)
            .map(|entry| entry.spot)
            .filter(|spot| (spot.folder, spot.generation) == (folder, generation))
            .map(|spot| spot.id)
            .collect()
    }

    fn with(&self, digest: &Digest) -> impl Iterator<Item = &Entry> {
        let first = self.stored.partition_point(|entry| entry.digest < *digest);
        let stored = self.stored[first..].iter();
        let stored = stored.take_while(|entry| entry.digest == *digest);
        let all = stored.chain(self.fresh.get(digest).into_iter().flatten());
        // Whatever failed was not looked at, or is not here.
        all.filter(|entry| !entry.fate.failed())
    }

    /// Where messages with this content were. Somebody has to look which are still there.
    pub fn spots(&self, digest: &Digest) -> impl Iterator<Item = Spot> {
        self.with(digest).map(|entry| entry.spot)
    }

    /// Decides about the messages of a batch in their order, those that are `Open`.
    /// `there`: spots of the same contents at which there is a message still.
    pub fn recognise(&self, batch: &mut [Entry], there: &HashSet<Spot>) {
        // Of each content: how many are here, how many are left over there.
        let mut known: HashMap<Digest, (u32, u32)> = HashMap::new();
        for entry in batch.iter_mut().filter(|entry| entry.fate == Fate::Open) {
            let (here, left) = known.entry(entry.digest).or_insert_with(|| {
                self.with(&entry.digest).fold((0, 0), |(here, left), note| {
                    (
                        here + u32::from(note.fate.is_here()),
                        left + u32::from(there.contains(&note.spot)),
                    )
                })
            });
            if here > left {
                entry.fate = Fate::Known;
            } else {
                *here += 1;
            }
            *left += 1;
        }
    }

    /// What our notes do not say, but those of earlier imports do, or time and size.
    /// `at_server`: how many messages have each stamp. `by_content`: time and size alone are not
    /// enough, because another old mailbox came here before. In doubt a message comes twice then,
    /// which people can delete; one that is missing nobody would notice.
    pub fn find(&mut self, batch: &mut [Entry], at_server: &HashMap<Stamp, u32>, by_content: bool) {
        let mut taken: HashMap<Stamp, u32> = HashMap::new();
        for entry in batch.iter_mut().filter(|entry| entry.fate == Fate::Open) {
            // Those that nobody has claimed yet.
            let free: HashMap<Stamp, u32> = self
                .earlier
                .get(&entry.digest)
                .into_iter()
                .flatten()
                .chain([&entry.stamp])
                .map(|stamp| {
                    let of = |counts: &HashMap<Stamp, u32>| counts.get(stamp).copied().unwrap_or(0);
                    let known = of(&self.stamps) + of(&taken);
                    (*stamp, of(at_server).saturating_sub(known))
                })
                .collect();
            let is_free = |stamp: &Stamp| free.get(stamp).is_some_and(|free| *free > 0);
            if let Some(stamp) = self.meet(&entry.digest, is_free) {
                entry.stamp = stamp;
            } else {
                let explained = self.earlier_stamps.get(&entry.stamp).copied();
                let free = free.get(&entry.stamp).copied().unwrap_or_default();
                if by_content || free <= explained.unwrap_or_default() {
                    continue;
                }
            }
            entry.fate = Fate::Found;
            *taken.entry(entry.stamp).or_default() += 1;
        }
    }
}

/// After a kill: which messages of an open batch arrived. `before` and `now`: how many
/// messages had the stamp of each entry then and have it now.
pub(crate) fn settle(batch: &mut [Entry], before: &[u32], now: &[u32]) {
    let mut taken: BTreeMap<(i64, u64), u32> = BTreeMap::new();
    for (index, entry) in batch.iter_mut().enumerate() {
        if entry.fate != Fate::Open {
            continue;
        }
        let at = |counts: &[u32]| counts.get(index).copied().unwrap_or_default();
        let taken = taken
            .entry((entry.stamp.at, entry.stamp.bytes))
            .or_default();
        if at(now) > at(before) + *taken {
            entry.fate = Fate::Copied;
            *taken += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INBOX: Uuid = Uuid::from_u128(1);
    const OTHER: Uuid = Uuid::from_u128(2);

    fn spot(folder: Uuid, id: i64) -> Spot {
        Spot {
            folder,
            generation: 1,
            id,
        }
    }

    /// Content and stamp both from one number.
    fn entry(spot: Spot, content: u8, fate: Fate) -> Entry {
        Entry {
            spot,
            stamp: Stamp {
                at: i64::from(content),
                bytes: 10,
            },
            digest: [content; 16],
            fate,
        }
    }

    fn fates(batch: &[Entry]) -> String {
        batch.iter().map(|entry| entry.fate.letter()).collect()
    }

    fn recognised(notes: &[Entry], there: &[Spot], batch: &[Entry]) -> String {
        let mut batch = batch.to_vec();
        let there = there.iter().copied().collect();
        Notes::new(notes.iter().copied()).recognise(&mut batch, &there);
        fates(&batch)
    }

    #[test]
    fn a_moved_message_does_not_come_again() {
        let notes = [entry(spot(INBOX, 1), 7, Fate::Copied)];
        let moved = [entry(spot(OTHER, 5), 7, Fate::Open)];
        assert_eq!(recognised(&notes, &[], &moved), "k");
        // It was a copy: the first one is still there.
        assert_eq!(recognised(&notes, &[spot(INBOX, 1)], &moved), "o");
    }

    #[test]
    fn a_message_that_moves_twice_is_known_each_time() {
        let notes = [
            entry(spot(INBOX, 1), 7, Fate::Copied),
            entry(spot(OTHER, 5), 7, Fate::Known),
        ];
        let again = [entry(spot(INBOX, 9), 7, Fate::Open)];
        assert_eq!(recognised(&notes, &[], &again), "k");
        // And one more copy beside it is new.
        assert_eq!(recognised(&notes, &[spot(OTHER, 5)], &again), "o");
    }

    #[test]
    fn equal_messages_stay_as_many_as_they_were() {
        // Three times the same, two of them noted before the folder got new numbers.
        let notes = [
            entry(spot(INBOX, 1), 7, Fate::Copied),
            entry(spot(INBOX, 2), 7, Fate::Copied),
        ];
        let all = [10, 11, 12].map(|id| entry(spot(INBOX, id), 7, Fate::Open));
        assert_eq!(recognised(&notes, &[], &all), "kko");
        // All in one batch, nothing noted.
        assert_eq!(recognised(&[], &[], &all), "ooo");
    }

    #[test]
    fn what_failed_is_no_copy() {
        let notes = [entry(spot(INBOX, 1), 0, Fate::TooBig)];
        let new = [entry(spot(OTHER, 1), 0, Fate::Open)];
        assert_eq!(recognised(&notes, &[], &new), "o");
    }

    #[test]
    fn notes_of_this_turn_count_as_well() {
        let mut notes = Notes::default();
        notes.add(&[
            entry(spot(INBOX, 1), 7, Fate::Copied),
            entry(spot(INBOX, 2), 8, Fate::Open),
        ]);
        let mut batch = [
            entry(spot(OTHER, 1), 7, Fate::Open),
            entry(spot(OTHER, 2), 8, Fate::Open),
        ];
        notes.recognise(&mut batch, &HashSet::new());
        assert_eq!(fates(&batch), "ko");
        assert_eq!(notes.in_folder(INBOX, 1), HashSet::from([1]));
        assert!(notes.in_folder(INBOX, 2).is_empty());
        notes.add(&[entry(spot(INBOX, 3), 0, Fate::Unreadable)]);
        assert_eq!(notes.in_folder(INBOX, 1), HashSet::from([1]));
    }

    #[test]
    fn after_a_restore_time_and_size_count() {
        let mut notes = Notes::new([entry(spot(INBOX, 1), 7, Fate::Copied)].into_iter());
        let there = |count| HashMap::from([(entry(spot(INBOX, 1), 7, Fate::Open).stamp, count)]);
        // Two with this stamp are there, one is noted, so one of the two is there.
        let mut batch = [2, 3].map(|id| entry(spot(INBOX, id), 7, Fate::Open));
        notes.find(&mut batch, &there(2), false);
        assert_eq!(fates(&batch), "fo");
        let mut batch = [entry(spot(INBOX, 4), 8, Fate::Open)];
        notes.find(&mut batch, &there(2), false);
        assert_eq!(fates(&batch), "o");
        // Nobody can say which of two old mailboxes the other one is from.
        let mut batch = [entry(spot(INBOX, 5), 7, Fate::Open)];
        notes.find(&mut batch, &there(2), true);
        assert_eq!(fates(&batch), "o");
    }

    #[test]
    fn earlier_imports_say_by_content_what_is_there() {
        let stamp = |at| Stamp { at, bytes: 10 };
        let one = |content: u8, at: i64, fate| Entry {
            digest: [content; 16],
            stamp: stamp(at),
            ..entry(spot(INBOX, i64::from(content)), content, fate)
        };
        let earlier = [
            one(1, 7, Fate::Copied),
            one(2, 7, Fate::Copied),
            one(3, 9, Fate::Copied),
        ];
        for by_content in [false, true] {
            let mut notes = Notes::default().with_earlier(earlier.into_iter());
            // Another one of the same second and size, one of another time, and one that people
            // deleted here since.
            let mut batch = [(4, 7), (1, 7), (2, 8), (3, 9), (1, 7)]
                .map(|(content, at)| one(content, at, Fate::Open));
            assert_eq!(notes.earlier_stamps(&batch).len(), 4);
            let there = HashMap::from([(stamp(7), 2), (stamp(8), 0), (stamp(9), 0)]);
            notes.find(&mut batch, &there, by_content);
            assert_eq!(fates(&batch), "offoo");
            assert_eq!(batch[2].stamp, stamp(7), "where it is");
            notes.add(&batch);
            // The same from the database, in the next turn.
            let mut later = Notes::new(batch.into_iter()).with_earlier(earlier.into_iter());
            for notes in [&mut notes, &mut later] {
                let mut again = [one(1, 7, Fate::Open), one(2, 7, Fate::Open)];
                notes.find(&mut again, &there, by_content);
                assert_eq!(fates(&again), "oo");
            }
        }
    }

    #[test]
    fn the_first_ones_of_an_open_batch_are_there() {
        let mut batch = [1, 1, 1, 2].map(|content| entry(spot(INBOX, 1), content, Fate::Open));
        batch[0].fate = Fate::Known;
        settle(&mut batch, &[0, 4, 4, 0], &[5, 5, 5, 0]);
        assert_eq!(fates(&batch), "kcoo");
        // Its owner has deleted others since.
        let mut batch = [entry(spot(INBOX, 1), 1, Fate::Open)];
        settle(&mut batch, &[3], &[1]);
        assert_eq!(fates(&batch), "o");
    }

    #[test]
    fn numbers_are_stable() {
        assert_eq!(number(&MessageId::Uid(u32::MAX)), 4_294_967_295);
        let uidl = number(&MessageId::Uidl("0000001a4f".into()));
        assert_eq!(uidl, number(&MessageId::Uidl("0000001a4f".into())));
        assert!(uidl > 0);
    }
}
