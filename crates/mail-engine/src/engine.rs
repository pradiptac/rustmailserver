use secrecy::SecretString;
use uuid::Uuid;

use crate::{DnsRecord, MailError};

/// Identifier assigned by the mail server to a domain.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct EngineDomainId(pub String);

/// Identifier assigned by the mail server to an account.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct EngineAccountId(pub String);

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
}

#[derive(Clone, Debug)]
pub struct CreateAccountRequest {
    pub domain_id: EngineDomainId,
    pub local_part: String,
    pub password: SecretString,
    pub display_name: Option<String>,
    pub quota_bytes: u64,
}

/// Fields left as `None` are not changed.
#[derive(Clone, Debug, Default)]
pub struct UpdateAccountRequest {
    pub display_name: Option<String>,
    pub quota_bytes: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountAlias {
    pub local_part: String,
    pub domain_id: EngineDomainId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineAccount {
    pub id: EngineAccountId,
    pub address: String,
    pub display_name: Option<String>,
    pub usage: AccountUsage,
    pub aliases: Vec<AccountAlias>,
    pub access: AccountAccess,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccountUsage {
    pub used_bytes: u64,
    /// `None` means unlimited.
    pub quota_bytes: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuspensionLevel {
    /// Sign-in and sending are blocked; incoming mail is still stored.
    AccessBlocked,
    /// Incoming mail is refused too. Senders receive permanent bounces.
    FullyBlocked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountAccess {
    Active,
    Suspended(SuspensionLevel),
}

/// Identifier assigned by the mail server to a forwarding address.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct EngineForwarderId(pub String);

/// An address without a mailbox that passes mail on to others.
#[derive(Clone, Debug)]
pub struct CreateForwarderRequest {
    pub domain_id: EngineDomainId,
    pub local_part: String,
    /// Platform ID of the address, an ownership marker as for domains.
    pub owner_ref: Uuid,
    /// Addresses on this server or outside.
    pub destinations: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineForwarder {
    pub id: EngineForwarderId,
    pub address: String,
    pub destinations: Vec<String>,
}

/// Operations the platform needs from a mail server.
///
/// Every method is idempotent: repeating a call that already took effect
/// succeeds. This is what lets a worker retry after [`MailError::Unavailable`].
#[async_trait::async_trait]
pub trait MailEngine: Send + Sync {
    /// Checks that the server answers and accepts the credential.
    async fn health(&self) -> Result<(), MailError>;

    async fn create_domain(
        &self,
        request: CreateDomainRequest,
    ) -> Result<Provisioned<EngineDomain>, MailError>;
    async fn find_domain(&self, name: &str) -> Result<Option<EngineDomain>, MailError>;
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
    async fn set_domain_enabled(&self, id: &EngineDomainId, enabled: bool)
    -> Result<(), MailError>;
    /// Fails with [`MailError::InUse`] while the domain still has accounts or
    /// forwarding addresses, and then changes nothing.
    async fn delete_domain(&self, id: &EngineDomainId) -> Result<(), MailError>;

    async fn create_account(
        &self,
        request: CreateAccountRequest,
    ) -> Result<Provisioned<EngineAccount>, MailError>;
    async fn get_account(&self, id: &EngineAccountId) -> Result<EngineAccount, MailError>;
    async fn update_account(
        &self,
        id: &EngineAccountId,
        request: UpdateAccountRequest,
    ) -> Result<(), MailError>;
    /// Replaces the whole alias list.
    async fn set_aliases(
        &self,
        id: &EngineAccountId,
        aliases: &[AccountAlias],
    ) -> Result<(), MailError>;
    async fn reset_password(
        &self,
        id: &EngineAccountId,
        password: &SecretString,
    ) -> Result<(), MailError>;
    async fn get_account_usage(&self, id: &EngineAccountId) -> Result<AccountUsage, MailError>;
    /// Also moves an already suspended account to the given level.
    async fn suspend_account(
        &self,
        id: &EngineAccountId,
        level: SuspensionLevel,
    ) -> Result<(), MailError>;
    async fn restore_account(&self, id: &EngineAccountId) -> Result<(), MailError>;
    /// Permanently destroys the mailbox and its mail. Retention periods must
    /// have ended before this is called.
    async fn delete_account(&self, id: &EngineAccountId) -> Result<(), MailError>;

    /// A repeated call finds its own address and leaves its destinations alone.
    /// The sender of forwarded mail is not rewritten, so SPF fails at outside
    /// destinations and only the sender's DKIM signature vouches for the mail.
    async fn create_forwarder(
        &self,
        request: CreateForwarderRequest,
    ) -> Result<Provisioned<EngineForwarder>, MailError>;
    async fn get_forwarder(&self, id: &EngineForwarderId) -> Result<EngineForwarder, MailError>;
    /// Replaces all destinations.
    async fn set_forwarder_destinations(
        &self,
        id: &EngineForwarderId,
        destinations: &[String],
    ) -> Result<(), MailError>;
    async fn delete_forwarder(&self, id: &EngineForwarderId) -> Result<(), MailError>;
}
