//! Mailboxes and forwarding addresses on both servers.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::{Map, Value, json};
use time::OffsetDateTime;

use super::{
    StalwartMover,
    domain::without_text,
    keys::Purpose,
    mail::{self, Side},
    secrets::MASK,
};
use crate::{
    AccountSettings, Comparison, EngineForwarderId, ForwarderRequest, MailEngine, MailError,
    MoveItem, MoveWhat,
    client::{JmapClient, SetError, ignore_missing},
    stalwart::{OWNER_MARKER, Permissions, is_masked, normalize_local_part, owner_marker},
};

/// Sends reminders of the calendar by email. Both servers have the calendar, so
/// only one may do it.
const ALARMS: &str = "calendarAlarmsSend";
/// Writes invitations that arrive into the calendar. At the target they would
/// change it between copy and comparison.
const INVITATIONS: &str = "calendarSchedulingReceive";

const ACCOUNT: [&str; 9] = [
    "@type",
    "emailAddress",
    "domainId",
    "description",
    "aliases",
    "permissions",
    "credentials",
    "locale",
    "timeZone",
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Account {
    #[serde(rename = "@type")]
    kind: String,
    pub id: String,
    pub email_address: String,
    domain_id: String,
    pub description: Option<String>,
    #[serde(default)]
    pub aliases: BTreeMap<String, Alias>,
    permissions: Permissions,
    #[serde(default)]
    credentials: BTreeMap<String, Value>,
    locale: Option<Value>,
    time_zone: Option<Value>,
}

#[derive(Deserialize)]
pub(super) struct Alias {
    pub name: String,
}

/// Part of a password that goes from one server to the other. Without `Debug`.
struct Secrets(Map<String, Value>);

impl Secrets {
    fn of(account: &Account) -> Result<Self, MailError> {
        let password = account
            .credentials
            .values()
            .find(|credential| credential["@type"] == "Password")
            .ok_or_else(|| MailError::Conflict("the mailbox has no password".into()))?;
        let mut secrets: Map<String, Value> = ["secret", "otpUrl", "expiresAt", "allowedIps"]
            .iter()
            .filter_map(|name| Some(((*name).to_owned(), password.get(*name)?.clone())))
            .collect();
        secrets.entry("otpUrl").or_insert(Value::Null);
        if secrets.values().any(|value| value == MASK) {
            return Err(MailError::Unavailable("the password is masked".into()));
        }
        // The server would take anything else for a new password.
        let hash = secrets.get("secret").and_then(Value::as_str);
        if hash.is_none_or(|hash| !hash.starts_with(['$', '{'])) {
            return Err(MailError::Protocol("not the hash of a password".into()));
        }
        Ok(Self(secrets))
    }
}

fn local_part(item: &MoveItem) -> Result<String, MailError> {
    let (local, _) = item
        .address
        .rsplit_once('@')
        .ok_or_else(|| MailError::Conflict("the item has no address".into()))?;
    normalize_local_part(local)
}

impl StalwartMover {
    pub(super) async fn source_account(&self, item: &MoveItem) -> Result<Account, MailError> {
        let found: Account = self
            .source
            .engine
            .client
            .get("Account", &item.source_id, &ACCOUNT)
            .await?;
        let ours =
            found.email_address == item.address && found.domain_id == self.job.source_domain.0;
        if ours {
            Ok(found)
        } else {
            Err(MailError::NotFound)
        }
    }

    /// `None` if there is none. The marker stays until [`Self::finish_item_`]
    /// takes it off, so nothing is copied once more after that.
    async fn target_account(&self, item: &MoveItem) -> Result<Option<Account>, MailError> {
        let found = self.any_target_account(item).await?;
        match found {
            Some(found) if found.description.as_ref() == Some(&owner_marker(item.id)) => {
                Ok(Some(found))
            }
            Some(_) => Err(MailError::Conflict(
                "the mailbox at the target is finished or belongs to another owner".into(),
            )),
            None => Ok(None),
        }
    }

    async fn any_target_account(&self, item: &MoveItem) -> Result<Option<Account>, MailError> {
        let client = &self.target.engine.client;
        let domain = self.target_domain().await?.ok_or(MailError::NotFound)?.id;
        let filter = json!({"name": local_part(item)?, "domainId": domain});
        let Some(id) = client.query("Account", filter, 1).await?.pop() else {
            return Ok(None);
        };
        if item.target_id.as_ref().is_some_and(|known| *known != id) {
            return Err(MailError::Conflict(
                "the target has another mailbox with this address".into(),
            ));
        }
        let found: Account = client.get("Account", &id, &ACCOUNT).await?;
        // An alias is not found by this query, but its owner must never be taken
        // for the mailbox.
        if found.email_address == item.address && found.domain_id == domain {
            Ok(Some(found))
        } else {
            Err(MailError::Conflict("the address is used otherwise".into()))
        }
    }

    pub(super) async fn target_owner(&self, item: &MoveItem) -> Result<Account, MailError> {
        self.target_account(item).await?.ok_or(MailError::NotFound)
    }

    /// The mailbox on both servers, opened with the keys for its content.
    pub(super) async fn sides(&self, item: &MoveItem) -> Result<(Side, Side), MailError> {
        let source = self.source_account(item).await?;
        let target = self
            .target_account(item)
            .await?
            .ok_or(MailError::NotFound)?;
        Ok((
            Side {
                client: self.client(&self.source, Purpose::Read).await?,
                account: source.id,
            },
            Side {
                client: self.client(&self.target, Purpose::Write).await?,
                account: target.id,
            },
        ))
    }

    /// ID and address of every mailbox in the domain on one of the servers.
    pub(super) async fn accounts(
        client: &JmapClient,
        domain: &str,
    ) -> Result<BTreeMap<String, String>, MailError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Address {
            id: String,
            email_address: String,
        }
        let filter = json!({"domainId": domain});
        let mut accounts = BTreeMap::new();
        for ids in client.query_all("Account", filter, 200).await?.chunks(200) {
            let found: Vec<Address> = client.get_many("Account", ids, &["emailAddress"]).await?;
            accounts.extend(found.into_iter().map(|a| (a.id, a.email_address)));
        }
        Ok(accounts)
    }

    pub(super) async fn check_item_(
        &self,
        item: &MoveItem,
    ) -> Result<Option<&'static str>, MailError> {
        if matches!(item.what, MoveWhat::Forwarder(_)) {
            return Ok(None);
        }
        let source = self.source_account(item).await?;
        if source.kind != "User" {
            return Ok(Some("unknown_kind_of_mailbox"));
        }
        let side = Side {
            client: self.client(&self.source, Purpose::Read).await?,
            account: source.id,
        };
        if mail::are_too_deep(side.folders().await?)? {
            return Ok(Some("folders_too_deep"));
        }
        let encryption = Encryption::read(&side).await?;
        Ok(encryption.is_incomplete().then_some("encrypted_mailbox"))
    }

    pub(super) async fn prepare_item_(&self, item: &MoveItem) -> Result<String, MailError> {
        let settings = match &item.what {
            MoveWhat::Mailbox(settings) => settings,
            MoveWhat::Forwarder(destinations) => {
                let domain = self.target_domain().await?.ok_or(MailError::NotFound)?;
                let request = ForwarderRequest {
                    domain: self.owned(&domain),
                    local_part: local_part(item)?,
                    owner_ref: item.id,
                    list: false,
                    destinations: destinations.clone(),
                    mirrored: Vec::new(),
                };
                let id = self.target.engine.provide_forwarder(request).await?;
                return Ok(id.0);
            }
        };
        let source = self.source_account(item).await?;
        let domain = self.target_domain().await?.ok_or(MailError::NotFound)?.id;
        let target = self.target_account(item).await?;
        let aliases = self.wanted_aliases(&source, settings).await?;
        let aliases: BTreeMap<String, Value> = aliases
            .into_iter()
            .enumerate()
            .map(|(index, name)| {
                let alias = json!({"name": name, "domainId": domain, "enable": true});
                (index.to_string(), alias)
            })
            .collect();
        let source_id = source.id.clone();
        let Secrets(secrets) = self
            .source
            .reveal(&self.keys.tag, move |client| async move {
                let account = client.get("Account", &source_id, &ACCOUNT).await?;
                Secrets::of(&account)
            })
            .await?;
        let mut value = Map::from_iter([
            ("aliases".to_owned(), json!(aliases)),
            (
                "permissions".into(),
                json!(
                    source
                        .permissions
                        .with_access(settings.access, settings.allowed)
                        .disabling(&[ALARMS, INVITATIONS], &[ALARMS, INVITATIONS])
                ),
            ),
        ]);
        if let Some(locale) = source.locale {
            value.insert("locale".into(), locale);
        }
        value.insert("timeZone".into(), source.time_zone.unwrap_or(Value::Null));
        if let Some(target) = &target {
            let (slot, _) = target
                .credentials
                .iter()
                .find(|(_, credential)| credential["@type"] == "Password")
                .ok_or_else(|| MailError::Conflict("the mailbox has no password".into()))?;
            for (name, secret) in secrets {
                value.insert(format!("credentials/{slot}/{name}"), secret);
            }
        } else {
            let mut password = secrets;
            password.insert("@type".into(), "Password".into());
            value.extend([
                ("@type".to_owned(), "User".into()),
                ("name".into(), local_part(item)?.into()),
                ("domainId".into(), domain.clone().into()),
                ("description".into(), owner_marker(item.id).into()),
                ("roles".into(), json!({"@type": "User"})),
                ("credentials".into(), json!({"0": password})),
            ]);
        }
        self.write_account(target.map(|target| target.id), value, &domain)
            .await
            .map_err(without_text)
    }

    /// Those of the platform, and the masked addresses that the owner has made.
    async fn wanted_aliases(
        &self,
        source: &Account,
        settings: &AccountSettings,
    ) -> Result<BTreeSet<String>, MailError> {
        #[derive(Deserialize)]
        struct Listed {
            list: Vec<Masked>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Masked {
            email: String,
            enable: bool,
            #[serde(default, with = "time::serde::rfc3339::option")]
            expires_at: Option<OffsetDateTime>,
        }
        let mut names = settings
            .aliases
            .iter()
            .map(|name| normalize_local_part(name))
            .collect::<Result<BTreeSet<_>, _>>()?;
        let read = self.client(&self.source, Purpose::Read).await?;
        let masked: Listed = read
            .call(
                "x:MaskedEmail/get",
                json!({"accountId": source.id, "ids": null}),
            )
            .await?;
        let now = OffsetDateTime::now_utc();
        names.extend(
            masked
                .list
                .iter()
                .filter(|m| m.enable && m.expires_at.is_none_or(|end| end > now))
                .filter_map(|m| m.email.rsplit_once('@'))
                .filter(|(_, domain)| *domain == self.job.domain)
                .map(|(local, _)| local.to_owned()),
        );
        // From an earlier move.
        let aliases = source.aliases.values().map(|alias| alias.name.clone());
        names.extend(aliases.filter(|name| is_masked(name)));
        Ok(names)
    }

    async fn write_account(
        &self,
        id: Option<String>,
        value: Map<String, Value>,
        domain: &str,
    ) -> Result<String, MailError> {
        let client = &self.target.engine.client;
        // Each round frees one address, and there are not many.
        for _ in 0..100 {
            let refused = if let Some(id) = &id {
                let mut done = client
                    .call::<crate::client::SetResponse>(
                        "x:Account/set",
                        json!({"update": {id: value}}),
                    )
                    .await?;
                match done.not_updated.remove(id) {
                    None if done.updated.contains_key(id) => return Ok(id.clone()),
                    None => {
                        return Err(MailError::Protocol(
                            "the mailbox was neither changed nor refused".into(),
                        ));
                    }
                    Some(refused) => refused,
                }
            } else {
                match client
                    .try_create("Account", Value::Object(value.clone()))
                    .await?
                {
                    Ok(id) => return Ok(id),
                    Err(refused) => *refused,
                }
            };
            if !self.free_alias(&refused, &value, domain).await? {
                return Err(refused.into());
            }
        }
        Err(MailError::Busy)
    }

    /// While both copies exist, an alias may have gone from one mailbox to
    /// another. The one that had it at the target gives it up; what it shall have
    /// is written when its own turn comes.
    async fn free_alias(
        &self,
        refused: &SetError,
        wanted: &Map<String, Value>,
        domain: &str,
    ) -> Result<bool, MailError> {
        let Some(holder) = &refused.object_id else {
            return Ok(false);
        };
        if refused.kind != "primaryKeyViolation" || holder.object != "Account" {
            return Ok(false);
        }
        let client = &self.target.engine.client;
        let holder: Account = client.get("Account", &holder.id, &ACCOUNT).await?;
        let moving = holder
            .description
            .is_some_and(|text| text.starts_with(OWNER_MARKER));
        if !moving || holder.domain_id != domain {
            return Ok(false);
        }
        let own_name = wanted.get("name").and_then(Value::as_str);
        let new_aliases = wanted["aliases"].as_object();
        let wanted: BTreeSet<&str> = new_aliases
            .into_iter()
            .flat_map(|aliases| aliases.values())
            .filter_map(|alias| alias["name"].as_str())
            .chain(own_name)
            .collect();
        let kept: Vec<&Alias> = holder
            .aliases
            .values()
            .filter(|alias| !wanted.contains(alias.name.as_str()))
            .collect();
        if kept.len() == holder.aliases.len() {
            return Ok(false);
        }
        let kept: BTreeMap<String, Value> = kept
            .into_iter()
            .enumerate()
            .map(|(index, alias)| {
                let alias = json!({"name": alias.name, "domainId": domain, "enable": true});
                (index.to_string(), alias)
            })
            .collect();
        client
            .update("Account", &holder.id, json!({"aliases": kept}))
            .await?;
        Ok(true)
    }

    pub(super) async fn drop_item_(&self, item: &MoveItem) -> Result<(), MailError> {
        let Some(domain) = self.target_domain().await? else {
            return Ok(());
        };
        let engine = &self.target.engine;
        if matches!(item.what, MoveWhat::Mailbox(_)) {
            return match self.target_account(item).await? {
                Some(found) => ignore_missing(engine.client.destroy("Account", &found.id).await),
                None => Ok(()),
            };
        }
        if let Some(id) = &item.target_id {
            let id = EngineForwarderId(id.clone());
            return engine.delete_forwarder(&id, item.id).await;
        }
        // Without its ID it can only be found by creating it again.
        let request = ForwarderRequest {
            domain: self.owned(&domain),
            local_part: local_part(item)?,
            owner_ref: item.id,
            list: false,
            destinations: vec![item.address.clone()],
            mirrored: Vec::new(),
        };
        match engine.provide_forwarder(request).await {
            Ok(id) => engine.delete_forwarder(&id, item.id).await,
            Err(MailError::Conflict(_)) => Ok(()),
            Err(error) => Err(error),
        }
    }

    pub(super) async fn compare_(&self, item: &MoveItem) -> Result<Comparison, MailError> {
        if matches!(item.what, MoveWhat::Forwarder(_)) {
            return self.compare_forwarder(item).await;
        }
        let mut result = self.compare_mail(item).await?;
        self.compare_others(item, &mut result).await?;
        Ok(result)
    }

    async fn compare_forwarder(&self, item: &MoveItem) -> Result<Comparison, MailError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Forwarder {
            email_address: String,
            description: Option<String>,
            recipients: BTreeMap<String, bool>,
        }
        let read = async |client: &JmapClient, id: &str| {
            let properties = ["emailAddress", "description", "recipients"];
            match client
                .get::<Forwarder>("MailingList", id, &properties)
                .await
            {
                Ok(found)
                    if found.email_address == item.address
                        && found.description.as_ref() == Some(&owner_marker(item.id)) =>
                {
                    Ok(Some(found.recipients))
                }
                Ok(_) | Err(MailError::NotFound) => Ok(None),
                Err(error) => Err(error),
            }
        };
        let source = read(&self.source.engine.client, &item.source_id).await?;
        let target = match &item.target_id {
            Some(id) => read(&self.target.engine.client, id).await?,
            None => None,
        };
        let mut result = Comparison {
            others: 1,
            ..Comparison::default()
        };
        match (source, target) {
            (Some(source), Some(target)) => result.different = u64::from(source != target),
            (None, Some(_)) => result.extra = 1,
            (_, None) => result.missing = 1,
        }
        Ok(result)
    }

    pub(super) async fn finish_item_(&self, item: &MoveItem) -> Result<(), MailError> {
        let MoveWhat::Mailbox(settings) = &item.what else {
            return Ok(());
        };
        // Repeated after a kill, the marker may be gone. Then ID and address say
        // whose it is.
        let target = match &item.target_id {
            Some(_) => self.any_target_account(item).await?,
            None => self.target_account(item).await?,
        };
        let target = target.ok_or(MailError::NotFound)?;
        let side = Side {
            client: self.client(&self.target, Purpose::Write).await?,
            account: target.id.clone(),
        };
        let source = Side {
            client: self.client(&self.source, Purpose::Read).await?,
            account: self.source_account(item).await?.id,
        };
        // It would change messages that are copied after it.
        Encryption::read(&source).await?.write(&side).await?;
        let provisioning = &self.target.engine.client;
        // From here on nothing can be copied any more, so the marks may go.
        provisioning
            .update(
                "Account",
                &target.id,
                json!({"description": settings.display_name}),
            )
            .await?;
        mail::remove_marks(&side, &self.mark()).await?;
        let permissions = target.permissions.disabling(&[ALARMS, INVITATIONS], &[]);
        provisioning
            .update("Account", &target.id, json!({"permissions": permissions}))
            .await
    }

    pub(super) async fn silence_(&self, item: &MoveItem, silent: bool) -> Result<(), MailError> {
        if matches!(item.what, MoveWhat::Forwarder(_)) {
            return Ok(());
        }
        let account = match self.source_account(item).await {
            Err(MailError::NotFound) => return Ok(()),
            account => account?,
        };
        let off: &[&str] = if silent { &[ALARMS] } else { &[] };
        let permissions = account.permissions.clone().disabling(&[ALARMS], off);
        if permissions == account.permissions {
            return Ok(());
        }
        self.source
            .engine
            .client
            .update("Account", &account.id, json!({"permissions": permissions}))
            .await
    }

    pub(super) async fn count_source_(&self, item: &MoveItem) -> Result<u64, MailError> {
        if matches!(item.what, MoveWhat::Forwarder(_)) {
            return Ok(0);
        }
        let account = match self.source_account(item).await {
            Err(MailError::NotFound) => return Ok(0),
            account => account?.id,
        };
        let client = self.client(&self.source, Purpose::Read).await?;
        mail::count(&Side { client, account }).await
    }

    pub(super) async fn clean_item_(&self, item: &MoveItem) -> Result<(), MailError> {
        if self.source_domain().await?.is_none() {
            return Ok(());
        }
        self.check_replaced().await?;
        let engine = &self.source.engine;
        match item.what {
            MoveWhat::Mailbox(_) => match self.source_account(item).await {
                Ok(found) => ignore_missing(engine.client.destroy("Account", &found.id).await),
                Err(MailError::NotFound) => Ok(()),
                Err(error) => Err(error),
            },
            MoveWhat::Forwarder(_) => {
                let id = EngineForwarderId(item.source_id.clone());
                engine.delete_forwarder(&id, item.id).await
            }
        }
    }
}

