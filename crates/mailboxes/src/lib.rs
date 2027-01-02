//! Mailboxes of customers, their aliases, and addresses that forward mail.
//!
//! As for domains, what a user asks for is only written to the database, and the
//! provisioning worker carries it out ([`Worker`]). Each change raises the
//! `revision` of the row; the worker notes which one the mail server has.
//! Passwords are hashed before they are stored, and the hash goes once the mail
//! server has it.

mod absence;
mod address;
mod aliases;
mod app_passwords;
mod bulk;
mod contacts;
mod forwarders;
mod full;
mod handover;
mod holder;
mod import;
mod limits;
mod links;
mod lists;
mod lost_passwords;
mod manage;
mod names;
pub mod networks;
mod old_mail;
mod own_page;
mod own_work;
mod password_told;
mod phone_profile;
mod phones;
mod recovery;
mod rules;
mod shared;
mod sign_in_rules;
mod sign_in_warnings;
mod told;
mod words;
mod work;

pub use absence::{
    Absence, AbsenceEnd, AbsenceOf, AbsenceState, AbsenceSummary, AbsenceWorker, NewAbsence,
};
pub use aliases::{Alias, AliasFilter};
pub use app_passwords::{AppPassword, AppPasswordKind, AppPasswords};
pub use bulk::{Bulk, BulkAction, BulkChange};
pub use contacts::provide_contacts;
pub use forwarders::{Forwarder, ForwarderFilter, ForwarderKind, ForwarderStatus, NewForwarder};
pub use full::{tell_administrators_of_full, warn_full};
pub use handover::{HandOver, HandedOver, OldMailProblem, OldMailState};
pub use holder::{AddressHolder, CameFrom};
pub use import::{Import, ImportResult, ImportedMailbox};
pub use links::{Invitation, Invited, PasswordLink, SendTo};
pub use lists::{ChangeList, List, ListMembers, NewList};
pub use lost_passwords::tell_lost_passwords;
pub use manage::{Changes, MailboxFilter, NewMailbox, PasswordReset, TwoStepFilter};
pub use own_page::{
    Claim, MadeForOwner, MailboxSecurity, MayUse, OwnPage, Proof, SecurityLink, SentTo, Session,
    TwoStepSetup, Visitor,
};
pub use phone_profile::{
    PhoneActiveSync, PhoneDav, PhoneMail, PhoneMailServer, PhoneProfileLink, PhoneSettings,
};
pub use phones::{Phone, PhoneRules, PhoneServer, Phones, look_at_phones_again};
pub use recovery::{RecoveryLink, address_requested, code_requested, tell_recovered_passwords};
pub use rules::{
    Attachments, ChangeRules, CopiedTo, Copies, Footer, MailRules, NewCopies, NewSender,
    OnFalseName, ProtectedName, ProtectedNames, RulePart, RuleSender, RuleSenders, RuleWorker,
    RulesState, SenderFilter, SenderKind, SpamStrictness, Supervisor,
};
pub use shared::{Member, Members, Membership, Memberships};
pub use sign_in_rules::{
    MailboxSignInRules, remind_owners_of_two_step, tell_administrators_of_two_step,
};
pub use sign_in_warnings::warn_about_sign_ins;
pub use work::{CancelError, Lane, Worker, cancel_mail_of};

use std::{borrow::Cow, collections::BTreeMap, sync::Arc};

use resellermail_auth::{Auth, AuthError};
use resellermail_core::{Client, CsvError, CustomerId, Refusal};
use resellermail_mail_engine::{AccountAccess, AccountUses};
use resellermail_rbac::{Identity, Permission, RbacError, ScopedTx, Tenant};
use resellermail_tenants::{SuspensionReason, TenantError};
use serde::{Deserialize, Serialize};
use time::{Date, OffsetDateTime};
use uuid::Uuid;

const MIB: i64 = 1024 * 1024;
const MIN_QUOTA: i64 = 10 * MIB;
// The largest that a plan can have. What a customer may have is in `limits`.
const MAX_QUOTA: i64 = 1024 * 1024 * MIB;
const DEFAULT_QUOTA: i64 = 1024 * MIB;
const MAX_ALIASES: usize = 100;
const MAX_DESTINATIONS: usize = 5;
/// Of a shared mailbox.
const MAX_MEMBERS: usize = 20;
const MAX_LIST_MEMBERS: usize = 500;
/// Mailboxes of one action for many.
const MAX_AT_ONCE: usize = 100;
/// How long a deleted mailbox can be restored.
const KEEP_DAYS: i32 = 30;

