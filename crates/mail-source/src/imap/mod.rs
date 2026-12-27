//! IMAP4rev1 (RFC 3501), as much as it takes to read a mailbox: `CAPABILITY`, `STARTTLS`,
//! `LOGIN`, `AUTHENTICATE`, `LIST`, `EXAMINE`, `UID FETCH` and `LOGOUT`. Nothing that changes
//! anything there, not even whether a message was read.

mod answer;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD};
use secrecy::ExposeSecret;

use self::answer::{Answer, Value};
use crate::{
    Fetched, Flags, Folder, Label, Limits, Listed, Mailbox, MessageId, MessageProblem, Opened,
    Role, Secret, SignIn,
    error::{Limit, SignInProblem, SourceError},
    folders, refusal,
    wire::{Stream, Wire},
};

type Result<T> = std::result::Result<T, SourceError>;

/// For an answer. Lists of large mailboxes begin late.
const PATIENCE: Duration = Duration::from_secs(120);
/// For answers that hold nothing of the mailbox.
const SMALL: u64 = 256 * 1024;
/// What one message takes in a list, with many labels.
const PER_MESSAGE: u64 = 4 * 1024;
/// Messages in one question, so that the question stays shorter than servers accept.
const AT_ONCE: usize = 200;
/// Messages in one question for numbers only.
const PART: usize = 5000;
const KEYWORDS: usize = 20;
const LABELS: usize = 100;
/// After so many messages in a row that the server does not hand out, it is the server.
const UNREADABLE: u32 = 5;
/// Marks a name of a folder that is not UTF-8: each letter behind it is one byte.
const RAW: char = '\u{f8ff}';

pub(crate) struct Imap {
    wire: Wire,
    tag: u32,
    capabilities: BTreeSet<String>,
    limits: Limits,
    /// Exchange shows folders that hold no mail.
    exchange: bool,
    /// Of the open folder: number and size of each message, by number. The size is 0 until
    /// it was listed.
    messages: Vec<(u32, u64)>,
    unreadable: u32,
}

/// How a command ended if not with OK.
enum End {
    /// NO: understood and refused. With what the server said, which goes no further.
    No(Vec<u8>),
    Bad(Vec<u8>),
    Failed(SourceError),
}

impl From<SourceError> for End {
    fn from(error: SourceError) -> Self {
        Self::Failed(error)
    }
}

impl From<End> for SourceError {
    fn from(end: End) -> Self {
        match end {
            End::Failed(error) => error,
            End::No(text) | End::Bad(text) if refusal::is_later(&text) => Self::Throttled,
            // What Exchange says to an app without the right to this mailbox, after a
            // sign-in that looked fine.
            End::No(text) | End::Bad(text) if is_not_connected(&text) => {
                Self::SignIn(SignInProblem::NotPermitted)
            }
            End::No(_) | End::Bad(_) => Self::Protocol,
        }
    }
}

fn has_word(text: &[u8], word: &str) -> bool {
    String::from_utf8_lossy(text)
        .to_ascii_uppercase()
        .contains(word)
}

fn is_not_connected(text: &[u8]) -> bool {
    String::from_utf8_lossy(text)
        .to_lowercase()
        .contains("authenticated but not connected")
}

/// `* 23 EXISTS`: the number and the word.
fn numbered(head: &[u8]) -> Option<(u32, String)> {
    let text = String::from_utf8_lossy(&head[..head.len().min(40)]);
    let mut words = text.strip_prefix("* ")?.split(' ');
    Some((
        words.next()?.parse().ok()?,
        words.next()?.to_ascii_uppercase(),
    ))
}

fn is_untagged(head: &[u8], word: &str) -> bool {
    head.strip_prefix(b"* ")
        .and_then(|rest| rest.split(|byte| *byte == b' ').next())
        .is_some_and(|first| first.eq_ignore_ascii_case(word.as_bytes()))
}

/// Can be sent in quotes.
fn is_simple(text: &[u8]) -> bool {
    text.len() < 1000 && text.iter().all(|byte| (b' '..=b'~').contains(byte))
}

fn in_quotes(text: &[u8]) -> Vec<u8> {
    let mut quoted = vec![b'"'];
    for byte in text {
        if b"\"\\".contains(byte) {
            quoted.push(b'\\');
        }
        quoted.push(*byte);
    }
    quoted.push(b'"');
    quoted
}

impl Imap {
    /// After `STARTTLS`, when nobody greets again.
    pub fn encrypted(stream: Box<dyn Stream>, limits: Limits, exchange: bool) -> Self {
        Self {
            wire: Wire::new(stream),
            tag: 0,
            capabilities: BTreeSet::new(),
            limits,
            exchange,
            messages: Vec::new(),
            unreadable: 0,
        }
    }

