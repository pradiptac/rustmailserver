use std::collections::{BTreeMap, BTreeSet};

use secrecy::SecretString;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    DnsRecord, DomainRules, EnginePhone, MailError, OldMail, QueuedMessageId, RuleEntries,
};

/// Identifier assigned by the mail server to a domain.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct EngineDomainId(pub String);

/// A domain on the mail server and whom it belongs to. The server gives the ID of
/// a deleted domain to a new one, and another server has the same IDs for other
/// domains. Every call therefore compares the owner first, and fails with
/// [`MailError::Conflict`] without a change if it is another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DomainRef {
    pub id: EngineDomainId,
    /// As in [`CreateDomainRequest`].
    pub owner_ref: Uuid,
}

/// An account on the mail server. Every call first looks whose it is: the server gives the ID
/// of a deleted account to a new one. What counts is the permanent mark with the ID of the
/// mailbox. Accounts from before there were marks are known by one of their addresses.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountRef {
    pub id: String,
    /// What it is called, or is to be called: see [`MailEngine::configure_account`].
    pub address: String,
    /// Platform ID of the mailbox. `None` if nobody knows it, as for an account that is only on
    /// the server: then the address has to be right.
    pub mailbox: Option<Uuid>,
    /// Addresses that it had before, for an account without a mark.
    pub former: Vec<String>,
}

impl AccountRef {
    /// Whether an account without a mark can be this one by its address.
    pub(crate) fn is_called(&self, address: &str) -> bool {
        if address == self.address || self.former.iter().any(|former| former == address) {
            return true;
        }
        let Some((name, domain)) = address.rsplit_once('@') else {
            return false;
        };
        let ours = self.address.rsplit_once('@').map(|(_, domain)| domain);
        ours == Some(domain) && self.mailbox.is_some_and(|id| name == closed_name(id))
    }
}

/// Result of an idempotent creation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Provisioned<T> {
    pub value: T,
    /// `false` when a matching object already existed and was left untouched.
    pub created: bool,
}

#[derive(Clone, Debug)]
pub struct CreateDomainRequest {
    pub name: String,
    /// Platform ID of the domain. Stored on the mail server as an ownership
    /// marker, so a retry recognises its own domain and refuses anyone else's.
    pub owner_ref: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineDomain {
    pub id: EngineDomainId,
    pub name: String,
    pub enabled: bool,
    /// The marker of [`CreateDomainRequest`]. `None` for a domain that the
    /// platform did not create.
    pub owner_ref: Option<Uuid>,
    /// Gets the mail to names that nobody has.
    pub catch_all: Option<String>,
}

#[derive(Clone, Debug)]
pub struct CreateAccountRequest {
    pub domain: DomainRef,
    pub local_part: String,
    /// Platform ID of the mailbox. Marks the account until
    /// [`MailEngine::configure_account`] is called for the first time.
    pub owner_ref: Uuid,
    /// The password or, better, its Argon2id hash.
    pub password: SecretString,
    pub quota_bytes: u64,
}

/// A shared mailbox. Nobody signs in to it: its members open it with their own sign-in.
#[derive(Clone, Debug)]
pub struct CreateGroupRequest {
    pub domain: DomainRef,
    pub local_part: String,
    /// As in [`CreateAccountRequest`].
    pub owner_ref: Uuid,
    pub quota_bytes: u64,
}

/// A name of an account or a forwarding address in another domain, the second one of its
/// customer. The caller has checked that it is the same customer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirroredName {
    pub local_part: String,
    /// When read from the server, the owner is nil if the platform did not create it.
    pub domain: DomainRef,
}

