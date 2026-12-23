use std::collections::BTreeMap;

use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    AccountAccess, AccountAlias, AccountUsage, CreateAccountRequest, CreateDomainRequest,
    CreateForwarderRequest, DnsRecord, EngineAccount, EngineAccountId, EngineDomain,
    EngineDomainId, EngineForwarder, EngineForwarderId, MailEngine, MailError, Provisioned,
    SuspensionLevel, UpdateAccountRequest,
    client::{JmapClient, ignore_missing},
    dns,
};

const ACCOUNT_PROPERTIES: [&str; 8] = [
    "emailAddress",
    "description",
    "quotas",
    "usedDiskQuota",
    "aliases",
    "permissions",
    "credentials",
    "domainId",
];

const AUTHENTICATE: &str = "authenticate";
const EMAIL_SEND: &str = "emailSend";
const EMAIL_RECEIVE: &str = "emailReceive";

pub struct StalwartEngine {
    client: JmapClient,
}

#[derive(Deserialize)]
struct RawDomain {
    id: String,
    name: String,
    enable: bool,
    description: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawAccount {
    id: String,
    email_address: String,
    description: Option<String>,
    #[serde(default)]
    quotas: BTreeMap<String, u64>,
    #[serde(default)]
    used_disk_quota: u64,
    // Stalwart encodes lists as objects keyed by position.
    #[serde(default)]
    aliases: BTreeMap<String, RawAlias>,
    permissions: Permissions,
    #[serde(default)]
    credentials: BTreeMap<String, RawCredential>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct RawAlias {
    name: String,
    domain_id: String,
    enable: bool,
}

#[derive(Deserialize)]
struct RawCredential {
    #[serde(rename = "@type")]
    kind: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawForwarder {
    id: String,
    email_address: String,
    description: Option<String>,
    recipients: BTreeMap<String, bool>,
}

impl From<RawForwarder> for EngineForwarder {
    fn from(raw: RawForwarder) -> Self {
        Self {
            id: EngineForwarderId(raw.id),
            address: raw.email_address,
            destinations: raw.recipients.into_keys().collect(),
        }
    }
}

type PermissionSet = BTreeMap<String, bool>;

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "@type")]
enum Permissions {
    Inherit,
    #[serde(rename_all = "camelCase")]
    Merge {
        #[serde(default)]
        enabled_permissions: PermissionSet,
        #[serde(default)]
        disabled_permissions: PermissionSet,
    },
    #[serde(rename_all = "camelCase")]
    Replace {
        #[serde(default)]
        enabled_permissions: PermissionSet,
        #[serde(default)]
        disabled_permissions: PermissionSet,
    },
}

impl Permissions {
    fn access(&self) -> AccountAccess {
        let (Self::Merge {
            disabled_permissions: disabled,
            ..
        }
        | Self::Replace {
            disabled_permissions: disabled,
            ..
        }) = self
        else {
            return AccountAccess::Active;
        };
        if !disabled.contains_key(AUTHENTICATE) {
            AccountAccess::Active
        } else if disabled.contains_key(EMAIL_RECEIVE) {
            AccountAccess::Suspended(SuspensionLevel::FullyBlocked)
        } else {
            AccountAccess::Suspended(SuspensionLevel::AccessBlocked)
        }
    }

