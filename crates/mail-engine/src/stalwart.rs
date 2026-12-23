use std::collections::{BTreeMap, BTreeSet};

use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    AccountAccess, AccountRef, AccountSettings, AccountState, CreateAccountRequest,
    CreateDomainRequest, DnsRecord, EngineDomain, EngineDomainId, EngineForwarderId,
    ForwarderRequest, MailEngine, MailError, Provisioned,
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
/// The server returns at most this many objects at a time.
const PAGE: usize = 200;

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
    domain_id: String,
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
    email_address: String,
    description: Option<String>,
    recipients: BTreeMap<String, bool>,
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
    /// Changes only the three permissions that express access and keeps any
    /// other customisation of the account.
    fn with_access(self, access: AccountAccess) -> Self {
        let blocked: &[&str] = match access {
            AccountAccess::Full => &[],
            AccountAccess::NoSending => &[EMAIL_SEND],
            AccountAccess::Blocked => &[AUTHENTICATE, EMAIL_SEND],
            AccountAccess::Refused => &[AUTHENTICATE, EMAIL_SEND, EMAIL_RECEIVE],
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

impl From<RawAccount> for AccountRef {
    fn from(raw: RawAccount) -> Self {
        Self {
            id: raw.id,
            address: raw.email_address,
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

    /// The account, if the ID still belongs to this address.
    async fn own_account(&self, account: &AccountRef) -> Result<RawAccount, MailError> {
        let found = self.raw_account(&account.id).await?;
        if found.email_address == account.address {
            Ok(found)
        } else {
            Err(MailError::NotFound)
        }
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

fn adopt_account(existing: RawAccount, marker: &str) -> Result<Provisioned<AccountRef>, MailError> {
    if existing.description.as_deref() != Some(marker) {
        return Err(MailError::Conflict(format!(
            "account {} belongs to another owner",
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
    ) -> Result<Provisioned<AccountRef>, MailError> {
        let local_part = normalize_local_part(&request.local_part)?;
        let quota = check_quota(request.quota_bytes)?;
        let marker = owner_marker(request.owner_ref);
        let domain_id = request.domain_id.0.as_str();
        if let Some(existing) = self.lookup_account(domain_id, &local_part).await? {
            return adopt_account(existing, &marker);
        }
        let value = json!({
            "@type": "User",
            "name": local_part,
            "domainId": domain_id,
            "description": marker,
            "roles": {"@type": "User"},
            "permissions": Permissions::Inherit.with_access(AccountAccess::Refused),
            "quotas": {"maxDiskQuota": quota},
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
                    Ok(Some(existing)) => adopt_account(existing, &marker),
                    _ => Err(error),
                }
            }
            Err(error) => Err(error),
        }
    }

    async fn find_new_account(
        &self,
        domain_id: &EngineDomainId,
        local_part: &str,
        owner_ref: Uuid,
    ) -> Result<Option<AccountRef>, MailError> {
        let local_part = normalize_local_part(local_part)?;
        let found = self.lookup_account(&domain_id.0, &local_part).await?;
        let marker = owner_marker(owner_ref);
        Ok(found
            .filter(|account| account.description.as_ref() == Some(&marker))
            .map(Into::into))
    }

    async fn configure_account(
        &self,
        account: &AccountRef,
        settings: &AccountSettings,
    ) -> Result<AccountState, MailError> {
        let quota = check_quota(settings.quota_bytes)?;
        let current = self.own_account(account).await?;
        let mut state = AccountState {
            used_bytes: current.used_disk_quota,
            changed: false,
        };
        let permissions = current.permissions.clone().with_access(settings.access);
        if permissions != current.permissions {
            let patch = json!({"permissions": permissions});
            self.client.update("Account", &account.id, patch).await?;
            state.changed = true;
        }

        let mut patch = serde_json::Map::new();
        if current.description != settings.display_name {
            patch.insert("description".into(), json!(settings.display_name));
        }
        if current.quotas.get("maxDiskQuota") != Some(&quota) {
            patch.insert("quotas/maxDiskQuota".into(), quota.into());
        }
        let wanted: BTreeSet<String> = settings
            .aliases
            .iter()
            .map(|name| normalize_local_part(name))
            .collect::<Result<_, _>>()?;
        let same_domain = |alias: &RawAlias| alias.enable && alias.domain_id == current.domain_id;
        let existing: BTreeSet<String> = current
            .aliases
            .values()
            .map(|alias| alias.name.clone())
            .collect();
        let list = |names: Vec<&String>| {
            let aliases: BTreeMap<String, RawAlias> = names
                .into_iter()
                .enumerate()
                .map(|(index, name)| {
                    let alias = RawAlias {
                        name: name.clone(),
                        domain_id: current.domain_id.clone(),
                        enable: true,
                    };
                    (index.to_string(), alias)
                })
                .collect();
            json!(aliases)
        };
        if existing != wanted || !current.aliases.values().all(same_domain) {
            patch.insert("aliases".into(), list(wanted.iter().collect()));
        }
        if !patch.is_empty() {
            let patch = Value::Object(patch);
            let result = self.client.update("Account", &account.id, patch).await;
            if matches!(result, Err(MailError::Conflict(_))) && !existing.is_subset(&wanted) {
                // Another account still has a new alias, and perhaps waits for
                // one of the old ones here.
                let kept = existing.intersection(&wanted).collect();
                let patch = json!({"aliases": list(kept)});
                self.client.update("Account", &account.id, patch).await?;
            }
            result?;
            state.changed = true;
        }
        Ok(state)
    }

    async fn set_password(
        &self,
        account: &AccountRef,
        password: &SecretString,
    ) -> Result<(), MailError> {
        // App passwords and API keys are in the same list. The owner of the
        // mailbox can create them, and so can whoever knew the old password:
        // they go with it.
        let current = self.own_account(account).await?;
        let slot = current
            .credentials
            .iter()
            .find(|(_, credential)| credential.kind == "Password")
            .map(|(slot, _)| slot)
            .ok_or_else(|| MailError::Conflict("account has no password credential".into()))?;
        let mut patch: serde_json::Map<String, Value> = current
            .credentials
            .keys()
            .filter(|other| *other != slot)
            .map(|other| (format!("credentials/{other}"), Value::Null))
            .collect();
        patch.insert(
            format!("credentials/{slot}/secret"),
            password.expose_secret().into(),
        );
        self.client
            .update("Account", &account.id, Value::Object(patch))
            .await
    }

    async fn delete_account(&self, account: &AccountRef) -> Result<(), MailError> {
        match self.own_account(account).await {
            Ok(_) => ignore_missing(self.client.destroy("Account", &account.id).await),
            result => ignore_missing(result.map(drop)),
        }
    }

    async fn list_accounts(&self, domain_id: &EngineDomainId) -> Result<Vec<String>, MailError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Address {
            email_address: String,
        }
        let filter = json!({"domainId": domain_id.0});
        let ids = self.client.query_all("Account", filter, PAGE).await?;
        let mut addresses = Vec::with_capacity(ids.len());
        for ids in ids.chunks(PAGE) {
            let found: Vec<Address> = self
                .client
                .get_many("Account", ids, &["emailAddress"])
                .await?;
            addresses.extend(found.into_iter().map(|account| account.email_address));
        }
        Ok(addresses)
    }

    async fn provide_forwarder(
        &self,
        request: ForwarderRequest,
    ) -> Result<EngineForwarderId, MailError> {
        let marker = owner_marker(request.owner_ref);
        let recipients = destination_set(&request.destinations)?;
        let value = json!({
            "name": normalize_local_part(&request.local_part)?,
            "domainId": request.domain_id.0,
            "description": marker,
            "recipients": recipients,
        });
        // Addresses cannot be searched for exactly, but a refusal names the
        // object that has the address.
        let refused = match self.client.try_create("MailingList", value).await? {
            Ok(id) => return Ok(EngineForwarderId(id)),
            Err(refused) => refused,
        };
        let id = match &refused.object_id {
            Some(existing)
                if refused.kind == "primaryKeyViolation" && existing.object == "MailingList" =>
            {
                existing.id.clone()
            }
            _ => return Err((*refused).into()),
        };
        let existing = self.raw_forwarder(&id).await?;
        if existing.description.as_deref() != Some(&marker) {
            return Err(MailError::Conflict(format!(
                "address {} belongs to another owner",
                existing.email_address
            )));
        }
        if existing.recipients != recipients {
            let patch = json!({"recipients": recipients});
            self.client.update("MailingList", &id, patch).await?;
        }
        Ok(EngineForwarderId(id))
    }

    async fn delete_forwarder(
        &self,
        id: &EngineForwarderId,
        owner_ref: Uuid,
    ) -> Result<(), MailError> {
        match self.raw_forwarder(&id.0).await {
            Ok(found) if found.description == Some(owner_marker(owner_ref)) => {
                ignore_missing(self.client.destroy("MailingList", &id.0).await)
            }
            result => ignore_missing(result.map(drop)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use AccountAccess::{Blocked, Full, NoSending, Refused};

    fn blocked(permissions: &Permissions) -> Vec<&str> {
        match permissions {
            Permissions::Inherit => Vec::new(),
            Permissions::Merge {
                disabled_permissions,
                ..
            }
            | Permissions::Replace {
                disabled_permissions,
                ..
            } => disabled_permissions.keys().map(String::as_str).collect(),
        }
    }

    #[test]
    fn each_level_replaces_the_one_before() {
        let levels: [(AccountAccess, &[&str]); 4] = [
            (Refused, &[AUTHENTICATE, EMAIL_RECEIVE, EMAIL_SEND]),
            (Blocked, &[AUTHENTICATE, EMAIL_SEND]),
            (NoSending, &[EMAIL_SEND]),
            (Full, &[]),
        ];
        for (before, _) in levels {
            for (access, expected) in levels {
                let permissions = Permissions::Inherit.with_access(before).with_access(access);
                assert_eq!(blocked(&permissions), expected, "{before:?} to {access:?}");
            }
        }
        assert_eq!(
            Permissions::Inherit.with_access(Refused).with_access(Full),
            Permissions::Inherit
        );
    }

    #[test]
    fn unrelated_permissions_stay() {
        let custom = Permissions::Merge {
            enabled_permissions: PermissionSet::new(),
            disabled_permissions: [("pop3Authenticate".to_owned(), true)].into(),
        };
        let restored = custom.clone().with_access(Refused).with_access(Full);
        assert_eq!(restored, custom);
    }

    #[test]
    fn permissions_use_the_wire_format() {
        assert_eq!(
            serde_json::to_value(Permissions::Inherit.with_access(Blocked)).unwrap(),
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