/// Everything the platform decides about an account, except the password.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountSettings {
    pub display_name: Option<String>,
    pub quota_bytes: u64,
    /// Further names in the same domain.
    pub aliases: Vec<String>,
    /// Its names in second domains.
    pub mirrored: Vec<MirroredName>,
    pub access: AccountAccess,
    pub allowed: AccountUses,
    /// The password alone opens nothing, because its owner has not set up two-step sign-in in
    /// time. App passwords go on, and mail arrives. Has no effect as soon as the owner has set it
    /// up: then the server asks for a code anyway.
    pub locked: bool,
    /// From where it can be opened, as networks. Empty: from everywhere. Of the password and of
    /// each app password.
    pub networks: Vec<String>,
    /// App passwords open it with mail programs, calendars and contacts only. Otherwise one that
    /// its owner made himself also opens the webmail, without the code. The server never gives
    /// back what was taken from one. Holds in any case for an account with two-step sign-in.
    pub programs_only: bool,
    /// Phones may use ActiveSync. App passwords that were made for one then have what the server
    /// asks for there, and otherwise not. Others never have it.
    pub active_sync: bool,
    /// Room for one more app password, for the moment in which [`crate::Owners`] makes it.
    /// Without it nobody can add one, whatever he knows.
    pub app_password_place: bool,
}

/// What an account may be used for while [`AccountAccess`] is open. The two are
/// independent: whatever one of them forbids is forbidden. As with the access,
/// each change closes all connections of the account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccountUses {
    pub imap: bool,
    pub pop3: bool,
    /// Editing filters from mail programs. Webmail does it without.
    pub manage_sieve: bool,
    /// Calendar and contacts for phones and other programs, by CalDAV and CardDAV, and files
    /// by WebDAV. Webmail does without.
    pub dav: bool,
    /// From mail programs and from webmail.
    pub sending: bool,
}

impl AccountUses {
    pub const ALL: Self = Self {
        imap: true,
        pop3: true,
        manage_sieve: true,
        dav: true,
        sending: true,
    };
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountState {
    pub used_bytes: u64,
    /// The server had other settings than the wanted ones.
    pub changed: bool,
    pub credentials: Vec<AccountCredential>,
    /// Signing in with the password also needs a code from the app of its owner.
    pub two_step: bool,
    /// It needs a code that nobody has: [`AccountSettings::locked`].
    pub locked: bool,
}

/// Something besides the password that opens an account. Its owner made it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountCredential {
    /// Of the server. It stays the same, and is no secret.
    pub id: String,
    pub kind: CredentialKind,
    pub description: String,
    pub created_at: Option<OffsetDateTime>,
    pub expires_at: Option<OffsetDateTime>,
    /// Made for a phone with ActiveSync.
    pub active_sync: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialKind {
    AppPassword,
    ApiKey,
}

/// What a new password does to the two-step sign-in of the account.
#[derive(Clone, Debug)]
pub enum TwoStep {
    /// Signing in still needs the code. An account that is locked stays so.
    Keep,
    /// An account that is locked stays so: only [`MailEngine::configure_account`] opens it.
    Remove,
    /// From now on the password alone opens nothing.
    Lock,
    /// The secret of the owner's app, in base32. Whoever has it can make the codes. An account
    /// that is locked opens with it.
    Set(SecretString),
}

/// From open to closed. Changing it closes all connections of the account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountAccess {
    Full,
    /// Reading and receiving, but no sending.
    NoSending,
    /// Nobody can sign in or send; incoming mail is still stored.
    Blocked,
    /// Incoming mail is refused too. Senders receive permanent bounces.
    Refused,
}

/// Identifier assigned by the mail server to a forwarding address.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct EngineForwarderId(pub String);

/// The names of lists on the server begin with this, also in `scripts/stalwart_bootstrap.py`.
pub(crate) const HIDDEN: &str = "resellermail-list-";

/// The name of a list on the server: a random value that has no other use.
///
/// The server passes mail on by itself for forwarding addresses, filters of people and errors,
/// and would not ask who may write to a list, nor how often. So the names that people know are
/// switched off there, and only the rule for recipients leads from them to this one. Whoever
/// learns this name gets around the rule. So it is in no answer, record, log or error.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct HiddenName(Uuid);

impl HiddenName {
    /// `value` is `hidden_name` in the table of lists, never the ID of the list.
    #[must_use]
    pub const fn new(value: Uuid) -> Self {
        Self(value)
    }

    /// Of an address on the server, in lower case.
    #[must_use]
    pub fn of(address: &str) -> Option<Self> {
        let (name, _) = address.rsplit_once('@')?;
        Uuid::try_parse(name.strip_prefix(HIDDEN)?).ok().map(Self)
    }