/// Encryption of everything that is stored, with a key of the owner.
#[derive(Debug, PartialEq)]
pub(super) struct Encryption {
    settings: Value,
    keys: Vec<Value>,
}

const PUBLIC_KEY: [&str; 4] = [
    "description",
    "key",
    "authenticatedEncryption",
    "strictKeyWrapEncoding",
];

impl Encryption {
    /// `None`: a shared mailbox. The server never encrypts those.
    async fn settings(side: &Side) -> Result<Option<Value>, MailError> {
        let mut settings = side
            .get_all("x:AccountSettings", Some(&["singleton"]))
            .await?;
        Ok(settings
            .pop()
            .map(|settings| settings["encryptionAtRest"].clone()))
    }

    async fn read(side: &Side) -> Result<Self, MailError> {
        Ok(Self {
            settings: Self::settings(side)
                .await?
                .ok_or_else(|| MailError::Protocol("a mailbox without settings".into()))?,
            keys: side.get_all("x:PublicKey", None).await?,
        })
    }

    fn key_in_use(&self) -> Option<&Value> {
        let wanted = &self.settings["publicKey"];
        self.keys.iter().find(|key| key["id"] == *wanted)
    }

    fn is_incomplete(&self) -> bool {
        self.settings["@type"] != "Disabled"
            && self
                .key_in_use()
                .is_none_or(|key| key["key"].as_str().is_none_or(str::is_empty))
    }

