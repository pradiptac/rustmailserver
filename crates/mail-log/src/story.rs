//! Puts the reports of a mail server together: who wrote to whom, and what became of it.
//! Without a database, so that every order of the reports can be tried.
//!
//! One message can go to people of several customers, and most reports name all of them. So a row
//! only ever comes from what concerns one recipient, and belongs to one customer:
//!
//! * `sent` only if the mail server says that the sender had signed in. Without that proof it
//!   can be a forgery, and is kept where nobody sees it.
//! * `received` for a mailbox on the server that reports. It never has the text of an answer.
//!   If the message went on to another server, the entry of that one counts: ours says
//!   `other_server`, and nobody is shown it. It stays, so that late reports change nothing.
//! * `passed_on` for the customer of a list or forwarding address. The sender only learns that
//!   the list took it, not who is behind it.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

use resellermail_crypto::sha256;
use resellermail_mail_engine::is_hidden;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::{
    event::Event,
    fate::{self, Fate, Reason, State, Why},
    refusal::Refusal,
};

/// The junk folder has this number in every mailbox, and the inbox the other one.
const INBOX: u32 = 0;
const JUNK: u32 = 2;
/// The webmail names no connection. Its message follows the names of the recipients at once.
const AT_ONCE: Duration = Duration::seconds(10);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Holder {
    pub id: Uuid,
    pub customer: Uuid,
    pub domain: Uuid,
}

/// A list or a forwarding address.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct List {
    pub id: Uuid,
    pub customer: Uuid,
    pub members: HashSet<Uuid>,
    pub destinations: HashSet<String>,
    /// Every mailbox of this domain is a member.
    pub everyone: Option<Uuid>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Mailbox(Holder),
    List(Arc<List>),
}

/// What the platform knows about the addresses and accounts of the reports, all on the mail
/// server that sent them.
#[derive(Clone, Debug, Default)]
pub struct Directory {
    /// By the number of the account on the server.
    pub accounts: HashMap<u64, Holder>,
    /// Of these, the ones whose address was given away. Nobody can sign in to them.
    pub closed: HashSet<u64>,
    /// By the address as it stands in the reports.
    pub places: HashMap<String, Place>,
    /// Mailboxes of domains that have left this server for another one of ours, by address. It
    /// passes their mail on.
    pub left: HashMap<String, Holder>,
    /// ID and customer.
    pub domains: HashMap<String, (Uuid, Uuid)>,
    /// The mail server has a list under a hidden name. By that, the one that people know.
    pub hidden: HashMap<String, String>,
}

/// So many addresses can lead from one to the next.
pub const STEPS: usize = 5;

impl Directory {
    fn mailbox(&self, address: &str) -> Option<&Holder> {
        match self.places.get(address) {
            Some(Place::Mailbox(holder)) => Some(holder),
            _ => None,
        }
    }

    /// The mailbox behind an address, also if its domain has left this server.
    fn owner(&self, address: &str) -> Option<&Holder> {
        self.mailbox(address).or_else(|| self.left.get(address))
    }

    fn list(&self, address: &str) -> Option<&Arc<List>> {
        match self.places.get(address) {
            Some(Place::List(list)) => Some(list),
            _ => None,
        }
    }

    /// The name that people know. Of a list that the platform does not know by its hidden name,
    /// just after a restore, only that it is one: whoever knows that name gets around its rules.
    fn public(&self, address: String) -> String {
        if let Some(known) = self.hidden.get(&address) {
            return known.clone();
        }
        match address.rsplit_once('@') {
            Some((_, domain)) if is_hidden(&address) => format!("resellermail-list@{domain}"),
            _ => address,
        }
    }

    /// What the owner of `list` wrote there, if mail to it goes to `address`: that address, or
    /// one of somebody else that leads to it. Who is behind that one is not for him.
    fn written(&self, address: &str, list: &List, steps: usize) -> Option<String> {
        let member = self.mailbox(address).is_some_and(|holder| {
            list.members.contains(&holder.id) || list.everyone == Some(holder.domain)
        });
        if member || list.destinations.contains(address) {
            return Some(address.to_owned());
        }
        let ways = list.destinations.iter().filter(|to| {
            let next = self.list(to).filter(|_| steps > 0);
            next.is_some_and(|next| self.written(address, next, steps - 1).is_some())
        });
        ways.min().cloned()
    }

