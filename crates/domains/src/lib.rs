//! Domains of customers: claim, proof of ownership, DNS records, suspension.
//!
//! What a user asks for is only written to the database. The provisioning
//! worker carries it out ([`Worker`]), so nothing is lost while the mail server
//! or DNS does not answer. A domain reaches the mail server only after its owner
//! has proven the ownership: otherwise mail from other customers to, say, a
//! large mail provider would be delivered to whoever claimed its name.

mod cloudflare;
mod manage;
mod name;
mod names;
mod programs;
mod second;
mod work;

pub use manage::{DomainFilter, NewDomain};
pub use name::{ReservedNames, normalize as normalize_name};
pub use names::{MailName, MailNameFilter, MailNames, Names};
pub use programs::RecommendedRecord;
pub use work::{Pace, Worker};

use resellermail_core::{Client, CustomerId, DomainId, Refusal};
use resellermail_dns::{Cloudflare, CloudflareError, RecordPurpose, RecordState, RecordType};
use resellermail_rbac::{Db, Identity, Permission, RbacError, ScopedTx, Tenant};
use resellermail_tenants::{SuspensionReason, TenantError};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

/// A claim without proof ends after this time.
const CLAIM_DAYS: i32 = 30;

#[derive(Debug, thiserror::Error)]
pub enum DomainError {
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    Forbidden(&'static str),
    #[error("{0}")]
    Conflict(&'static str),
    /// A limit, with an error code of its own.
    #[error(transparent)]
    Limit(#[from] Refusal),
    /// Closed for the move to another mail server.
    #[error("{0}")]
    Moving(String),
    #[error("{message}")]
    Invalid {
        field: &'static str,
        message: &'static str,
    },
    #[error(transparent)]
    Rbac(#[from] RbacError),
    #[error(transparent)]
    Cloudflare(#[from] CloudflareError),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("unexpected value in the database: {0}")]
    Data(&'static str),
    #[error(transparent)]
    Crypto(#[from] resellermail_crypto::CryptoError),
}

impl From<TenantError> for DomainError {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum DomainStatus {
    /// Waits for the proof of ownership.
    Pending,
    /// Proven; the mail server is being set up.
    Verified,
    /// On the mail server. Mail arrives once the DNS records are right.
    Active,
    /// Nobody can sign in or send, and mail to the domain is refused. Stored
    /// mail is kept.
    Suspended,
    /// Being removed from the mail server.
    Deleting,
}

impl DomainStatus {
    const ALL: [Self; 5] = [
        Self::Pending,
        Self::Verified,
        Self::Active,
        Self::Suspended,
        Self::Deleting,
    ];
    const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Verified => "verified",
            Self::Active => "active",
            Self::Suspended => "suspended",
            Self::Deleting => "deleting",
        }
    }
    fn parse(text: &str) -> Result<Self, DomainError> {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == text)
            .ok_or(DomainError::Data("domain status"))
    }
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Domain {
    pub id: Uuid,
    pub customer: Uuid,
    pub customer_name: String,
    /// International names in punycode.
    pub name: String,
    pub status: DomainStatus,
    /// Ownership is proven, but the name is already in use by another customer
    /// of the platform. Its operator has to decide.
    pub name_taken: bool,
    /// Ownership is proven, and the platform still has to find a place for the
    /// domain. Its owner has nothing to do.
    pub being_prepared: bool,
    /// Closed for up to an hour while it is moved to another server. Nobody can
    /// sign in, and all changes except suspending answer 409.
    pub moving: bool,
    pub suspension_reason: Option<SuspensionReason>,
    /// How many mailboxes it has, also deleted ones that still have their mail.
    pub mailboxes: i64,
    /// Whether all records for mail were right at the last check. Absent until
    /// there are any.
    pub dns_ok: Option<bool>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub verified_at: Option<OffsetDateTime>,
    /// Since when its mailboxes may send: SPF and DKIM were right once.
    #[serde(with = "time::serde::rfc3339::option")]
    pub sending_since: Option<OffsetDateTime>,
    /// When a claim without proof ends.
    #[serde(with = "time::serde::rfc3339::option")]
    pub expires_at: Option<OffsetDateTime>,
    /// Only for the platform.
    pub mail_node: Option<Uuid>,
    /// The mail server that an administrator chose before there was one. Only
    /// for the platform.
    pub wanted_mail_node: Option<Uuid>,
    /// Why the last step on the mail server failed; it is repeated. Only for
    /// the platform.
    pub last_error: Option<String>,
    /// Set for a second name of another domain: every address of that one exists here too.
    pub main_domain: Option<DomainLink>,
    /// Where mail goes that other customers of the platform send to the domain. Absent
    /// until it is on a mail server.
    pub mail_arrives: Option<MailArrives>,
    /// Who gets the mail to names that nobody has. A second domain follows its main one.
    pub catch_all: Option<CatchAll>,
    /// How many mailboxes only the mail server knows. Only for the platform.
    pub unknown_mailboxes: Option<i32>,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct DomainDetail {
    #[serde(flatten)]
    pub domain: Domain,
    /// What the owner has to publish: first the proof of ownership, then the
    /// records for mail.
    pub records: Vec<Record>,
    /// Records that help mail programs to find their servers. Nothing depends on them.
    pub recommended: Vec<RecommendedRecord>,
    /// Domains in which every address of this one exists as well.
    pub second_domains: Vec<DomainLink>,
    /// An import that is still being set up or copies old mail into this domain. Until it
    /// waits for the MX record, that record should not be changed.
    pub copying_import: Option<Uuid>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct DomainLink {
    pub id: Uuid,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum MailArrives {
    /// The MX record is right, missing or not known.
    Here,
    /// The MX record names another provider, and mail of other customers goes there too, as
    /// mail from everywhere does.
    Elsewhere,
    /// The MX record names another provider, but mail of other customers of the platform
    /// already arrives here. People who still read their old mailbox do not see it.
    Split,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct CatchAll {
    pub mailbox: Uuid,
    pub address: String,
    /// False while the mailbox is suspended or deleted: then unknown names are refused.
    pub works: bool,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = DomainRecord)]
pub struct Record {
    pub purpose: RecordPurpose,
    #[serde(rename = "type")]
    pub record_type: RecordType,
    pub name: String,
    pub value: String,
    /// Absent until the first check.
    pub state: Option<RecordState>,
    /// What is published instead.
    pub found: Vec<String>,
    /// To publish instead of `value`, because it keeps what is there already.
    pub suggestion: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub checked_at: Option<OffsetDateTime>,
    /// Since when DNS cannot be asked; `state` is older than that.
    #[serde(with = "time::serde::rfc3339::option")]
    pub failing_since: Option<OffsetDateTime>,
}

fn parse_purpose(text: &str) -> Result<RecordPurpose, DomainError> {
    RecordPurpose::parse(text).ok_or(DomainError::Data("record purpose"))
}

/// `last_error` of a proven domain for which no mail server had room.
const NO_SERVER: &str = "no_server";

/// What signed-in users can see and do.
#[derive(Clone)]
pub struct Domains {
    db: Db,
    cloudflare: Cloudflare,
    reserved: ReservedNames,
}

impl Domains {
    pub const fn new(db: Db, cloudflare: Cloudflare, reserved: ReservedNames) -> Self {
        Self {
            db,
            cloudflare,
            reserved,
        }
    }

    async fn begin(&self, actor: &Identity, needs: Permission) -> Result<ScopedTx, DomainError> {
        actor.require(needs)?;
        Ok(self.db.begin(actor.scope()).await?)
    }
}

/// Everything an audit entry of a user needs besides the action.
struct Entry<'a> {
    actor: &'a Identity,
    domain: DomainId,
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
                resource: ("domain", self.domain.as_uuid()),
                tenant: Tenant::Customer(CustomerId::from_uuid(self.customer)),
                client: Some(self.client),
                detail,
            },
        )
        .await
    }
}