#[derive(Debug, thiserror::Error)]
pub enum MailboxError {
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    Forbidden(&'static str),
    #[error("{0}")]
    Conflict(&'static str),
    /// A limit, with an error code of its own.
    #[error(transparent)]
    Limit(#[from] Refusal),
    /// Somebody of the same customer has an address that was asked for.
    #[error("{message}")]
    Taken {
        field: &'static str,
        message: String,
    },
    /// The address of a deleted mailbox belongs to somebody else by now, in words if it is known
    /// who that is.
    #[error("somebody else has this address by now")]
    AddressTaken(Option<String>),
    /// Closed for the move to another mail server.
    #[error("{0}")]
    Moving(String),
    /// Something else has to go first, and the text names it.
    #[error("{0}")]
    InTheWay(String),
    #[error("{message}")]
    Invalid {
        field: &'static str,
        message: &'static str,
    },
    /// Nobody can say who was unused for so long. The first whole day of the log in India, if
    /// anything was reported.
    #[error("sign-ins are not known for so long")]
    SignInsNotKnown(Option<Date>),
    /// Rows of an import, as `row.column`.
    #[error("invalid rows")]
    Rows(BTreeMap<String, Cow<'static, str>>),
    #[error(transparent)]
    Rbac(#[from] RbacError),
    #[error(transparent)]
    Auth(#[from] AuthError),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("unexpected value in the database: {0}")]
    Data(&'static str),
    /// To somebody who wants to open a mailbox. Never says why.
    #[error("the mailbox is not opened")]
    Refused,
    /// The password is right.
    #[error("a code of two-step sign-in is missing")]
    CodeNeeded,
    #[error("the mail server did not answer: {0}")]
    MailServer(resellermail_mail_engine::MailError),
    #[error(transparent)]
    Crypto(#[from] resellermail_crypto::CryptoError),
    #[error(transparent)]
    Queue(#[from] resellermail_notifications::QueueError),
}

impl From<CsvError> for MailboxError {
    fn from(error: CsvError) -> Self {
        match error {
            CsvError::TooManyLines => Self::Invalid {
                field: "limit",
                message: "This would be more than 100,000 lines. Choose a filter.",
            },
            CsvError::Write(_) => Self::Data("a file of a list"),
        }
    }
}

impl From<TenantError> for MailboxError {
    fn from(error: TenantError) -> Self {
        match error {
            TenantError::NotFound => Self::NotFound,
            TenantError::Forbidden(message) => Self::Forbidden(message),
            TenantError::Conflict(message) => Self::Conflict(message),
            TenantError::Limit(refusal) => Self::Limit(refusal),
            TenantError::Moving(message) => Self::Moving(message),
            TenantError::Invalid { field, message } => Self::Invalid { field, message },
            TenantError::Rbac(error) => Self::Rbac(error),
            TenantError::Database(error) => Self::Database(error),
            // Only creating or changing a tenant ends like this.
            TenantError::ExternalIdTaken(_) => Self::Data("external ID of a tenant"),
            TenantError::Data(what) => Self::Data(what),
        }
    }
}

const fn invalid(field: &'static str, message: &'static str) -> MailboxError {
    MailboxError::Invalid { field, message }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum MailboxStatus {
    /// Not on the mail server yet.
    Provisioning,
    Active,
    Suspended,
    /// Deleted, but can be restored until `purge_at`.
    Deleting,
    /// Being destroyed with all mail.
    Purging,
}

impl MailboxStatus {
    const ALL: [Self; 5] = [
        Self::Provisioning,
        Self::Active,
        Self::Suspended,
        Self::Deleting,
        Self::Purging,
    ];
    const fn as_str(self) -> &'static str {
        match self {
            Self::Provisioning => "provisioning",
            Self::Active => "active",
            Self::Suspended => "suspended",
            Self::Deleting => "deleting",
            Self::Purging => "purging",
        }
    }
    fn parse(text: &str) -> Result<Self, MailboxError> {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == text)
            .ok_or(MailboxError::Data("mailbox status"))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum MailboxKind {
    #[default]
    Person,
    /// Belongs to nobody. Its members open it with their own sign-in.
    Shared,
}

impl MailboxKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Shared => "shared",
        }
    }
    fn parse(text: &str) -> Result<Self, MailboxError> {
        match text {
            "person" => Ok(Self::Person),
            "shared" => Ok(Self::Shared),
            _ => Err(MailboxError::Data("kind of a mailbox")),
        }
    }
    /// For people.
    const fn word(self) -> &'static str {
        match self {
            Self::Person => "Person",
            Self::Shared => "Shared",
        }
    }
}

/// What a mailbox may do, from its own suspension, the state of its customer and
/// the DNS records of its domain. A suspended domain stops everything besides.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MailboxAccess {
    Full,
    /// Reads and receives. Sending starts once SPF and DKIM of the domain have
    /// been right.
    NoSending,
    /// Nobody can sign in or send; incoming mail is stored.
    Blocked,
    /// Incoming mail is refused as well.
    Refused,
}

impl MailboxAccess {
    /// The names come from the SQL function `mail.mailbox_access`.
    fn parse(text: &str) -> Result<Self, MailboxError> {
        Ok(match text {
            "full" => Self::Full,
            "no_sending" => Self::NoSending,
            "blocked" => Self::Blocked,
            "refused" => Self::Refused,
            _ => return Err(MailboxError::Data("mailbox access")),
        })
    }
}

impl From<MailboxAccess> for AccountAccess {
    fn from(access: MailboxAccess) -> Self {
        match access {
            MailboxAccess::Full => Self::Full,
            MailboxAccess::NoSending => Self::NoSending,
            MailboxAccess::Blocked => Self::Blocked,
            MailboxAccess::Refused => Self::Refused,
        }
    }
}

/// What the mailbox may be used for, as whoever manages it has chosen. `access`
/// applies as well: whatever one of the two forbids is forbidden.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct MailboxUses {
    /// Reading with mail programs. Webmail does not need it.
    pub imap: bool,
    /// Downloading with mail programs, which usually deletes the mail here.
    pub pop3: bool,
    /// Editing filters from mail programs. Webmail does not need it.
    pub manage_sieve: bool,
    /// Calendar and contacts for phones and other programs. Webmail does not need it.
    pub dav: bool,
    /// Phones that synchronize by ActiveSync. Works only while the platform offers it and the
    /// company allows it as well.
    pub active_sync: bool,
    /// From mail programs and from webmail.
    pub sending: bool,
}

impl MailboxUses {
    /// POP3 is a further way to guess passwords, few people use it, and it
    /// takes mail off the server unnoticed. So it has to be asked for.
    pub(crate) const NEW: Self = Self {
        imap: true,
        pop3: false,
        manage_sieve: true,
        dav: true,
        active_sync: true,
        sending: true,
    };

    /// The programs of its members ask for their own mailbox; only sending is a choice here.
    pub(crate) const SHARED: Self = Self {
        imap: true,
        pop3: false,
        manage_sieve: false,
        dav: true,
        active_sync: false,
        sending: true,
    };

    pub(crate) fn with(self, change: ChangeUses) -> Self {
        Self {
            imap: change.imap.unwrap_or(self.imap),
            pop3: change.pop3.unwrap_or(self.pop3),
            manage_sieve: change.manage_sieve.unwrap_or(self.manage_sieve),
            dav: change.dav.unwrap_or(self.dav),
            active_sync: change.active_sync.unwrap_or(self.active_sync),
            sending: change.sending.unwrap_or(self.sending),
        }
    }

    /// Whether this forbids something that `other` allows.
    pub(crate) const fn forbids_more_than(self, other: Self) -> bool {
        (other.imap && !self.imap)
            || (other.pop3 && !self.pop3)
            || (other.manage_sieve && !self.manage_sieve)
            || (other.dav && !self.dav)
            || (other.active_sync && !self.active_sync)
            || (other.sending && !self.sending)
    }
}

impl From<MailboxUses> for AccountUses {
    fn from(uses: MailboxUses) -> Self {
        Self {
            imap: uses.imap,
            pop3: uses.pop3,
            manage_sieve: uses.manage_sieve,
            dav: uses.dav,
            sending: uses.sending,
        }
    }
}

/// Absent fields stay as they are; of a new mailbox, all but `pop3` are on.
#[derive(Clone, Copy, Debug, Default, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = ChangeMailboxUses)]
pub struct ChangeUses {
    /// Reading with mail programs.
    pub imap: Option<bool>,
    /// Downloading with mail programs.
    pub pop3: Option<bool>,
    /// Editing filters from mail programs.
    pub manage_sieve: Option<bool>,
    /// Calendar and contacts for phones and other programs.
    pub dav: Option<bool>,
    /// Phones that synchronize by ActiveSync.
    pub active_sync: Option<bool>,
    /// From mail programs and from webmail.
    pub sending: Option<bool>,
}

impl ChangeUses {
    pub(crate) const fn is_empty(self) -> bool {
        self.only_sending() && self.sending.is_none()
    }

    /// Of a shared mailbox nothing else can change.
    pub(crate) const fn only_sending(self) -> bool {
        self.imap.is_none()
            && self.pop3.is_none()
            && self.manage_sieve.is_none()
            && self.dav.is_none()
            && self.active_sync.is_none()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct SendingBlock {
    #[serde(with = "time::serde::rfc3339")]
    pub since: OffsetDateTime,
    /// It has a new password since then. Without one the block cannot be ended. Always true
    /// for a shared mailbox, which has none.
    pub password_changed: bool,
    /// What happened and what to do, for whoever manages the mailbox.
    pub message: String,
}

impl SendingBlock {
    fn new(since: OffsetDateTime, password_changed: bool, kind: MailboxKind) -> Self {
        let next = if kind == MailboxKind::Shared {
            "Set new passwords for the members who wrote from it, then ask your provider to \
             allow sending again."
        } else if password_changed {
            "It has a new password. Now ask your provider to allow sending again."
        } else {
            "Set a new password that is used nowhere else, then ask your provider to allow \
             sending again."
        };
        Self {
            since,
            password_changed,
            message: format!(
                "Sending is stopped, because somebody else may be using this mailbox. Mail \
                 still arrives and can be read. {next}"
            ),
        }
    }
}

/// Whether the owner of a mailbox has set up two-step sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TwoStepState {
    On,
    Off,
    /// The mail server was not asked yet.
    Unknown,
}

impl TwoStepState {
    const fn of(seen: Option<bool>) -> Self {
        match seen {
            Some(true) => Self::On,
            Some(false) => Self::Off,
            None => Self::Unknown,
        }
    }

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Mailbox {
    pub id: Uuid,
    pub kind: MailboxKind,
    /// How many people were chosen to open the shared mailbox. Absent for that of a person.
    pub members: Option<i64>,
    pub customer: Uuid,
    pub customer_name: String,
    pub domain: Uuid,
    /// If `address_released`, what it was.
    pub address: String,
    /// The address and all aliases belong to nobody or to somebody else now.
    pub address_released: bool,
    /// They are being given away, and nobody else can have them yet. That usually takes 15 to 30
    /// minutes, and some hours while mail for one of them still waits: it goes back to its
    /// senders first.
    pub address_releasing: bool,
    /// If `address_released`: another mailbox has the address now, also as an alias.
    pub address_with: Option<AddressHolder>,
    /// If `address_released`: nobody new can have the address, because a mailbox, a list or a
    /// forwarding address has it, or it is just being freed again.
    pub address_taken: bool,
    /// Colleagues have its address, in a shared mailbox. It stays closed until that is taken back.
    pub handed_over: Option<HandedOver>,
    /// Of a shared mailbox that got the address of somebody who left. Only while that can be taken
    /// back, in the mailbox that is named here.
    pub came_from: Option<CameFrom>,
    pub display_name: Option<String>,
    /// Further addresses that deliver to this mailbox and can send from it.
    pub aliases: Vec<String>,
    pub status: MailboxStatus,
    pub access: MailboxAccess,
    pub allowed: MailboxUses,
    /// Sending is stopped because the mailbox looks stolen. Whatever `allowed.sending`
    /// says, neither mail programs nor the webmail can send.
    pub sending_block: Option<SendingBlock>,
    /// None of the customer's mailboxes can send, because several look stolen. Only the
    /// platform ends it.
    #[serde(with = "time::serde::rfc3339::option")]
    pub customer_sending_blocked_at: Option<OffsetDateTime>,
    /// Its mail server was restored to a time before the last new password. As the old one may
    /// be stolen, nobody can sign in until a new one is set. Mail still arrives.
    #[serde(with = "time::serde::rfc3339::option")]
    pub password_lost_at: Option<OffsetDateTime>,
    /// Signing in also needs a code from an app, as the owner has set up. Known
    /// from the last check. Absent for a shared mailbox.
    pub two_step: Option<TwoStepState>,
    /// The company asks for it, and until then the owner has time. Absent: nobody asks.
    #[serde(with = "time::serde::rfc3339::option")]
    pub two_step_due_at: Option<OffsetDateTime>,
    /// An administrator decided that this one does not need it.
    pub two_step_exempt: bool,
    /// That time is over: the password alone opens nothing until the owner has set it up. Mail
    /// arrives, and app passwords that were there before go on.
    pub two_step_locked: bool,
    /// Can be opened from everywhere, whatever networks the company allows.
    pub networks_exempt: bool,
    /// Writes only to people of the company, and gets mail only from them.
    pub inside_only: bool,
    /// Mail for the whole domain is stopped.
    pub domain_suspended: bool,
    /// The domain is closed for up to an hour while it is moved to another server.
    /// Nobody can sign in, and all changes except suspending answer 409.
    pub moving: bool,
    /// The mail server does not have the latest change yet.
    pub pending: bool,
    pub suspension_reason: Option<SuspensionReason>,
    pub quota_bytes: i64,
    /// At the last check. Absent before the first.
    pub used_bytes: Option<i64>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub checked_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// When a deleted mailbox is destroyed.
    #[serde(with = "time::serde::rfc3339::option")]
    pub purge_at: Option<OffsetDateTime>,
    pub import: Option<Uuid>,
    /// Since when the mail server no longer has it. It is not created anew. Only
    /// for the platform.
    #[serde(with = "time::serde::rfc3339::option")]
    pub missing_since: Option<OffsetDateTime>,
    /// Why the last step on the mail server failed; it is repeated. Only for
    /// the platform.
    pub last_error: Option<String>,
    /// By any way, to about an hour. Only in the list with `unused_since`, and absent there if
    /// nobody has signed in since the mail log began.
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_sign_in_at: Option<OffsetDateTime>,
    /// The automatic reply, if there was one in the last 30 days. One that the owner has set
    /// in the webmail is not here.
    pub absence: Option<AbsenceSummary>,
    /// The owner has not chosen a password yet, and nobody knows the present one.
    pub awaiting_password: bool,
    /// Until it is used, replaced or cancelled.
    pub invitation: Option<Invitation>,
    /// The private address with which the owner can replace a forgotten password.
    pub recovery: Option<Recovery>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[schema(as = MailboxRecovery)]
pub struct Recovery {
    /// Its first letter and domain.
    pub email_hint: String,
    /// In the future after a change, so that the owner can undo one that somebody else made.
    #[serde(with = "time::serde::rfc3339")]
    pub usable_from: OffsetDateTime,
}

/// What signed-in users can see and do.
#[derive(Clone)]
pub struct Mailboxes {
    auth: Arc<Auth>,
    /// Set for one row of an action for many mailboxes.
    bulk: Option<bulk::Row>,
    phones: PhoneServer,
}

impl Mailboxes {
    pub fn new(auth: Arc<Auth>) -> Self {
        Self {
            auth,
            bulk: None,
            phones: PhoneServer::default(),
        }
    }

    async fn begin(&self, actor: &Identity, needs: Permission) -> Result<ScopedTx, MailboxError> {
        actor.require(needs)?;
        Ok(self.auth.db().begin(actor.scope()).await?)
    }
}

/// Everything an audit entry of a user needs besides the action.
struct Entry<'a> {
    actor: &'a Identity,
    resource: (&'static str, Uuid),
    customer: Uuid,
    client: &'a Client,
}

impl Entry<'_> {
    async fn record(
        &self,
        tx: &mut ScopedTx,
        action: resellermail_audit::Action,
        detail: serde_json::Value,
    ) -> Result<(), sqlx::Error> {
        resellermail_audit::record(
            tx.conn(),
            resellermail_audit::Event {
                action,
                actor: Some(self.actor.user_id),
                resource: self.resource,
                tenant: Tenant::Customer(CustomerId::from_uuid(self.customer)),
                client: Some(self.client),
                detail,
            },
        )
        .await
    }
}