    fn is_behind(&self, address: &str, list: &List) -> bool {
        self.written(address, list, STEPS).is_some()
    }

    /// The same if the platform does not know how the mail got to `address`: lists change, and
    /// the mail server may know others.
    fn perhaps_written(&self, address: &str, list: &List, name: &str, to: &[String]) -> String {
        let mailbox = self.mailbox(address);
        if mailbox.is_some_and(|holder| holder.customer == list.customer) {
            return address.to_owned();
        }
        // One that the mail server replaced by others.
        let replaced = list.destinations.iter().filter(|one| !to.contains(one));
        let first = replaced.min_by_key(|one| (self.list(one).is_none(), *one));
        first.cloned().unwrap_or_else(|| name.to_owned())
    }

    /// Whether everybody behind `list` is among these.
    fn all_are_in(&self, list: &List, to: &[String], steps: usize) -> bool {
        let mailboxes: HashSet<Uuid> = to
            .iter()
            .filter_map(|address| self.mailbox(address).map(|holder| holder.id))
            .collect();
        list.members.is_subset(&mailboxes)
            && list.destinations.iter().all(|one| {
                let next = self.list(one).filter(|_| steps > 0);
                to.contains(one) || next.is_some_and(|next| self.all_are_in(next, to, steps - 1))
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    Sent,
    Received,
    PassedOn,
}

impl Direction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sent => "sent",
            Self::Received => "received",
            Self::PassedOn => "passed_on",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [Self::Sent, Self::Received, Self::PassedOn]
            .into_iter()
            .find(|one| one.as_str() == text)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub customer: Uuid,
    /// The mailbox, or the list.
    pub holder: Uuid,
    pub direction: Direction,
    pub sender: Option<String>,
    pub recipient: String,
    pub list: Option<String>,
    pub automatic: bool,
    pub size: Option<i64>,
    pub fate: Fate,
}

/// The first half is the number that the mail server gave the message. It begins with the time,
/// so the IDs are in the order of the messages.
pub fn row_id(node: Uuid, queue_id: u64, direction: Direction, customer: Uuid, of: &str) -> Uuid {
    let mut text = Vec::with_capacity(of.len() + 42);
    text.extend_from_slice(node.as_bytes());
    text.extend_from_slice(customer.as_bytes());
    text.extend_from_slice(direction.as_str().as_bytes());
    text.push(b'/');
    text.extend_from_slice(of.as_bytes());
    let mut id = [0; 16];
    id[..8].copy_from_slice(&queue_id.to_be_bytes());
    id[8..].copy_from_slice(&sha256(&text)[..8]);
    Uuid::from_bytes(id)
}

/// The mail server counts milliseconds from here, in all but the last 21 bits.
const FIRST_MOMENT: i128 = 1_632_280_000_000;

/// `None` for a number that is no time of this age of the world.
pub fn time_of(queue_id: u64) -> Option<OffsetDateTime> {
    let ms = i128::from(queue_id >> 21) + FIRST_MOMENT;
    OffsetDateTime::from_unix_timestamp_nanos(ms * 1_000_000).ok()
}

/// The smallest number of a message of this moment.
pub fn queue_id_at(time: OffsetDateTime) -> u64 {
    let ms = time.unix_timestamp_nanos() / 1_000_000 - FIRST_MOMENT;
    u64::try_from(ms.max(0)).map_or(u64::MAX, |ms| ms.min((1 << 43) - 1) << 21)
}

pub fn queue_id_of(id: Uuid) -> u64 {
    id.as_u64_pair().0
}

/// Recipients that a connection named, with their time.
pub type Named = (OffsetDateTime, String);

pub struct Story<'a> {
    node: Uuid,
    known: &'a Directory,
    pub rows: BTreeMap<Uuid, Row>,
    pub changed: BTreeSet<Uuid>,
    /// `sent` and `passed_on` by message and recipient.
    by_recipient: HashMap<(u64, String), Vec<Uuid>>,
    /// Without a proof of who sent it.
    pub unproven: BTreeMap<(u64, String), Fate>,
    /// Those of `unproven` that have their proof now.
    pub proven: BTreeSet<(u64, String)>,
    /// By connection.
    named: HashMap<i64, Vec<Named>>,
}

/// One recipient of a message, and the list through which it was reached.
struct Part {
    recipient: String,
    list: Option<Through>,
    /// Somebody else may have brought the message to this one, so the sender is not told.
    unsure: bool,
}

struct Through {
    list: Arc<List>,
    name: String,
    /// Where the owner of the list sent the message.
    written: String,
}

impl<'a> Story<'a> {
    /// `rows` and `unproven` are what is stored about the messages of the reports, and `lists`
    /// what earlier reports said about their connections.
    pub fn new(
        node: Uuid,
        known: &'a Directory,
        rows: BTreeMap<Uuid, Row>,
        unproven: BTreeMap<(u64, String), Fate>,
        lists: HashMap<i64, Vec<Named>>,
    ) -> Self {
        let mut by_recipient: HashMap<_, Vec<Uuid>> = HashMap::new();
        for (id, row) in &rows {
            if row.direction != Direction::Received {
                by_recipient
                    .entry((queue_id_of(*id), row.recipient.clone()))
                    .or_default()
                    .push(*id);
            }
        }
        Self {
            node,
            known,
            rows,
            changed: BTreeSet::new(),
            by_recipient,
            unproven,
            proven: BTreeSet::new(),
            named: lists,
        }
    }