    /// Changes only the three permissions that express suspension and keeps
    /// any other customisation of the account.
    fn with_access(self, access: AccountAccess) -> Self {
        let blocked: &[&str] = match access {
            AccountAccess::Active => &[],
            AccountAccess::Suspended(SuspensionLevel::AccessBlocked) => &[AUTHENTICATE, EMAIL_SEND],
            AccountAccess::Suspended(SuspensionLevel::FullyBlocked) => {
                &[AUTHENTICATE, EMAIL_SEND, EMAIL_RECEIVE]
            }
        };
        let apply = |mut disabled: PermissionSet| {
            for permission in [AUTHENTICATE, EMAIL_SEND, EMAIL_RECEIVE] {
                disabled.remove(permission);
            }
            disabled.extend(blocked.iter().map(|p| ((*p).to_owned(), true)));
            disabled
        };
        let (enabled_permissions, disabled) = match self {
            Self::Replace {
                enabled_permissions,
                disabled_permissions,
            } => {
                return Self::Replace {
                    enabled_permissions,
                    disabled_permissions: apply(disabled_permissions),
                };
            }
            Self::Inherit => Default::default(),
            Self::Merge {
                enabled_permissions,
                disabled_permissions,
            } => (enabled_permissions, disabled_permissions),
        };
        let disabled_permissions = apply(disabled);
        if enabled_permissions.is_empty() && disabled_permissions.is_empty() {
            Self::Inherit
        } else {
            Self::Merge {
                enabled_permissions,
                disabled_permissions,
            }
        }
    }
}

impl From<RawDomain> for EngineDomain {
    fn from(raw: RawDomain) -> Self {
        Self {
            owner_ref: raw
                .description
                .as_deref()
                .and_then(|text| text.strip_prefix(OWNER_MARKER)?.parse().ok()),
            id: EngineDomainId(raw.id),
            name: raw.name,
            enabled: raw.enable,
        }
    }
}

impl From<RawAccount> for EngineAccount {
    fn from(raw: RawAccount) -> Self {
        Self {
            usage: raw.usage(),
            access: raw.permissions.access(),
            id: EngineAccountId(raw.id),
            address: raw.email_address,
            display_name: raw.description,
            aliases: raw
                .aliases
                .into_values()
                .filter(|alias| alias.enable)
                .map(|alias| AccountAlias {
                    local_part: alias.name,
                    domain_id: EngineDomainId(alias.domain_id),
                })
                .collect(),
        }
    }
}

impl RawAccount {
    fn usage(&self) -> AccountUsage {
        AccountUsage {
            used_bytes: self.used_disk_quota,
            quota_bytes: self.quotas.get("maxDiskQuota").copied(),
        }
    }
}

fn invalid(property: &str, message: &str) -> MailError {
    MailError::InvalidInput {
        message: message.to_owned(),
        properties: vec![property.to_owned()],
    }
}

/// Queries match names exactly, so names must be in the server's form.
fn normalize_domain(name: &str) -> Result<String, MailError> {
    let name = name.trim().trim_end_matches('.').to_ascii_lowercase();
    if name.is_empty() || !name.is_ascii() {
        return Err(invalid(
            "name",
            "domain must be non-empty ASCII; convert international names to punycode first",
        ));
    }
    Ok(name)
}

fn normalize_local_part(name: &str) -> Result<String, MailError> {
    let name = name.trim().to_lowercase();
    if name.is_empty() || name.contains('@') {
        return Err(invalid("name", "expected the part of the address before @"));
    }
    Ok(name)
}

fn check_quota(quota_bytes: u64) -> Result<u64, MailError> {
    // Whether the server reads 0 as "unlimited" is not documented; refuse it.
    if quota_bytes == 0 {
        return Err(invalid("quotas", "quota must be positive"));
    }
    Ok(quota_bytes)
}

const OWNER_MARKER: &str = "resellermail:";

fn owner_marker(owner_ref: Uuid) -> String {
    format!("{OWNER_MARKER}{owner_ref}")
}

/// Stalwart encodes sets as objects whose values are `true`.
fn destination_set(destinations: &[String]) -> Result<BTreeMap<String, bool>, MailError> {
    let refused = || {
        invalid(
            "recipients",
            "expected at least one address like name@domain",
        )
    };
    if destinations.is_empty() {
        return Err(refused());
    }
    destinations
        .iter()
        .map(|address| {
            let address = address.trim().to_lowercase();
            let valid = address.split_once('@').is_some_and(|(local, domain)| {
                !local.is_empty() && !domain.is_empty() && !domain.contains('@')
            }) && !address.contains(|c: char| c.is_whitespace() || c.is_control());
            if valid {
                Ok((address, true))
            } else {
                Err(refused())
            }
        })
        .collect()
}

impl StalwartEngine {
    /// `ca_certificate` is an extra trusted CA in PEM format.
    pub fn new(
        base_url: &str,
        api_key: SecretString,
        ca_certificate: Option<&[u8]>,
    ) -> Result<Self, MailError> {
        Ok(Self {
            client: JmapClient::new(base_url, api_key, ca_certificate)?,
        })
    }

    async fn lookup_domain(&self, name: &str) -> Result<Option<RawDomain>, MailError> {
        let ids = self
            .client
            .query("Domain", json!({"name": name}), 1)
            .await?;
        match ids.first() {
            Some(id) => self
                .client
                .get("Domain", id, &["name", "enable", "description"])
                .await
                .map(Some),
            None => Ok(None),
        }
    }

