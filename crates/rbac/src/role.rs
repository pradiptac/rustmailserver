use resellermail_core::{CustomerId, ResellerId};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Declares an enum whose variants have a fixed text form in the database.
/// `tt`, because utoipa does not see the text of a `literal`.
macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $text:tt),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
        pub enum $name { $(#[serde(rename = $text)] $variant),+ }

        impl $name {
            pub const ALL: &[Self] = &[$(Self::$variant),+];
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }
            pub fn parse(text: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|v| v.as_str() == text)
            }
        }
    };
}

text_enum!(Role {
    SuperAdmin = "SUPER_ADMIN",
    SupportAgent = "SUPPORT_AGENT",
    MasterReseller = "MASTER_RESELLER",
    ResellerAdmin = "RESELLER_ADMIN",
    ResellerStaff = "RESELLER_STAFF",
    CustomerAdmin = "CUSTOMER_ADMIN",
    CustomerStaff = "CUSTOMER_STAFF",
});

text_enum!(Permission {
    UsersRead = "users:read",
    UsersManage = "users:manage",
    UsersSupport = "users:support",
    AuditRead = "audit:read",
    ResellersRead = "resellers:read",
    ResellersManage = "resellers:manage",
    CustomersRead = "customers:read",
    CustomersManage = "customers:manage",
    DomainsRead = "domains:read",
    DomainsManage = "domains:manage",
    MailboxesRead = "mailboxes:read",
    MailboxesManage = "mailboxes:manage",
    MailNodesRead = "mail-nodes:read",
    MailNodesManage = "mail-nodes:manage",
    MailQueueManage = "mail-queue:manage",
    MonitoringRead = "monitoring:read",
    BillingRead = "billing:read",
    BillingManage = "billing:manage",
    PlansManage = "plans:manage",
    WalletsManage = "wallets:manage",
    ApiKeysManage = "api-keys:manage",
    BrandingManage = "branding:manage",
    AbuseRead = "abuse:read",
    AbuseManage = "abuse:manage",
    SupportAccess = "support:access",
    BackupsRead = "backups:read",
    MailLogRead = "mail-log:read",
    PlansAssign = "plans:assign",
});

/// Where someone who only looks may use a permission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForSupport {
    /// Always. For what concerns no tenant.
    Always,
    /// Only inside the customer that was opened with a reason.
    Opened,
    Never,
}

text_enum!(TenantKind {
    Platform = "platform",
    Master = "master",
    Reseller = "reseller",
    Customer = "customer",
});

impl Permission {
    /// Whether an API key may have this. Users, other keys, money and the
    /// messages of other people need someone who is signed in.
    pub const fn for_api_keys(self) -> bool {
        match self {
            Self::AuditRead
            | Self::ResellersRead
            | Self::ResellersManage
            | Self::CustomersRead
            | Self::CustomersManage
            | Self::DomainsRead
            | Self::DomainsManage
            | Self::MailboxesRead
            | Self::MailboxesManage
            | Self::MailNodesRead
            | Self::AbuseRead
            | Self::BillingRead
            // For the portal that sells. Needs networks, see `resellermail_auth::keys`.
            | Self::PlansAssign => true,
            Self::UsersRead
            | Self::UsersManage
            | Self::UsersSupport
            | Self::MailNodesManage
            | Self::MailQueueManage
            // A stolen key must not end the block of a stolen mailbox.
            | Self::AbuseManage
            | Self::MonitoringRead
            | Self::BillingManage
            | Self::PlansManage
            | Self::WalletsManage
            | Self::ApiKeysManage
            // Also names the address in emails to customers.
            | Self::BrandingManage
            | Self::SupportAccess
            // Who writes to whom is asked by a person, whose name then stands in the audit log.
            | Self::MailLogRead
            | Self::BackupsRead => false,
        }
    }

    /// Never anything that changes or shows a secret. A new permission has to be
    /// decided here.
    pub const fn for_support(self) -> ForSupport {
        match self {
            Self::MailNodesRead | Self::MonitoringRead | Self::SupportAccess => ForSupport::Always,
            Self::UsersRead
            | Self::AuditRead
            | Self::CustomersRead
            | Self::DomainsRead
            | Self::MailboxesRead
            | Self::MailLogRead
            | Self::BillingRead => ForSupport::Opened,
            Self::ResellersRead
            | Self::ResellersManage
            | Self::UsersManage
            | Self::UsersSupport
            | Self::CustomersManage
            | Self::DomainsManage
            | Self::MailboxesManage
            | Self::MailNodesManage
            | Self::MailQueueManage
            | Self::BillingManage
            | Self::PlansManage
            | Self::PlansAssign
            | Self::WalletsManage
            | Self::ApiKeysManage
            | Self::BrandingManage
            // Cases name what a reseller found out. The state of a mailbox says enough.
            | Self::AbuseRead
            | Self::AbuseManage
            | Self::BackupsRead => ForSupport::Never,
        }
    }