    pub fn tell(&mut self, events: &[Event]) {
        // The messages first: a report about one can stand before it.
        for (n, event) in events.iter().enumerate() {
            match event.kind.as_str() {
                _ if names_recipients(event) => {
                    let names = event.data.recipients();
                    let names = names.map(|to| (event.at, self.known.public(to)));
                    let span = event.data.span().unwrap_or(0);
                    self.named.entry(span).or_default().extend(names);
                }
                "queue.authenticated-message-queued" => {
                    self.queued(event, true, false, &events[n..]);
                }
                "queue.autogenerated-queued" => self.queued(event, true, true, &events[n..]),
                "queue.message-queued" | "queue.dsn-queued" => {
                    self.queued(event, false, false, &events[n..]);
                }
                _ => {}
            }
        }
        for event in events {
            self.outcome(event);
        }
    }

    /// Lists that connections wrote to, for the reports that follow.
    pub fn lists(&self) -> impl Iterator<Item = (i64, &OffsetDateTime, &str)> {
        self.named.iter().flat_map(|(span, names)| {
            names
                .iter()
                .filter(|(_, address)| self.known.list(address).is_some())
                .map(|(at, address)| (*span, at, address.as_str()))
        })
    }

    /// Finds the lists among the recipients that the sender named. The message itself only has
    /// their members. A connection names the recipients of one message, and then of the next.
    fn parts(&mut self, event: &Event, later: &[Event]) -> Vec<Part> {
        let span = event.data.span().unwrap_or(0);
        let to: Vec<String> = event.data.recipients().collect();
        let known = self.known;
        let mut named: Vec<Named> = self.named.get(&span).cloned().unwrap_or_default();
        if span == 0 {
            named.retain(|(at, _)| (event.at - *at).abs() <= AT_ONCE);
        }
        // The name can come behind the message if two threads reported.
        if to
            .iter()
            .any(|to| !named.iter().any(|(_, name)| name == to))
        {
            for event in later {
                if names_recipients(event) && event.data.span() == Some(span) {
                    let names = event.data.recipients();
                    named.extend(names.map(|to| (event.at, known.public(to))));
                }
            }
        }
        let lists: Vec<(Arc<List>, String)> = named
            .iter()
            .filter_map(|(_, name)| Some((Arc::clone(known.list(name)?), name.clone())))
            .filter(|(list, _)| span != 0 || to.iter().any(|to| known.is_behind(to, list)))
            .collect();
        let mut parts = Vec::new();
        for recipient in &to {
            let mailbox = known.mailbox(recipient);
            let is_named = named.iter().any(|(_, name)| {
                // The filter of a person can name it in another way.
                name == recipient || mailbox.is_some() && known.mailbox(name) == mailbox
            });
            let through = lists.iter().find(|(list, _)| {
                known.is_behind(recipient, list)
                    // Somebody else can have named it in the webmail at this moment.
                    && (!is_named || span == 0 && known.all_are_in(list, &to, STEPS))
            });
            let through = through.or_else(|| lists.last().filter(|_| !is_named));
            parts.push(Part {
                recipient: recipient.clone(),
                unsure: through.is_none() && !is_named && !named.is_empty(),
                list: through.map(|(list, name)| Through {
                    list: Arc::clone(list),
                    name: name.clone(),
                    written: known
                        .written(recipient, list, STEPS)
                        .unwrap_or_else(|| known.perhaps_written(recipient, list, name, &to)),
                }),
            });
        }
        if let Some(left) = self.named.get_mut(&span) {
            let used: HashSet<&String> = parts
                .iter()
                .map(|part| {
                    part.list
                        .as_ref()
                        .map_or(&part.recipient, |list| &list.name)
                })
                .collect();
            for name in used {
                if let Some(n) = left.iter().position(|(_, left)| left == name) {
                    left.remove(n);
                }
            }
        }
        parts
    }