    async fn lookup_account(
        &self,
        domain_id: &str,
        local_part: &str,
    ) -> Result<Option<RawAccount>, MailError> {
        let filter = json!({"name": local_part, "domainId": domain_id});
        match self.client.query("Account", filter, 1).await?.first() {
            Some(id) => self.raw_account(id).await.map(Some),
            None => Ok(None),
        }
    }

    async fn raw_forwarder(&self, id: &str) -> Result<RawForwarder, MailError> {
        self.client
            .get(
                "MailingList",
                id,
                &["emailAddress", "description", "recipients"],
            )
            .await
    }

    async fn raw_account(&self, id: &str) -> Result<RawAccount, MailError> {
        self.client.get("Account", id, &ACCOUNT_PROPERTIES).await
    }

    async fn set_access(
        &self,
        id: &EngineAccountId,
        access: AccountAccess,
    ) -> Result<(), MailError> {
        let current = self.raw_account(&id.0).await?.permissions;
        let wanted = current.clone().with_access(access);
        if wanted == current {
            return Ok(());
        }
        self.client
            .update("Account", &id.0, json!({"permissions": wanted}))
            .await
    }
}

/// Whether a failed create may still have happened: either no answer came
/// back, or an object of that name turned up in the meantime.
fn may_exist(error: &MailError) -> bool {
    matches!(error, MailError::Unavailable(_) | MailError::Conflict(_))
}

fn adopt_domain(existing: RawDomain, marker: &str) -> Result<Provisioned<EngineDomain>, MailError> {
    if existing.description.as_deref() != Some(marker) {
        return Err(MailError::Conflict(format!(
            "domain {} belongs to another owner",
            existing.name
        )));
    }
    Ok(Provisioned {
        value: existing.into(),
        created: false,
    })
}

fn adopt_account(
    existing: RawAccount,
    request: &CreateAccountRequest,
) -> Result<Provisioned<EngineAccount>, MailError> {
    if existing.usage().quota_bytes != Some(request.quota_bytes)
        || existing.description != request.display_name
    {
        return Err(MailError::Conflict(format!(
            "account {} exists with different settings",
            existing.email_address
        )));
    }
    Ok(Provisioned {
        value: existing.into(),
        created: false,
    })
}

#[async_trait::async_trait]
impl MailEngine for StalwartEngine {
    async fn health(&self) -> Result<(), MailError> {
        self.client.query("Domain", json!({}), 1).await.map(drop)
    }

    async fn create_domain(
        &self,
        request: CreateDomainRequest,
    ) -> Result<Provisioned<EngineDomain>, MailError> {
        let name = normalize_domain(&request.name)?;
        let marker = owner_marker(request.owner_ref);
        if let Some(existing) = self.lookup_domain(&name).await? {
            return adopt_domain(existing, &marker);
        }
        // Stalwart would otherwise default to the same values; they are stated
        // because DNS publication and certificates are handled by the platform.
        let value = json!({
            "name": name,
            "description": marker,
            "certificateManagement": {"@type": "Manual"},
            "dnsManagement": {"@type": "Manual"},
        });
        match self.client.create("Domain", value).await {
            Ok(id) => Ok(Provisioned {
                value: EngineDomain {
                    id: EngineDomainId(id),
                    name,
                    enabled: true,
                    owner_ref: Some(request.owner_ref),
                },
                created: true,
            }),
            Err(error) if may_exist(&error) => match self.lookup_domain(&name).await {
                Ok(Some(existing)) => adopt_domain(existing, &marker),
                _ => Err(error),
            },
            Err(error) => Err(error),
        }
    }

    async fn find_domain(&self, name: &str) -> Result<Option<EngineDomain>, MailError> {
        let name = normalize_domain(name)?;
        Ok(self.lookup_domain(&name).await?.map(Into::into))
    }

    async fn get_domain_dns_records(
        &self,
        id: &EngineDomainId,
    ) -> Result<Vec<DnsRecord>, MailError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Zone {
            dns_zone_file: String,
        }
        let zone: Zone = self.client.get("Domain", &id.0, &["dnsZoneFile"]).await?;
        dns::parse_zone(&zone.dns_zone_file)
    }

    async fn set_domain_enabled(
        &self,
        id: &EngineDomainId,
        enabled: bool,
    ) -> Result<(), MailError> {
        self.client
            .update("Domain", &id.0, json!({"enable": enabled}))
            .await
    }

