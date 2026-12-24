//! Lost mail of one mailbox, found in a copy of its mail server from the backup.

use uuid::Uuid;

use crate::MailError;

/// The folder at the top of the mailbox that takes everything.
pub const RESTORED: &str = "Restored";

/// What the mailbox had in the copy and does not have any more.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lost {
    pub messages: u64,
    pub bytes: u64,
    /// So many bytes more than the mailbox has room for. Then nothing may be added.
    pub too_much: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Brought {
    pub messages: u64,
    /// The server does not take them. They are still lost.
    pub refused: u64,
}

/// One mailbox, in the copy and on the server that people use. The copy is only read. In
/// the mailbox nothing is changed, moved or deleted; messages are only added. Every method
/// can be repeated, also after a kill: what is there already is not lost.
#[async_trait::async_trait]
pub trait LostMailbox: Send + Sync {
    /// Platform ID of the domain that had this mailbox at the moment of the copy. `None`
    /// if there was no mailbox with this address, for example only an alias.
    async fn domain_then(&self) -> Result<Option<Uuid>, MailError>;
    /// Messages count as the same if their content is, wherever they are now and whatever
    /// their flags.
    async fn find(&self) -> Result<Lost, MailError>;
    /// Puts them into [`RESTORED`], with their old folders below it.
    async fn bring_back(&self) -> Result<Brought, MailError>;
    /// Messages added so far, also by a `bring_back` that failed.
    fn brought(&self) -> u64;
    /// Lets a running `bring_back` end with an error after the messages that are on their way.
    fn stop(&self);
    /// Destroys the short-lived keys. Those that a killed process has left go when the
    /// next one starts, or end by themselves.
    async fn end(&self) -> Result<(), MailError>;
}
