use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
    time::Duration,
};

use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::{OffsetDateTime, macros::datetime};
use uuid::Uuid;

use crate::{
    AccountAccess, AccountCredential, AccountKind, AccountRef, AccountSettings, AccountState,
    AccountUses, CreateAccountRequest, CreateDomainRequest, CreateGroupRequest, CredentialKind,
    DnsRecord, DomainRef, DomainRules, EngineAccount, EngineDomain, EngineDomainId,
    EngineForwarder, EngineForwarderId, EnginePhone, ForwarderRequest, HiddenName, ListWriters,
    Lookups, MailEngine, MailError, MirroredName, OldMail, Provisioned, QueuedMessageId, RULES,
    RuleEntries, TakenOut, TwoStep,
    client::{JmapClient, SetResponse, ignore_missing},
    company::{COMPANY, COMPANY_LISTS, domain_of},
    dns,
    engine::{HIDDEN, mark, read_mark},
    phones,
    queue::BATCH,
};

pub(crate) const ACCOUNT_PROPERTIES: [&str; 10] = [
    "emailAddress",
    "description",
    "quotas",
    "usedDiskQuota",
    "aliases",
    "permissions",
    "credentials",
    "domainId",
    "@type",
    "memberGroupIds",
];
const FORWARDER_PROPERTIES: [&str; 5] = [
    "emailAddress",
    "description",
    "recipients",
    "aliases",
    "domainId",
];
const DOMAIN_PROPERTIES: [&str; 4] = ["name", "enable", "description", "catchAllAddress"];

/// Lists that the rules of `scripts/stalwart_bootstrap.py` read. Each has an entry `-`, so
/// that it exists also while it is empty.
const ELSEWHERE: &str = "elsewhere";
const QUIET: &str = "quiet-domains";
const LISTS: &str = "lists";
/// Only for the comparison after a restore.
const EVERYONE: &str = "everyone";
/// For each name of a list, the hidden name under which the server has it.
const DOORS: &str = "doors";
/// Instead of domains: everybody can write to the list.
const EVERYBODY: &str = "*";
const EMPTY: &str = "-";
/// First line of each rule, before its number.
const RULES_MARKER: &str = "# ResellerMail rules ";
/// The server returns at most this many objects at a time.
pub(crate) const PAGE: usize = 200;

pub(crate) const AUTHENTICATE: &str = "authenticate";
const EMAIL_SEND: &str = "emailSend";
const EMAIL_RECEIVE: &str = "emailReceive";
const IMAP: &str = "imapAuthenticate";
const POP3: &str = "pop3Authenticate";
const MANAGE_SIEVE: &str = "sieveAuthenticate";
/// Everything by CalDAV, CardDAV and WebDAV; there is no single permission for signing in.
pub(crate) const DAV: [&str; 42] = [
    "davCalAcl",
    "davCalCopy",
    "davCalDelete",
    "davCalFreeBusyQuery",
    "davCalGet",
    "davCalLock",
    "davCalMkCol",
    "davCalMove",
    "davCalMultiGet",
    "davCalPropFind",
    "davCalPropPatch",
    "davCalPut",
    "davCalQuery",
    "davCardAcl",
    "davCardCopy",
    "davCardDelete",
    "davCardGet",
    "davCardLock",
    "davCardMkCol",
    "davCardMove",
    "davCardMultiGet",
    "davCardPropFind",
    "davCardPropPatch",
    "davCardPut",
    "davCardQuery",
    "davExpandProperty",
    "davFileAcl",
    "davFileCopy",
    "davFileDelete",
    "davFileGet",
    "davFileLock",
    "davFileMkCol",
    "davFileMove",
    "davFilePropFind",
    "davFilePropPatch",
    "davFilePut",
    "davPrincipalAcl",
    "davPrincipalList",
    "davPrincipalMatch",
    "davPrincipalSearch",
    "davPrincipalSearchPropSet",
    "davSyncCollection",
];
/// The other ways to send mail with a text of one's own to anybody. The server does
/// not ask for [`EMAIL_SEND`] there: invitations to events, invitations to polls, and
/// the mail of open polls and booking pages.
const INVITATIONS: [&str; 4] = [
    "calendarSchedulingSend",
    "calendarPollInvite",
    "calendarPollPublicLink",
    "calendarBookingPublish",
];
/// All that an account can do while its old mail is copied, see [`crate::OldMail`]: read its own
/// folders and mail, and add folders and mail. It can change or delete nothing.
const COPYING: [&str; 7] = [
    AUTHENTICATE,
    "jmapMailboxGet",
    "jmapMailboxCreate",
    "jmapEmailQuery",
    "jmapEmailGet",
    "jmapBlobGet",
    "jmapEmailImport",
];
/// The permissions that the platform decides about, with [`INVITATIONS`] and [`DAV`].
const MANAGED: [&str; 6] = [
    AUTHENTICATE,
    EMAIL_SEND,
    EMAIL_RECEIVE,
    IMAP,
    POP3,
    MANAGE_SIEVE,
];

/// What people can do with their own access in the server's own way, and never do: they set up
/// two-step sign-in, change the password and make app passwords on our page, which knows the rules
/// of the company and tells them. Otherwise whoever has stolen a password could set up a code of
/// his own, or make an access that outlives a new password. Making an app password is not among
/// them, because our page does that in the name of the owner: there is no place for one, see
/// [`AccountSettings::app_password_place`].
const OWNERS: [&str; 6] = [
    "sysAccountPasswordUpdate",
    "sysApiKeyCreate",
    "sysApiKeyUpdate",
    "sysAppPasswordUpdate",
    "sysPasskeyCreate",
    "sysPasskeyUpdate",
];
/// Off while an account is locked. Nobody needs it, but the server closes the open connections of
/// the password only if a permission changes together with the code. Those of app passwords go on.
const LOCK: &str = "sysPasskeyDestroy";
/// The end of the password of a locked account. It is long over, so tokens from before end as
/// well. And it tells the lock from the two-step sign-in of an owner: the server shows this time,
/// but never the secret of a code. No password of ours has an end.
const LOCKED: OffsetDateTime = datetime!(2001-01-01 00:00 UTC);
/// Largest numbers of further ways to sign in that somebody can make.
const APP_PASSWORDS: &str = "maxAppPasswords";
const API_KEYS: &str = "maxApiKeys";
/// All that an app password is for, with [`DAV`]: mail programs, phones and devices. The account
/// can have less, and the server looks at both.
const PROGRAMS: [&str; 49] = [
    AUTHENTICATE,
    EMAIL_SEND,
    EMAIL_RECEIVE,
    IMAP,
    "imapAclGet",
    "imapAclSet",
    "imapAppend",
    "imapCapability",
    "imapCopy",
    "imapCreate",
    "imapDelete",
    "imapEnable",
    "imapExamine",
    "imapExpunge",
    "imapFetch",
    "imapId",
    "imapIdle",
    "imapList",
    "imapListRights",
    "imapLsub",
    "imapMetadataGet",
    "imapMetadataPrivate",
    "imapMetadataSet",
    "imapMove",
    "imapMyRights",
    "imapNamespace",
    "imapRename",
    "imapSearch",
    "imapSelect",
    "imapSort",
    "imapStatus",
    "imapStore",
    "imapSubscribe",
    "imapThread",
    POP3,
    "pop3Dele",
    "pop3List",
    "pop3Retr",
    "pop3Stat",
    "pop3Uidl",
    MANAGE_SIEVE,
    "sieveCheckScript",
    "sieveDeleteScript",
    "sieveGetScript",
    "sieveHaveSpace",
    "sieveListScripts",
    "sievePutScript",
    "sieveRenameScript",
    "sieveSetActive",
];
/// What the server asks for besides, before it shows a phone with ActiveSync its mail, calendar
/// and contacts and lets it change them. It has no permission for ActiveSync itself. Found by
/// leaving out one after another. By IMAP and CalDAV the same password can do all of this too.
/// Not among them: making folders, because a program could share them in the same request.
const ACTIVE_SYNC: [&str; 12] = [
    "jmapMailboxGet",
    "jmapEmailGet",
    "jmapEmailUpdate",
    "jmapEmailDestroy",
    "jmapCalendarEventGet",
    "jmapCalendarEventCreate",
    "jmapCalendarEventUpdate",
    "jmapCalendarEventDestroy",
    "jmapContactCardGet",
    "jmapContactCardCreate",
    "jmapContactCardUpdate",
    "jmapContactCardDestroy",
];
/// An app password with this and without [`MANAGE_SIEVE`] was made for a phone with ActiveSync.
/// A phone never changes filters, so the difference costs nothing, and it stays when the rights
/// above go.
pub(crate) const FOR_A_PHONE: &str = EMAIL_RECEIVE;

pub struct StalwartEngine {
    pub(crate) client: JmapClient,
}

#[derive(Deserialize)]
pub(crate) struct RawDomain {
    pub id: String,
    pub name: String,
    pub enable: bool,
    pub description: Option<String>,
    #[serde(default, rename = "catchAllAddress")]
    pub catch_all: Option<String>,
}

#[derive(Deserialize)]
struct Lookup {
    #[serde(default)]
    id: String,
    namespace: String,
    key: String,
    #[serde(default)]
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawAccount {
    pub id: String,
    pub email_address: String,
    pub domain_id: String,
    description: Option<String>,
    #[serde(default)]
    pub quotas: BTreeMap<String, u64>,
    #[serde(default)]
    pub used_disk_quota: u64,
    // Stalwart encodes lists as objects keyed by position.
    #[serde(default)]
    aliases: BTreeMap<String, RawAlias>,
    permissions: Permissions,
    #[serde(default)]
    credentials: BTreeMap<String, RawCredential>,
    #[serde(default, rename = "@type")]
    pub kind: String,
    /// The value of a former one is false or missing.
    #[serde(default)]
    pub member_group_ids: BTreeMap<String, bool>,
}

impl RawAccount {
    pub fn is_group(&self) -> bool {
        self.kind == "Group"
    }