    async fn delete_domain(&self, id: &EngineDomainId) -> Result<(), MailError> {
        // The refusal names what is left. Everything but DKIM keys belongs to
        // the customer, and nothing has been changed yet.
        match self.client.try_destroy("Domain", &id.0).await? {
            Ok(()) => return Ok(()),
            Err(refused)
                if refused.kind == "objectIsLinked"
                    && refused
                        .linked_objects
                        .iter()
                        .all(|linked| linked.object == "DkimSignature") => {}
            Err(refused) => return ignore_missing(Err((*refused).into())),
        }
        let filter = json!({"domainId": id.0});
        // Stops the server from generating new keys while the old ones go.
        match self
            .client
            .update(
                "Domain",
                &id.0,
                json!({"dkimManagement": {"@type": "Manual"}}),
            )
            .await
        {
            Err(MailError::NotFound) => return Ok(()),
            result => result?,
        }
        for key in self.client.query("DkimSignature", filter, 100).await? {
            ignore_missing(self.client.destroy("DkimSignature", &key).await)?;
        }
        ignore_missing(self.client.destroy("Domain", &id.0).await)
    }

    async fn create_account(
        &self,
        request: CreateAccountRequest,
    ) -> Result<Provisioned<EngineAccount>, MailError> {
        let local_part = normalize_local_part(&request.local_part)?;
        check_quota(request.quota_bytes)?;
        let domain_id = request.domain_id.0.as_str();
        if let Some(existing) = self.lookup_account(domain_id, &local_part).await? {
            return adopt_account(existing, &request);
        }
        let value = json!({
            "@type": "User",
            "name": local_part,
            "domainId": domain_id,
            "description": request.display_name,
            "roles": {"@type": "User"},
            "permissions": {"@type": "Inherit"},
            "quotas": {"maxDiskQuota": request.quota_bytes},
            "credentials": {
                "0": {"@type": "Password", "secret": request.password.expose_secret()}
            },
        });
        match self.client.create("Account", value).await {
            Ok(id) => Ok(Provisioned {
                value: self.raw_account(&id).await?.into(),
                created: true,
            }),
            Err(error) if may_exist(&error) => {
                match self.lookup_account(domain_id, &local_part).await {
                    Ok(Some(existing)) => adopt_account(existing, &request),
                    _ => Err(error),
                }
            }
            Err(error) => Err(error),
        }
    }

    async fn get_account(&self, id: &EngineAccountId) -> Result<EngineAccount, MailError> {
        self.raw_account(&id.0).await.map(Into::into)
    }

    async fn update_account(
        &self,
        id: &EngineAccountId,
        request: UpdateAccountRequest,
    ) -> Result<(), MailError> {
        let mut patch = serde_json::Map::new();
        if let Some(display_name) = request.display_name {
            patch.insert("description".into(), display_name.into());
        }
        if let Some(quota) = request.quota_bytes {
            patch.insert("quotas/maxDiskQuota".into(), check_quota(quota)?.into());
        }
        if patch.is_empty() {
            return Ok(());
        }
        self.client
            .update("Account", &id.0, Value::Object(patch))
            .await
    }

    async fn set_aliases(
        &self,
        id: &EngineAccountId,
        aliases: &[AccountAlias],
    ) -> Result<(), MailError> {
        let aliases = aliases
            .iter()
            .enumerate()
            .map(|(index, alias)| {
                let raw = RawAlias {
                    name: normalize_local_part(&alias.local_part)?,
                    domain_id: alias.domain_id.0.clone(),
                    enable: true,
                };
                Ok((index.to_string(), raw))
            })
            .collect::<Result<BTreeMap<_, _>, MailError>>()?;
        self.client
            .update("Account", &id.0, json!({"aliases": aliases}))
            .await
    }

    async fn reset_password(
        &self,
        id: &EngineAccountId,
        password: &SecretString,
    ) -> Result<(), MailError> {
        // App passwords share this list, so find the slot of the real password.
        let account = self.raw_account(&id.0).await?;
        let slot = account
            .credentials
            .iter()
            .find(|(_, credential)| credential.kind == "Password")
            .map(|(slot, _)| slot)
            .ok_or_else(|| MailError::Conflict("account has no password credential".into()))?;
        let mut patch = serde_json::Map::new();
        patch.insert(
            format!("credentials/{slot}/secret"),
            password.expose_secret().into(),
        );
        self.client
            .update("Account", &id.0, Value::Object(patch))
            .await
    }

