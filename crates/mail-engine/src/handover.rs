//! A copy of the old mail of somebody who has left, in the shared mailbox of the colleagues.

use time::OffsetDateTime;

use crate::MailError;

/// What there is to copy, without junk and trash.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OldMailCount {
    pub messages: u64,
    /// Encrypted for the person, so that nobody else can read them. They are copied as well.
    pub unreadable: u64,
}

/// A message on its way. It never leaves the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OldMessage {
    /// Its content.
    pub blob: String,
    /// IDs of its folders in the shared mailbox.
    pub folders: Vec<String>,
    pub keywords: Vec<String>,
    /// As the server writes it.
    pub received_at: String,
    pub size: u64,
}

/// As much as is sent in one request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OldMailPart(pub Vec<OldMessage>);

/// All old mail of some seconds. Several messages can have arrived in the same second, so
/// a batch never ends within one: then the time alone says how far a copy has come.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OldMailBatch {
    /// The last of these seconds.
    pub until: OffsetDateTime,
    pub messages: u64,
    /// Those that are not in the shared mailbox yet, and their size.
    pub parts: Vec<OldMailPart>,
    pub bytes: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Copied {
    /// The server does not take these, for example because they are no valid messages.
    pub refused: u64,
    /// The shared mailbox is full, and something is missing.
    pub full: bool,
}

/// A closed mailbox that is open for the copy, and for nothing else.
#[async_trait::async_trait]
pub trait OldMail: Send + Sync {
    async fn count(&self) -> Result<OldMailCount, MailError>;
    /// The next mail after this second, oldest first, compared with what the shared mailbox has.
    /// `None`: that was all. Only reads.
    async fn next(&self, after: Option<OffsetDateTime>) -> Result<Option<OldMailBatch>, MailError>;
    /// How much the shared mailbox holds, in bytes.
    async fn used(&self) -> Result<u64, MailError>;
    /// After an error something of it can be there. [`Self::next`] sees that, but not before the
    /// server has ended the request, which takes some seconds if the connection was cut.
    async fn copy(&self, part: &OldMailPart) -> Result<Copied, MailError>;
}