    fn queued(&mut self, event: &Event, proven: bool, automatic: bool, later: &[Event]) {
        let Some(queue_id) = event.data.queue_id() else {
            return;
        };
        let parts = self.parts(event, later);
        let sender = event.data.sender();
        let known = self.known;
        let from = sender
            .as_deref()
            .filter(|_| proven)
            .and_then(|sender| known.mailbox(sender));
        // A person can choose a time for sending. Otherwise the first try is at once.
        let later = event.at + Duration::MINUTE;
        let next_try = event.data.next_try().filter(|next| *next > later);
        let row = |holder: Uuid, customer, direction, recipient: String, state| Row {
            customer,
            holder,
            direction,
            sender: sender.clone(),
            recipient,
            list: None,
            automatic: automatic && direction == Direction::Sent,
            size: event.data.size,
            fate: Fate {
                next_try: next_try.filter(|_| state == State::Waiting),
                ..Fate::new(event.at, state)
            },
        };
        // Written to twice, as itself and through a list: one of them, always the same.
        let mut names: HashMap<Uuid, String> = HashMap::new();
        for part in &parts {
            if let Some(mailbox) = known.mailbox(&part.recipient) {
                let name = part
                    .list
                    .as_ref()
                    .map_or(&part.recipient, |list| &list.name);
                names
                    .entry(mailbox.id)
                    .and_modify(|old| *old = old.clone().min(name.clone()))
                    .or_insert_with(|| name.clone());
            }
        }
        for part in parts {
            let to = part.recipient;
            let name = part.list.as_ref().map(|list| list.name.clone());
            if let Some(from) = from.filter(|_| !part.unsure) {
                let (to, state) = match &name {
                    Some(name) => (name.clone(), State::ToList),
                    None => (to.clone(), State::Waiting),
                };
                self.put(
                    queue_id,
                    row(from.id, from.customer, Direction::Sent, to, state),
                );
            }
            if let Some(Through {
                list,
                name,
                written,
            }) = part.list
            {
                // What became of it behind an address of somebody else is not told either.
                let state = if written == to {
                    State::Waiting
                } else {
                    State::ToList
                };
                let direction = Direction::PassedOn;
                self.put(
                    queue_id,
                    Row {
                        list: Some(name),
                        ..row(list.id, list.customer, direction, written, state)
                    },
                );
            }
            if let Some(mailbox) = known.mailbox(&to) {
                let to = names.get(&mailbox.id).cloned().unwrap_or(to);
                self.put(
                    queue_id,
                    row(
                        mailbox.id,
                        mailbox.customer,
                        Direction::Received,
                        to,
                        State::Waiting,
                    ),
                );
            }
        }
    }

