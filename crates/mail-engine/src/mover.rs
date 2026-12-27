//! Moving a domain, its second domains and everything in them from one mail server to another.
//!
//! The workflow (crate `resellermail-mail-moves`) decides what happens when; a
//! [`Mover`] only does it. Two things are not here on purpose, because the
//! provisioning worker does them with its own key: closing the mailboxes at the
//! source before the last copy, and opening them at the target at the end. So a
//! customer that is blocked during a move stays blocked, whatever happens here.

use std::collections::BTreeSet;

use serde_json::Value;
use uuid::Uuid;

use crate::{AccountSettings, EngineDomainId, HiddenName, ListWriters, MailError, MirroredName};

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
    /// After a restore: puts the way of the mail right, whatever the servers know of it.
    /// Can be repeated. In this order, so that no mail is refused, kept in an old copy or
    /// sent round in circles: the domain opens where it belongs, that server no longer
    /// passes it on, the others do, and only then their copies are switched off.
    async fn pass_on(&self, way: &PassOn) -> Result<(), MailError>;
}

/// Where the mail of a domain goes. Servers have the names of the settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PassOn {
    /// Platform ID of the domain: its ownership marker on every server.
    pub domain_id: Uuid,
    pub domain: String,
    /// The domain works here. It has to be there.
    pub to: String,
    /// `false`: it must not get mail, so it is switched off there as well.
    pub accepts: bool,
    /// These pass its mail on, also if they have no copy of the domain.
    pub from: BTreeSet<String>,
    /// So does every other server that has a copy of ours.
    pub copies: bool,
}

/// What to move: a domain, and all its second domains with it. Nodes have the names of the
/// settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveJob {
    pub move_id: Uuid,
    pub source: String,
    pub target: String,
    /// The main domain first, then its second ones.
    pub domains: Vec<MoveDomain>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveDomain {
    /// Platform ID of the domain: its ownership marker on both servers.
    pub id: Uuid,
    pub name: String,
    pub source: EngineDomainId,
    /// `None` until [`Mover::prepare_domain`] has returned it.
    pub target: Option<EngineDomainId>,
    /// The owner has deleted the domain after its move. So its copy at the source
    /// may go although the target has none.
    pub deleted: bool,
    /// Who gets the mail to unknown names.
    pub catch_all: Option<String>,
    /// Nobody may send in its name yet.
    pub quiet: bool,
    /// Its MX is somewhere else.
    pub elsewhere: bool,
}

/// A mailbox or a forwarding address as the platform wants it now. Both servers
/// may use the same IDs for different things, so the two are never mixed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MoveItem {
    /// Platform ID.
    pub id: Uuid,
    /// Platform ID of the domain of its address.
    pub domain: Uuid,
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
    /// A shared mailbox, likewise. Without members: the provisioning worker lets them in
    /// when it opens the mailbox.
    Shared(AccountSettings),
    Forwarder(MoveForwarder),
}

impl MoveWhat {
    /// Of a mailbox, whoever can open it.
    pub const fn settings(&self) -> Option<&AccountSettings> {
        match self {
            Self::Mailbox(settings) | Self::Shared(settings) => Some(settings),
            Self::Forwarder(_) => None,
        }
    }
}

/// A forwarding address or a list. The IDs in `mirrored` are not looked at: the domains have
/// others at the target.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MoveForwarder {
    /// Of a list.
    pub hidden_name: Option<HiddenName>,
    pub destinations: Vec<String>,
    pub mirrored: Vec<MirroredName>,
    /// Only a list has a rule about who writes to it.
    pub writers: Option<ListWriters>,
    /// Whether every mailbox of the domain is a member, see [`MailEngine::set_everyone`].
    ///
    /// [`MailEngine::set_everyone`]: crate::MailEngine::set_everyone
    pub everyone: bool,
}

/// Where the next [`Mover::copy`] of a mailbox goes on. Only the mover reads it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress(pub Value);

#[derive(Clone, Debug, PartialEq)]
pub struct CopyStep {
    pub progress: Progress,
    /// A run over the whole mailbox found nothing to change.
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
/// it, or after it and before its result was stored. Each must come back within
/// ten minutes, or it counts as failed and is repeated; a single request to a
/// server ends within two, because another worker may take over after three.
/// Everything is found by its exact mark or, for an account, its ID and address
/// together; whatever belongs to somebody else is [`MailError::Conflict`] and
/// never changed.
///
/// The order: `prepare_domain` for each domain; then in rounds, for all items, `check_item`
/// and `prepare_item`, and after that `copy`, `copy_rest`. At the end `silence`,
/// a last round with `compare`, `prepare_rules`, `switch_target` and `redirect` for each
/// domain, `leave_source`, `settled`, once more a round with `compare`, and `finish_item`.
/// What names no domain is about all domains of the job.
#[async_trait::async_trait]
pub trait Mover: Send + Sync {
    /// Creates the domain at the target, switched off, with the signing keys of
    /// the source.
    async fn prepare_domain(&self, domain: Uuid) -> Result<EngineDomainId, MailError>;
    /// What the target has to know of the domains besides their addresses, before the first
    /// mail arrives there: who gets the mail to unknown names, whose name must not be used
    /// yet, and who has mailboxes somewhere else as well.
    async fn prepare_rules(&self) -> Result<(), MailError>;
    /// Switches the domain at the target. While it is off, the target refuses
    /// mail for it and nobody can sign in. After `redirect` only for a domain
    /// that must not get mail: what the source passes on goes back to its sender.
    async fn switch_target(&self, domain: Uuid, enabled: bool) -> Result<(), MailError>;

