//! POP3 (RFC 1939, 2449, 2595), as much as it takes to read a mailbox. It never deletes
//! anything there: there is no `DELE` in here.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use async_trait::async_trait;
use secrecy::ExposeSecret;

use crate::{
    Fetched, Flags, Folder, Limits, Listed, Mailbox, MessageId, MessageProblem, Opened, Role,
    Secret, SignIn, date,
    error::{Limit, SignInProblem, SourceError},
    imap::{is_sendable, xoauth2},
    refusal,
    wire::{Stream, Wire},
};

type Result<T> = std::result::Result<T, SourceError>;

const PATIENCE: Duration = Duration::from_secs(120);
const SMALL: u64 = 256 * 1024;
/// A line of an answer. RFC 1939 allows 512 letters.
const LINE: usize = 4096;
/// Lines of messages have no limit in practice, but memory has one.
const MESSAGE_LINE: usize = 16 * 1024 * 1024;
/// The head of a message.
const HEAD: u64 = 1024 * 1024;
/// RFC 1939 allows 70 letters.
const UIDL: usize = 70;
const UNREADABLE: u32 = 5;
/// All numbers and names are in memory.
const MOST_MESSAGES: usize = 200_000;

struct Message {
    number: u32,
    id: MessageId,
    bytes: u64,
}

pub(crate) struct Pop3 {
    wire: Wire,
    limits: Limits,
    /// In the order of the server.
    messages: Vec<Message>,
    unreadable: u32,
}

/// The first line of an answer: `Err` with the text if the server refused.
type Reply = std::result::Result<Vec<u8>, Vec<u8>>;

/// With what the server said, which goes no further.
fn refused(text: &[u8]) -> SourceError {
    if refusal::is_later(text) {
        SourceError::Throttled
    } else {
        SourceError::Protocol
    }
}

impl Pop3 {
    /// After `STLS`, when nobody greets again.
    pub fn encrypted(stream: Box<dyn Stream>, limits: Limits) -> Self {
        Self {
            wire: Wire::new(stream),
            limits,
            messages: Vec::new(),
            unreadable: 0,
        }
    }

    /// Reads the greeting. On port 110 only `start_tls` may follow.
    pub async fn greet(stream: Box<dyn Stream>, limits: Limits) -> Result<Self> {
        let mut pop3 = Self::encrypted(stream, limits);
        pop3.wire.allow(SMALL, Duration::from_secs(30));
        // Some refuse whoever comes too often here.
        pop3.reply().await?.map_err(|_| SourceError::Throttled)?;
        Ok(pop3)
    }

    pub async fn start_tls(mut self) -> Result<Box<dyn Stream>> {
        match self.ask("STLS", SMALL).await? {
            Ok(_) => self.wire.into_plain(),
            Err(text) if refusal::is_later(&text) => Err(SourceError::Throttled),
            Err(_) => Err(SourceError::NoEncryption),
        }
    }

    async fn reply(&mut self) -> Result<Reply> {
        let line = self.wire.line(LINE).await?;
        if let Some(text) = line.strip_prefix(b"+OK") {
            Ok(Ok(text.to_vec()))
        } else if let Some(text) = line.strip_prefix(b"-ERR") {
            Ok(Err(text.to_vec()))
        } else {
            Err(SourceError::Protocol)
        }
    }

    async fn ask(&mut self, command: &str, bytes: u64) -> Result<Reply> {
        self.wire.allow(bytes, PATIENCE);
        self.wire.send(format!("{command}\r\n").as_bytes()).await?;
        self.reply().await
    }

    /// The lines behind the first one, up to the single dot. Without the dot it is an error.
    async fn lines(&mut self, mut each: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
        loop {
            let line = self.wire.line(LINE).await?;
            if line == b"." {
                return Ok(());
            }
            each(line.strip_prefix(b".").unwrap_or(&line))?;
        }
    }

    async fn capabilities(&mut self) -> Result<Option<BTreeSet<String>>> {
        // An old server that does not know the question.
        if self.ask("CAPA", SMALL).await?.is_err() {
            return Ok(None);
        }
        let mut found = BTreeSet::new();
        self.lines(|line| {
            found.insert(String::from_utf8_lossy(line).to_ascii_uppercase());
            Ok(())
        })
        .await?;
        Ok(Some(found))
    }