    /// Reads the greeting. On port 143 only `start_tls` may follow.
    pub async fn greet(stream: Box<dyn Stream>, limits: Limits, exchange: bool) -> Result<Self> {
        let mut imap = Self::encrypted(stream, limits, exchange);
        imap.wire.allow(SMALL, Duration::from_secs(30));
        let greeting = Answer::read(&mut imap.wire, 0).await?;
        let head = greeting.head();
        if is_untagged(head, "BYE") {
            return Err(SourceError::Throttled);
        }
        // PREAUTH would be somebody's mailbox without a sign-in, or a way around STARTTLS.
        if !is_untagged(head, "OK") {
            return Err(SourceError::Protocol);
        }
        Ok(imap)
    }

    /// Asks for encryption and gives the stream back for it.
    pub async fn start_tls(mut self) -> Result<Box<dyn Stream>> {
        match self.run(&[b"STARTTLS"], SMALL, 0, |_| Ok(())).await {
            Ok(_) => self.wire.into_plain(),
            Err(End::Failed(error)) => Err(error),
            Err(End::No(text)) if refusal::is_later(&text) => Err(SourceError::Throttled),
            Err(_) => Err(SourceError::NoEncryption),
        }
    }

    fn next_tag(&mut self) -> String {
        self.tag += 1;
        format!("A{}", self.tag)
    }

    /// Sends a command and gives each answer in front of its end to `each`. The parts are
    /// text and arguments in turn; an argument that does not fit into quotes becomes a
    /// literal. Ends well only with a tagged OK.
    async fn run(
        &mut self,
        parts: &[&[u8]],
        bytes: u64,
        body: usize,
        mut each: impl FnMut(Answer) -> Result<()> + Send,
    ) -> std::result::Result<Vec<u8>, End> {
        let tag = self.next_tag();
        self.wire.allow(bytes, PATIENCE);
        let mut line = format!("{tag} ").into_bytes();
        for (index, part) in parts.iter().enumerate() {
            if index % 2 == 0 {
                line.extend(*part);
            } else if is_simple(part) {
                line.extend(in_quotes(part));
            } else {
                line.extend(format!("{{{}}}\r\n", part.len()).bytes());
                self.wire.send(&line).await?;
                self.wait_for_go(&tag).await?;
                line = part.to_vec();
            }
        }
        line.extend(b"\r\n");
        self.wire.send(&line).await?;
        loop {
            let answer = self.answer(body).await?;
            if let Some(end) = Self::end(&tag, answer.head()) {
                return end;
            }
            // Only a sign-in is asked for more, and that has its own loop.
            if !answer.head().starts_with(b"* ") {
                return Err(SourceError::Protocol.into());
            }
            each(answer)?;
        }
    }

    async fn answer(&mut self, body: usize) -> Result<Answer> {
        let answer = Answer::read(&mut self.wire, body).await?;
        if is_untagged(answer.head(), "BYE") {
            return Err(if refusal::is_later(answer.head()) {
                SourceError::Throttled
            } else {
                SourceError::Lost
            });
        }
        Ok(answer)
    }

    fn end(tag: &str, head: &[u8]) -> Option<std::result::Result<Vec<u8>, End>> {
        let rest = head.strip_prefix(tag.as_bytes())?.strip_prefix(b" ")?;
        let mut words = rest.splitn(2, |byte| *byte == b' ');
        let word = words.next().unwrap_or_default();
        let text = words.next().unwrap_or_default().to_vec();
        Some(match word.to_ascii_uppercase().as_slice() {
            b"OK" => Ok(text),
            b"NO" => Err(End::No(text)),
            b"BAD" => Err(End::Bad(text)),
            _ => Err(SourceError::Protocol.into()),
        })
    }

    async fn wait_for_go(&mut self, tag: &str) -> std::result::Result<(), End> {
        loop {
            let answer = self.answer(0).await?;
            let head = answer.head();
            if head.starts_with(b"+") {
                return Ok(());
            }
            if let Some(end) = Self::end(tag, head) {
                return end.and(Err(SourceError::Protocol.into()));
            }
            if !head.starts_with(b"* ") {
                return Err(SourceError::Protocol.into());
            }
        }
    }