    async fn get_account_usage(&self, id: &EngineAccountId) -> Result<AccountUsage, MailError> {
        Ok(self.raw_account(&id.0).await?.usage())
    }

    async fn suspend_account(
        &self,
        id: &EngineAccountId,
        level: SuspensionLevel,
    ) -> Result<(), MailError> {
        self.set_access(id, AccountAccess::Suspended(level)).await
    }

    async fn restore_account(&self, id: &EngineAccountId) -> Result<(), MailError> {
        self.set_access(id, AccountAccess::Active).await
    }

    async fn delete_account(&self, id: &EngineAccountId) -> Result<(), MailError> {
        ignore_missing(self.client.destroy("Account", &id.0).await)
    }

    async fn create_forwarder(
        &self,
        request: CreateForwarderRequest,
    ) -> Result<Provisioned<EngineForwarder>, MailError> {
        let marker = owner_marker(request.owner_ref);
        let value = json!({
            "name": normalize_local_part(&request.local_part)?,
            "domainId": request.domain_id.0,
            "description": marker,
            "recipients": destination_set(&request.destinations)?,
        });
        // Addresses cannot be searched for exactly, but a refusal names the
        // object that has the address.
        let (id, created) = match self.client.try_create("MailingList", value).await? {
            Ok(id) => (id, true),
            Err(refused) => match &refused.object_id {
                Some(existing)
                    if refused.kind == "primaryKeyViolation"
                        && existing.object == "MailingList" =>
                {
                    (existing.id.clone(), false)
                }
                _ => return Err((*refused).into()),
            },
        };
        let forwarder = self.raw_forwarder(&id).await?;
        if forwarder.description.as_deref() != Some(&marker) {
            return Err(MailError::Conflict(format!(
                "address {} belongs to another owner",
                forwarder.email_address
            )));
        }
        Ok(Provisioned {
            value: forwarder.into(),
            created,
        })
    }

    async fn get_forwarder(&self, id: &EngineForwarderId) -> Result<EngineForwarder, MailError> {
        self.raw_forwarder(&id.0).await.map(Into::into)
    }

    async fn set_forwarder_destinations(
        &self,
        id: &EngineForwarderId,
        destinations: &[String],
    ) -> Result<(), MailError> {
        let recipients = destination_set(destinations)?;
        self.client
            .update("MailingList", &id.0, json!({"recipients": recipients}))
            .await
    }

    async fn delete_forwarder(&self, id: &EngineForwarderId) -> Result<(), MailError> {
        ignore_missing(self.client.destroy("MailingList", &id.0).await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACCESS: AccountAccess = AccountAccess::Suspended(SuspensionLevel::AccessBlocked);
    const FULL: AccountAccess = AccountAccess::Suspended(SuspensionLevel::FullyBlocked);

    #[test]
    fn suspension_round_trips_to_inherit() {
        for level in [ACCESS, FULL] {
            let suspended = Permissions::Inherit.with_access(level);
            assert_eq!(suspended.access(), level);
            assert_eq!(
                suspended.with_access(AccountAccess::Active),
                Permissions::Inherit
            );
        }
    }

    #[test]
    fn lowering_the_level_allows_receiving_again() {
        let permissions = Permissions::Inherit.with_access(FULL).with_access(ACCESS);
        assert_eq!(permissions.access(), ACCESS);
    }

    #[test]
    fn suspension_keeps_unrelated_permissions() {
        let custom = Permissions::Merge {
            enabled_permissions: PermissionSet::new(),
            disabled_permissions: [("pop3Authenticate".to_owned(), true)].into(),
        };
        let restored = custom
            .clone()
            .with_access(FULL)
            .with_access(AccountAccess::Active);
        assert_eq!(restored, custom);
    }

    #[test]
    fn permissions_use_the_wire_format() {
        assert_eq!(
            serde_json::to_value(Permissions::Inherit.with_access(ACCESS)).unwrap(),
            json!({
                "@type": "Merge",
                "enabledPermissions": {},
                "disabledPermissions": {"authenticate": true, "emailSend": true}
            })
        );
    }

    #[test]
    fn names_are_normalized() {
        assert_eq!(normalize_domain(" Example.TEST. ").unwrap(), "example.test");
        assert!(normalize_domain("münchen.test").is_err());
        assert!(normalize_local_part("a@b").is_err());
    }
}