    #[must_use]
    pub const fn value(self) -> Uuid {
        self.0
    }

    #[must_use]
    pub fn local_part(self) -> String {
        format!("{HIDDEN}{}", self.0.simple())
    }
}

impl std::fmt::Debug for HiddenName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HiddenName")
    }
}

/// The permanent mark of an account is a further name with the ID of its mailbox. It is switched
/// off, so it gets no mail, signs nobody in and is shown nowhere, and only we can change it.
const MARK: &str = "resellermail-id-";
/// What an account is called whose address is free for others.
const CLOSED: &str = "resellermail-closed-";

pub(crate) fn mark(mailbox: Uuid) -> String {
    format!("{MARK}{mailbox}")
}

/// Whose account it is, by a name on the server.
pub(crate) fn read_mark(local_part: &str) -> Option<Uuid> {
    Uuid::try_parse(local_part.strip_prefix(MARK)?).ok()
}

/// What the account of this mailbox is called, before the @, once its address belongs to nobody
/// or to somebody else. Also in `mail.closed_name()` of the database.
#[must_use]
pub fn closed_name(mailbox: Uuid) -> String {
    format!("{CLOSED}{mailbox}")
}

/// Whether an address, or its part before @, is of the kind that only the platform gives. Nobody
/// may give one: it would look like the mark of a mailbox, or lead mail around the rules of a list.
#[must_use]
pub fn is_reserved(address: &str) -> bool {
    let address = address.trim().to_lowercase();
    [HIDDEN, MARK, CLOSED]
        .iter()
        .any(|begin| address.starts_with(begin))
}

/// Whether an address, or its part before @, looks like the hidden name of a list. Nobody may
/// give one: mail that is passed on to it would get past the rules of that list.
#[must_use]
pub fn is_hidden(address: &str) -> bool {
    address.trim().to_lowercase().starts_with(HIDDEN)
}

/// A text of the mail server for people, such as an error with an address in it: of hidden names
/// only the part that they all have stays.
#[must_use]
pub fn without_hidden_names(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut shown = String::with_capacity(text.len());
    let mut from = 0;
    while let Some(found) = lower[from..].find(HIDDEN) {
        // Without the last "-", as the mail log names a list that it does not know.
        let end = from + found + HIDDEN.len();
        shown.push_str(&text[from..end - 1]);
        let secret = lower[end..]
            .find(|c: char| !(c.is_ascii_hexdigit() || c == '-'))
            .unwrap_or(lower.len() - end);
        from = end + secret;
    }
    shown.push_str(&text[from..]);
    shown
}

/// An address without a mailbox that passes mail on to others.
#[derive(Clone, Debug)]
pub struct ForwarderRequest {
    pub domain: DomainRef,
    pub local_part: String,
    /// Platform ID of the address, an ownership marker as for domains.
    pub owner_ref: Uuid,
    /// Of a list. The server passes mail on to it only if somebody writes to the address himself,
    /// and the rules of [`MailEngine::set_list`] are asked each time.
    pub list: Option<HiddenName>,
    /// Addresses on this server or outside.
    pub destinations: Vec<String>,
    /// Its names in second domains.
    pub mirrored: Vec<MirroredName>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountKind {
    Person,
    /// Made by [`MailEngine::create_group`].
    Shared,
}

/// An account as the server has it. Only for the comparison after a restore.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineAccount {
    /// With the ID of the mailbox if the account has a mark.
    pub account: AccountRef,
    /// As long as the account was never configured.
    pub owner_ref: Option<Uuid>,
    /// The access is never [`AccountAccess::NoSending`]: that looks the same as a
    /// forbidden [`AccountUses::sending`]. While the access is closed, `sending` is
    /// always off. Masked addresses and the mark are left out of the aliases.
    pub settings: AccountSettings,
    /// Its owner has set up two-step sign-in.
    pub two_step: bool,
    pub kind: AccountKind,
    /// IDs of the shared mailboxes that it can open.
    pub member_of: Vec<String>,
    /// Open for the copy of old mail, for nobody but the worker: a copy was going on. Its access
    /// says [`AccountAccess::Refused`].
    pub copying: bool,
}