    async fn ask_capabilities(&mut self) -> Result<()> {
        let mut found = BTreeSet::new();
        self.run(&[b"CAPABILITY"], SMALL, 0, |answer| {
            if is_untagged(answer.head(), "CAPABILITY") {
                let text = String::from_utf8_lossy(answer.head()).to_ascii_uppercase();
                found.extend(text.split(' ').skip(2).map(str::to_owned));
            }
            Ok(())
        })
        .await?;
        if found.is_empty() {
            return Err(SourceError::Protocol);
        }
        self.capabilities = found;
        Ok(())
    }

    fn can(&self, capability: &str) -> bool {
        self.capabilities.contains(capability)
    }

    fn is_google(&self) -> bool {
        self.can("X-GM-EXT-1")
    }

    pub async fn sign_in(mut self, sign_in: &SignIn) -> Result<Self> {
        self.ask_capabilities().await?;
        let user = sign_in.user.as_bytes();
        let refused = SourceError::SignIn(SignInProblem::Refused);
        let end = match &sign_in.secret {
            Secret::Token(token) => {
                if !self.can("AUTH=XOAUTH2") {
                    return Err(SourceError::SignIn(SignInProblem::NoWay));
                }
                let secret = xoauth2(&sign_in.user, token.expose_secret()).ok_or(refused)?;
                self.authenticate("XOAUTH2", &secret).await
            }
            Secret::Password(password) => {
                let password = password.expose_secret().as_bytes();
                if [user, password].iter().any(|text| !is_sendable(text)) {
                    return Err(refused);
                }
                if !self.can("LOGINDISABLED") {
                    self.run(&[b"LOGIN ", user, b" ", password], SMALL, 0, |_| Ok(()))
                        .await
                        .map(drop)
                } else if self.can("AUTH=PLAIN") {
                    let secret = STANDARD.encode([b"\0", user, b"\0", password].concat());
                    self.authenticate("PLAIN", &secret).await
                } else {
                    return Err(SourceError::SignIn(SignInProblem::NoWay));
                }
            }
        };
        match end {
            Ok(()) => {}
            Err(End::Failed(error)) => return Err(error),
            Err(End::No(text) | End::Bad(text)) => {
                let error = refusal::of_sign_in(&text);
                let by_token = matches!(sign_in.secret, Secret::Token(_));
                return Err(match error {
                    SourceError::SignIn(SignInProblem::Refused) if by_token => {
                        SourceError::SignIn(SignInProblem::NotPermitted)
                    }
                    error => error,
                });
            }
        }
        // They can be others now. Exchange says only here that the mailbox is not ours.
        self.ask_capabilities().await?;
        Ok(self)
    }

    /// `secret` is in base64 already.
    async fn authenticate(&mut self, method: &str, secret: &str) -> std::result::Result<(), End> {
        let tag = self.next_tag();
        self.wire.allow(SMALL, PATIENCE);
        let at_once = self.can("SASL-IR");
        let command = if at_once {
            format!("{tag} AUTHENTICATE {method} {secret}\r\n")
        } else {
            format!("{tag} AUTHENTICATE {method}\r\n")
        };
        self.wire.send(command.as_bytes()).await?;
        let mut sent = at_once;
        loop {
            let answer = self.answer(0).await?;
            let head = answer.head();
            if head.starts_with(b"+") {
                // The second time it explains why it refuses, and waits for an empty line.
                let line = if sent {
                    String::new()
                } else {
                    secret.to_owned()
                };
                self.wire.send(format!("{line}\r\n").as_bytes()).await?;
                sent = true;
            } else if let Some(end) = Self::end(&tag, head) {
                return end.map(drop);
            } else if !head.starts_with(b"* ") {
                return Err(SourceError::Protocol.into());
            }
        }
    }

    async fn all_folders(&mut self) -> Result<Vec<Found>> {
        let most = self.limits.folders;
        let extended = self.can("SPECIAL-USE") && self.can("LIST-EXTENDED");
        let ways: &[&[u8]] = if extended {
            // Some say what a folder is for only when they are asked.
            &[b"LIST \"\" \"*\" RETURN (SPECIAL-USE)", b"LIST \"\" \"*\""]
        } else {
            &[b"LIST \"\" \"*\""]
        };
        for (index, way) in ways.iter().enumerate() {
            let mut found = Vec::new();
            let end = self
                .run(&[way], 4 * 1024 * 1024, 0, |answer| {
                    if is_untagged(answer.head(), "LIST") {
                        // Also those that hold no mail: a hostile list has no end.
                        if found.len() >= most * 2 {
                            return Err(SourceError::TooMuch(Limit::Folders));
                        }
                        found.push(Found::read(answer)?);
                    }
                    Ok(())
                })
                .await;
            match end {
                Err(End::No(_) | End::Bad(_)) if index + 1 < ways.len() => {}
                Err(end) => return Err(end.into()),
                // Everybody has at least an inbox.
                Ok(_) if found.is_empty() => return Err(SourceError::Protocol),
                Ok(_) => {
                    found.retain(Found::can_hold_mail);
                    if found.len() > most {
                        return Err(SourceError::TooMuch(Limit::Folders));
                    }
                    return Ok(found);
                }
            }
        }
        Err(SourceError::Protocol)
    }

