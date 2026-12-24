//! Moving a domain with everything in it from one mail server to another.
//!
//! The workflow (crate `resellermail-mail-moves`) decides what happens when; a
//! [`Mover`] only does it. Two things are not here on purpose, because the
//! provisioning worker does them with its own key: closing the mailboxes at the
//! source before the last copy, and opening them at the target at the end. So a
//! customer that is blocked during a move stays blocked, whatever happens here.

use serde_json::Value;
use uuid::Uuid;

use crate::{AccountSettings, EngineDomainId, MailError};

/// Opens the servers for one move at a time.
#[async_trait::async_trait]
pub trait Movers: Send + Sync {
    /// Called once at the start of the process, before anything else, and only
    /// while no other process moves anything. Takes back on every server what a
    /// killed process has left: short-lived keys, and the setting that reveals
    /// password hashes.
    async fn tidy(&self) -> Result<(), MailError>;
    /// Creates short-lived keys on both servers. [`Mover::end`] destroys them.
    async fn open(&self, job: &MoveJob) -> Result<Box<dyn Mover>, MailError>;
}

/// The domain to move. Nodes have the names of the settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveJob {
    pub move_id: Uuid,
    /// Platform ID of the domain: its ownership marker on both servers.
    pub domain_id: Uuid,
    pub domain: String,
    pub source: String,
    pub target: String,
    pub source_domain: EngineDomainId,
    /// `None` until [`Mover::prepare_domain`] has returned it.
    pub target_domain: Option<EngineDomainId>,
}

/// A mailbox or a forwarding address as the platform wants it now. Both servers
/// may use the same IDs for different things, so the two are never mixed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveItem {
    /// Platform ID.
    pub id: Uuid,
    pub address: String,
    pub source_id: String,
    /// `None` until [`Mover::prepare_item`] has returned it.
    pub target_id: Option<String>,
    pub what: MoveWhat,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MoveWhat {
    /// For the target. The access is never more than `Blocked`.
    Mailbox(AccountSettings),
    /// Its destinations.
    Forwarder(Vec<String>),
}

/// Where the next [`Mover::copy`] of a mailbox goes on. Only the mover reads it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress(pub Value);

/// How much a copy does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyMode {
    /// Makes the target like the source: messages, folders, flags, deletions.
    Everything,
    /// People already work on the target. Only adds messages that reached the
    /// source after the last copy, and changes nothing else.
    NewOnly,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CopyStep {
    pub progress: Progress,
    /// Nothing is left to do for now.
    pub done: bool,
    /// Messages of this mailbox at the source, as far as known.
    pub found: u64,
    /// Of these, how many the target has.
    pub copied: u64,
}

/// Counts messages, folders and everything of [`Mover::copy_rest`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Comparison {
    pub messages: u64,
    pub folders: u64,
    pub others: u64,
    /// At the source, but not at the target.
    pub missing: u64,
    /// On both, but not the same: flags, folders, content.
    pub different: u64,
    /// Only at the target, and not mail that the target itself has received
    /// since the redirection: copied twice, or deleted at the source.
    pub extra: u64,
}

impl Comparison {
    pub const fn agrees(&self) -> bool {
        self.missing == 0 && self.different == 0 && self.extra == 0
    }
}

/// Both servers, opened for one move.
///
/// Every method can be repeated, also if the process was killed in the middle of
/// it or after it, before its result was stored. Each must come back within ten
/// minutes, or it counts as failed and is repeated. Everything is found by its
/// exact mark or, for an account, its ID and address together; whatever belongs
/// to somebody else is [`MailError::Conflict`] and never changed.
#[async_trait::async_trait]
pub trait Mover: Send + Sync {
    /// Creates the domain at the target, switched off, with the signing keys of
    /// the source.
    async fn prepare_domain(&self) -> Result<EngineDomainId, MailError>;
    /// Switches the domain at the target. While it is off, the target refuses
    /// mail for it and nobody can sign in.
    async fn switch_target(&self, enabled: bool) -> Result<(), MailError>;
    /// Creates the mailbox or forwarding address at the target, or brings later
    /// changes over: the settings of the item, and for a mailbox the password
    /// hash and the second factor of the source. Returns the ID at the target.
    async fn prepare_item(&self, item: &MoveItem) -> Result<String, MailError>;
    /// Removes it from the target, if it is there. Never called once people
    /// work on the target.
    async fn drop_item(&self, item: &MoveItem) -> Result<(), MailError>;

    /// A slice of about a minute at most. Never copies a message twice, even if
    /// the progress of the last slice was not stored.
    async fn copy(
        &self,
        item: &MoveItem,
        progress: &Progress,
        mode: CopyMode,
    ) -> Result<CopyStep, MailError>;
    /// Makes everything else of the mailbox like the source: filters, vacation
    /// answer, signatures, calendars, contacts, files.
    async fn copy_rest(&self, item: &MoveItem) -> Result<(), MailError>;
    async fn compare(&self, item: &MoveItem) -> Result<Comparison, MailError>;

    /// From here on the source passes on everything that arrives for the domain,
    /// also what waits in its queue. The target is switched on before.
    async fn redirect(&self) -> Result<(), MailError>;
    /// Whether the source has finished with everything that it accepted before
    /// the redirection, so that nothing new gets into its mailboxes.
    async fn settled(&self) -> Result<bool, MailError>;
    async fn end_redirect(&self) -> Result<(), MailError>;

    /// Destroys the item at the source. Only after the retention period.
    async fn clean_item(&self, item: &MoveItem) -> Result<(), MailError>;
    /// Destroys the domain at the source, with forwarding addresses and signing
    /// keys. Does nothing if it is gone.
    async fn clean_source(&self) -> Result<(), MailError>;
    /// Destroys the domain at the target with everything in it. Only for a move
    /// that was cancelled before the redirection.
    async fn drop_target(&self) -> Result<(), MailError>;

    /// Destroys the short-lived keys. What fails here is left to
    /// [`Movers::tidy`] and to the expiry of the keys.
    async fn end(&self) -> Result<(), MailError>;
}