/// A forwarding address as the server has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineForwarder {
    pub id: EngineForwarderId,
    pub address: String,
    pub owner_ref: Option<Uuid>,
    /// Of a list.
    pub hidden_name: Option<HiddenName>,
    pub destinations: Vec<String>,
    pub mirrored: Vec<MirroredName>,
}

/// The rules of `scripts/stalwart_bootstrap.py` that a server needs for catch-all, second
/// domains, lists only for own people, domains whose mail still goes elsewhere, and the rules of
/// companies for their mail.
pub const RULES: u32 = 4;

/// What the rules of the server look up, as a whole. Only for the comparison after a
/// restore.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lookups {
    /// Domains of [`MailEngine::set_elsewhere`].
    pub elsewhere: BTreeSet<String>,
    /// Domains of [`MailEngine::set_quiet`].
    pub quiet: BTreeSet<String>,
    /// Addresses of [`MailEngine::set_list`].
    pub lists: BTreeMap<String, ListWriters>,
    /// Addresses of [`MailEngine::set_everyone`].
    pub everyone: BTreeSet<String>,
    /// Names of lists that are open, with the list they lead to.
    pub doors: BTreeMap<String, HiddenName>,
}

/// Who can write to a list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListWriters {
    Everybody,
    /// Only signed-in people of these domains.
    Only(BTreeSet<String>),
}

/// What became of messages that should leave the queue.
#[derive(Debug, Default)]
pub struct TakenOut {
    /// They were not there any more.
    pub gone: Vec<QueuedMessageId>,
    /// Why some of them stay, such as [`MailError::Busy`].
    pub problem: Option<MailError>,
}

/// Operations the platform needs from a mail server.
///
/// Every method is idempotent: repeating a call that already took effect
/// succeeds. This is what lets a worker retry after [`MailError::Unavailable`].
/// Such a retry needs [`Self::refresh`] before its result counts, see
/// [`Unconfirmed`](crate::Unconfirmed).
#[async_trait::async_trait]
pub trait MailEngine: Send + Sync {
    /// Checks that the server answers and accepts the credential.
    async fn health(&self) -> Result<(), MailError>;
    /// Makes the server read everything from its database again. It stores a
    /// change first and forgets the old state after that. If the connection ends
    /// in between, because of a timeout or a killed worker, it goes on with the
    /// old state until it is restarted: a suspended domain stays open, or an open
    /// one closed. Repeating the change does not help, as nothing differs.
    async fn refresh(&self) -> Result<(), MailError>;

    async fn create_domain(
        &self,
        request: CreateDomainRequest,
    ) -> Result<Provisioned<EngineDomain>, MailError>;
    async fn find_domain(&self, name: &str) -> Result<Option<EngineDomain>, MailError>;
    /// All of them, also those that are not ours.
    async fn list_domains(&self) -> Result<Vec<EngineDomain>, MailError>;
    /// Records the customer must publish, DKIM public keys included. Keys are
    /// generated shortly after creation, one after the other (Ed25519, then
    /// RSA), so the list is incomplete at first. Wait for both before showing
    /// it to a customer.
    async fn get_domain_dns_records(
        &self,
        id: &EngineDomainId,
    ) -> Result<Vec<DnsRecord>, MailError>;
    /// A disabled domain keeps its mailboxes and their mail, but nobody can sign
    /// in or send. Mail from outside is refused for good. Mail from other
    /// domains of this server goes to the public MX of the domain instead.
    /// It counts as soon as this returns, also for whoever is signed in.
    async fn set_domain_enabled(&self, domain: &DomainRef, enabled: bool) -> Result<(), MailError>;
    /// Fails with [`MailError::InUse`] while the domain still has accounts or
    /// forwarding addresses, and then changes nothing.
    async fn delete_domain(&self, id: &EngineDomainId) -> Result<(), MailError>;