    /// The attributes of these messages, by number, which must be in order. Each has all of
    /// `needed`: an answer without one of them is an error. What the server says about others
    /// does not matter, and neither does an answer without a number.
    async fn attributes(
        &mut self,
        numbers: &[u32],
        items: &str,
        needed: &[&str],
        (bytes, body): (u64, usize),
    ) -> std::result::Result<BTreeMap<u32, BTreeMap<String, Value>>, End> {
        let mut found: BTreeMap<u32, BTreeMap<String, Value>> = BTreeMap::new();
        let command = format!("UID FETCH {} ({items})", ranges(numbers));
        self.run(&[command.as_bytes()], bytes, body, |answer| {
            if numbered(answer.head()).is_some_and(|(_, word)| word == "FETCH")
                && let Some((number, values)) = attributes_of(answer)?
                && numbers.binary_search(&number).is_ok()
            {
                // Some servers answer in several parts.
                found.entry(number).or_default().extend(values);
            }
            Ok(())
        })
        .await?;
        let complete =
            |values: &BTreeMap<String, Value>| needed.iter().all(|name| values.contains_key(*name));
        if !found.values().all(complete) {
            return Err(SourceError::Protocol.into());
        }
        Ok(found)
    }

    /// Which of these are still there.
    async fn still_there(&mut self, numbers: &[u32]) -> Result<BTreeSet<u32>> {
        let mut found = BTreeSet::new();
        for part in numbers.chunks(AT_ONCE) {
            let command = format!("UID FETCH {} (UID)", ranges(part));
            found.extend(self.numbers(&command, part.len()).await?);
        }
        found.retain(|number| numbers.contains(number));
        Ok(found)
    }

    /// `count`: how many are asked for. Of others, a few can come by themselves.
    async fn numbers(&mut self, command: &str, count: usize) -> Result<BTreeSet<u32>> {
        let bytes = SMALL + 200 * count as u64;
        let mut found = BTreeSet::new();
        self.run(&[command.as_bytes()], bytes, 0, |answer| {
            if numbered(answer.head()).is_some_and(|(_, word)| word == "FETCH")
                && let Some((number, _)) = attributes_of(answer)?
            {
                found.insert(number);
                if found.len() > 2 * count + 1000 {
                    return Err(SourceError::Protocol);
                }
            }
            Ok(())
        })
        .await?;
        Ok(found)
    }

    /// The numbers of all messages. Compares them with how many there are, because a list
    /// that ends too early would look like messages that nobody has.
    async fn all_numbers(&mut self, name: &[u8]) -> Result<(u32, BTreeSet<u32>)> {
        for _ in 0..2 {
            let (mut generation, mut exists) = (None, None);
            self.run(&[b"EXAMINE ", name], SMALL, 0, |answer| {
                let head = answer.head();
                if let Some((count, word)) = numbered(head)
                    && word == "EXISTS"
                {
                    exists = Some(count as usize);
                } else if is_untagged(head, "OK") {
                    let text = String::from_utf8_lossy(head).to_ascii_uppercase();
                    if let Some((_, number)) = text.split_once("[UIDVALIDITY ") {
                        let digits = number.split(']').next().unwrap_or_default();
                        generation = digits.trim().parse::<u32>().ok();
                    }
                }
                Ok(())
            })
            .await
            .map_err(|end| match end {
                End::No(text) if has_word(&text, "[NONEXISTENT]") => SourceError::FolderGone,
                End::No(text) | End::Bad(text)
                    if !refusal::is_later(&text) && !is_not_connected(&text) =>
                {
                    SourceError::FolderRefused
                }
                end => end.into(),
            })?;
            // Without one the numbers mean nothing the next time.
            let (Some(generation), Some(exists)) = (generation, exists) else {
                return Err(SourceError::Protocol);
            };
            if exists > self.limits.messages {
                return Err(SourceError::TooMuch(Limit::Messages));
            }
            if exists == 0 {
                return Ok((generation, BTreeSet::new()));
            }
            let mut found = BTreeSet::new();
            let mut from = 1;
            // In parts: some servers end a long answer early (RFC 9738).
            while from <= exists && found.len() + 1 >= from {
                let to = exists.min(from + PART - 1);
                let command = format!("FETCH {from}:{to} (UID)");
                found.extend(self.numbers(&command, PART).await?);
                from = to + 1;
            }
            if found.len() >= exists {
                return Ok((generation, found));
            }
            // Somebody may have deleted messages in between. Once more.
        }
        Err(SourceError::Protocol)
    }