    /// The mailbox that it belongs to, if it was ever written since there are marks. Not the
    /// description: its owner can change that.
    pub fn mark(&self) -> Option<Uuid> {
        mark_among(&self.aliases, &self.domain_id)
    }

    /// A patch that leaves only this password, and nothing that could keep it from opening the
    /// account: no app passwords, API keys, two-step sign-in, lock and networks. Only for an
    /// account that is closed to everybody else.
    pub fn only_password(&self, password: &SecretString) -> Result<Patch, MailError> {
        let mut patch = self.new_password(password)?;
        let (slot, _) = self.password()?;
        patch.insert(format!("credentials/{slot}/otpUrl"), Value::Null);
        patch.insert(format!("credentials/{slot}/expiresAt"), Value::Null);
        patch.insert(format!("credentials/{slot}/allowedIps"), json!({}));
        Ok(patch)
    }

    fn password(&self) -> Result<(&String, &RawCredential), MailError> {
        let mut all = self.credentials.iter();
        all.find(|(_, credential)| credential.kind == PASSWORD)
            .ok_or_else(|| MailError::Conflict("account has no password credential".into()))
    }

    fn is_locked(&self) -> bool {
        self.password().is_ok_and(|(_, found)| found.is_locked())
    }

    /// Only that of its owner.
    fn two_step(&self) -> bool {
        self.password()
            .is_ok_and(|(_, found)| found.otp_url.is_some() && !found.is_locked())
    }

    /// Everything about the ways to sign in that the platform decides about, as far as it is
    /// different. `lock` as in [`AccountSettings::locked`].
    fn sign_in(&self, settings: &AccountSettings, lock: bool) -> Result<Patch, MailError> {
        let mut patch = Patch::new();
        let owners = self.credentials.values().filter(|one| one.is_owners());
        let places = owners.count() as u64 + u64::from(settings.app_password_place);
        // Zero, or one more than there are: the server refuses only new ones.
        let places = if settings.app_password_place {
            places
        } else {
            0
        };
        for (name, most) in [(APP_PASSWORDS, places), (API_KEYS, 0)] {
            if self.quotas.get(name) != Some(&most) {
                patch.insert(format!("quotas/{name}"), most.into());
            }
        }
        let networks: BTreeSet<String> = settings
            .networks
            .iter()
            .map(|network| as_the_server_says(network))
            .collect();
        let narrow = settings.programs_only || self.two_step();
        for (slot, credential) in &self.credentials {
            if !credential.allowed_ips.keys().eq(&networks) {
                let networks: BTreeMap<&String, bool> =
                    networks.iter().map(|network| (network, true)).collect();
                patch.insert(format!("credentials/{slot}/allowedIps"), json!(networks));
            }
            // One that has been narrowed stays so, and gets what a new version adds.
            let ours = credential.is_narrow() || narrow;
            let rights = rights(credential.is_for_a_phone(), settings.active_sync);
            if credential.is_owners() && ours && !credential.has_only(&rights) {
                let rights = json!({"@type": "Replace", "permissions": rights});
                patch.insert(format!("credentials/{slot}/permissions"), rights);
            }
        }
        if lock && !self.is_locked() {
            patch.extend(self.lock()?);
        }
        if !lock && self.is_locked() {
            let (slot, _) = self.password()?;
            patch.insert(format!("credentials/{slot}/otpUrl"), Value::Null);
            patch.insert(format!("credentials/{slot}/expiresAt"), Value::Null);
        }
        Ok(patch)
    }

    /// The server asks for a code that nobody can make: the secret is in no answer, log or
    /// database of ours.
    fn lock(&self) -> Result<Patch, MailError> {
        let (slot, _) = self.password()?;
        let random = [Uuid::new_v4(), Uuid::new_v4()];
        let letters = random.iter().flat_map(|part| part.as_bytes());
        let secret: String = letters
            .map(|byte| char::from(BASE32[usize::from(byte % 32)]))
            .collect();
        Ok(Patch::from_iter([
            (
                format!("credentials/{slot}/otpUrl"),
                code_address(&secret.into())?,
            ),
            (format!("credentials/{slot}/expiresAt"), json!(LOCKED_SINCE)),
        ]))
    }

    /// The part of a patch that changes only the two-step sign-in.
    fn with_two_step(&self, two_step: &TwoStep) -> Result<Patch, MailError> {
        let (slot, found) = self.password()?;
        Ok(match two_step {
            TwoStep::Keep => Patch::new(),
            TwoStep::Remove if found.is_locked() => Patch::new(),
            TwoStep::Remove => {
                Patch::from_iter([(format!("credentials/{slot}/otpUrl"), Value::Null)])
            }
            TwoStep::Lock => self.lock()?,
            TwoStep::Set(secret) => Patch::from_iter([
                (format!("credentials/{slot}/otpUrl"), code_address(secret)?),
                (format!("credentials/{slot}/expiresAt"), Value::Null),
            ]),
        })
    }

    /// App passwords and API keys are in the same list. The owner of the mailbox can create
    /// them, and so can whoever knew the old password: they go with it.
    fn new_password(&self, password: &SecretString) -> Result<Patch, MailError> {
        let (slot, _) = self.password()?;
        let mut patch: Patch = self
            .credentials
            .keys()
            .filter(|other| *other != slot)
            .map(|other| (format!("credentials/{other}"), Value::Null))
            .collect();
        patch.insert(
            format!("credentials/{slot}/secret"),
            password.expose_secret().into(),
        );
        Ok(patch)
    }

    pub fn is(&self, account: &AccountRef) -> bool {
        is_it(account, &self.email_address, self.mark())
    }

