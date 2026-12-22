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
    /// Fails with [`MailError::InUse`] while the domain still has accounts.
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
}