    fn numbers_of(&self, ids: &[MessageId]) -> Vec<u32> {
        ids.iter()
            .filter_map(|id| match id {
                MessageId::Uid(number) => Some(*number),
                MessageId::Uidl(_) => None,
            })
            .collect()
    }

    fn size_of(&self, number: u32) -> u64 {
        let at = self.messages.binary_search_by_key(&number, |(uid, _)| *uid);
        at.map_or(0, |at| self.messages[at].1)
    }

    /// Some messages in one question, of which `left` bytes may come. `None`: the server refused
    /// all of them together.
    async fn bodies(&mut self, numbers: &[u32], left: u64) -> Result<Option<BTreeMap<u32, Value>>> {
        let bytes = SMALL + left + numbers.len() as u64 * PER_MESSAGE;
        let body = usize::try_from(self.limits.message_bytes).unwrap_or(usize::MAX);
        let found = self
            .attributes(numbers, "UID BODY.PEEK[]", &[], (bytes, body))
            .await;
        match found {
            Ok(mut found) => Ok(Some(
                found
                    .iter_mut()
                    .filter_map(|(number, values)| Some((*number, values.remove("BODY[]")?)))
                    .collect(),
            )),
            Err(End::No(text)) if !refusal::is_later(&text) && !is_not_connected(&text) => Ok(None),
            Err(end) => Err(end.into()),
        }
    }

    /// One that did not come with the others: gone, or not readable.
    async fn single(
        &mut self,
        number: u32,
        left: u64,
    ) -> Result<std::result::Result<Vec<u8>, MessageProblem>> {
        if let Some(mut found) = self.bodies(&[number], left).await?
            && let Some(content) = found.remove(&number).and_then(content_of)
        {
            self.unreadable = 0;
            return Ok(content);
        }
        if !self.still_there(&[number]).await?.contains(&number) {
            return Ok(Err(MessageProblem::Gone));
        }
        self.unreadable += 1;
        if self.unreadable > UNREADABLE {
            return Err(SourceError::Protocol);
        }
        Ok(Err(MessageProblem::Unreadable))
    }
}

/// `None` if there is nothing in it, which no message is.
fn content_of(value: Value) -> Option<std::result::Result<Vec<u8>, MessageProblem>> {
    match value {
        Value::Text(content) if !content.is_empty() => Some(Ok(content)),
        Value::TooBig => Some(Err(MessageProblem::TooBig)),
        _ => None,
    }
}

/// Number and attributes of one message, the names in capitals.
fn attributes_of(answer: Answer) -> Result<Option<(u32, BTreeMap<String, Value>)>> {
    let values = answer.values(3)?;
    let Some(Value::List(values)) = values.into_iter().next() else {
        return Err(SourceError::Protocol);
    };
    let mut attributes = BTreeMap::new();
    let mut values = values.into_iter();
    while let Some(name) = values.next() {
        let name = name
            .bytes()
            .map(|name| String::from_utf8_lossy(name).to_ascii_uppercase());
        let (Some(name), Some(value)) = (name, values.next()) else {
            return Err(SourceError::Protocol);
        };
        attributes.insert(name, value);
    }
    let number = attributes.get("UID").and_then(Value::number::<u32>);
    Ok(number
        .filter(|number| *number > 0)
        .map(|number| (number, attributes)))
}

/// `1:3,7`. The numbers must be in order.
fn ranges(numbers: &[u32]) -> String {
    let mut parts: Vec<(u32, u32)> = Vec::new();
    for number in numbers {
        match parts.last_mut() {
            Some((_, last)) if last.checked_add(1) == Some(*number) => *last = *number,
            _ => parts.push((*number, *number)),
        }
    }
    let parts = parts.iter().map(|(first, last)| {
        if first == last {
            first.to_string()
        } else {
            format!("{first}:{last}")
        }
    });
    parts.collect::<Vec<_>>().join(",")
}

/// Without a line break or a NUL, with which a second command could follow.
pub(crate) fn is_sendable(text: &[u8]) -> bool {
    !text.is_empty() && !text.iter().any(|byte| b"\r\n\0".contains(byte))
}