    async fn write(&self, target: &Side) -> Result<(), MailError> {
        let there = Self::read(target).await?;
        let same = |a: &Value, b: &Value| PUBLIC_KEY.iter().all(|p| a[*p] == b[*p]);
        let mut in_use = Value::Null;
        for key in &self.keys {
            let known = there.keys.iter().find(|other| same(key, other));
            let id = match known {
                Some(known) => known["id"].clone(),
                None => {
                    let value: Map<String, Value> = PUBLIC_KEY
                        .iter()
                        .map(|property| ((*property).to_owned(), key[*property].clone()))
                        .collect();
                    target
                        .create("x:PublicKey", Value::Object(value))
                        .await?
                        .into()
                }
            };
            if key["id"] == self.settings["publicKey"] {
                in_use = id;
            }
        }
        let mut settings = self.settings.clone();
        if settings["@type"] != "Disabled" {
            if in_use.is_null() {
                return Err(MailError::Conflict("the key of the mailbox is gone".into()));
            }
            settings["publicKey"] = in_use;
        }
        if settings == there.settings {
            return Ok(());
        }
        let patch = json!({"update": {"singleton": {"encryptionAtRest": settings}}});
        target.change("x:AccountSettings", patch).await.map(drop)
    }
}

/// Whether the server encrypts what somebody else than a sender puts in. Nobody can
/// tell afterwards that two such messages are the same.
pub(crate) async fn changes_what_is_added(side: &Side) -> Result<bool, MailError> {
    let settings = Encryption::settings(side).await?;
    Ok(settings.is_some_and(|settings| {
        settings["@type"] != "Disabled" && settings["encryptOnAppend"] != false
    }))
}
