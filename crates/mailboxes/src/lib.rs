//! Mailboxes of customers, their aliases, and addresses that forward mail.
//!
//! As for domains, what a user asks for is only written to the database, and the
//! provisioning worker carries it out ([`Worker`]). Each change raises the
//! `revision` of the row; the worker notes which one the mail server has.
//! Passwords are hashed before they are stored, and the hash goes once the mail
//! server has it.

mod address;
mod aliases;
mod forwarders;
mod import;
mod limits;
mod manage;
mod work;

pub use aliases::{Alias, AliasFilter};
pub use forwarders::{Forwarder, ForwarderFilter, ForwarderStatus, NewForwarder};
pub use import::{Import, ImportResult, ImportedMailbox};
pub use manage::{Changes, MailboxFilter, NewMailbox};
pub use work::{Lane, Worker};

use std::{collections::BTreeMap, sync::Arc};

use resellermail_auth::{Auth, AuthError};
use resellermail_core::{Client, CustomerId};
use resellermail_mail_engine::AccountAccess;
use resellermail_rbac::{Identity, Permission, RbacError, ScopedTx, Tenant};
use resellermail_tenants::{SuspensionReason, TenantError};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

const MIB: i64 = 1024 * 1024;
const MIN_QUOTA: i64 = 10 * MIB;
// The largest that a plan can have. What a customer may have is in `limits`.
const MAX_QUOTA: i64 = 1024 * 1024 * MIB;
const DEFAULT_QUOTA: i64 = 1024 * MIB;
const MAX_ALIASES: usize = 100;
const MAX_DESTINATIONS: usize = 5;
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
    #[error("{message}")]
    Invalid {
        field: &'static str,
        message: &'static str,
    },
    /// Rows of an import, as `row.column`.
    #[error("invalid rows")]
    Rows(BTreeMap<String, &'static str>),
    #[error(transparent)]
    Rbac(#[from] RbacError),
    #[error(transparent)]
    Auth(#[from] AuthError),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("unexpected value in the database: {0}")]
    Data(&'static str),
    #[error(transparent)]
    Crypto(#[from] resellermail_crypto::CryptoError),
}

impl From<TenantError> for MailboxError {
    fn from(error: TenantError) -> Self {
        match error {
            TenantError::NotFound => Self::NotFound,
            TenantError::Forbidden(message) => Self::Forbidden(message),
            TenantError::Conflict(message) => Self::Conflict(message),
            TenantError::Invalid { field, message } => Self::Invalid { field, message },
            TenantError::Rbac(error) => Self::Rbac(error),
            TenantError::Database(error) => Self::Database(error),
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

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Mailbox {
    pub id: Uuid,
    pub customer: Uuid,
    pub customer_name: String,
    pub domain: Uuid,
    pub address: String,
    pub display_name: Option<String>,
    /// Further addresses that deliver to this mailbox and can send from it.
    pub aliases: Vec<String>,
    pub status: MailboxStatus,
    pub access: MailboxAccess,
    /// Mail for the whole domain is stopped.
    pub domain_suspended: bool,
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
}

/// What signed-in users can see and do.
#[derive(Clone)]
pub struct Mailboxes {
    auth: Arc<Auth>,
}

impl Mailboxes {
    pub const fn new(auth: Arc<Auth>) -> Self {
        Self { auth }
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