/// As Google and Microsoft describe it, in base64.
pub(crate) fn xoauth2(user: &str, token: &str) -> Option<String> {
    let clean = |text: &str| !text.is_empty() && !text.chars().any(char::is_control);
    (clean(user) && clean(token))
        .then(|| STANDARD.encode(format!("user={user}\u{1}auth=Bearer {token}\u{1}\u{1}")))
}

/// A folder as the server lists it.
struct Found {
    name: String,
    delimiter: Option<char>,
    attributes: Vec<String>,
}

impl Found {
    fn read(answer: Answer) -> Result<Self> {
        let values = answer.values(2)?;
        let [attributes, delimiter, name, ..] = values.as_slice() else {
            return Err(SourceError::Protocol);
        };
        let attributes = attributes.list().ok_or(SourceError::Protocol)?;
        let name = match name {
            // A folder can be called so.
            Value::Nil => b"NIL",
            name => name.bytes().ok_or(SourceError::Protocol)?,
        };
        let name = match std::str::from_utf8(name) {
            Ok(name) => name.to_owned(),
            Err(_) => std::iter::once(RAW)
                .chain(name.iter().map(|b| char::from(*b)))
                .collect(),
        };
        // It goes back to the server in a command, and into the database.
        if name.len() > 2000 || !is_sendable(name.as_bytes()) {
            return Err(SourceError::Protocol);
        }
        Ok(Self {
            name,
            delimiter: delimiter
                .bytes()
                .and_then(|text| std::str::from_utf8(text).ok())
                .and_then(|text| text.chars().next()),
            attributes: attributes
                .iter()
                .filter_map(Value::bytes)
                .map(|text| String::from_utf8_lossy(text).to_ascii_lowercase())
                .collect(),
        })
    }

    fn can_hold_mail(&self) -> bool {
        let not = ["\\noselect", "\\nonexistent"];
        !self
            .attributes
            .iter()
            .any(|text| not.contains(&text.as_str()))
    }

    fn is_inbox(&self) -> bool {
        self.name.eq_ignore_ascii_case("INBOX")
    }

    fn path(&self) -> Vec<String> {
        folders::path(self.name.trim_start_matches(RAW), self.delimiter)
    }

    /// Belongs to other people, who bring their mail themselves.
    fn is_foreign(&self) -> bool {
        self.name.starts_with('#')
            || self.path().first().is_some_and(|first| {
                ["other users", "shared folders", "public folders"]
                    .contains(&first.to_lowercase().as_str())
            })
    }
}

fn name_of(folder: &str) -> Vec<u8> {
    match folder.strip_prefix(RAW) {
        Some(raw) => raw
            .chars()
            .map(|c| u8::try_from(c).unwrap_or(b'?'))
            .collect(),
        None => folder.as_bytes().to_vec(),
    }
}

/// Google shows each label as a folder of its own, but all messages once in All Mail.
fn of_google(found: &[Found]) -> Result<Vec<Folder>> {
    let wanted = [Role::AllMail, Role::Junk, Role::Trash];
    let folders: Vec<Folder> = wanted
        .into_iter()
        .filter_map(|role| {
            let folder = found.iter().find(|folder| {
                let mut roles = folder
                    .attributes
                    .iter()
                    .filter_map(|a| folders::special_use(a));
                roles.any(|found| found == role)
            })?;
            Some(Folder {
                name: folder.name.clone(),
                path: folder.path(),
                role: Some(role),
            })
        })
        .collect();
    match folders.first() {
        Some(first) if first.role == Some(Role::AllMail) => Ok(folders),
        _ => Err(SourceError::AllMailHidden),
    }
}