    /// [`MailEngine::refresh`] at both servers. After a step before was cut off, and
    /// always before the domain opens.
    ///
    /// [`MailEngine::refresh`]: crate::MailEngine::refresh
    async fn refresh(&self) -> Result<(), MailError>;

    /// Why this mailbox cannot be moved, in one word of up to 50 letters like
    /// `encrypted_mailbox`. The move is then cancelled. Not called any more once
    /// the domain is redirected.
    async fn check_item(&self, item: &MoveItem) -> Result<Option<&'static str>, MailError>;
    /// Creates the mailbox or forwarding address at the target, or brings later
    /// changes over: the settings of the item, and for a mailbox the password
    /// hash and the second factor of the source. Leaves the quota out, because
    /// it would stop the copy; the provisioning worker sets it when it opens the
    /// mailbox. Returns the ID at the target.
    async fn prepare_item(&self, item: &MoveItem) -> Result<String, MailError>;
    /// Removes it from the target, if it is there. Never called once people
    /// work on the target.
    async fn drop_item(&self, item: &MoveItem) -> Result<(), MailError>;

    /// Makes the messages at the target like those of the source: folders, flags,
    /// deletions. A slice of about a minute at most. Marks each message at the
    /// target, so that none is copied twice.
    async fn copy(&self, item: &MoveItem, progress: &Progress) -> Result<CopyStep, MailError>;
    /// Makes everything else of the mailbox like the source: filters, vacation
    /// answer, signatures, calendars, contacts, files, shares. All mailboxes of
    /// the domain are there.
    async fn copy_rest(&self, item: &MoveItem) -> Result<(), MailError>;
    async fn compare(&self, item: &MoveItem) -> Result<Comparison, MailError>;
    /// Takes the marks of `copy` away, and lets the target do what it must not do
    /// twice, such as alarms. The platform has stored before that the comparison
    /// agreed, and never copies this mailbox again.
    async fn finish_item(&self, item: &MoveItem) -> Result<(), MailError>;

    /// Stops what the source does by itself, such as alarms by email, or allows
    /// it again.
    async fn silence(&self, item: &MoveItem, silent: bool) -> Result<(), MailError>;
    /// From here on the source passes on everything that arrives for the domain,
    /// also what waits in its queue. The target is switched on before.
    /// `refused`: the domain must not get mail, so the target stays off.
    async fn redirect(&self, domain: Uuid, refused: bool) -> Result<(), MailError>;
    /// After `redirect`: switches the domain off at the source, which then asks its
    /// own list of addresses no more. Otherwise it would refuse addresses that are
    /// new at the target, and forward mail to destinations that were taken away. For the
    /// same reason it forgets that others have mailboxes somewhere else.
    /// Does nothing if the domain is gone.
    async fn leave_source(&self) -> Result<(), MailError>;
    /// Whether the source has finished with everything that it accepted before
    /// the redirection, so that nothing new gets into its mailboxes.
    async fn settled(&self) -> Result<bool, MailError>;

    /// Messages of the mailbox at the source. If they have become more since the
    /// comparison, it is not deleted.
    async fn count_source(&self, item: &MoveItem) -> Result<u64, MailError>;
    /// Whether no message of the domain waits at the source any more.
    async fn drained(&self) -> Result<bool, MailError>;
    /// Destroys the item at the source. Does nothing if it is gone. Refused, as
    /// `clean_source`, unless the source passes mail on and the target accepts it,
    /// or the domain was deleted.
    async fn clean_item(&self, item: &MoveItem) -> Result<(), MailError>;
    /// Destroys the domain at the source with its signing keys and rules, and then the
    /// redirection. A mailbox of another domain that only has a name in it loses that name.
    /// Does nothing if they are gone.
    async fn clean_source(&self) -> Result<(), MailError>;
    /// Destroys the domain at the target with everything in it. Only for a move
    /// that was cancelled before the redirection. A mailbox of another domain that only has
    /// a name in it loses that name.
    async fn drop_target(&self) -> Result<(), MailError>;

    /// Destroys the short-lived keys. What fails here is left to
    /// [`Movers::tidy`] and to the expiry of the keys.
    async fn end(&self) -> Result<(), MailError>;
}