    /// Which rules the server has: [`RULES`], a smaller number after an installation that
    /// is older, or 0. Read from the rules themselves, so an older setup that is run again
    /// is noticed as well.
    async fn rules(&self) -> Result<u32, MailError>;
    /// The mailbox or shared mailbox of this domain that gets the mail to names that nobody
    /// has. Whoever has it could send as any unused name on a server without [`RULES`]:
    /// that is refused with [`MailError::Conflict`]. The server itself would accept an
    /// address anywhere, so the caller has to check whose it is.
    async fn set_catch_all(
        &self,
        domain: &DomainRef,
        address: Option<&str>,
    ) -> Result<(), MailError>;
    /// Mail that people of other domains here send to this domain goes to its public MX, as
    /// mail from anywhere does. So does mail to people who have no mailbox here, also from
    /// their colleagues. What comes in through the MX stays here, so nothing circles.
    async fn set_elsewhere(&self, domain: &DomainRef, elsewhere: bool) -> Result<(), MailError>;
    /// Nobody can send with an address of this domain. They still receive.
    async fn set_quiet(&self, domain: &DomainRef, quiet: bool) -> Result<(), MailError>;
    /// Tells the rules that the address is a list: how many messages it takes in an hour,
    /// and who can write to it. `None` once it is no list any more. To be called before a
    /// list is made, and after it is deleted, for each of its names. The caller checks whose
    /// address it is.
    async fn set_list(&self, address: &str, writers: Option<&ListWriters>)
    -> Result<(), MailError>;
    /// Notes at a list that every mailbox of its domain is a member. No rule asks for it:
    /// after a restore of the platform nobody else knows.
    async fn set_everyone(&self, address: &str, everyone: bool) -> Result<(), MailError>;
    async fn lookups(&self) -> Result<Lookups, MailError>;
    /// The rules of companies for their mail, by domain: writes what these domains have, and
    /// removes the rest. It counts when this returns. Without [`RULES`] it is refused with
    /// [`MailError::Conflict`], except where there is only something to remove.
    async fn set_company_rules(
        &self,
        domains: &BTreeMap<String, DomainRules>,
    ) -> Result<(), MailError>;
    /// Everything that the server has of them, to compare.
    async fn company_rules(&self) -> Result<BTreeMap<String, RuleEntries>, MailError>;

    /// The account starts closed ([`AccountAccess::Refused`]).
    async fn create_account(
        &self,
        request: CreateAccountRequest,
    ) -> Result<Provisioned<AccountRef>, MailError>;
    /// Finds an account that was created but never configured.
    async fn find_new_account(
        &self,
        domain: &DomainRef,
        local_part: &str,
        owner_ref: Uuid,
    ) -> Result<Option<AccountRef>, MailError>;
    /// Whether the ID still belongs to this mailbox; [`MailError::NotFound`] if not. For those
    /// who go on with another key that cannot see it.
    async fn check_account(&self, account: &AccountRef) -> Result<(), MailError>;
    /// Changes what differs. Access goes first, so nothing else can hold up a
    /// suspension.
    ///
    /// The account gets its mark, and the address of [`AccountRef`] if it has another one. Its
    /// ID, mail and sign-in stay as they are then. A new address, its access and its further
    /// names change in one step, so that nobody opens it under a name that is free already.
    async fn configure_account(
        &self,
        account: &AccountRef,
        settings: &AccountSettings,
    ) -> Result<AccountState, MailError>;
    /// Takes the password or its Argon2id hash. Closes all connections and
    /// removes app passwords and API keys.
    async fn set_password(
        &self,
        account: &AccountRef,
        password: &SecretString,
        two_step: TwoStep,
    ) -> Result<(), MailError>;
    /// The same person has set up two-step sign-in, or removed it (`None`), and keeps his
    /// password and his app passwords. Closes all connections of the password, also those of the
    /// webmail: `password` is written once more. Without a secret, an account that is locked
    /// stays so.
    async fn set_two_step(
        &self,
        account: &AccountRef,
        password: &SecretString,
        secret: Option<&SecretString>,
    ) -> Result<(), MailError>;
    /// Removes app passwords and API keys and leaves the password alone.
    async fn revoke_app_passwords(&self, account: &AccountRef) -> Result<(), MailError>;
    /// The same with some of them, by the IDs in [`AccountCredential`]. What is not there is no
    /// error.
    async fn remove_app_passwords(
        &self,
        account: &AccountRef,
        ids: &[String],
    ) -> Result<(), MailError>;
    /// Messages that wait for delivery and whose sender contains this text, delayed
    /// ones included. `anna@example.com` also finds mail of `joanna@example.com`: the
    /// server compares nothing else, and showing senders takes the right to read mail.
    async fn waiting_from(&self, sender: &str) -> Result<Vec<QueuedMessageId>, MailError>;
    /// The same for messages to this address, also to `name+anything@`. Whoever has the address
    /// at the next attempt gets them.
    async fn waiting_to(&self, recipient: &str) -> Result<Vec<QueuedMessageId>, MailError>;
    /// Removes them from the queue without telling the senders. One that is just being
    /// delivered stays, and the others are removed.
    async fn cancel_waiting(&self, messages: &[QueuedMessageId]) -> Result<TakenOut, MailError>;
    /// Permanently destroys the mailbox and its mail. Retention periods must
    /// have ended before this is called. An account that is gone already is a
    /// success only on the server that has its domain, and only if nothing there has its
    /// mark or, without a mark, one of its names. Otherwise [`MailError::Conflict`].
    async fn delete_account(
        &self,
        domain: &DomainRef,
        account: &AccountRef,
    ) -> Result<(), MailError>;
    /// Addresses of all accounts in a domain, without aliases.
    async fn list_accounts(&self, domain: &DomainRef) -> Result<Vec<String>, MailError>;
    /// The same with everything that the platform decides about.
    async fn describe_accounts(&self, domain: &DomainRef) -> Result<Vec<EngineAccount>, MailError>;