fn of_others(found: &[Found], exchange: bool) -> Vec<Folder> {
    let mut taken = vec![Role::Inbox];
    // First what the server says itself, then the names.
    let mut roles: Vec<Option<Role>> = found
        .iter()
        .map(|folder| {
            let role = if folder.is_inbox() {
                Some(Role::Inbox)
            } else {
                let mut roles = folder
                    .attributes
                    .iter()
                    .filter_map(|a| folders::special_use(a));
                roles.find(|role| *role != Role::AllMail && !taken.contains(role))
            };
            taken.extend(role);
            role
        })
        .collect();
    // Courier and others keep everything below the inbox. Then that is not a part of the
    // name for people.
    let below_inbox = |folder: &Found| {
        let path = folder.path();
        path.len() > 1 && path[0].eq_ignore_ascii_case("INBOX")
    };
    let all_below = found
        .iter()
        .all(|folder| folder.is_inbox() || below_inbox(folder));
    let paths: Vec<Vec<String>> = found
        .iter()
        .map(|folder| {
            let mut path = folder.path();
            if all_below && below_inbox(folder) {
                path.remove(0);
            }
            if path.is_empty() {
                path.push(folder.name.clone());
            }
            path
        })
        .collect();
    for (role, path) in roles.iter_mut().zip(&paths) {
        let named = match path.as_slice() {
            [name] => folders::known_name(name),
            [inbox, name] if inbox.eq_ignore_ascii_case("INBOX") => folders::known_name(name),
            _ => None,
        };
        if role.is_none()
            && let Some(named) = named.filter(|named| !taken.contains(named))
        {
            taken.push(named);
            *role = Some(named);
        }
    }
    let mut folders: Vec<Folder> = found
        .iter()
        .zip(roles.into_iter().zip(paths))
        .filter(|(folder, (role, path))| {
            let no_mail = exchange
                && path
                    .first()
                    .is_some_and(|first| folders::holds_no_mail(first));
            role.is_some() || !(no_mail || folder.is_foreign())
        })
        .map(|(folder, (role, path))| Folder {
            name: folder.name.clone(),
            path,
            role,
        })
        .collect();
    if !folders
        .iter()
        .any(|folder| folder.role == Some(Role::Inbox))
    {
        folders.push(Folder {
            name: "INBOX".to_owned(),
            path: vec!["INBOX".to_owned()],
            role: Some(Role::Inbox),
        });
    }
    folders.sort_by_key(|folder| folder.role != Some(Role::Inbox));
    folders
}

fn words(value: Option<&Value>) -> impl Iterator<Item = String> {
    let values = value.and_then(Value::list).unwrap_or_default();
    values
        .iter()
        .filter_map(Value::bytes)
        .map(|word| String::from_utf8_lossy(word).into_owned())
}

fn label(text: &str) -> Option<Label> {
    Some(match text.to_ascii_lowercase().as_str() {
        "\\inbox" => Label::Role(Role::Inbox),
        "\\sent" => Label::Role(Role::Sent),
        "\\draft" | "\\drafts" => Label::Role(Role::Drafts),
        "\\junk" | "\\spam" => Label::Role(Role::Junk),
        "\\trash" => Label::Role(Role::Trash),
        "\\starred" | "\\flagged" => Label::Starred,
        "\\important" => Label::Important,
        system if system.starts_with('\\') => return None,
        _ => {
            let path = folders::path(text, Some('/'));
            if path.is_empty() {
                return None;
            }
            Label::Own(Arc::from(path))
        }
    })
}

fn listed(number: u32, values: &BTreeMap<String, Value>) -> Result<Listed> {
    let mut flags = Flags::default();
    let mut keywords = Vec::new();
    for word in words(values.get("FLAGS")) {
        match word.to_ascii_lowercase().as_str() {
            "\\seen" => flags.seen = true,
            "\\answered" => flags.answered = true,
            "\\flagged" => flags.flagged = true,
            "\\draft" => flags.draft = true,
            "\\deleted" => flags.deleted = true,
            other if other.starts_with('\\') => {}
            _ if keywords.len() < KEYWORDS && word.len() <= 100 => keywords.push(word),
            _ => {}
        }
    }
    let date = values.get("INTERNALDATE").and_then(Value::bytes);
    let date = date.and_then(|text| std::str::from_utf8(text).ok());
    Ok(Listed {
        id: MessageId::Uid(number),
        bytes: values
            .get("RFC822.SIZE")
            .and_then(Value::number)
            .ok_or(SourceError::Protocol)?,
        date: date.and_then(crate::date::internal),
        flags,
        keywords,
        labels: words(values.get("X-GM-LABELS"))
            .filter_map(|text| label(&text))
            .take(LABELS)
            .collect(),
    })
}

#[async_trait]
impl Mailbox for Imap {
    async fn folders(&mut self) -> Result<Vec<Folder>> {
        let found = self.all_folders().await?;
        if self.is_google() {
            of_google(&found)
        } else {
            Ok(of_others(&found, self.exchange))
        }
    }

    async fn open(&mut self, folder: &Folder) -> Result<Opened> {
        self.messages.clear();
        let (generation, numbers) = self.all_numbers(&name_of(&folder.name)).await?;
        self.messages = numbers.into_iter().map(|number| (number, 0)).collect();
        Ok(Opened {
            generation,
            messages: self.messages.len(),
        })
    }