    pub async fn sign_in(mut self, sign_in: &SignIn) -> Result<Self> {
        let user = &sign_in.user;
        let wrong = SourceError::SignIn(SignInProblem::Refused);
        let reply = match &sign_in.secret {
            Secret::Password(password) => {
                let password = password.expose_secret();
                if ![user, password]
                    .iter()
                    .all(|text| is_sendable(text.as_bytes()))
                {
                    return Err(wrong);
                }
                match self.ask(&format!("USER {user}"), SMALL).await? {
                    Ok(_) => self.ask(&format!("PASS {password}"), SMALL).await?,
                    refused => refused,
                }
            }
            Secret::Token(token) => {
                let methods = self.capabilities().await?.unwrap_or_default();
                let known = methods
                    .iter()
                    .filter_map(|line| line.strip_prefix("SASL "))
                    .any(|line| line.split_ascii_whitespace().any(|word| word == "XOAUTH2"));
                if !known {
                    return Err(SourceError::SignIn(SignInProblem::NoWay));
                }
                let secret = xoauth2(user, token.expose_secret()).ok_or(wrong)?;
                self.by_token(&secret).await?
            }
        };
        match reply {
            Ok(_) => Ok(self),
            Err(text) => Err(match refusal::of_sign_in(&text) {
                SourceError::SignIn(SignInProblem::Refused)
                    if matches!(sign_in.secret, Secret::Token(_)) =>
                {
                    SourceError::SignIn(SignInProblem::NotPermitted)
                }
                error => error,
            }),
        }
    }

    async fn by_token(&mut self, secret: &str) -> Result<Reply> {
        self.wire.allow(SMALL, PATIENCE);
        self.wire.send(b"AUTH XOAUTH2\r\n").await?;
        // At most: go on, why not, and the end.
        for line in [secret, "", ""] {
            let answer = self.wire.line(LINE).await?;
            if let Some(text) = answer.strip_prefix(b"+OK") {
                return Ok(Ok(text.to_vec()));
            }
            if let Some(text) = answer.strip_prefix(b"-ERR") {
                return Ok(Err(text.to_vec()));
            }
            if !answer.starts_with(b"+") {
                return Err(SourceError::Protocol);
            }
            self.wire.send(format!("{line}\r\n").as_bytes()).await?;
        }
        Err(SourceError::Protocol)
    }

    /// `number value` for each message, as `LIST` and `UIDL` answer.
    async fn table(&mut self, command: &str, count: usize) -> Result<BTreeMap<u32, String>> {
        let bytes = SMALL + count as u64 * 200;
        self.ask(command, bytes)
            .await?
            .map_err(|text| refused(&text))?;
        let mut found = BTreeMap::new();
        self.lines(|line| {
            let line = std::str::from_utf8(line).map_err(|_| SourceError::Protocol)?;
            let mut words = line.split_ascii_whitespace();
            let number = words.next().and_then(|word| word.parse().ok());
            let (Some(number), Some(value)) = (number, words.next()) else {
                return Err(SourceError::Protocol);
            };
            found.insert(number, value.to_owned());
            if found.len() > count {
                return Err(SourceError::Protocol);
            }
            Ok(())
        })
        .await?;
        // An end that comes too early would look like messages that nobody has.
        if found.len() < count {
            return Err(SourceError::Protocol);
        }
        Ok(found)
    }

    fn find(&self, id: &MessageId) -> Option<&Message> {
        self.messages.iter().find(|message| message.id == *id)
    }

    /// Reads a message, or only its head. `None`: more than `most` bytes, read and forgotten.
    async fn content(&mut self, most: u64) -> Result<Option<Vec<u8>>> {
        let mut content = Some(Vec::new());
        loop {
            let line = self.wire.line(MESSAGE_LINE).await?;
            if line == b"." {
                return Ok(content);
            }
            let line = line.strip_prefix(b".").unwrap_or(&line);
            if let Some(so_far) = &mut content {
                so_far.extend_from_slice(line);
                so_far.extend_from_slice(b"\r\n");
                if so_far.len() as u64 > most {
                    content = None;
                }
            }
        }
    }

    async fn retrieve(
        &mut self,
        number: u32,
        left: u64,
    ) -> Result<std::result::Result<Vec<u8>, MessageProblem>> {
        let most = self.limits.message_bytes;
        match self.ask(&format!("RETR {number}"), SMALL + left).await? {
            Ok(_) => match self.content(most).await? {
                None => Ok(Err(MessageProblem::TooBig)),
                Some(content) if content.is_empty() => self.not_readable(),
                Some(content) => {
                    self.unreadable = 0;
                    Ok(Ok(content))
                }
            },
            Err(text) if refusal::is_later(&text) => Err(SourceError::Throttled),
            Err(_) => self.not_readable(),
        }
    }

    /// Nothing can vanish during a session, so the server fails to hand it out.
    fn not_readable(&mut self) -> Result<std::result::Result<Vec<u8>, MessageProblem>> {
        self.unreadable += 1;
        if self.unreadable > UNREADABLE {
            return Err(SourceError::Protocol);
        }
        Ok(Err(MessageProblem::Unreadable))
    }
}