    /// Whether an administrator may give this to a single person with `role`,
    /// on top of what the role includes.
    pub const fn grantable(self, role: Role, tenant: TenantKind) -> bool {
        match (role, tenant) {
            (Role::ResellerStaff, TenantKind::Master) => matches!(
                self,
                Self::ResellersManage
                    | Self::CustomersManage
                    | Self::DomainsManage
                    | Self::MailboxesManage
                    | Self::UsersManage
                    | Self::UsersSupport
                    | Self::AuditRead
                    | Self::BillingRead
                    | Self::BillingManage
                    | Self::BrandingManage
                    | Self::AbuseRead
                    | Self::AbuseManage
                    | Self::MailLogRead
            ),
            (Role::ResellerStaff, TenantKind::Reseller) => matches!(
                self,
                Self::CustomersManage
                    | Self::DomainsManage
                    | Self::MailboxesManage
                    | Self::UsersManage
                    | Self::UsersSupport
                    | Self::AuditRead
                    | Self::BillingRead
                    | Self::BillingManage
                    | Self::BrandingManage
                    | Self::AbuseRead
                    | Self::AbuseManage
                    | Self::MailLogRead
            ),
            (Role::CustomerStaff, TenantKind::Customer) => matches!(
                self,
                Self::MailboxesRead | Self::MailboxesManage | Self::BillingRead | Self::MailLogRead
            ),
            _ => false,
        }
    }
}

impl Role {
    /// Higher ranks manage lower ones.
    pub const fn rank(self) -> i16 {
        match self {
            Self::SuperAdmin => 100,
            Self::SupportAgent => 90,
            Self::MasterReseller => 80,
            Self::ResellerAdmin => 70,
            Self::ResellerStaff => 60,
            Self::CustomerAdmin => 50,
            Self::CustomerStaff => 40,
        }
    }

    /// Staff get their rights from an administrator and never manage each other.
    pub const fn is_staff(self) -> bool {
        matches!(self, Self::ResellerStaff | Self::CustomerStaff)
    }

    pub const fn mfa_required(self) -> bool {
        matches!(
            self,
            Self::SuperAdmin | Self::SupportAgent | Self::MasterReseller
        )
    }

    /// Whether a user of this kind of tenant may hold the role.
    pub const fn fits(self, tenant: TenantKind) -> bool {
        matches!(
            (self, tenant),
            (Self::SuperAdmin | Self::SupportAgent, TenantKind::Platform)
                | (Self::MasterReseller, TenantKind::Master)
                | (Self::ResellerAdmin, TenantKind::Reseller)
                | (
                    Self::ResellerStaff,
                    TenantKind::Master | TenantKind::Reseller
                )
                | (
                    Self::CustomerAdmin | Self::CustomerStaff,
                    TenantKind::Customer
                )
        )
    }
}

/// The one tenant a user or resource belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tenant {
    Platform,
    Master(ResellerId),
    Reseller(ResellerId),
    Customer(CustomerId),
}

impl Tenant {
    pub const fn kind(self) -> TenantKind {
        match self {
            Self::Platform => TenantKind::Platform,
            Self::Master(_) => TenantKind::Master,
            Self::Reseller(_) => TenantKind::Reseller,
            Self::Customer(_) => TenantKind::Customer,
        }
    }

    pub fn reseller_id(self) -> Option<uuid::Uuid> {
        match self {
            Self::Master(id) | Self::Reseller(id) => Some(id.as_uuid()),
            Self::Platform | Self::Customer(_) => None,
        }
    }

    pub fn customer_id(self) -> Option<uuid::Uuid> {
        match self {
            Self::Customer(id) => Some(id.as_uuid()),
            _ => None,
        }
    }

    /// Itself, as the thing that an entry in the audit log is about.
    pub fn as_resource(self) -> (&'static str, uuid::Uuid) {
        match self {
            Self::Platform => ("platform", uuid::Uuid::nil()),
            Self::Master(id) | Self::Reseller(id) => ("reseller", id.as_uuid()),
            Self::Customer(id) => ("customer", id.as_uuid()),
        }
    }

    /// Rebuilds a tenant from the columns `tenant_kind, reseller_id, customer_id`.
    pub fn from_columns(
        kind: &str,
        reseller_id: Option<uuid::Uuid>,
        customer_id: Option<uuid::Uuid>,
    ) -> Option<Self> {
        match (TenantKind::parse(kind)?, reseller_id, customer_id) {
            (TenantKind::Platform, None, None) => Some(Self::Platform),
            (TenantKind::Master, Some(id), None) => Some(Self::Master(ResellerId::from_uuid(id))),
            (TenantKind::Reseller, Some(id), None) => {
                Some(Self::Reseller(ResellerId::from_uuid(id)))
            }
            (TenantKind::Customer, None, Some(id)) => {
                Some(Self::Customer(CustomerId::from_uuid(id)))
            }
            _ => None,
        }
    }
}
