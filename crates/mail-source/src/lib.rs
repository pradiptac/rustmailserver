//! Reads an old mailbox at a server that a customer named, by IMAP or POP3. Never changes
//! or deletes anything there.
//!
//! That server can belong to anybody. So it is reached only at a public address that is not
//! ours, only encrypted, and everything it says has a limit: bytes, lines, time and number
//! of things. Nothing it says goes into a log or to a user; its refusals become our own
//! reasons.

mod address;
mod date;
mod error;
mod folders;
mod imap;
mod internet;
pub mod microsoft;
mod pop3;
pub mod presets;
mod refusal;
mod wire;

use std::sync::Arc;

use async_trait::async_trait;
use secrecy::SecretString;
use time::OffsetDateTime;

pub use address::{check, host_name};
pub use error::{AddressProblem, Limit, SignInProblem, SourceError};
pub use internet::{Internet, Settings};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Imap,
    Pop3,
}

impl Protocol {
    /// The ports that exist here, and whether one is encrypted from the first byte.
    pub const fn ports(self) -> [(u16, bool); 2] {
        match self {
            Self::Imap => [(993, true), (143, false)],
            Self::Pop3 => [(995, true), (110, false)],
        }
    }
}

/// The port says how the connection is encrypted: 993 and 995 from the first byte, 143 and
/// 110 by `STARTTLS` or `STLS` before the sign-in. Others do not exist here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
}

#[derive(Clone, Debug)]
pub struct SignIn {
    pub user: String,
    pub secret: Secret,
}

#[derive(Clone, Debug)]
pub enum Secret {
    Password(SecretString),
    /// An access token, sent with XOAUTH2.
    Token(SecretString),
}

/// What a folder is for, from SPECIAL-USE or from a well-known name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    Inbox,
    Sent,
    Drafts,
    Junk,
    Trash,
    Archive,
    /// Google only. Holds every message but those in Trash and Junk, and says with labels
    /// where each one belongs.
    AllMail,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    /// As the server writes it. Only for `Mailbox::open` and for finding it again.
    pub name: String,
    /// The same for people, from the outermost folder to this one.
    pub path: Vec<String>,
    pub role: Option<Role>,
}

/// Of a folder that was opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opened {
    /// UIDVALIDITY: after a change, no message ID of before counts. Always 0 with POP3.
    pub generation: u32,
    pub messages: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MessageId {
    Uid(u32),
    /// POP3. At most 80 printable ASCII letters.
    Uidl(Box<str>),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    pub seen: bool,
    pub answered: bool,
    pub flagged: bool,
    pub draft: bool,
    /// Marked for deletion, but still there.
    pub deleted: bool,
}

/// Where Google shows a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Label {
    /// One of the system: Inbox, Sent, Drafts, Junk or Trash.
    Role(Role),
    Starred,
    Important,
    /// Made by the owner, from the outermost to the innermost name.
    Own(Arc<[String]>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub id: MessageId,
    /// As the server says. It can be wrong.
    pub bytes: u64,
    /// When it arrived. POP3 does not say it: `Mailbox::dates` finds out.
    pub date: Option<OffsetDateTime>,
    /// All off with POP3.
    pub flags: Flags,
    /// Keywords such as `$Forwarded`, as the server writes them. At most 20.
    pub keywords: Vec<String>,
    /// Only in a folder with `Role::AllMail`.
    pub labels: Vec<Label>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageProblem {
    /// More than `Limits::message_bytes`.
    TooBig,
    /// Deleted since it was listed.
    Gone,
    /// The server lists it, but does not hand it out.
    Unreadable,
}

#[derive(Clone, Debug)]
pub struct Fetched {
    pub id: MessageId,
    /// The whole message as it is there, with CRLF.
    pub content: Result<Vec<u8>, MessageProblem>,
}

/// What a server may cost us at most.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub message_bytes: u64,
    pub folders: usize,
    /// In one folder.
    pub messages: usize,
}

/// How far the content may exceed the sizes that a server says. Exchange estimates them.
const MORE_THAN_SAID: u64 = 4 * 1024 * 1024;

impl Limits {
    /// What one `fetch` takes in, whatever the server said about sizes. One message alone may be
    /// as large as any, and dots are doubled in it.
    fn together(&self, said: &[u64]) -> u64 {
        match said {
            [_] => 2 * self.message_bytes,
            all => {
                let read = all.iter().filter(|bytes| **bytes <= self.message_bytes);
                2 * read.sum::<u64>() + MORE_THAN_SAID.min(self.message_bytes)
            }
        }
    }

    /// What is left after this message.
    fn after(&self, left: u64, content: &Result<Vec<u8>, MessageProblem>) -> u64 {
        left.saturating_sub(match content {
            Ok(content) => content.len() as u64,
            // It was read as well, only not kept.
            Err(MessageProblem::TooBig) => self.message_bytes,
            Err(_) => 0,
        })
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            message_bytes: 75 * 1024 * 1024,
            folders: 1000,
            messages: 1_000_000,
        }
    }
}

/// An open connection to an old mailbox, already signed in. After an error other than of a
/// single message it is of no more use: connect again.
#[async_trait]
pub trait Mailbox: Send {
    /// All folders that can hold mail, `Role::Inbox` first. With POP3 only that one. At
    /// Google: All Mail, Junk and Trash.
    async fn folders(&mut self) -> Result<Vec<Folder>, SourceError>;

    /// Opens a folder for reading only. The other calls are about the last one opened.
    async fn open(&mut self, folder: &Folder) -> Result<Opened, SourceError>;

    /// The next messages behind `after`, or the first ones, in the order of their IDs (POP3:
    /// of the server). Empty at the end. Fewer than `most` do not mean the end.
    async fn list(
        &mut self,
        after: Option<&MessageId>,
        most: usize,
    ) -> Result<Vec<Listed>, SourceError>;

    /// When messages arrived. For POP3, which reads the head of each one for it.
    async fn dates(
        &mut self,
        ids: &[MessageId],
    ) -> Result<Vec<(MessageId, Option<OffsetDateTime>)>, SourceError>;

    /// Whole messages, all in memory, in the order of `ids`: choose few enough. Marks
    /// nothing as read. Ends with `SourceError::TooMuch(Limit::Bytes)` if several are much
    /// larger than the server said: then they have to be read one by one.
    async fn fetch(&mut self, ids: &[MessageId]) -> Result<Vec<Fetched>, SourceError>;

    /// Says goodbye. Dropping the connection does no harm either.
    async fn close(self: Box<Self>);
}

/// Connects to old mailboxes. The worker holds one of these; tests have their own.
#[async_trait]
pub trait Sources: Send + Sync {
    /// Looks the name up, checks the address and the certificate, and signs in.
    async fn connect(
        &self,
        server: &Server,
        sign_in: &SignIn,
    ) -> Result<Box<dyn Mailbox>, SourceError>;
}
