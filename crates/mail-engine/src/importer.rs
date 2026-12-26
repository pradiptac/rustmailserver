//! Adding old mail to a mailbox. What reads the old one is somebody else.

use crate::MailError;

/// Where the mail goes to.
#[derive(Clone, Debug)]
pub struct ImportPlace {
    /// The mail server, as in the settings of the platform.
    pub node: String,
    /// Its number there.
    pub account: String,
    /// Address and aliases. A mail server uses the numbers of deleted mailboxes again, so
    /// it is asked whose the number is before anything is added.
    pub addresses: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ImportRole {
    Inbox,
    Sent,
    Drafts,
    Archive,
}

/// A folder of the mailbox. One that is missing is made.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ImportFolder {
    Role(ImportRole),
    /// Names from the outermost folder to this one.
    Path(Vec<String>),
}

/// What tells messages apart without reading them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Stamp {
    /// When it arrived, in seconds since 1970.
    pub at: i64,
    pub bytes: u64,
}

pub struct ImportMessage {
    pub stamp: Stamp,
    /// As [`fit_to_import`] returns it.
    pub content: Vec<u8>,
    /// IDs from [`Importer::folder`].
    pub folders: Vec<String>,
    /// As in JMAP, such as `$seen`. Those that the server would not take are left out.
    pub keywords: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taken {
    Yes,
    /// The mailbox is full.
    Full,
    /// The server will never take this message.
    Refused,
}

/// Bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room {
    pub used: u64,
    pub limit: Option<u64>,
}

/// One mailbox. With a key that can neither open nor change nor delete mail.
#[async_trait::async_trait]
pub trait Importer: Send + Sync {
    async fn room(&self) -> Result<Room, MailError>;
    /// Whether the server encrypts what is added. Then nobody can tell what is there.
    async fn encrypts(&self) -> Result<bool, MailError>;
    async fn folder(&self, folder: &ImportFolder) -> Result<String, MailError>;
    /// How many messages of the whole mailbox have each stamp.
    async fn count(&self, stamps: &[Stamp]) -> Result<Vec<u32>, MailError>;
    /// Adds them one after another. After an error nobody knows how many the server took, but
    /// they are the first ones.
    async fn add(&self, messages: Vec<ImportMessage>) -> Result<Vec<Taken>, MailError>;
}

#[async_trait::async_trait]
pub trait Importers: Send + Sync {
    /// `Conflict` if the mailbox there has another address.
    async fn open(&self, place: &ImportPlace) -> Result<Box<dyn Importer>, MailError>;
}