/// Each name once. Some servers make them from the content, so two equal messages have the
/// same: the second one gets a number behind a space, which no name has.
fn unique(names: &BTreeMap<u32, String>) -> Result<Vec<(u32, MessageId)>> {
    let mut seen: BTreeMap<&str, u32> = BTreeMap::new();
    names
        .iter()
        .map(|(number, name)| {
            if name.len() > UIDL || !name.bytes().all(|byte| byte.is_ascii_graphic()) {
                return Err(SourceError::Protocol);
            }
            let count = seen.entry(name).or_default();
            *count += 1;
            let name = match *count {
                1 => name.as_str().into(),
                count => format!("{name} {count}").into(),
            };
            Ok((*number, MessageId::Uidl(name)))
        })
        .collect()
}

#[async_trait]
impl Mailbox for Pop3 {
    async fn folders(&mut self) -> Result<Vec<Folder>> {
        Ok(vec![Folder {
            name: "INBOX".to_owned(),
            path: vec!["INBOX".to_owned()],
            role: Some(Role::Inbox),
        }])
    }

    async fn open(&mut self, _: &Folder) -> Result<Opened> {
        let status = self
            .ask("STAT", SMALL)
            .await?
            .map_err(|text| refused(&text))?;
        let count = std::str::from_utf8(&status)
            .ok()
            .and_then(|text| text.split_ascii_whitespace().next()?.parse::<usize>().ok())
            .ok_or(SourceError::Protocol)?;
        if count > self.limits.messages.min(MOST_MESSAGES) {
            return Err(SourceError::TooMuch(Limit::Messages));
        }
        self.messages.clear();
        if count > 0 {
            let sizes = self.table("LIST", count).await?;
            let names = self.table("UIDL", count).await?;
            for (number, id) in unique(&names)? {
                let bytes = sizes.get(&number).and_then(|size| size.parse().ok());
                self.messages.push(Message {
                    number,
                    id,
                    bytes: bytes.ok_or(SourceError::Protocol)?,
                });
            }
        }
        Ok(Opened {
            generation: 0,
            messages: self.messages.len(),
        })
    }

    async fn list(&mut self, after: Option<&MessageId>, most: usize) -> Result<Vec<Listed>> {
        // An unknown one is from another session, where it was not deleted yet.
        let from = after
            .and_then(|after| {
                self.messages
                    .iter()
                    .position(|message| message.id == *after)
            })
            .map_or(0, |at| at + 1);
        let messages = self.messages[from..].iter().take(most);
        Ok(messages
            .map(|message| Listed {
                id: message.id.clone(),
                bytes: message.bytes,
                date: None,
                flags: Flags::default(),
                keywords: Vec::new(),
                labels: Vec::new(),
            })
            .collect())
    }

    async fn dates(
        &mut self,
        ids: &[MessageId],
    ) -> Result<Vec<(MessageId, Option<time::OffsetDateTime>)>> {
        let mut dates = Vec::with_capacity(ids.len());
        for id in ids {
            let mut found = None;
            if let Some(number) = self.find(id).map(|message| message.number) {
                match self
                    .ask(&format!("TOP {number} 0"), SMALL + 2 * HEAD)
                    .await?
                {
                    Ok(_) => {
                        found = self
                            .content(HEAD)
                            .await?
                            .and_then(|head| date::of_head(&head));
                    }
                    Err(text) if refusal::is_later(&text) => return Err(SourceError::Throttled),
                    // Without `TOP` there is only the whole message.
                    Err(_) => {
                        let left = self.limits.together(&[0]);
                        let content = self.retrieve(number, left).await?.ok();
                        found = content.and_then(|content| date::of_head(&content));
                    }
                }
            }
            dates.push((id.clone(), found));
        }
        Ok(dates)
    }

    async fn fetch(&mut self, ids: &[MessageId]) -> Result<Vec<Fetched>> {
        let sizes = ids
            .iter()
            .filter_map(|id| self.find(id))
            .map(|message| message.bytes);
        let mut left = self.limits.together(&sizes.collect::<Vec<_>>());
        let mut fetched = Vec::with_capacity(ids.len());
        for id in ids {
            let found = self.find(id).map(|message| (message.number, message.bytes));
            let content = match found {
                None => Err(MessageProblem::Gone),
                Some((_, bytes)) if bytes > self.limits.message_bytes => {
                    Err(MessageProblem::TooBig)
                }
                Some((number, _)) => self.retrieve(number, left).await?,
            };
            left = self.limits.after(left, &content);
            fetched.push(Fetched {
                id: id.clone(),
                content,
            });
        }
        Ok(fetched)
    }

    async fn close(mut self: Box<Self>) {
        let work = self.ask("QUIT", SMALL);
        let _ = tokio::time::timeout(Duration::from_secs(5), work).await;
    }
}