    /// Whether it could be an account that is not found under its ID. An alias is enough: what
    /// has the address is not gone.
    fn could_be(&self, account: &AccountRef) -> bool {
        if let (Some(mark), Some(mailbox)) = (self.mark(), account.mailbox) {
            return mark == mailbox;
        }
        let domain = self.email_address.rsplit_once('@').map(|(_, at)| at);
        let own = self
            .aliases
            .values()
            .filter(|alias| alias.domain_id == self.domain_id);
        account.is_called(&self.email_address)
            || domain.is_some_and(|domain| {
                own.map(|alias| format!("{}@{domain}", alias.name))
                    .any(|address| account.is_called(&address))
            })
    }
}

pub(crate) fn mark_among(aliases: &BTreeMap<String, RawAlias>, domain_id: &str) -> Option<Uuid> {
    let mut own = aliases
        .values()
        .filter(|alias| alias.domain_id == domain_id);
    own.find_map(|alias| read_mark(&alias.name))
}

/// Whether the account with the right ID, this address and this mark is the wanted one. The mark
/// decides as soon as there is one: an address can go to somebody else.
pub(crate) fn is_it(account: &AccountRef, address: &str, mark: Option<Uuid>) -> bool {
    match (mark, account.mailbox) {
        (Some(mark), Some(mailbox)) => mark == mailbox,
        _ => account.is_called(address),
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawAlias {
    pub name: String,
    pub domain_id: String,
    pub enable: bool,
}

/// Changes of an object, by the path of each property.
pub(crate) type Patch = serde_json::Map<String, Value>;

const PASSWORD: &str = "Password";
const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
/// [`LOCKED`] as the server writes it.
const LOCKED_SINCE: &str = "2001-01-01T00:00:00Z";

/// The secret of a code in the form that the server wants. It takes any text, and with one that
/// it cannot read nobody could sign in. The names in it are for an app, and no app gets this one.
fn code_address(secret: &SecretString) -> Result<Value, MailError> {
    let secret = secret.expose_secret();
    // 80 bits at least. The server needs whole letters without padding.
    if secret.len() < 16 || !secret.bytes().all(|letter| BASE32.contains(&letter)) {
        return Err(invalid("otpUrl", "not a secret in base32"));
    }
    Ok(json!(format!(
        "otpauth://totp/ResellerMail:mailbox?secret={secret}&issuer=ResellerMail&algorithm=SHA1\
         &digits=6&period=30"
    )))
}

/// The server keeps a single address without its length.
fn as_the_server_says(network: &str) -> String {
    let Some((address, length)) = network.split_once('/') else {
        return network.to_owned();
    };
    match (address.parse::<IpAddr>(), length) {
        (Ok(address @ IpAddr::V4(_)), "32") | (Ok(address @ IpAddr::V6(_)), "128") => {
            address.to_string()
        }
        (Ok(address), length) => format!("{address}/{length}"),
        _ => network.to_owned(),
    }
}

/// [`API_KEYS`] and [`APP_PASSWORDS`] of a new account.
pub(crate) fn no_own_ways_in() -> Value {
    json!({APP_PASSWORDS: 0, API_KEYS: 0})
}

/// The rights of an app password.
fn rights(for_a_phone: bool, active_sync: bool) -> BTreeMap<&'static str, bool> {
    let programs = PROGRAMS
        .iter()
        .filter(|name| !(for_a_phone && name.starts_with("sieve")));
    let more: &[&str] = if for_a_phone && active_sync {
        &ACTIVE_SYNC
    } else {
        &[]
    };
    let all = programs.chain(&DAV).chain(more);
    all.map(|name| (*name, true)).collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCredential {
    #[serde(default)]
    credential_id: String,
    #[serde(rename = "@type")]
    kind: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    created_at: Option<OffsetDateTime>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    expires_at: Option<OffsetDateTime>,
    /// Masked. Present if signing in needs a code.
    #[serde(default)]
    otp_url: Option<String>,
    #[serde(default)]
    allowed_ips: BTreeMap<String, bool>,
    /// Of an app password or a key: less than its account, or all of it.
    #[serde(default)]
    permissions: Value,
}

impl RawCredential {
    fn is_locked(&self) -> bool {
        self.otp_url.is_some() && self.expires_at == Some(LOCKED)
    }

    /// Made by the owner of the mailbox, besides the password.
    fn is_owners(&self) -> bool {
        matches!(self.kind.as_str(), "AppPassword" | "ApiKey")
    }

    fn is_narrow(&self) -> bool {
        self.permissions["@type"] == "Replace"
    }

    fn has_only(&self, rights: &BTreeMap<&str, bool>) -> bool {
        let has = self.permissions["permissions"].as_object();
        self.is_narrow()
            && has.is_some_and(|has| {
                has.len() == rights.len() && rights.keys().all(|name| has.contains_key(*name))
            })
    }

    fn is_for_a_phone(&self) -> bool {
        let has = self.permissions["permissions"].as_object();
        self.is_narrow()
            && has
                .is_some_and(|has| has.contains_key(FOR_A_PHONE) && !has.contains_key(MANAGE_SIEVE))
    }

    /// `None` for the password itself and what else the server may have.
    fn made_by_owner(&self) -> Option<AccountCredential> {
        let kind = match self.kind.as_str() {
            "AppPassword" => CredentialKind::AppPassword,
            "ApiKey" => CredentialKind::ApiKey,
            _ => return None,
        };
        Some(AccountCredential {
            id: self.credential_id.clone(),
            kind,
            description: self.description.clone().unwrap_or_default(),
            created_at: self.created_at,
            expires_at: self.expires_at,
            active_sync: self.is_for_a_phone(),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawForwarder {
    id: String,
    email_address: String,
    domain_id: String,
    description: Option<String>,
    recipients: BTreeMap<String, bool>,
    #[serde(default)]
    aliases: BTreeMap<String, RawAlias>,
}

/// The name of a forwarding address or list that people know. `address` is the one that the
/// server says, in the domain with this ID.
pub(crate) fn known_name(
    address: &str,
    domain_id: &str,
    aliases: &BTreeMap<String, RawAlias>,
) -> String {
    let hidden = address.starts_with(HIDDEN);
    let known = hidden.then(|| {
        let mut names = aliases.values();
        names.find(|alias| !alias.enable && alias.domain_id == domain_id)
    });
    match (known.flatten(), address.rsplit_once('@')) {
        (Some(known), Some((_, domain))) => format!("{}@{domain}", known.name),
        _ => address.to_owned(),
    }
}

impl RawForwarder {
    fn address(&self) -> String {
        known_name(&self.email_address, &self.domain_id, &self.aliases)
    }
}

type PermissionSet = BTreeMap<String, bool>;

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "@type")]
pub(crate) enum Permissions {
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
    pub fn copying() -> Self {
        Self::Replace {
            enabled_permissions: COPYING.map(|name| (name.to_owned(), true)).into(),
            disabled_permissions: PermissionSet::new(),
        }
    }

    fn is_copying(&self) -> bool {
        matches!(self, Self::Replace { enabled_permissions, .. }
            if enabled_permissions.keys().eq(PermissionSet::from(
                COPYING.map(|name| (name.to_owned(), true))).keys()))
    }

    /// What [`Self::with_access`] has decided, as far as it can be seen.
    fn access(&self) -> (AccountAccess, AccountUses) {
        if self.is_copying() {
            let allowed = AccountUses {
                sending: false,
                ..AccountUses::ALL
            };
            return (AccountAccess::Refused, allowed);
        }
        let disabled = match self {
            Self::Inherit => return (AccountAccess::Full, AccountUses::ALL),
            Self::Merge {
                disabled_permissions,
                ..
            }
            | Self::Replace {
                disabled_permissions,
                ..
            } => disabled_permissions,
        };
        let on = |name: &str| !disabled.contains_key(name);
        let access = match (on(EMAIL_RECEIVE), on(AUTHENTICATE)) {
            (false, _) => AccountAccess::Refused,
            (true, false) => AccountAccess::Blocked,
            (true, true) => AccountAccess::Full,
        };
        let allowed = AccountUses {
            imap: on(IMAP),
            pop3: on(POP3),
            manage_sieve: on(MANAGE_SIEVE),
            dav: on(DAV[0]),
            sending: on(EMAIL_SEND),
        };
        (access, allowed)
    }

    /// Changes only the permissions in [`MANAGED`], [`INVITATIONS`] and [`DAV`], and keeps
    /// any other customisation of the account.
    pub fn with_access(self, access: AccountAccess, allowed: AccountUses) -> Self {
        if self.is_copying() {
            // Left over from a copy that was cut off. It is no customisation.
            return Self::Inherit.with_access(access, allowed);
        }
        let blocked: &[&str] = match access {
            AccountAccess::Full => &[],
            AccountAccess::NoSending => &[EMAIL_SEND],
            AccountAccess::Blocked => &[AUTHENTICATE, EMAIL_SEND],
            AccountAccess::Refused => &[AUTHENTICATE, EMAIL_SEND, EMAIL_RECEIVE],
        };
        let uses = [
            (allowed.imap, IMAP),
            (allowed.pop3, POP3),
            (allowed.manage_sieve, MANAGE_SIEVE),
            (allowed.sending, EMAIL_SEND),
        ];
        let unwanted = uses
            .into_iter()
            .filter_map(|(on, name)| (!on).then_some(name));
        let mut blocked: Vec<&str> = blocked.iter().copied().chain(unwanted).collect();
        if blocked.contains(&EMAIL_SEND) {
            blocked.extend(INVITATIONS);
        }
        if !allowed.dav {
            blocked.extend(DAV);
        }
        self.disabling(&[&MANAGED[..], &INVITATIONS, &DAV].concat(), &blocked)
    }

    /// [`Self::with_access`] for somebody who signs in, and what he never can.
    pub fn for_person(self, access: AccountAccess, allowed: AccountUses, locked: bool) -> Self {
        let lock: &[&str] = if locked { &[LOCK] } else { &[] };
        self.with_access(access, allowed)
            .disabling(&[&OWNERS[..], &[LOCK]].concat(), &[&OWNERS, lock].concat())
    }

    /// Of the permissions in `decided`, exactly those in `disabled` are off.
    pub fn disabling(self, decided: &[&str], disabled: &[&str]) -> Self {
        let apply = |mut current: PermissionSet| {
            current.retain(|name, _| !decided.contains(&name.as_str()));
            current.extend(disabled.iter().map(|p| ((*p).to_owned(), true)));
            current
        };
        let (enabled_permissions, current) = match self {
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
        let disabled_permissions = apply(current);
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

pub(crate) fn read_marker(description: Option<&str>) -> Option<Uuid> {
    description?.strip_prefix(OWNER_MARKER)?.parse().ok()
}

impl From<RawDomain> for EngineDomain {
    fn from(raw: RawDomain) -> Self {
        Self {
            owner_ref: read_marker(raw.description.as_deref()),
            id: EngineDomainId(raw.id),
            name: raw.name,
            enabled: raw.enable,
            catch_all: raw.catch_all,
        }
    }
}

/// Domains of names that are not in the domain of their object, by ID.
type Homes = BTreeMap<String, DomainRef>;

/// Names in the own domain, and those in others.
fn split_names(
    aliases: &BTreeMap<String, RawAlias>,
    domain_id: &str,
    homes: &Homes,
) -> (Vec<String>, Vec<MirroredName>) {
    let (own, others): (Vec<&RawAlias>, Vec<&RawAlias>) = aliases
        .values()
        .partition(|alias| alias.domain_id == domain_id);
    let mirrored = others.into_iter().filter_map(|alias| {
        Some(MirroredName {
            local_part: alias.name.clone(),
            domain: homes.get(&alias.domain_id)?.clone(),
        })
    });
    let own = own.into_iter().map(|alias| alias.name.clone());
    (own.collect(), mirrored.collect())
}

impl EngineAccount {
    fn read(raw: RawAccount, homes: &Homes) -> Self {
        let owner_ref = read_marker(raw.description.as_deref());
        let (access, allowed) = raw.permissions.access();
        let (names, mirrored) = split_names(&raw.aliases, &raw.domain_id, homes);
        Self {
            settings: AccountSettings {
                display_name: raw.description.clone().filter(|_| owner_ref.is_none()),
                quota_bytes: raw.quotas.get("maxDiskQuota").copied().unwrap_or_default(),
                aliases: names
                    .into_iter()
                    .filter(|name| !is_masked(name) && read_mark(name).is_none())
                    .collect(),
                mirrored,
                access,
                allowed,
                locked: raw.is_locked(),
                networks: raw
                    .password()
                    .map(|(_, found)| found.allowed_ips.keys().cloned().collect())
                    .unwrap_or_default(),
                programs_only: false,
                active_sync: false,
                app_password_place: false,
            },
            owner_ref,
            two_step: raw.two_step(),
            kind: if raw.is_group() {
                AccountKind::Shared
            } else {
                AccountKind::Person
            },
            member_of: raw
                .member_group_ids
                .iter()
                .filter(|(_, member)| **member)
                .map(|(id, _)| id.clone())
                .collect(),
            copying: raw.permissions.is_copying(),
            account: raw.into(),
        }
    }
}

impl From<RawAccount> for AccountRef {
    fn from(raw: RawAccount) -> Self {
        Self {
            mailbox: raw.mark(),
            former: Vec::new(),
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
pub(crate) fn normalize_domain(name: &str) -> Result<String, MailError> {
    let name = name.trim().trim_end_matches('.').to_ascii_lowercase();
    if name.is_empty() || !name.is_ascii() {
        return Err(invalid(
            "name",
            "domain must be non-empty ASCII; convert international names to punycode first",
        ));
    }
    Ok(name)
}

pub(crate) fn normalize_local_part(name: &str) -> Result<String, MailError> {
    let name = name.trim().to_lowercase();
    if name.is_empty() || name.contains('@') {
        return Err(invalid("name", "expected the part of the address before @"));
    }
    Ok(name)
}

/// Stalwart encodes lists as objects keyed by position. Names, each with its domain, and the
/// mark of the mailbox in this domain, which is switched off.
pub(crate) fn alias_list(
    names: &BTreeSet<(String, String)>,
    mailbox: Option<Uuid>,
    domain_id: &str,
) -> Value {
    let mut list = aliases(names, true);
    if let (Some(mailbox), Value::Object(list)) = (mailbox, &mut list) {
        let mark = json!({"name": mark(mailbox), "domainId": domain_id, "enable": false});
        list.insert(names.len().to_string(), mark);
    }
    list
}

fn aliases(names: &BTreeSet<(String, String)>, enable: bool) -> Value {
    let aliases = names.iter().enumerate().map(|(index, (name, domain_id))| {
        let alias = json!({"name": name, "domainId": domain_id, "enable": enable});
        (index.to_string(), alias)
    });
    Value::Object(aliases.collect())
}

pub(crate) fn check_quota(quota_bytes: u64) -> Result<u64, MailError> {
    // Whether the server reads 0 as "unlimited" is not documented; refuse it.
    if quota_bytes == 0 {
        return Err(invalid("quotas", "quota must be positive"));
    }
    Ok(quota_bytes)
}

pub(crate) const OWNER_MARKER: &str = "resellermail:";

pub(crate) fn owner_marker(owner_ref: Uuid) -> String {
    format!("{OWNER_MARKER}{owner_ref}")
}

/// Whether the server made up this address for a mailbox, to hide the real one.
/// After a move it is an alias that the platform does not know: a masked address
/// belongs to one server, and another cannot be told to use it again.
pub(crate) fn is_masked(local_part: &str) -> bool {
    // `<prefix>.<number>`, the number in base 36 from three parts: its ID with 64
    // bits, and with 32 bits each the time that it lasts and a checksum.
    let Some((prefix, number)) = local_part.split_once('.') else {
        return false;
    };
    let Ok(number) = u128::from_str_radix(number, 36) else {
        return false;
    };
    let [a, b, lasts, checksum] = [96, 64, 32, 0].map(|shift| (number >> shift) as u32);
    !prefix.is_empty() && number != 0 && checksum == a ^ b ^ lasts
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
    /// What was asked for exists, although the answer was this error. Without an answer
    /// the server may still think that it does not.
    pub(crate) async fn after(&self, error: &MailError) -> Result<(), MailError> {
        match error {
            MailError::Unavailable(_) => self.refresh().await,
            _ => Ok(()),
        }
    }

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

    pub(crate) async fn lookup_domain(&self, name: &str) -> Result<Option<RawDomain>, MailError> {
        let ids = self
            .client
            .query("Domain", json!({"name": name}), 1)
            .await?;
        match ids.first() {
            Some(id) => self
                .client
                .get("Domain", id, &DOMAIN_PROPERTIES)
                .await
                .map(Some),
            None => Ok(None),
        }
    }

    /// Refuses the ID of a domain that is not the caller's.
    pub(crate) async fn own_domain(&self, domain: &DomainRef) -> Result<(), MailError> {
        #[derive(Deserialize)]
        struct Mark {
            description: Option<String>,
        }
        let id = &domain.id.0;
        let found: Mark = self.client.get("Domain", id, &["description"]).await?;
        if found.description == Some(owner_marker(domain.owner_ref)) {
            return Ok(());
        }
        Err(MailError::Conflict(format!(
            "domain {id} of the mail server belongs to somebody else"
        )))
    }

    pub(crate) async fn lookup_account(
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

    /// Messages in the queue. They are not shown, only counted and compared.
    async fn waiting(&self, filter: Value) -> Result<Vec<QueuedMessageId>, MailError> {
        let found = self
            .client
            .query_all("QueuedMessage", filter, BATCH)
            .await?;
        found
            .iter()
            .map(|id| {
                QueuedMessageId::parse(id)
                    .ok_or_else(|| MailError::Protocol("unknown form of a queue ID".into()))
            })
            .collect()
    }

    /// Whose the domains of these names are, except the own one of each object.
    async fn homes<'a>(
        &self,
        objects: impl Iterator<Item = (&'a BTreeMap<String, RawAlias>, &'a String)> + Send,
    ) -> Result<Homes, MailError> {
        let ids: BTreeSet<String> = objects
            .flat_map(|(aliases, own)| {
                let ids = aliases.values().map(|alias| &alias.domain_id);
                ids.filter(move |id| *id != own)
            })
            .cloned()
            .collect();
        let ids: Vec<String> = ids.into_iter().collect();
        let mut homes = Homes::new();
        for ids in ids.chunks(PAGE) {
            let found: Vec<RawDomain> = self
                .client
                .get_many("Domain", ids, &DOMAIN_PROPERTIES)
                .await?;
            homes.extend(found.into_iter().map(|raw| {
                let domain = DomainRef {
                    id: EngineDomainId(raw.id.clone()),
                    owner_ref: read_marker(raw.description.as_deref()).unwrap_or_default(),
                };
                (raw.id, domain)
            }));
        }
        Ok(homes)
    }

    /// Name and ID of the domain of each name, after a look at whose domain it is. Those
    /// that are there already need none, so nothing about them delays that a mailbox is
    /// closed.
    async fn checked_names(
        &self,
        names: &[MirroredName],
        there: &BTreeSet<(String, String)>,
    ) -> Result<BTreeSet<(String, String)>, MailError> {
        let mut checked: Vec<&DomainRef> = Vec::new();
        let mut found = BTreeSet::new();
        for name in names {
            let local_part = normalize_local_part(&name.local_part)?;
            let name_there = (local_part, name.domain.id.0.clone());
            if !there.contains(&name_there) && !checked.contains(&&name.domain) {
                self.own_domain(&name.domain).await?;
                checked.push(&name.domain);
            }
            found.insert(name_there);
        }
        Ok(found)
    }

    /// The name of the domain, after a look at whose it is.
    async fn name_of(&self, domain: &DomainRef) -> Result<RawDomain, MailError> {
        let found: RawDomain = self
            .client
            .get("Domain", &domain.id.0, &DOMAIN_PROPERTIES)
            .await?;
        if read_marker(found.description.as_deref()) == Some(domain.owner_ref) {
            return Ok(found);
        }
        Err(MailError::Conflict(format!(
            "domain {} of the mail server belongs to somebody else",
            domain.id.0
        )))
    }

    async fn entries(&self, namespace: &str) -> Result<Vec<Lookup>, MailError> {
        self.entries_with(namespace, &["id", "namespace", "key", "value"])
            .await
    }

    /// Without the values, which can be long.
    async fn keys(&self, namespace: &str) -> Result<Vec<Lookup>, MailError> {
        self.entries_with(namespace, &["id", "namespace", "key"])
            .await
    }

    async fn entries_with(
        &self,
        namespace: &str,
        properties: &[&str],
    ) -> Result<Vec<Lookup>, MailError> {
        let filter = json!({"namespace": namespace});
        let ids = self
            .client
            .query_all("MemoryLookupKeyValue", filter, PAGE)
            .await?;
        let mut entries: Vec<Lookup> = Vec::with_capacity(ids.len());
        for ids in ids.chunks(PAGE) {
            entries.extend(
                self.client
                    .get_many::<Lookup>("MemoryLookupKeyValue", ids, properties)
                    .await?,
            );
        }
        entries.retain(|entry| entry.namespace == namespace && entry.key != EMPTY);
        Ok(entries)
    }

    /// Writes or removes an entry of a list. It counts when this returns, also if it was
    /// there already: perhaps an attempt before was cut off.
    async fn set_entry(
        &self,
        namespace: &str,
        key: &str,
        value: Option<&str>,
    ) -> Result<(), MailError> {
        match value {
            Some(value) => self.write_entry(namespace, key, value).await?,
            None => {
                self.remove_entries(namespace, |known| known == key).await?;
            }
        }
        self.read_lists_again().await
    }

    /// Makes the server take what was written into the lists.
    async fn read_lists_again(&self) -> Result<(), MailError> {
        let action = json!({"@type": "ReloadLookupStores"});
        self.client.create("Action", action).await.map(drop)
    }

    async fn write_entry(&self, namespace: &str, key: &str, value: &str) -> Result<(), MailError> {
        let object = "MemoryLookupKeyValue";
        let entry = json!({
            "namespace": namespace, "key": key, "value": value, "isGlobPattern": false,
        });
        if let Err(refused) = self.client.try_create(object, entry).await? {
            let id = match &refused.object_id {
                Some(existing)
                    if refused.kind == "primaryKeyViolation" && existing.object == object =>
                {
                    existing.id.clone()
                }
                _ => return Err((*refused).into()),
            };
            self.client
                .update(object, &id, json!({"value": value}))
                .await?;
        }
        Ok(())
    }

    /// Says whether there was one.
    async fn remove_entries(
        &self,
        namespace: &str,
        which: impl Fn(&str) -> bool,
    ) -> Result<bool, MailError> {
        let object = "MemoryLookupKeyValue";
        let mut gone = false;
        for entry in self.keys(namespace).await? {
            if which(&entry.key) {
                ignore_missing(self.client.destroy(object, &entry.id).await)?;
                gone = true;
            }
        }
        Ok(gone)
    }

    /// Removes what the rules say about a domain that goes, and about its lists.
    pub(crate) async fn forget_domain(&self, domain: &DomainRef) -> Result<(), MailError> {
        let found = match self.name_of(domain).await {
            Err(MailError::NotFound) => return Ok(()),
            found => found?,
        };
        let mut gone = false;
        for namespace in [ELSEWHERE, QUIET, LISTS, DOORS, EVERYONE] {
            let of = |key: &str| key.rsplit_once('@').map_or(key, |(_, at)| at) == found.name;
            gone |= self.remove_entries(namespace, of).await?;
        }
        // The names of the company last: see `set_company_rules`.
        for namespace in COMPANY_LISTS.into_iter().rev() {
            let of = |key: &str| domain_of(key) == found.name;
            gone |= self.remove_entries(namespace, of).await?;
        }
        if gone {
            self.read_lists_again().await?;
        }
        Ok(())
    }

    /// Takes the names in this domain from mailboxes and lists of other ones, for example
    /// of its main domain. With `everything`, what belongs to it is destroyed; otherwise
    /// that keeps the domain.
    pub(crate) async fn empty_domain(
        &self,
        id: &EngineDomainId,
        everything: bool,
    ) -> Result<(), MailError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Holder {
            domain_id: String,
            #[serde(default)]
            aliases: BTreeMap<String, RawAlias>,
        }
        // The refusal names what is left in the domain, perhaps not everything.
        loop {
            let refused = match self.client.try_destroy("Domain", &id.0).await? {
                Ok(()) => return Ok(()),
                Err(refused) if refused.kind == "objectIsLinked" => refused,
                Err(refused) => return ignore_missing(Err((*refused).into())),
            };
            let mut others = refused.linked_objects;
            others.retain(|linked| linked.object != "DkimSignature");
            if others.is_empty() {
                return Ok(());
            }
            let mut progress = false;
            for linked in others {
                let object = linked.object.as_str();
                if !matches!(object, "Account" | "MailingList") {
                    return Err(MailError::InUse);
                }
                let properties = ["domainId", "aliases"];
                let holder: Holder = match self.client.get(object, &linked.id, &properties).await {
                    Err(MailError::NotFound) => continue,
                    holder => holder?,
                };
                let done = if holder.domain_id == id.0 {
                    if !everything {
                        return Err(MailError::InUse);
                    }
                    self.client.destroy(object, &linked.id).await
                } else {
                    // As they are: the names of a list have to stay switched off.
                    let kept = holder.aliases.into_values();
                    let kept: BTreeMap<String, RawAlias> = kept
                        .filter(|alias| alias.domain_id != id.0)
                        .enumerate()
                        .map(|(index, alias)| (index.to_string(), alias))
                        .collect();
                    let patch = json!({"aliases": kept});
                    self.client.update(object, &linked.id, patch).await
                };
                progress |= done.is_ok();
                ignore_missing(done)?;
            }
            if !progress {
                return Err(MailError::Busy);
            }
        }
    }

    async fn needs_rules(&self) -> Result<(), MailError> {
        if self.rules().await? >= RULES {
            return Ok(());
        }
        Err(MailError::Conflict(
            "the mail server does not have the rules for this yet".into(),
        ))
    }

    /// Leads from the names of a list to the hidden one, and from no name that it had before.
    /// Repeated each time: perhaps an attempt before was cut off.
    async fn open_doors(&self, id: &str) -> Result<(), MailError> {
        let list = self.raw_forwarder(id).await?;
        let domains: BTreeSet<String> =
            list.aliases.values().map(|a| a.domain_id.clone()).collect();
        let domains: Vec<String> = domains.into_iter().collect();
        let mut names = BTreeMap::new();
        for ids in domains.chunks(PAGE) {
            let found: Vec<RawDomain> = self
                .client
                .get_many("Domain", ids, &DOMAIN_PROPERTIES)
                .await?;
            names.extend(found.into_iter().map(|domain| (domain.id, domain.name)));
        }
        let names: BTreeSet<String> = list
            .aliases
            .values()
            .filter_map(|alias| {
                let domain = names.get(&alias.domain_id)?;
                Some(format!("{}@{domain}", alias.name))
            })
            .collect();
        self.close_doors(&list.email_address, &names).await?;
        for name in &names {
            self.set_entry(DOORS, name, Some(&list.email_address))
                .await?;
        }
        Ok(())
    }

    /// An alias that is gone closes nothing: only the door leads to the list.
    async fn close_doors(&self, hidden: &str, but: &BTreeSet<String>) -> Result<(), MailError> {
        for door in self.entries(DOORS).await? {
            if door.value == hidden && !but.contains(&door.key) {
                self.set_entry(DOORS, &door.key, None).await?;
            }
        }
        Ok(())
    }

    async fn raw_forwarder(&self, id: &str) -> Result<RawForwarder, MailError> {
        self.client
            .get("MailingList", id, &FORWARDER_PROPERTIES)
            .await
    }

    pub(crate) async fn raw_account(&self, id: &str) -> Result<RawAccount, MailError> {
        self.client.get("Account", id, &ACCOUNT_PROPERTIES).await
    }

    /// The account, if the ID still belongs to this mailbox.
    /// Of those that the owner made.
    async fn remove_credentials(
        &self,
        account: &AccountRef,
        wanted: impl Fn(&str) -> bool + Send,
    ) -> Result<(), MailError> {
        let current = self.own_account(account).await?;
        let patch: Patch = current
            .credentials
            .iter()
            .filter(|(_, found)| found.is_owners() && wanted(&found.credential_id))
            .map(|(slot, _)| (format!("credentials/{slot}"), Value::Null))
            .collect();
        if patch.is_empty() {
            return Ok(());
        }
        self.client
            .update("Account", &account.id, Value::Object(patch))
            .await
    }

    pub(crate) async fn own_account(&self, account: &AccountRef) -> Result<RawAccount, MailError> {
        let found = self.raw_account(&account.id).await?;
        if found.is(account) {
            Ok(found)
        } else {
            Err(MailError::NotFound)
        }
    }
}

/// How often a new domain can still get a DKIM key while it is deleted: the server makes
/// two of them, which takes seconds on a busy machine.
const KEY_ATTEMPTS: u32 = 10;
const KEY_PAUSE: Duration = Duration::from_millis(500);

/// Whether a failed create may still have happened: either no answer came
/// back, or an object of that name turned up in the meantime.
pub(crate) fn may_exist(error: &MailError) -> bool {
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

pub(crate) fn adopt_account(
    existing: RawAccount,
    marker: &str,
) -> Result<Provisioned<AccountRef>, MailError> {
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
                    catch_all: None,
                },
                created: true,
            }),
            Err(error) if may_exist(&error) => match self.lookup_domain(&name).await {
                Ok(Some(existing)) => {
                    let adopted = adopt_domain(existing, &marker)?;
                    self.after(&error).await?;
                    Ok(adopted)
                }
                _ => Err(error),
            },
            Err(error) => Err(error),
        }
    }

    async fn find_domain(&self, name: &str) -> Result<Option<EngineDomain>, MailError> {
        let name = normalize_domain(name)?;
        Ok(self.lookup_domain(&name).await?.map(Into::into))
    }

    async fn list_domains(&self) -> Result<Vec<EngineDomain>, MailError> {
        let ids = self.client.query_all("Domain", json!({}), PAGE).await?;
        let mut domains = Vec::with_capacity(ids.len());
        for ids in ids.chunks(PAGE) {
            let found: Vec<RawDomain> = self
                .client
                .get_many("Domain", ids, &DOMAIN_PROPERTIES)
                .await?;
            domains.extend(found.into_iter().map(EngineDomain::from));
        }
        Ok(domains)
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

    async fn refresh(&self) -> Result<(), MailError> {
        let action = json!({"@type": "InvalidateCaches"});
        self.client.create("Action", action).await.map(drop)
    }

    async fn set_domain_enabled(&self, domain: &DomainRef, enabled: bool) -> Result<(), MailError> {
        self.own_domain(domain).await?;
        self.client
            .update("Domain", &domain.id.0, json!({"enable": enabled}))
            .await?;
        if !enabled {
            // The server remembers people who read with JMAP, and what they may do, for up to
            // an hour. Only a change of their account ends that.
            self.refresh().await?;
        }
        Ok(())
    }

    async fn delete_domain(&self, id: &EngineDomainId) -> Result<(), MailError> {
        let mut attempts = 0;
        loop {
            // The refusal names what is left. Everything but DKIM keys belongs to
            // the customer, and before the first one nothing has been changed yet.
            match self.client.try_destroy("Domain", &id.0).await? {
                Ok(()) => return Ok(()),
                Err(refused)
                    if attempts < KEY_ATTEMPTS
                        && refused.kind == "objectIsLinked"
                        && refused
                            .linked_objects
                            .iter()
                            .all(|linked| linked.object == "DkimSignature") => {}
                Err(refused) => return ignore_missing(Err((*refused).into())),
            }
            if attempts == 0 {
                // Stops the server from generating new keys while the old ones go. It
                // finishes those that it is making already.
                let manual = json!({"dkimManagement": {"@type": "Manual"}});
                match self.client.update("Domain", &id.0, manual).await {
                    Err(MailError::NotFound) => return Ok(()),
                    result => result?,
                }
            } else {
                tokio::time::sleep(KEY_PAUSE).await;
            }
            let filter = json!({"domainId": id.0});
            for key in self.client.query("DkimSignature", filter, 100).await? {
                ignore_missing(self.client.destroy("DkimSignature", &key).await)?;
            }
            attempts += 1;
        }
    }

    async fn rules(&self) -> Result<u32, MailError> {
        #[derive(Deserialize)]
        struct Listed {
            list: Vec<Script>,
        }
        #[derive(Deserialize)]
        struct Script {
            name: String,
            contents: String,
        }
        let found = async {
            let scripts: Listed = self
                .client
                .call("x:SieveSystemScript/get", json!({"ids": null}))
                .await?;
            let ways: Value = self
                .client
                .get("MtaOutboundStrategy", "singleton", &["route"])
                .await?;
            Ok::<_, MailError>((scripts.list, ways))
        };
        let (scripts, ways) = match found.await {
            Ok(found) => found,
            // A key from before these rules.
            Err(MailError::Forbidden(_)) => return Ok(0),
            Err(error) => return Err(error),
        };
        let numbers = ["resellermail-sender", "resellermail-recipient"].map(|name| {
            let script = scripts.iter().find(|script| script.name == name)?;
            let first = script.contents.lines().next()?;
            first.strip_prefix(RULES_MARKER)?.trim().parse::<u32>().ok()
        });
        let known = numbers.into_iter().map(Option::unwrap_or_default).min();
        let sends = ways["route"]
            .to_string()
            .contains(&format!("key_exists('{ELSEWHERE}'"));
        Ok(known.filter(|_| sends).unwrap_or_default())
    }

    async fn set_catch_all(
        &self,
        domain: &DomainRef,
        address: Option<&str>,
    ) -> Result<(), MailError> {
        let found = self.name_of(domain).await?;
        let address = address.map(str::to_lowercase);
        if let Some(address) = &address {
            let at_home = address
                .rsplit_once('@')
                .is_some_and(|(name, at)| !name.is_empty() && at == found.name);
            if !at_home {
                return Err(invalid(
                    "catchAllAddress",
                    "expected an address of the domain",
                ));
            }
            self.needs_rules().await?;
        }
        if found.catch_all != address {
            let patch = json!({"catchAllAddress": address});
            self.client.update("Domain", &found.id, patch).await?;
        }
        Ok(())
    }

    async fn set_elsewhere(&self, domain: &DomainRef, elsewhere: bool) -> Result<(), MailError> {
        let found = self.name_of(domain).await?;
        // For names that have no mailbox. The rule that refuses them to strangers looks
        // at the list, so it has to be there first, and to stay last.
        let relaying = json!({"allowRelaying": elsewhere});
        if elsewhere {
            self.needs_rules().await?;
            self.set_entry(ELSEWHERE, &found.name, Some("1")).await?;
            self.client.update("Domain", &found.id, relaying).await
        } else {
            self.client.update("Domain", &found.id, relaying).await?;
            self.set_entry(ELSEWHERE, &found.name, None).await
        }
    }

    async fn set_quiet(&self, domain: &DomainRef, quiet: bool) -> Result<(), MailError> {
        let found = self.name_of(domain).await?;
        if quiet {
            self.needs_rules().await?;
        }
        let value = quiet.then_some("1");
        self.set_entry(QUIET, &found.name, value).await
    }

    async fn set_list(
        &self,
        address: &str,
        writers: Option<&ListWriters>,
    ) -> Result<(), MailError> {
        let address = address.trim().to_lowercase();
        let value = match writers {
            None => {
                self.set_entry(LISTS, &address, None).await?;
                return self.set_entry(DOORS, &address, None).await;
            }
            Some(ListWriters::Everybody) => EVERYBODY.to_owned(),
            Some(ListWriters::Only(domains)) => {
                let mut value = String::from("|");
                for domain in domains {
                    value.push_str(&normalize_domain(domain)?);
                    value.push('|');
                }
                value
            }
        };
        self.needs_rules().await?;
        self.set_entry(LISTS, &address, Some(&value)).await
    }

    async fn set_everyone(&self, address: &str, everyone: bool) -> Result<(), MailError> {
        let address = address.trim().to_lowercase();
        self.set_entry(EVERYONE, &address, everyone.then_some("1"))
            .await
    }

    async fn lookups(&self) -> Result<Lookups, MailError> {
        let keys = |entries: Vec<Lookup>| entries.into_iter().map(|entry| entry.key).collect();
        let lists = self.entries(LISTS).await?;
        let writers = |value: &str| {
            if value == EVERYBODY {
                return ListWriters::Everybody;
            }
            let names = value.split('|').filter(|name| !name.is_empty());
            ListWriters::Only(names.map(str::to_owned).collect())
        };
        Ok(Lookups {
            elsewhere: keys(self.entries(ELSEWHERE).await?),
            quiet: keys(self.entries(QUIET).await?),
            everyone: keys(self.entries(EVERYONE).await?),
            doors: self
                .entries(DOORS)
                .await?
                .into_iter()
                .filter_map(|entry| {
                    let list = HiddenName::of(&entry.value)?;
                    Some((entry.key, list))
                })
                .collect(),
            lists: lists
                .into_iter()
                .map(|entry| (entry.key, writers(&entry.value)))
                .collect(),
        })
    }

    async fn set_company_rules(
        &self,
        domains: &BTreeMap<String, DomainRules>,
    ) -> Result<(), MailError> {
        let mut wanted = RuleEntries::new();
        for (domain, rules) in domains {
            wanted.extend(rules.entries(domain)?);
        }
        if !wanted.is_empty() {
            self.needs_rules().await?;
        }
        // Who is for the inside may write to the domains of the company: these come first and go
        // last, or a mailbox could write to nobody in between.
        for ((list, key), value) in wanted.iter().filter(|((list, _), _)| list == COMPANY) {
            self.write_entry(list, key, value).await?;
        }
        for ((list, key), value) in wanted.iter().filter(|((list, _), _)| list != COMPANY) {
            self.write_entry(list, key, value).await?;
        }
        for list in COMPANY_LISTS.into_iter().rev() {
            self.remove_entries(list, |key| {
                domains.contains_key(domain_of(key))
                    && !wanted.contains_key(&(list.to_owned(), key.to_owned()))
            })
            .await?;
        }
        self.read_lists_again().await
    }

    async fn company_rules(&self) -> Result<BTreeMap<String, RuleEntries>, MailError> {
        let mut domains = BTreeMap::<String, RuleEntries>::new();
        for list in COMPANY_LISTS {
            for entry in self.entries(list).await? {
                let of = domains.entry(domain_of(&entry.key).to_owned()).or_default();
                of.insert((list.to_owned(), entry.key), entry.value);
            }
        }
        Ok(domains)
    }

    async fn create_account(
        &self,
        request: CreateAccountRequest,
    ) -> Result<Provisioned<AccountRef>, MailError> {
        let local_part = normalize_local_part(&request.local_part)?;
        let quota = check_quota(request.quota_bytes)?;
        let marker = owner_marker(request.owner_ref);
        self.own_domain(&request.domain).await?;
        let domain_id = request.domain.id.0.as_str();
        if let Some(existing) = self.lookup_account(domain_id, &local_part).await? {
            return adopt_account(existing, &marker);
        }
        let value = json!({
            "@type": "User",
            "name": local_part,
            "domainId": domain_id,
            "description": marker,
            "roles": {"@type": "User"},
            "permissions": Permissions::Inherit
                .for_person(AccountAccess::Refused, AccountUses::ALL, false),
            "quotas": {"maxDiskQuota": quota, APP_PASSWORDS: 0, API_KEYS: 0},
            "aliases": alias_list(&BTreeSet::new(), Some(request.owner_ref), domain_id),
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
                    Ok(Some(existing)) => {
                        let adopted = adopt_account(existing, &marker)?;
                        self.after(&error).await?;
                        Ok(adopted)
                    }
                    _ => Err(error),
                }
            }
            Err(error) => Err(error),
        }
    }

    async fn find_new_account(
        &self,
        domain: &DomainRef,
        local_part: &str,
        owner_ref: Uuid,
    ) -> Result<Option<AccountRef>, MailError> {
        let local_part = normalize_local_part(local_part)?;
        self.own_domain(domain).await?;
        let found = self.lookup_account(&domain.id.0, &local_part).await?;
        let marker = owner_marker(owner_ref);
        Ok(found
            .filter(|account| account.description.as_ref() == Some(&marker))
            .map(Into::into))
    }

    async fn check_account(&self, account: &AccountRef) -> Result<(), MailError> {
        self.own_account(account).await.map(drop)
    }

    async fn configure_account(
        &self,
        account: &AccountRef,
        settings: &AccountSettings,
    ) -> Result<AccountState, MailError> {
        let quota = check_quota(settings.quota_bytes)?;
        let current = self.own_account(account).await?;
        let person = !current.is_group();
        // Seen a moment ago, on the server itself: whoever has set it up is never locked out.
        let two_step = current.two_step();
        let locked = person && settings.locked && !two_step;
        let mut state = AccountState {
            used_bytes: current.used_disk_quota,
            changed: false,
            credentials: current
                .credentials
                .values()
                .filter_map(RawCredential::made_by_owner)
                .collect(),
            two_step,
            locked,
        };
        let name = account
            .address
            .rsplit_once('@')
            .map_or("", |(name, _)| name);
        let name = normalize_local_part(name)?;
        let renamed = current.email_address.rsplit_once('@').map(|(name, _)| name) != Some(&*name);
        let usual = current
            .permissions
            .clone()
            .with_access(settings.access, settings.allowed);
        // What follows is no sign that somebody changed anything there: an account from before
        // gets the rights of today, and the time of its owner ends.
        state.changed = usual != current.permissions;
        let permissions = if person {
            usual.for_person(settings.access, settings.allowed, locked)
        } else {
            usual
        };
        let access = (permissions != current.permissions)
            .then(|| ("permissions".to_owned(), json!(permissions)));
        let sign_in = if person {
            current.sign_in(settings, locked)?
        } else {
            Patch::new()
        };
        // Together with a new name: nobody opens it with one that is not its own any more, and it
        // does not open under the name of a closed one.
        if !renamed {
            let patch: Patch = access.clone().into_iter().chain(sign_in.clone()).collect();
            if !patch.is_empty() {
                let patch = Value::Object(patch);
                self.client.update("Account", &account.id, patch).await?;
            }
        }

        let mut patch = Patch::new();
        if current.description != settings.display_name {
            patch.insert("description".into(), json!(settings.display_name));
        }
        if current.quotas.get("maxDiskQuota") != Some(&quota) {
            patch.insert("quotas/maxDiskQuota".into(), quota.into());
        }
        let home = &current.domain_id;
        let mailbox = account.mailbox.or(current.mark());
        let is_mark = |alias: &RawAlias| read_mark(&alias.name).is_some();
        // Name and domain.
        let names = current.aliases.values().filter(|alias| !is_mark(alias));
        let existing: BTreeSet<(String, String)> = names
            .map(|alias| (alias.name.clone(), alias.domain_id.clone()))
            .collect();
        let mut wanted = self.checked_names(&settings.mirrored, &existing).await?;
        for name in &settings.aliases {
            wanted.insert((normalize_local_part(name)?, home.clone()));
        }
        wanted.extend(existing.iter().filter(|(name, _)| is_masked(name)).cloned());
        let gone = renamed || !existing.is_subset(&wanted);
        let mut aliases = current.aliases.values();
        let switched = aliases.any(|alias| alias.enable == is_mark(alias));
        if existing != wanted || switched {
            patch.insert("aliases".into(), alias_list(&wanted, mailbox, home));
        }
        if renamed {
            patch.insert("name".into(), name.into());
        }
        state.changed |= !patch.is_empty();
        if renamed {
            patch.extend(access.clone());
            patch.extend(sign_in.clone());
        }
        if current.mark() != mailbox {
            // Nobody has changed anything there: the account is from before there were marks.
            patch.insert("aliases".into(), alias_list(&wanted, mailbox, home));
        }
        if !patch.is_empty() {
            let patch = Value::Object(patch);
            let result = self.client.update("Account", &account.id, patch).await;
            if matches!(result, Err(MailError::Conflict(_))) {
                let mut patch = serde_json::Map::new();
                if !existing.is_subset(&wanted) {
                    // Another account still has a new name, and perhaps waits for
                    // one of the old ones here.
                    let kept = existing.intersection(&wanted).cloned().collect();
                    patch.insert("aliases".into(), alias_list(&kept, mailbox, home));
                }
                // Without its name it does not open, but nothing holds up that it closes.
                let closes = matches!(
                    settings.access,
                    AccountAccess::Blocked | AccountAccess::Refused
                );
                patch.extend(access.filter(|_| renamed && closes));
                if renamed && (closes || locked) {
                    patch.extend(sign_in);
                }
                if !patch.is_empty() {
                    let patch = Value::Object(patch);
                    self.client.update("Account", &account.id, patch).await?;
                }
            }
            result?;
            if gone {
                // The server remembers for up to an hour who signed in with JMAP under which
                // name. The next owner of the name would get into this mailbox with the same
                // password.
                self.refresh().await?;
            }
        }
        Ok(state)
    }

    async fn set_password(
        &self,
        account: &AccountRef,
        password: &SecretString,
        two_step: TwoStep,
    ) -> Result<(), MailError> {
        let current = self.own_account(account).await?;
        let mut patch = current.new_password(password)?;
        patch.extend(current.with_two_step(&two_step)?);
        self.client
            .update("Account", &account.id, Value::Object(patch))
            .await
    }

    async fn set_two_step(
        &self,
        account: &AccountRef,
        password: &SecretString,
        secret: Option<&SecretString>,
    ) -> Result<(), MailError> {
        let current = self.own_account(account).await?;
        let two_step = secret.map_or(TwoStep::Remove, |secret| TwoStep::Set(secret.clone()));
        let mut patch = current.with_two_step(&two_step)?;
        let (slot, _) = current.password()?;
        let password = password.expose_secret().into();
        patch.insert(format!("credentials/{slot}/secret"), password);
        self.client
            .update("Account", &account.id, Value::Object(patch))
            .await
    }

    async fn old_mail_is_encrypted(&self, account: &AccountRef) -> Result<bool, MailError> {
        self.is_encrypted(account).await
    }

    async fn open_old_mail(
        &self,
        from: &AccountRef,
        to: &AccountRef,
        folder: &str,
    ) -> Result<Box<dyn OldMail>, MailError> {
        self.open_for_copy(from, to, folder).await
    }

    async fn close_old_mail(&self, from: &AccountRef) -> Result<(), MailError> {
        self.close_after_copy(from).await
    }

    async fn revoke_app_passwords(&self, account: &AccountRef) -> Result<(), MailError> {
        self.remove_credentials(account, |_| true).await
    }

    async fn remove_app_passwords(
        &self,
        account: &AccountRef,
        ids: &[String],
    ) -> Result<(), MailError> {
        self.remove_credentials(account, |id| ids.iter().any(|wanted| wanted == id))
            .await
    }

    async fn waiting_from(&self, sender: &str) -> Result<Vec<QueuedMessageId>, MailError> {
        // Without a property that the filter knows, the server answers with everything.
        if !sender.contains('@') {
            return Err(MailError::Protocol("not the address of a sender".into()));
        }
        self.waiting(json!({"returnPath": sender})).await
    }

    async fn waiting_to(&self, recipient: &str) -> Result<Vec<QueuedMessageId>, MailError> {
        let Some((name, domain)) = recipient.rsplit_once('@') else {
            return Err(MailError::Protocol("not the address of a recipient".into()));
        };
        let mut found = self.waiting(json!({"to": recipient})).await?;
        // The server delivers name+x@ like name@, and compares only one part of an address.
        let extended = self.waiting(json!({"to": format!("{name}+")})).await?;
        if !extended.is_empty() {
            let there = self.waiting(json!({"to": format!("@{domain}")})).await?;
            found.extend(extended.into_iter().filter(|id| there.contains(id)));
        }
        Ok(found)
    }

    async fn cancel_waiting(&self, messages: &[QueuedMessageId]) -> Result<TakenOut, MailError> {
        let mut taken = TakenOut::default();
        for messages in messages.chunks(BATCH) {
            let ids: Vec<&str> = messages.iter().map(QueuedMessageId::as_str).collect();
            let response: SetResponse = self
                .client
                .call("x:QueuedMessage/set", json!({"destroy": ids}))
                .await?;
            for (id, refused) in response.not_destroyed {
                match MailError::from(refused) {
                    MailError::NotFound => taken.gone.extend(QueuedMessageId::parse(&id)),
                    error => taken.problem = Some(error),
                }
            }
        }
        Ok(taken)
    }

    async fn delete_account(
        &self,
        domain: &DomainRef,
        account: &AccountRef,
    ) -> Result<(), MailError> {
        match self.own_account(account).await {
            Ok(found) => {
                // The server keeps what somebody can still open.
                if found.is_group() {
                    self.replace_members(account, &[]).await?;
                }
                return ignore_missing(self.client.destroy("Account", &account.id).await);
            }
            Err(MailError::NotFound) => {}
            Err(error) => return Err(error),
        }
        // Gone, or the ID is wrong.
        self.own_domain(domain).await?;
        // A search by name would not find it under another one.
        let filter = json!({"domainId": domain.id.0});
        let ids = self.client.query_all("Account", filter, PAGE).await?;
        for ids in ids.chunks(PAGE) {
            let found: Vec<RawAccount> = self
                .client
                .get_many("Account", ids, &ACCOUNT_PROPERTIES)
                .await?;
            if found.iter().any(|found| found.could_be(account)) {
                return Err(MailError::Conflict(format!(
                    "account {} has another ID or belongs to another mailbox",
                    account.address
                )));
            }
        }
        Ok(())
    }

    async fn list_accounts(&self, domain: &DomainRef) -> Result<Vec<String>, MailError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Address {
            email_address: String,
        }
        self.own_domain(domain).await?;
        let filter = json!({"domainId": domain.id.0});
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

    async fn describe_accounts(&self, domain: &DomainRef) -> Result<Vec<EngineAccount>, MailError> {
        self.own_domain(domain).await?;
        let filter = json!({"domainId": domain.id.0});
        let ids = self.client.query_all("Account", filter, PAGE).await?;
        let mut accounts = Vec::with_capacity(ids.len());
        for ids in ids.chunks(PAGE) {
            let found: Vec<RawAccount> = self
                .client
                .get_many("Account", ids, &ACCOUNT_PROPERTIES)
                .await?;
            let homes = self
                .homes(found.iter().map(|raw| (&raw.aliases, &raw.domain_id)))
                .await?;
            accounts.extend(
                found
                    .into_iter()
                    .map(|raw| EngineAccount::read(raw, &homes)),
            );
        }
        Ok(accounts)
    }

    async fn create_group(
        &self,
        request: CreateGroupRequest,
    ) -> Result<Provisioned<AccountRef>, MailError> {
        self.provide_group(request).await
    }

    async fn set_members(
        &self,
        group: &AccountRef,
        members: &[AccountRef],
    ) -> Result<bool, MailError> {
        self.replace_members(group, members).await
    }

    async fn list_forwarders(&self) -> Result<Vec<EngineForwarder>, MailError> {
        let ids = self
            .client
            .query_all("MailingList", json!({}), PAGE)
            .await?;
        let mut forwarders = Vec::with_capacity(ids.len());
        for ids in ids.chunks(PAGE) {
            let found: Vec<RawForwarder> = self
                .client
                .get_many("MailingList", ids, &FORWARDER_PROPERTIES)
                .await?;
            let homes = self
                .homes(found.iter().map(|raw| (&raw.aliases, &raw.domain_id)))
                .await?;
            forwarders.extend(found.into_iter().map(|raw| EngineForwarder {
                mirrored: split_names(&raw.aliases, &raw.domain_id, &homes).1,
                address: raw.address(),
                hidden_name: HiddenName::of(&raw.email_address),
                id: EngineForwarderId(raw.id),
                owner_ref: read_marker(raw.description.as_deref()),
                destinations: raw.recipients.into_keys().collect(),
            }));
        }
        Ok(forwarders)
    }

    async fn provide_forwarder(
        &self,
        request: ForwarderRequest,
    ) -> Result<EngineForwarderId, MailError> {
        let marker = owner_marker(request.owner_ref);
        let recipients = destination_set(&request.destinations)?;
        self.own_domain(&request.domain).await?;
        let mirrored = self
            .checked_names(&request.mirrored, &BTreeSet::new())
            .await?;
        let local_part = normalize_local_part(&request.local_part)?;
        let home = &request.domain.id.0;
        let (name, names) = if let Some(hidden) = request.list {
            self.needs_rules().await?;
            let mut names = mirrored;
            names.insert((local_part, home.clone()));
            (hidden.local_part(), names)
        } else {
            (local_part, mirrored)
        };
        let aliases = aliases(&names, request.list.is_none());
        let value = json!({
            "name": name,
            "domainId": home,
            "description": marker,
            "recipients": recipients,
            "aliases": aliases,
        });
        // Addresses cannot be searched for exactly, but a refusal names the
        // object that has the address. That can also be the holder of a mirrored name.
        let refused = match self.client.try_create("MailingList", value).await? {
            Ok(id) => {
                if request.list.is_some() {
                    self.open_doors(&id).await?;
                }
                return Ok(EngineForwarderId(id));
            }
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
            // Not its address: that can be the hidden name of a list.
            return Err(MailError::Conflict(
                "the address or a second name belongs to another owner".into(),
            ));
        }
        let known: BTreeSet<(String, String)> = existing
            .aliases
            .values()
            .map(|alias| (alias.name.clone(), alias.domain_id.clone()))
            .collect();
        let switched = existing
            .aliases
            .values()
            .any(|a| a.enable == request.list.is_some());
        // Lists were once called by their ID, which many people know.
        let renamed =
            request.list.is_some() && HiddenName::of(&existing.email_address) != request.list;
        if existing.recipients != recipients || known != names || switched || renamed {
            let mut patch = json!({"recipients": recipients, "aliases": aliases});
            if renamed {
                // A door to a name that is gone would lead to whoever gets the mail to unknown
                // names. Without a door senders are told to come back.
                self.close_doors(&existing.email_address, &BTreeSet::new())
                    .await?;
                patch["name"] = name.into();
            }
            self.client.update("MailingList", &id, patch).await?;
        }
        if request.list.is_some() {
            self.open_doors(&id).await?;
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
                if found.email_address.starts_with(HIDDEN) {
                    self.close_doors(&found.email_address, &BTreeSet::new())
                        .await?;
                }
                ignore_missing(self.client.destroy("MailingList", &id.0).await)
            }
            result => ignore_missing(result.map(drop)),
        }
    }

    async fn phones(&self, account: &AccountRef) -> Result<Option<Vec<EnginePhone>>, MailError> {
        self.own_account(account).await?;
        phones::list(&self.client, account).await
    }

    async fn remove_phone(&self, account: &AccountRef, slot: u16) -> Result<(), MailError> {
        self.own_account(account).await?;
        phones::remove(&self.client, account, slot).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use AccountAccess::{Blocked, Full, NoSending, Refused};

    const ALL: AccountUses = AccountUses::ALL;

    /// Without [`INVITATIONS`], which must go together with [`EMAIL_SEND`].
    fn blocked(permissions: &Permissions) -> Vec<&str> {
        let mut names = disabled(permissions);
        let sending = !names.contains(&EMAIL_SEND);
        for name in INVITATIONS {
            assert_eq!(!names.contains(&name), sending, "{name}");
        }
        names.retain(|name| !INVITATIONS.contains(name));
        names
    }

    fn disabled(permissions: &Permissions) -> Vec<&str> {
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
                let permissions = Permissions::Inherit
                    .with_access(before, ALL)
                    .with_access(access, ALL);
                assert_eq!(blocked(&permissions), expected, "{before:?} to {access:?}");
            }
        }
        assert_eq!(
            Permissions::Inherit
                .with_access(Refused, ALL)
                .with_access(Full, ALL),
            Permissions::Inherit
        );
    }

    #[test]
    fn whatever_one_rule_forbids_is_forbidden() {
        let allowed = AccountUses {
            imap: false,
            sending: false,
            ..ALL
        };
        let open = Permissions::Inherit.with_access(Full, allowed);
        assert_eq!(blocked(&open), [EMAIL_SEND, IMAP]);
        // Sending was off already, so nothing changes and no connection ends.
        assert_eq!(open.clone().with_access(NoSending, allowed), open);
        let closed = open.clone().with_access(Refused, allowed);
        assert_eq!(
            blocked(&closed),
            [AUTHENTICATE, EMAIL_RECEIVE, EMAIL_SEND, IMAP]
        );
        // Lifting a block brings back what the owner had chosen.
        assert_eq!(closed.with_access(Full, allowed), open);
        let no_programs = AccountUses {
            pop3: false,
            manage_sieve: false,
            ..ALL
        };
        let changed = open.with_access(Full, no_programs);
        assert_eq!(blocked(&changed), [POP3, MANAGE_SIEVE]);
        assert_eq!(changed.with_access(Full, ALL), Permissions::Inherit);
    }

    #[test]
    fn calendars_of_phones_are_a_switch_of_their_own() {
        let allowed = AccountUses { dav: false, ..ALL };
        let closed = Permissions::Inherit.with_access(Full, allowed);
        assert_eq!(blocked(&closed).len(), DAV.len());
        assert!(blocked(&closed).iter().all(|name| name.starts_with("dav")));
        assert_eq!(closed.access(), (Full, allowed));
        assert_eq!(closed.with_access(Full, ALL), Permissions::Inherit);
    }

    #[test]
    fn access_is_read_back() {
        let uses = AccountUses { pop3: false, ..ALL };
        for access in [Full, Blocked, Refused] {
            let (found, allowed) = Permissions::Inherit.with_access(access, uses).access();
            assert_eq!(found, access);
            let sending = access == Full;
            assert_eq!(allowed, AccountUses { sending, ..uses });
        }
    }

    #[test]
    fn unrelated_permissions_stay() {
        let custom = Permissions::Merge {
            enabled_permissions: PermissionSet::new(),
            disabled_permissions: [("jmapWebSocket".to_owned(), true)].into(),
        };
        let restored = custom
            .clone()
            .with_access(Refused, ALL)
            .with_access(Full, ALL);
        assert_eq!(restored, custom);
    }

    #[test]
    fn permissions_use_the_wire_format() {
        assert_eq!(
            serde_json::to_value(Permissions::Inherit.with_access(Blocked, ALL)).unwrap(),
            json!({
                "@type": "Merge",
                "enabledPermissions": {},
                "disabledPermissions": {
                    "authenticate": true, "emailSend": true, "calendarSchedulingSend": true,
                    "calendarPollInvite": true, "calendarPollPublicLink": true,
                    "calendarBookingPublish": true
                }
            })
        );
    }

    #[test]
    fn masked_addresses_are_recognised() {
        // Made by a server.
        assert!(is_masked("shop.aa9b6bjp1m26vgqwbwov3wpp"));
        assert!(is_masked("xeurfws6knmqiej8.aa9b6bo5gb6qaoerdlvs4y9i"));
        for name in [
            "shop",
            "shop.",
            ".abc",
            "john.smith",
            "john.0",
            "a.b.c",
            "john.1a",
        ] {
            assert!(!is_masked(name), "{name}");
        }
    }

    #[test]
    fn names_are_normalized() {
        assert_eq!(normalize_domain(" Example.TEST. ").unwrap(), "example.test");
        assert!(normalize_domain("münchen.test").is_err());
        assert!(normalize_local_part("a@b").is_err());
    }
}