    /// Of the report that names sender and recipients.
    fn put(&mut self, queue_id: u64, mut row: Row) {
        let of = match row.direction {
            Direction::Sent => row.recipient.clone(),
            Direction::Received => row.holder.to_string(),
            Direction::PassedOn => format!("{}/{}", row.holder, row.recipient),
        };
        let id = row_id(self.node, queue_id, row.direction, row.customer, &of);
        if row.direction != Direction::Received {
            let key = (queue_id, row.recipient.clone());
            if let Some(fate) = self.unproven.get(&key) {
                row.fate = row.fate.join(fate.clone());
                self.proven.insert(key.clone());
            }
            let ids = self.by_recipient.entry(key).or_default();
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        match self.rows.get_mut(&id) {
            Some(old) => {
                row.fate = row.fate.join(old.fate.clone());
                if *old != row {
                    *old = row;
                    self.changed.insert(id);
                }
            }
            None => {
                self.rows.insert(id, row);
                self.changed.insert(id);
            }
        }
    }

    fn change(&mut self, id: Uuid, fate: Fate) {
        if let Some(row) = self.rows.get_mut(&id) {
            let new = row.fate.clone().join(fate);
            if new != row.fate {
                row.fate = new;
                self.changed.insert(id);
            }
        }
    }

    /// The row of a mailbox can begin with any report about it: whoever got mail may know.
    fn received(
        &mut self,
        event: &Event,
        queue_id: u64,
        mailbox: &Holder,
        to: Option<&str>,
        fate: Fate,
    ) {
        let of = mailbox.id.to_string();
        let id = row_id(
            self.node,
            queue_id,
            Direction::Received,
            mailbox.customer,
            &of,
        );
        if self.rows.contains_key(&id) {
            return self.change(id, fate);
        }
        let named = event.data.recipients().find(|to| {
            self.known
                .owner(to)
                .is_some_and(|holder| holder.id == mailbox.id)
        });
        let Some(recipient) = to
            .map(str::to_owned)
            .or(named)
            .or_else(|| event.data.recipients().next())
        else {
            return;
        };
        self.changed.insert(id);
        self.rows.insert(
            id,
            Row {
                customer: mailbox.customer,
                holder: mailbox.id,
                direction: Direction::Received,
                sender: event.data.sender(),
                recipient,
                list: None,
                automatic: false,
                size: event.data.size,
                fate,
            },
        );
    }

    /// It was never in the queue. The sender finds it in his log, and the recipient if it was a
    /// rule of his own company.
    fn refused(&mut self, event: &Event, number: u64, refusal: &Refusal) {
        let known = self.known;
        let to = known.public(refusal.to.clone());
        // Without a code: that is for answers of other servers, and the database refuses it for
        // `received`.
        let fate = Fate::new(event.at, State::Refused).because(refusal.reason);
        let row = |holder: Uuid, customer, direction, list| Row {
            customer,
            holder,
            direction,
            sender: refusal.from.clone(),
            recipient: to.clone(),
            list,
            automatic: false,
            size: None,
            fate: fate.clone(),
        };
        let from = refusal.from.as_deref().filter(|_| refusal.signed_in);
        if let Some(from) = from.and_then(|from| known.mailbox(from)) {
            self.put(number, row(from.id, from.customer, Direction::Sent, None));
        }
        if !refusal.by_recipient {
            return;
        }
        if let Some(list) = known.list(&to) {
            let row = row(
                list.id,
                list.customer,
                Direction::PassedOn,
                Some(to.clone()),
            );
            self.put(number, row);
        } else if let Some(mailbox) = known.mailbox(&to) {
            let row = row(mailbox.id, mailbox.customer, Direction::Received, None);
            self.put(number, row);
        }
    }

    fn outcome(&mut self, event: &Event) {
        let Some(queue_id) = event.data.queue_id() else {
            return;
        };
        if let Some(refusal) = &event.refusal {
            return self.refused(event, queue_id, refusal);
        }
        let known = self.known;
        let account = || event.data.account_id.and_then(|id| known.accounts.get(&id));
        let inside = match event.kind.as_str() {
            "message-ingest.ham" | "message-ingest.spam" => {
                let folders = event.data.mailbox_id.as_deref().unwrap_or(&[INBOX]);
                Some(if folders.contains(&JUNK) {
                    Fate::new(event.at, State::Junk)
                } else if folders.contains(&INBOX) {
                    Fate::new(event.at, State::Delivered)
                } else {
                    Fate::new(event.at, State::Delivered).because(Reason::Folder)
                })
            }
            "message-ingest.duplicate" => {
                Some(Fate::new(event.at, State::Delivered).because(Reason::Duplicate))
            }
            "limit.quota" => Some(Fate::new(event.at, State::Delayed).because(Reason::MailboxFull)),
            _ => None,
        };
        if let Some(fate) = inside {
            if let Some(mailbox) = account() {
                self.received(event, queue_id, mailbox, None, fate);
            }
            return;
        }
        let Some(fate) = outside(event) else { return };
        let is_local = event.data.is_here();
        let sender = event.data.sender();
        for to in event.data.recipients() {
            let key = (queue_id, to);
            let ids = self.by_recipient.get(&key).cloned().unwrap_or_default();
            for id in &ids {
                self.change(*id, fate.clone());
            }
            let mailbox = known.owner(&key.1);
            if let Some(mailbox) = mailbox {
                let fate = if is_local || fate.state != State::Delivered {
                    for_owner(&fate)
                } else {
                    Fate {
                        other_server: Some(true),
                        ..Fate::new(event.at, State::Delivered)
                    }
                };
                self.received(event, queue_id, mailbox, Some(&key.1), fate);
            }
            // Of a sender of ours, or perhaps passed on by a forwarding address.
            let matters = sender
                .as_deref()
                .is_some_and(|sender| mailbox.is_none() || known.mailbox(sender).is_some());
            if ids.is_empty() && matters {
                let old = self.unproven.remove(&key);
                let new = old.map_or_else(|| fate.clone(), |old| old.join(fate.clone()));
                self.unproven.insert(key, new);
            }
        }
    }
}

/// A connection, or the filter of a person, says to whom a message shall go.
fn names_recipients(event: &Event) -> bool {
    matches!(event.kind.as_str(), "smtp.rcpt-to" | "sieve.send-message")
}

/// What the owner of a mailbox learns. Accepted is not yet in the mailbox, because its rules
/// come after that, and an answer is only for the sender.
fn for_owner(fate: &Fate) -> Fate {
    Fate {
        state: match fate.state {
            State::Delivered => State::Sorted,
            other => other,
        },
        other_server: None,
        why: fate.why.as_ref().map(|why| Why {
            code: None,
            answer: None,
            ..why.clone()
        }),
        ..fate.clone()
    }
}

/// Reports about a delivery, here or to another server. Each names its recipients.
fn outside(event: &Event) -> Option<Fate> {
    let data = &event.data;
    let details = data.details.as_deref().unwrap_or("");
    let delayed = |reason, code, text: &str| Fate {
        why: Some(Why {
            at: event.at,
            reason,
            code,
            answer: fate::plain(text),
        }),
        next_try: data.next_try(),
        ..Fate::new(event.at, State::Delayed)
    };
    // The end comes in a report of its own, also after a refusal for good.
    Some(match event.kind.as_str() {
        "delivery.dsn-success" => Fate {
            other_server: Some(!data.is_here()),
            ..Fate::new(event.at, State::Delivered)
        },
        "delivery.dsn-perm-fail" => Fate {
            other_server: Some(!data.is_here()),
            ..fate::failed(event.at, details, data.total.unwrap_or(0))
        },
        "delivery.dsn-temp-fail" => Fate {
            why: Some(fate::why(event.at, details)),
            next_try: data.next_try(),
            other_server: Some(!data.is_here()),
            ..Fate::new(event.at, State::Delayed)
        },
        "delivery.rcpt-to-rejected" | "delivery.message-rejected" => {
            let code = data.code?;
            delayed(fate::reason(code, None, details), Some(code), details)
        }
        "delivery.greeting-failed" | "delivery.ehlo-rejected" | "delivery.mail-from-rejected" => {
            // Some of them have the answer, with words of our server in front.
            let answer = details
                .find("Unexpected response for ")
                .map(|n| &details[n..]);
            let mut why = fate::why(event.at, answer.unwrap_or(data.cause().unwrap_or("")));
            if why.reason == Reason::Other {
                why.reason = Reason::TryLater;
            }
            Fate {
                why: Some(why),
                ..Fate::new(event.at, State::Delayed)
            }
        }
        "delivery.connect-error" => delayed(Reason::Unreachable, None, data.cause()?),
        // Without a cause the server goes on with the domain itself.
        "delivery.mx-lookup-failed" => delayed(Reason::NoServer, None, data.cause()?),
        "delivery.ip-lookup-failed" => delayed(Reason::NoServer, None, details),
        "delivery.start-tls-error" => delayed(Reason::Insecure, None, ""),
        "queue.rescheduled" => Fate {
            next_try: data.next_try(),
            ..Fate::new(event.at, State::Delayed)
        },
        _ => return None,
    })
}

#[cfg(test)]
mod tests;
