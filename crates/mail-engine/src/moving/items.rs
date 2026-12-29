//! Mailboxes and forwarding addresses on both servers.

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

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
    AccountRef, AccountSettings, Comparison, EngineForwarderId, ForwarderRequest, HiddenName,
    ListWriters, MailEngine, MailError, MirroredName, MoveForwarder, MoveItem, MoveWhat,
    StalwartEngine,
    client::{JmapClient, SetError, ignore_missing},
    stalwart::{
        OWNER_MARKER, Permissions, RawAlias, alias_list, is_it, is_masked, known_name, mark_among,
        no_own_ways_in, normalize_local_part, owner_marker,
    },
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
    pub aliases: BTreeMap<String, RawAlias>,
    permissions: Permissions,
    #[serde(default)]
    credentials: BTreeMap<String, Value>,
    locale: Option<Value>,
    time_zone: Option<Value>,
}

impl Account {
    /// Each with its domain.
    fn names(&self) -> impl Iterator<Item = (String, String)> {
        let aliases = self.aliases.values();
        aliases.map(|alias| (alias.name.clone(), alias.domain_id.clone()))
    }
}

/// The server has more kinds, for example for programs.
fn is_expected(kind: &str, what: &MoveWhat) -> bool {
    match what {
        MoveWhat::Mailbox(_) => kind == "User",
        MoveWhat::Shared(_) => kind == "Group",
        MoveWhat::Forwarder(_) => false,
    }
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
        let domain = &self.domain(item.domain)?.source.0;
        let known = AccountRef {
            id: found.id.clone(),
            address: item.address.clone(),
            mailbox: Some(item.id),
            former: Vec::new(),
        };
        let mark = mark_among(&found.aliases, &found.domain_id);
        if is_it(&known, &found.email_address, mark) && found.domain_id == *domain {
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
        let domain = self.own_target(self.domain(item.domain)?).await?.id.0;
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
        if !is_expected(&source.kind, &item.what) {
            return Ok(Some("unknown_kind_of_mailbox"));
        }
        let side = Side {
            client: self.client(&self.source, Purpose::Read).await?,
            account: source.id,
        };
        if mail::are_too_deep(side.folders().await?)? {
            return Ok(Some("folders_too_deep"));
        }
        // Only a person can switch it on.
        if matches!(item.what, MoveWhat::Shared(_)) {
            return Ok(None);
        }
        let encryption = Encryption::read(&side).await?;
        Ok(encryption.is_incomplete().then_some("encrypted_mailbox"))
    }

    /// Names of other domains that move along, with their IDs at the target.
    async fn mirrored(
        &self,
        names: &[MirroredName],
    ) -> Result<BTreeSet<(String, String)>, MailError> {
        let mut domains = BTreeMap::new();
        let mut found = BTreeSet::new();
        for name in names {
            let of = name.domain.owner_ref;
            let id = match domains.entry(of) {
                Entry::Occupied(known) => known.into_mut(),
                Entry::Vacant(place) => place.insert(self.own_target(self.domain(of)?).await?.id.0),
            };
            found.insert((normalize_local_part(&name.local_part)?, id.clone()));
        }
        Ok(found)
    }

    /// The address of a list and its second names.
    fn list_addresses(&self, item: &MoveItem, names: &[MirroredName]) -> Vec<String> {
        let others = names.iter().filter_map(|name| {
            let domain = self.domain(name.domain.owner_ref).ok()?;
            Some(format!("{}@{}", name.local_part, domain.name))
        });
        std::iter::once(item.address.clone())
            .chain(others)
            .collect()
    }

    async fn prepare_forwarder(
        &self,
        item: &MoveItem,
        what: &MoveForwarder,
    ) -> Result<String, MailError> {
        let engine = &self.target.engine;
        if let Some(writers) = &what.writers {
            // Before the list is there, or it would take mail from everybody.
            for address in self.list_addresses(item, &what.mirrored) {
                engine.set_list(&address, Some(writers)).await?;
            }
            engine.set_everyone(&item.address, what.everyone).await?;
        }
        let mut mirrored = Vec::with_capacity(what.mirrored.len());
        for name in &what.mirrored {
            mirrored.push(MirroredName {
                local_part: name.local_part.clone(),
                domain: self.own_target(self.domain(name.domain.owner_ref)?).await?,
            });
        }
        let request = ForwarderRequest {
            domain: self.own_target(self.domain(item.domain)?).await?,
            local_part: local_part(item)?,
            owner_ref: item.id,
            list: what.hidden_name,
            destinations: what.destinations.clone(),
            mirrored,
        };
        engine.provide_forwarder(request).await.map(|id| id.0)
    }

    pub(super) async fn prepare_item_(&self, item: &MoveItem) -> Result<String, MailError> {
        let settings = match &item.what {
            MoveWhat::Mailbox(settings) | MoveWhat::Shared(settings) => settings,
            MoveWhat::Forwarder(what) => return self.prepare_forwarder(item, what).await,
        };
        let shared = matches!(item.what, MoveWhat::Shared(_));
        let source = self.source_account(item).await?;
        if !is_expected(&source.kind, &item.what) {
            return Err(MailError::Conflict("another kind of mailbox".into()));
        }
        let domain = self.own_target(self.domain(item.domain)?).await?.id.0;
        let target = self.target_account(item).await?;
        if let Some(target) = &target
            && target.kind != source.kind
        {
            return Err(MailError::Conflict("another kind of mailbox".into()));
        }
        let names = self.wanted_aliases(&source, settings).await?;
        let mut aliases = self.mirrored(&settings.mirrored).await?;
        aliases.extend(names.into_iter().map(|name| (name, domain.clone())));
        let secrets = if shared {
            None
        } else {
            let source_id = source.id.clone();
            let Secrets(secrets) = self
                .source
                .reveal(&self.keys.tag, move |client| async move {
                    let account = client.get("Account", &source_id, &ACCOUNT).await?;
                    Secrets::of(&account)
                })
                .await?;
            Some(secrets)
        };
        let (access, allowed) = (settings.access, settings.allowed);
        let permissions = if shared {
            source.permissions.with_access(access, allowed)
        } else {
            source
                .permissions
                .for_person(access, allowed, settings.locked)
        };
        let mut value = Map::from_iter([
            (
                "aliases".to_owned(),
                alias_list(&aliases, Some(item.id), &domain),
            ),
            (
                "permissions".into(),
                json!(permissions.disabling(&[ALARMS, INVITATIONS], &[ALARMS, INVITATIONS])),
            ),
        ]);
        if let Some(locale) = source.locale {
            value.insert("locale".into(), locale);
        }
        value.insert("timeZone".into(), source.time_zone.unwrap_or(Value::Null));
        if let Some(target) = &target {
            if let Some(secrets) = secrets {
                let (slot, _) = target
                    .credentials
                    .iter()
                    .find(|(_, credential)| credential["@type"] == "Password")
                    .ok_or_else(|| MailError::Conflict("the mailbox has no password".into()))?;
                for (name, secret) in secrets {
                    value.insert(format!("credentials/{slot}/{name}"), secret);
                }
            }
        } else {
            value.extend([
                ("@type".to_owned(), source.kind.into()),
                ("name".into(), local_part(item)?.into()),
                ("domainId".into(), domain.into()),
                ("description".into(), owner_marker(item.id).into()),
            ]);
            if let Some(mut password) = secrets {
                password.insert("@type".into(), "Password".into());
                value.insert("roles".into(), json!({"@type": "User"}));
                // From the first moment on: nobody makes a way in of his own there.
                value.insert("quotas".into(), no_own_ways_in());
                value.insert("credentials".into(), json!({"0": password}));
            }
        }
        self.write_account(target.map(|target| target.id), value, &aliases)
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
        let own = source.email_address.rsplit_once('@').map(|(_, at)| at);
        let now = OffsetDateTime::now_utc();
        names.extend(
            masked
                .list
                .iter()
                .filter(|m| m.enable && m.expires_at.is_none_or(|end| end > now))
                .filter_map(|m| m.email.rsplit_once('@'))
                .filter(|(_, at)| Some(*at) == own)
                .map(|(local, _)| local.to_owned()),
        );
        // From an earlier move.
        let aliases = source.names().map(|(name, _)| name);
        names.extend(aliases.filter(|name| is_masked(name)));
        Ok(names)
    }

    async fn write_account(
        &self,
        id: Option<String>,
        value: Map<String, Value>,
        aliases: &BTreeSet<(String, String)>,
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
            if !self.free_alias(&refused, &value, aliases).await? {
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
        value: &Map<String, Value>,
        aliases: &BTreeSet<(String, String)>,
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
            .as_ref()
            .is_some_and(|text| text.starts_with(OWNER_MARKER));
        let mut ours = false;
        for domain in &self.job.domains {
            ours |= self.id_at_target(domain).await?.as_ref() == Some(&holder.domain_id);
        }
        if !moving || !ours {
            return Ok(false);
        }
        let text = |name: &str| value.get(name).and_then(Value::as_str).map(str::to_owned);
        let own_name = text("name").zip(text("domainId"));
        let there = holder.aliases.len();
        // The others stay as they are: the mark has to stay switched off.
        let kept: BTreeMap<String, RawAlias> = holder
            .aliases
            .into_values()
            .filter(|alias| {
                let name = (alias.name.clone(), alias.domain_id.clone());
                !aliases.contains(&name) && own_name.as_ref() != Some(&name)
            })
            .enumerate()
            .map(|(index, alias)| (index.to_string(), alias))
            .collect();
        if kept.len() == there {
            return Ok(false);
        }
        client
            .update("Account", &holder.id, json!({"aliases": kept}))
            .await?;
        Ok(true)
    }

    async fn forget_list(&self, item: &MoveItem) -> Result<(), MailError> {
        let MoveWhat::Forwarder(what) = &item.what else {
            return Ok(());
        };
        if what.writers.is_some() {
            for address in self.list_addresses(item, &what.mirrored) {
                self.target.engine.set_list(&address, None).await?;
            }
            self.target
                .engine
                .set_everyone(&item.address, false)
                .await?;
        }
        Ok(())
    }

    pub(super) async fn drop_item_(&self, item: &MoveItem) -> Result<(), MailError> {
        let of = self.domain(item.domain)?;
        if self.target_domain(of).await?.is_none() {
            return Ok(());
        }
        let engine = &self.target.engine;
        if item.what.settings().is_some() {
            return match self.target_account(item).await? {
                Some(found) => ignore_missing(engine.client.destroy("Account", &found.id).await),
                None => Ok(()),
            };
        }
        if let Some(id) = &item.target_id {
            let id = EngineForwarderId(id.clone());
            engine.delete_forwarder(&id, item.id).await?;
            return self.forget_list(item).await;
        }
        // Without its ID it can only be found by creating it again.
        let request = ForwarderRequest {
            domain: self.own_target(of).await?,
            local_part: local_part(item)?,
            owner_ref: item.id,
            list: match &item.what {
                MoveWhat::Forwarder(what) => what.hidden_name,
                _ => None,
            },
            destinations: vec![item.address.clone()],
            mirrored: Vec::new(),
        };
        match engine.provide_forwarder(request).await {
            Ok(id) => engine.delete_forwarder(&id, item.id).await?,
            Err(MailError::Conflict(_)) => {}
            Err(error) => return Err(error),
        }
        self.forget_list(item).await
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
            domain_id: String,
            description: Option<String>,
            recipients: BTreeMap<String, bool>,
            #[serde(default)]
            aliases: BTreeMap<String, RawAlias>,
        }
        type Rules = BTreeMap<String, ListWriters>;
        // Names that lead to it, whatever each server calls it.
        type Doors = BTreeSet<String>;
        type Seen = (BTreeMap<String, bool>, BTreeSet<String>, Rules, Doors, bool);
        let read = async |engine: &StalwartEngine, id: &str, names: &BTreeMap<String, &str>| {
            let properties = [
                "emailAddress",
                "domainId",
                "description",
                "recipients",
                "aliases",
            ];
            let found = match engine
                .client
                .get::<Forwarder>("MailingList", id, &properties)
                .await
            {
                Ok(found) => found,
                Err(MailError::NotFound) => return Ok(None),
                Err(error) => return Err(error),
            };
            let known = known_name(&found.email_address, &found.domain_id, &found.aliases);
            if known != item.address || found.description.as_ref() != Some(&owner_marker(item.id)) {
                return Ok(None);
            }
            // A name in a domain that does not move along stays behind.
            let names: BTreeSet<String> = found
                .aliases
                .values()
                .filter_map(|alias| {
                    // One that is switched on would lead to the list without asking the rules.
                    let on = if alias.enable { " (on)" } else { "" };
                    Some(format!(
                        "{}@{}{on}",
                        alias.name,
                        names.get(&alias.domain_id)?
                    ))
                })
                .collect();
            let ours = |address: &String| *address == item.address || names.contains(address);
            let lookups = engine.lookups().await?;
            let everyone = lookups.everyone.contains(&item.address);
            let mut rules = lookups.lists;
            rules.retain(|address, _| ours(address));
            let itself = HiddenName::of(&found.email_address);
            let doors = lookups.doors.into_iter();
            let doors = doors
                .filter(|(address, list)| ours(address) && Some(*list) == itself)
                .map(|(address, _)| address)
                .collect();
            Ok::<_, MailError>(Some::<Seen>((
                found.recipients,
                names,
                rules,
                doors,
                everyone,
            )))
        };
        let domains = &self.job.domains;
        let at_source = domains.iter().map(|of| (of.source.0.clone(), &*of.name));
        let source = read(&self.source.engine, &item.source_id, &at_source.collect()).await?;
        let mut at_target = BTreeMap::new();
        for of in domains {
            if let Some(id) = self.id_at_target(of).await? {
                at_target.insert(id, &*of.name);
            }
        }
        let target = match &item.target_id {
            Some(id) => read(&self.target.engine, id, &at_target).await?,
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
        let Some(settings) = item.what.settings() else {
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
        if matches!(item.what, MoveWhat::Mailbox(_)) {
            let source = Side {
                client: self.client(&self.source, Purpose::Read).await?,
                account: self.source_account(item).await?.id,
            };
            // It would change messages that are copied after it.
            Encryption::read(&source).await?.write(&side).await?;
        }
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
        let of = self.domain(item.domain)?;
        if self.source_domain(of).await?.is_none() {
            return Ok(());
        }
        self.check_replaced(of).await?;
        let engine = &self.source.engine;
        match item.what {
            MoveWhat::Mailbox(_) | MoveWhat::Shared(_) => match self.source_account(item).await {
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