    /// A shared mailbox without members, closed ([`AccountAccess::Refused`]). All calls for
    /// accounts work for it too, except those about passwords.
    async fn create_group(
        &self,
        request: CreateGroupRequest,
    ) -> Result<Provisioned<AccountRef>, MailError>;
    /// Exactly these people can open the shared mailbox and send as it. Who is not named
    /// any more is locked out at once, also when signed in, before anybody is added.
    /// `true` if the server had others. All must be in the domain of the shared mailbox;
    /// if one is not on the server, the others are set and the answer is
    /// [`MailError::Conflict`].
    async fn set_members(
        &self,
        group: &AccountRef,
        members: &[AccountRef],
    ) -> Result<bool, MailError>;

    /// Whether the server keeps the mail of this mailbox encrypted, with a key of its owner. A
    /// copy would be of no use for anybody else.
    async fn old_mail_is_encrypted(&self, account: &AccountRef) -> Result<bool, MailError>;
    /// Opens a closed mailbox for one thing: copying its mail into this shared mailbox, below a
    /// folder of this name. Its password, app passwords, API keys, two-step sign-in and other
    /// shared mailboxes are gone after that. [`Self::close_old_mail`] has to follow, always.
    async fn open_old_mail(
        &self,
        from: &AccountRef,
        to: &AccountRef,
        folder: &str,
    ) -> Result<Box<dyn OldMail>, MailError>;
    /// Closes it again, however far the copy or its opening came. Nobody can sign in, it is in no
    /// shared mailbox, and nobody knows its password.
    async fn close_old_mail(&self, from: &AccountRef) -> Result<(), MailError>;

    /// Creates the address, or gives the existing one these destinations.
    /// The sender of forwarded mail is not rewritten, so SPF fails at outside
    /// destinations and only the sender's DKIM signature vouches for the mail.
    async fn provide_forwarder(
        &self,
        request: ForwarderRequest,
    ) -> Result<EngineForwarderId, MailError>;
    /// Those of all domains: the server cannot search by domain.
    async fn list_forwarders(&self) -> Result<Vec<EngineForwarder>, MailError>;
    /// Does nothing if the ID belongs to another owner by now.
    async fn delete_forwarder(
        &self,
        id: &EngineForwarderId,
        owner_ref: Uuid,
    ) -> Result<(), MailError>;

    /// The phones that synchronize this mailbox by ActiveSync. `None`: the server does not offer
    /// it.
    async fn phones(&self, account: &AccountRef) -> Result<Option<Vec<EnginePhone>>, MailError>;
    /// Ends what the phone and the server had in common. It begins anew by itself while its
    /// password is right. Nothing is erased on the phone.
    async fn remove_phone(&self, account: &AccountRef, slot: u16) -> Result<(), MailError>;
}