    async fn list(&mut self, after: Option<&MessageId>, most: usize) -> Result<Vec<Listed>> {
        let mut from = match after {
            Some(MessageId::Uid(after)) => self.messages.partition_point(|(uid, _)| uid <= after),
            _ => 0,
        };
        let labels = self.is_google();
        let mut items = "UID FLAGS INTERNALDATE RFC822.SIZE".to_owned();
        let mut needed = vec!["FLAGS", "INTERNALDATE", "RFC822.SIZE"];
        if labels {
            items.push_str(" X-GM-LABELS");
            needed.push("X-GM-LABELS");
        }
        while most > 0 && from < self.messages.len() {
            let to = self.messages.len().min(from + most.min(AT_ONCE));
            let numbers: Vec<u32> = self.messages[from..to]
                .iter()
                .map(|(uid, _)| *uid)
                .collect();
            let bytes = SMALL + numbers.len() as u64 * PER_MESSAGE;
            let found = self
                .attributes(&numbers, &items, &needed, (bytes, 0))
                .await?;
            let missing: Vec<u32> = numbers
                .iter()
                .filter(|number| !found.contains_key(number))
                .copied()
                .collect();
            // Deleted since, or left out by a server that gave up in the middle?
            if !missing.is_empty() && !self.still_there(&missing).await?.is_empty() {
                return Err(SourceError::Protocol);
            }
            let mut page = Vec::with_capacity(numbers.len());
            for (index, number) in numbers.iter().enumerate() {
                if let Some(values) = found.get(number) {
                    let message = listed(*number, values)?;
                    self.messages[from + index].1 = message.bytes;
                    page.push(message);
                }
            }
            if !page.is_empty() {
                return Ok(page);
            }
            from = to;
        }
        Ok(Vec::new())
    }

    async fn dates(
        &mut self,
        ids: &[MessageId],
    ) -> Result<Vec<(MessageId, Option<time::OffsetDateTime>)>> {
        let mut dates = BTreeMap::new();
        let mut numbers = self.numbers_of(ids);
        numbers.sort_unstable();
        for part in numbers.chunks(AT_ONCE) {
            let bytes = SMALL + part.len() as u64 * PER_MESSAGE;
            let items = "UID FLAGS INTERNALDATE RFC822.SIZE";
            let needed = ["RFC822.SIZE", "INTERNALDATE"];
            let found = self.attributes(part, items, &needed, (bytes, 0)).await?;
            for (number, values) in found {
                dates.insert(MessageId::Uid(number), listed(number, &values)?.date);
            }
        }
        let date = |id: &MessageId| (id.clone(), dates.get(id).copied().flatten());
        Ok(ids.iter().map(date).collect())
    }

    async fn fetch(&mut self, ids: &[MessageId]) -> Result<Vec<Fetched>> {
        let mut numbers = self.numbers_of(ids);
        numbers.sort_unstable();
        numbers.dedup();
        let most = self.limits.message_bytes;
        let sizes: Vec<u64> = numbers.iter().map(|number| self.size_of(*number)).collect();
        let mut left = self.limits.together(&sizes);
        let mut done = BTreeMap::new();
        let mut group: Vec<u32> = Vec::new();
        let mut waiting = numbers.into_iter().peekable();
        while let Some(number) = waiting.next() {
            if self.size_of(number) > most {
                done.insert(number, Err(MessageProblem::TooBig));
            } else {
                group.push(number);
            }
            let bytes: u64 = group.iter().map(|number| self.size_of(*number)).sum();
            let next = waiting.peek().map_or(0, |next| self.size_of(*next));
            if group.is_empty()
                || waiting.peek().is_some() && group.len() < AT_ONCE && bytes + next <= most
            {
                continue;
            }
            let part = std::mem::take(&mut group);
            // Alone it would only be asked for twice.
            if part.len() > 1
                && let Some(found) = self.bodies(&part, left).await?
            {
                for (number, value) in found {
                    if let Some(content) = content_of(value) {
                        left = self.limits.after(left, &content);
                        self.unreadable = 0;
                        done.insert(number, content);
                    }
                }
            }
            for number in part {
                if done.contains_key(&number) {
                    continue;
                }
                let content = self.single(number, left).await?;
                left = self.limits.after(left, &content);
                done.insert(number, content);
            }
        }
        ids.iter()
            .map(|id| {
                let content = match id {
                    MessageId::Uid(number) => done.remove(number),
                    MessageId::Uidl(_) => Some(Err(MessageProblem::Gone)),
                };
                Ok(Fetched {
                    id: id.clone(),
                    content: content.ok_or(SourceError::Protocol)?,
                })
            })
            .collect()
    }

    async fn close(mut self: Box<Self>) {
        let work = self.run(&[b"LOGOUT"], SMALL, 0, |_| Ok(()));
        // Nothing depends on it, and its BYE is an end as well.
        let _ = tokio::time::timeout(Duration::from_secs(5), work).await;
    }
}
