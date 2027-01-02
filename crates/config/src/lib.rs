//! Typed configuration, read from `RM__SECTION__KEY` environment variables, or from the
//! files that `RM__SECTION__KEY__FILE` names.

mod abuse;
mod countries;
mod files;
mod imports;
mod mail_log;
mod mailboxes;
mod portals;
mod production;

use std::{collections::BTreeMap, ffi::OsString, net::SocketAddr, path::PathBuf};

pub use abuse::AbuseSettings;
pub use countries::CountrySettings;
pub use imports::ImportSettings;
pub use mail_log::MailLogSettings;
pub use mailboxes::MailboxSettings;
pub use portals::{Place, PortalSettings, Portals};

use ipnet::IpNet;
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("invalid configuration: {0}")]
    Load(config::ConfigError),
    #[error("invalid configuration: {0}")]
    Invalid(&'static str),
    /// Names the setting, never its value.
    #[error("invalid configuration: {0}")]
    Setting(String),
}

impl From<config::ConfigError> for ConfigError {
    fn from(error: config::ConfigError) -> Self {
        match error {
            // Its text shows the value, which can be a secret in the wrong place.
            config::ConfigError::Type { expected, key, .. } => Self::Setting(format!(
                "{} must be {expected}",
                key.as_deref().unwrap_or("a setting")
            )),
            other => Self::Load(other),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Environment {
    Development,
    Production,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Settings {
    /// Without a default: forgetting it must not turn production checks off.
    pub environment: Environment,
    pub http: HttpSettings,
    pub database: DatabaseSettings,
    /// Only the API, which counts requests in it.
    pub redis: Option<RedisSettings>,
    /// The mail servers by name: `RM__MAIL_NODES__NODE01__BASE_URL`. Only processes
    /// that talk to them need this section.
    #[serde(default)]
    pub mail_nodes: BTreeMap<String, MailSettings>,
    /// The same servers with far more powerful keys: `RM__MOVE_NODES__NODE01__BASE_URL`.
    /// Only for the move worker.
    #[serde(default)]
    pub move_nodes: BTreeMap<String, MoveSettings>,
    /// The same servers with keys that can only add mail: `RM__IMPORT_NODES__NODE01__BASE_URL`.
    /// Only for the import worker.
    #[serde(default)]
    pub import_nodes: BTreeMap<String, ImportNodeSettings>,
    /// The same servers with keys for automatic replies: `RM__ABSENCE_NODES__NODE01__API_KEY`.
    /// Only for the provisioning worker, which has their addresses in `mail_nodes`.
    #[serde(default)]
    pub absence_nodes: BTreeMap<String, AbsenceNodeSettings>,
    /// Only for the API and the import worker.
    pub imports: Option<ImportSettings>,
    /// Only for the API and the provisioning worker.
    pub mailboxes: Option<MailboxSettings>,
    /// Before there were several mail servers. Refused, so that nobody wonders.
    mail: Option<serde::de::IgnoredAny>,
    /// Whoever sends emails to users: the API, the notification worker and the
    /// billing worker. Also the usage worker, for the hosts of the webmail.
    pub portals: Option<PortalSettings>,
    /// The API alone: it signs people in.
    pub auth: Option<AuthSettings>,
    /// Whoever queues emails to users, and the notification worker, which sends them.
    pub emails: Option<EmailSettings>,
    /// The notification worker.
    pub smtp: Option<SmtpSettings>,
    /// The usage worker, which writes the configuration of the webmail.
    pub webmail: Option<WebmailSettings>,
    /// The provisioning worker looks records up, the API asks Cloudflare.
    #[serde(default)]
    pub dns: DnsSettings,
    /// The provisioning worker, and the API without the token.
    #[serde(default)]
    pub mail_names: MailNamesSettings,
    /// The monitoring worker.
    #[serde(default)]
    pub abuse: AbuseSettings,
    /// The API and the usage worker.
    #[serde(default)]
    pub mail_log: MailLogSettings,
    /// The API and the monitoring worker.
    #[serde(default)]
    pub countries: CountrySettings,
    /// Absent: nothing can be paid online.
    #[serde(default)]
    pub razorpay: RazorpaySettings,
    #[serde(default)]
    pub selling: SellingSettings,
    /// The API.
    #[serde(default)]
    pub support: SupportSettings,
    #[serde(default)]
    pub monitoring: MonitoringSettings,
    /// The API, the provisioning worker and the usage worker, always the same.
    #[serde(default)]
    pub phones: PhoneSettings,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Switch {
    On,
    #[default]
    Off,
}

/// Whether the platform offers ActiveSync. The operator decides that here and in no screen,
/// because a lawyer has to look at the patents first (docs/16).
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(default)]
pub struct PhoneSettings {
    pub active_sync: Switch,
}

impl PhoneSettings {
    pub fn offered(self) -> bool {
        self.active_sync == Switch::On
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct SupportSettings {
    /// For how many customers a support agent may give a reason on one day. 20 if absent.
    pub grants_per_day: Option<u32>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct HttpSettings {
    pub bind: SocketAddr,
    /// Comma-separated networks whose `X-Forwarded-For` header is believed.
    #[serde(default)]
    pub trusted_proxies: String,
    /// Where Prometheus collects, such as `0.0.0.0:9000`. An address of its own,
    /// because `bind` can face the internet. Absent: nothing is offered.
    pub metrics_bind: Option<SocketAddr>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct DatabaseSettings {
    /// Runtime role: no DDL rights.
    pub url: SecretString,
    pub max_connections: u32,
    /// Owner role, supplied only to the one-shot migration process.
    pub migration_url: Option<SecretString>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RedisSettings {
    pub url: SecretString,
}

#[derive(Clone, Debug, Deserialize)]
pub struct MailSettings {
    pub base_url: String,
    /// Each process has a key of its own, which can do nothing else: the queue
    /// in the API, provisioning in the provisioning worker, counting the queue
    /// in the monitoring worker.
    pub api_key: SecretString,
    /// PEM file with a private CA that signed the mail node's certificate.
    pub ca_certificate_path: Option<PathBuf>,
    /// Public name of the mail server, which its certificate must have. If it is
    /// absent, administrators see the host of `base_url`.
    pub hostname: Option<String>,
    /// The rest is only for the monitoring worker. With this secret the server signs its
    /// events. Absent: nothing that happens there is counted.
    pub event_secret: Option<SecretString>,
    /// Can only read and delete reports of others about our mail. Absent: none are taken in.
    pub reports_key: Option<SecretString>,
    /// Where the monitoring worker looks at that certificate, if not at port 993 of
    /// `hostname`, such as `stalwart:993`.
    pub certificate_address: Option<String>,
}

impl MailSettings {
    pub fn hostname(&self) -> Result<String, ConfigError> {
        let host = match &self.hostname {
            Some(host) => Some(host.clone()),
            None => url::Url::parse(&self.base_url)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned)),
        };
        host.filter(|host| (1..=253).contains(&host.chars().count()))
            .ok_or(ConfigError::Invalid(
                "mail_nodes: base_url or hostname has no valid host name",
            ))
    }
}

/// Access to a mail server for moving domains.
#[derive(Clone, Debug, Deserialize)]
pub struct MoveSettings {
    pub base_url: String,
    /// Can open every mailbox of the server. The process only creates short-lived
    /// keys with it.
    pub api_key: SecretString,
    /// The key that the provisioning worker has for this server.
    pub provisioning_key: SecretString,
    pub ca_certificate_path: Option<PathBuf>,
}

/// Access to a mail server for bringing old mail along.
#[derive(Clone, Debug, Deserialize)]
pub struct ImportNodeSettings {
    pub base_url: String,
    /// Can add mail to every mailbox and search it, but not open, change or delete it.
    pub api_key: SecretString,
    pub ca_certificate_path: Option<PathBuf>,
}

/// The key for automatic replies on a mail server.
#[derive(Clone, Debug, Deserialize)]
pub struct AbsenceNodeSettings {
    /// Can set the automatic reply of every mailbox, and choose which of its filters run.
    pub api_key: SecretString,
}

/// As in the table of the mail servers.
fn is_node_name(name: &str) -> bool {
    let mut letters = name.chars();
    name.len() <= 30
        && letters.next().is_some_and(|c| c.is_ascii_lowercase())
        && letters.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

#[derive(Clone, Debug, Deserialize)]
pub struct WebmailSettings {
    /// How the reverse proxy reaches the webmail.
    pub server_url: String,
    /// How the reverse proxy and the webmail reach the mail servers: through the
    /// gateway, which knows the server of each domain.
    pub mail_url: String,
    /// The webmail reads this directory.
    pub config_dir: PathBuf,
    /// The reverse proxy reads this directory.
    pub proxy_dir: PathBuf,
    /// The gateway reads this directory.
    pub domains_dir: PathBuf,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct DnsSettings {
    /// Two independent resolvers with JSON answers over HTTPS, comma-separated.
    pub resolvers: String,
    pub cloudflare_url: String,
    /// Comma-separated names that no customer can add, with everything below.
    pub reserved_names: String,
}

impl Default for DnsSettings {
    fn default() -> Self {
        Self {
            resolvers: "https://cloudflare-dns.com/dns-query,https://dns.google/resolve".into(),
            cloudflare_url: "https://api.cloudflare.com/client/v4".into(),
            reserved_names: String::new(),
        }
    }
}

impl DnsSettings {
    pub fn resolver_urls(&self) -> Result<[String; 2], ConfigError> {
        let urls: Vec<String> = self
            .resolvers
            .split(',')
            .map(|url| url.trim().to_owned())
            .collect();
        <[String; 2]>::try_from(urls)
            .ok()
            .filter(|[a, b]| !a.is_empty() && !b.is_empty() && a != b)
            .ok_or(ConfigError::Invalid(
                "dns.resolvers must name two different resolvers",
            ))
    }
}

/// Names of our own that customers publish, so that a domain can move to another
/// mail server while nothing changes for its owner.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct MailNamesSettings {
    /// A domain that serves nothing else, such as `mailzone.example`. Absent:
    /// customers publish the name of their mail server.
    pub zone: Option<String>,
    /// Only for the provisioning worker, and limited to this zone. Absent: people
    /// make the entries.
    pub cloudflare_token: Option<SecretString>,
}

impl MailNamesSettings {
    fn validate(&self) -> Result<(), ConfigError> {
        let Some(zone) = &self.zone else {
            return if self.cloudflare_token.is_some() {
                Err(ConfigError::Invalid(
                    "mail_names.cloudflare_token needs mail_names.zone",
                ))
            } else {
                Ok(())
            };
        };
        let label = |label: &str| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        };
        // Leaves room for the longest name below it.
        if zone.len() > 200
            || !(2..=9).contains(&zone.split('.').count())
            || !zone.split('.').all(label)
        {
            return Err(ConfigError::Invalid(
                "mail_names.zone must be a domain in lower case, such as mailzone.example",
            ));
        }
        Ok(())
    }
}

/// The key moves money, so only the billing worker gets it. The secret of the
/// webhook only checks what Razorpay reports, and only the API gets it.
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct RazorpaySettings {
    pub api_url: String,
    pub key_id: Option<String>,
    pub key_secret: Option<SecretString>,
    pub webhook_secret: Option<SecretString>,
    /// After a rotation: Razorpay repeats older notifications for a day.
    pub previous_webhook_secret: Option<SecretString>,
}

/// Whether another portal sells and bills. Then ours neither takes orders nor
/// renews, warns or blocks. What it sold before is still completed.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct SellingSettings {
    pub elsewhere: bool,
    /// Where customers and resellers buy. Shown as a link in our portals.
    pub portal_url: Option<String>,
    /// Networks that messages to the selling portal may go to although they are not public,
    /// separated by commas. Only for development and tests, and only the notification worker.
    pub allowed_networks: String,
    /// A further authority for its certificate. Only for development and tests.
    pub extra_ca_path: Option<PathBuf>,
}

impl SellingSettings {
    pub fn allowed_networks(&self) -> Result<Vec<IpNet>, ConfigError> {
        self.allowed_networks
            .split(',')
            .map(str::trim)
            .filter(|network| !network.is_empty())
            .map(|network| {
                network.parse().map_err(|_| {
                    ConfigError::Invalid(
                        "selling.allowed_networks must be networks such as 10.0.0.0/8",
                    )
                })
            })
            .collect()
    }

    fn validate(&self, production: bool) -> Result<(), ConfigError> {
        let any = !self.allowed_networks()?.is_empty() || self.extra_ca_path.is_some();
        // A person enters that address: this would lead messages into our networks.
        if production && any {
            return Err(ConfigError::Invalid(
                "selling.allowed_networks and selling.extra_ca_path are for development and must \
                 not be set in production",
            ));
        }
        let Some(url) = self.portal_url.as_deref().filter(|url| !url.is_empty()) else {
            return Ok(());
        };
        let plain = !production && url.starts_with("http://");
        if url.len() > 300
            || !(url.starts_with("https://") || plain)
            || url.contains(|c: char| c.is_whitespace() || c.is_control() || "\"<>\\@".contains(c))
        {
            return Err(ConfigError::Invalid(
                "selling.portal_url must be an address with https",
            ));
        }
        Ok(())
    }
}

impl Default for RazorpaySettings {
    fn default() -> Self {
        Self {
            api_url: "https://api.razorpay.com/v1".into(),
            key_id: None,
            key_secret: None,
            webhook_secret: None,
            previous_webhook_secret: None,
        }
    }
}

impl RazorpaySettings {
    /// Key ID and secret.
    pub fn key(&self) -> Option<(&str, &SecretString)> {
        self.key_id.as_deref().zip(self.key_secret.as_ref())
    }

    fn validate(&self, production: bool) -> Result<(), ConfigError> {
        if self.key_id.is_some() != self.key_secret.is_some() {
            return Err(ConfigError::Invalid(
                "razorpay.key_id and razorpay.key_secret belong together",
            ));
        }
        // Anybody could guess a short one and report payments.
        let secrets = [&self.webhook_secret, &self.previous_webhook_secret];
        if secrets
            .into_iter()
            .flatten()
            .any(|secret| secret.expose_secret().len() < 16)
        {
            return Err(ConfigError::Invalid(
                "razorpay.webhook_secret needs at least 16 characters",
            ));
        }
        if self.previous_webhook_secret.is_some() && self.webhook_secret.is_none() {
            return Err(ConfigError::Invalid(
                "razorpay.previous_webhook_secret needs razorpay.webhook_secret",
            ));
        }
        if production && !self.api_url.starts_with("https://") {
            return Err(ConfigError::Invalid(
                "razorpay.api_url must use https in production",
            ));
        }
        // Everybody can pay with a test card.
        if production
            && self
                .key_id
                .as_ref()
                .is_some_and(|id| id.starts_with("rzp_test_"))
        {
            return Err(ConfigError::Invalid(
                "razorpay.key_id is a test key, which must not be used in production",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct MonitoringSettings {
    /// For the figures that the API shows, such as `http://prometheus:9090`. Absent:
    /// there are none.
    pub prometheus_url: Option<String>,
    /// Only for the monitoring worker: the Alertmanager names it when it reports
    /// alarms. Absent: there is no history of alarms.
    pub alerts_secret: Option<SecretString>,
    /// Only for the monitoring worker: host and port where the proxy speaks HTTPS inside of
    /// Docker. It looks there at the certificate that browsers get for the portals. Absent:
    /// nobody looks, as in development, where there is none.
    pub proxy_address: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AuthSettings {
    /// Ed25519 private key for access tokens, PKCS#8 DER in base64.
    pub signing_key: SecretString,
    /// Public keys (base64, comma-separated) whose tokens are still accepted
    /// after a rotation.
    #[serde(default)]
    pub previous_public_keys: String,
    /// For the secrets of two-step sign-in: `id:base64` pairs, comma-separated. The first
    /// encrypts; all decrypt.
    pub encryption_keys: SecretString,
    /// Replaced by `portals`. Only here to say so.
    pub portal_url: Option<String>,
}

/// For emails to users that wait to be sent. They hold links that sign a person in.
#[derive(Clone, Debug, Deserialize)]
pub struct EmailSettings {
    /// As in `auth`, but other keys: the workers need these, and must not be able to read
    /// the secrets of two-step sign-in.
    pub encryption_keys: SecretString,
    /// Replaced by `portals`. Only here to say so.
    pub portal_url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SmtpTls {
    /// TLS from the first byte, usually port 465.
    Implicit,
    /// Refuses to continue without STARTTLS, usually port 587.
    Starttls,
    /// Development only.
    None,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SmtpSettings {
    pub host: String,
    pub port: u16,
    pub tls: SmtpTls,
    pub username: Option<String>,
    pub password: Option<SecretString>,
    /// Sender, for example `ResellerMail <no-reply@example.com>`.
    pub from: String,
}

impl Settings {
    pub fn load() -> Result<Self, ConfigError> {
        Self::from_variables(std::env::vars_os())
    }

    fn from_variables(
        variables: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> Result<Self, ConfigError> {
        let source = config::Environment::with_prefix("RM")
            .prefix_separator("__")
            .separator("__")
            .source(Some(files::resolve(variables)?));
        let settings: Self = config::Config::builder()
            .set_default("http.bind", "0.0.0.0:8000")?
            .set_default("database.max_connections", 10)?
            // Values stay text: a password such as `1e5` must not become a number.
            .add_source(source)
            .build()?
            .try_deserialize()?;
        settings.validate()?;
        Ok(settings)
    }

    /// For processes that need at least one mail server.
    pub fn mail_nodes(&self) -> Result<&BTreeMap<String, MailSettings>, ConfigError> {
        if self.mail_nodes.is_empty() {
            return Err(ConfigError::Invalid(
                "set RM__MAIL_NODES__<NAME>__BASE_URL and __API_KEY for each mail server \
                 (docs/10-docker-deployment.md)",
            ));
        }
        Ok(&self.mail_nodes)
    }

    /// For the move worker, which needs two servers at least.
    pub fn move_nodes(&self) -> Result<&BTreeMap<String, MoveSettings>, ConfigError> {
        if self.move_nodes.len() < 2 {
            return Err(ConfigError::Invalid(
                "set RM__MOVE_NODES__<NAME>__BASE_URL, __API_KEY and __PROVISIONING_KEY for each \
                 mail server between which domains move (docs/10-docker-deployment.md)",
            ));
        }
        Ok(&self.move_nodes)
    }

    /// For the import worker.
    pub fn import_nodes(&self) -> Result<&BTreeMap<String, ImportNodeSettings>, ConfigError> {
        if self.import_nodes.is_empty() {
            return Err(ConfigError::Invalid(
                "set RM__IMPORT_NODES__<NAME>__BASE_URL and __API_KEY for each mail server \
                 (docs/10-docker-deployment.md)",
            ));
        }
        Ok(&self.import_nodes)
    }

    /// For the API.
    pub fn redis(&self) -> Result<&RedisSettings, ConfigError> {
        self.redis
            .as_ref()
            .ok_or(ConfigError::Invalid("set redis.url"))
    }

    /// For the API.
    pub fn auth(&self) -> Result<&AuthSettings, ConfigError> {
        self.auth.as_ref().ok_or(ConfigError::Invalid(
            "set auth.signing_key and auth.encryption_keys (docs/06-authentication.md)",
        ))
    }

    /// For every process that queues or sends emails to users.
    pub fn emails(&self) -> Result<&EmailSettings, ConfigError> {
        self.emails.as_ref().ok_or(ConfigError::Invalid(
            "set emails.encryption_keys. Since version 0.10 it is a key of its own, not that of \
             auth.encryption_keys (docs/06-authentication.md)",
        ))
    }

    /// Whoever takes over a process has all it holds. So it refuses to start with a secret
    /// that it does not need. `needed` names those that it does.
    pub fn refuse_secrets_except(&self, needed: &[&str]) -> Result<(), ConfigError> {
        let nodes = || self.mail_nodes.values();
        let secrets = [
            (
                "database.migration_url",
                self.database.migration_url.is_some(),
            ),
            ("auth", self.auth.is_some()),
            ("emails.encryption_keys", self.emails.is_some()),
            ("mail_nodes.api_key", !self.mail_nodes.is_empty()),
            (
                "mail_nodes.event_secret",
                nodes().any(|node| node.event_secret.is_some()),
            ),
            (
                "mail_nodes.reports_key",
                nodes().any(|node| node.reports_key.is_some()),
            ),
            ("move_nodes", !self.move_nodes.is_empty()),
            ("import_nodes", !self.import_nodes.is_empty()),
            ("absence_nodes", !self.absence_nodes.is_empty()),
            ("imports.encryption_keys", self.imports.is_some()),
            ("mailboxes.encryption_keys", self.mailboxes.is_some()),
            (
                "imports.microsoft_client_secret",
                self.imports
                    .as_ref()
                    .is_some_and(|imports| imports.microsoft_client_secret.is_some()),
            ),
            (
                "mail_names.cloudflare_token",
                self.mail_names.cloudflare_token.is_some(),
            ),
            ("razorpay.key_secret", self.razorpay.key_secret.is_some()),
            (
                "razorpay.webhook_secret",
                self.razorpay.webhook_secret.is_some(),
            ),
            (
                "monitoring.alerts_secret",
                self.monitoring.alerts_secret.is_some(),
            ),
            ("smtp", self.smtp.is_some()),
        ];
        for (name, is_set) in secrets {
            if is_set && !needed.contains(&name) {
                return Err(ConfigError::Setting(format!(
                    "{name} is a secret of another process. Remove it from the settings of this \
                     one (docs/10-docker-deployment.md)"
                )));
            }
        }
        Ok(())
    }

    /// What only a real platform needs, besides the rules that stand with their settings.
    fn validate_production(&self) -> Result<(), ConfigError> {
        production::postgres("database.url", &self.database.url)?;
        if let Some(url) = &self.database.migration_url {
            production::postgres("database.migration_url", url)?;
        }
        if let Some(redis) = &self.redis {
            production::redis("redis.url", &redis.url)?;
        }
        for (name, node) in &self.mail_nodes {
            let setting = |key| format!("mail_nodes.{name}.{key}");
            production::real_host(&setting("base_url"), &node.base_url)?;
            production::not_guessable(&setting("api_key"), &node.api_key)?;
            for (key, value) in [
                ("hostname", &node.hostname),
                ("certificate_address", &node.certificate_address),
            ] {
                if let Some(value) = value {
                    production::real_name(&setting(key), value)?;
                }
            }
        }
        for (name, node) in &self.move_nodes {
            let setting = |key| format!("move_nodes.{name}.{key}");
            production::real_host(&setting("base_url"), &node.base_url)?;
            production::not_guessable(&setting("api_key"), &node.api_key)?;
            production::not_guessable(&setting("provisioning_key"), &node.provisioning_key)?;
        }
        for (name, node) in &self.import_nodes {
            let setting = |key| format!("import_nodes.{name}.{key}");
            production::real_host(&setting("base_url"), &node.base_url)?;
            production::not_guessable(&setting("api_key"), &node.api_key)?;
        }
        for (name, node) in &self.absence_nodes {
            let setting = format!("absence_nodes.{name}.api_key");
            production::not_guessable(&setting, &node.api_key)?;
        }
        if let Some(zone) = &self.mail_names.zone {
            production::real_name("mail_names.zone", zone)?;
        }
        if let Some(portals) = &self.portals {
            for (key, address) in [
                ("admin_url", &portals.admin_url),
                ("reseller_url", &portals.reseller_url),
                ("customer_url", &portals.customer_url),
                ("brand_url", &portals.brand_url),
                ("webmail_url", &portals.webmail_url),
                ("brand_webmail_url", &portals.brand_webmail_url),
            ] {
                // The placeholder is no part of a host name.
                let address = address.replace("{brand}", "brand");
                production::real_host(&format!("portals.{key}"), &address)?;
            }
        }
        Ok(())
    }

    pub fn portals(&self) -> Result<Portals, ConfigError> {
        self.portals
            .as_ref()
            .ok_or(ConfigError::Invalid(
                "set portals.admin_url, portals.reseller_url, portals.customer_url, \
                 portals.brand_url, portals.webmail_url and portals.brand_webmail_url (docs/10-docker-deployment.md)",
            ))?
            .check(self.environment == Environment::Production)
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if self.database.max_connections == 0 {
            return Err(ConfigError::Invalid(
                "database.max_connections must be positive",
            ));
        }
        if self.mail.is_some() {
            return Err(ConfigError::Invalid(
                "RM__MAIL__... no longer exists. Name the mail server: \
                 RM__MAIL_NODES__NODE01__BASE_URL (docs/10-docker-deployment.md)",
            ));
        }
        for (name, mail) in &self.mail_nodes {
            if !is_node_name(name) {
                return Err(ConfigError::Invalid(
                    "mail_nodes: a name has up to 30 letters and digits and starts with a letter",
                ));
            }
            if mail.api_key.expose_secret().is_empty() {
                return Err(ConfigError::Invalid(
                    "mail_nodes: api_key must not be empty",
                ));
            }
            mail.hostname()?;
            // Anybody could guess a short one and have mailboxes blocked.
            let secret = mail.event_secret.as_ref();
            if secret.is_some_and(|secret| secret.expose_secret().len() < 32) {
                return Err(ConfigError::Invalid(
                    "mail_nodes: event_secret needs at least 32 characters",
                ));
            }
            if self.environment == Environment::Production && !mail.base_url.starts_with("https://")
            {
                return Err(ConfigError::Invalid(
                    "mail_nodes: base_url must use https in production",
                ));
            }
        }
        self.abuse.validate()?;
        self.mail_log.validate()?;
        let production = self.environment == Environment::Production;
        for (name, node) in &self.move_nodes {
            if !is_node_name(name) {
                return Err(ConfigError::Invalid(
                    "move_nodes: use the same names as in mail_nodes",
                ));
            }
            let keys = [&node.api_key, &node.provisioning_key];
            if keys.iter().any(|key| key.expose_secret().is_empty()) {
                return Err(ConfigError::Invalid(
                    "move_nodes: api_key and provisioning_key must not be empty",
                ));
            }
            if production && !node.base_url.starts_with("https://") {
                return Err(ConfigError::Invalid(
                    "move_nodes: base_url must use https in production",
                ));
            }
        }
        for (name, node) in &self.import_nodes {
            if !is_node_name(name) {
                return Err(ConfigError::Invalid(
                    "import_nodes: use the same names as in mail_nodes",
                ));
            }
            if node.api_key.expose_secret().is_empty() {
                return Err(ConfigError::Invalid(
                    "import_nodes: api_key must not be empty",
                ));
            }
            if production && !node.base_url.starts_with("https://") {
                return Err(ConfigError::Invalid(
                    "import_nodes: base_url must use https in production",
                ));
            }
        }
        if !self.absence_nodes.keys().all(|name| is_node_name(name)) {
            return Err(ConfigError::Invalid(
                "absence_nodes: use the same names as in mail_nodes",
            ));
        }
        let mut dns = self.dns.resolver_urls()?.to_vec();
        dns.push(self.dns.cloudflare_url.clone());
        if production && !dns.iter().all(|url| url.starts_with("https://")) {
            return Err(ConfigError::Invalid(
                "dns.resolvers and dns.cloudflare_url must use https in production",
            ));
        }
        let old = |url: Option<&Option<String>>| url.is_some_and(Option::is_some);
        if old(self.auth.as_ref().map(|auth| &auth.portal_url))
            || old(self.emails.as_ref().map(|emails| &emails.portal_url))
        {
            return Err(ConfigError::Invalid(
                "auth.portal_url and emails.portal_url no longer exist. Remove them and set \
                 portals.admin_url, portals.reseller_url, portals.customer_url, \
                 portals.brand_url, portals.webmail_url and portals.brand_webmail_url instead (docs/10-docker-deployment.md)",
            ));
        }
        if self.portals.is_some() || self.auth.is_some() || self.emails.is_some() {
            self.portals()?;
        }
        if let (Some(auth), Some(emails)) = (&self.auth, &self.emails)
            && shares_a_key(&auth.encryption_keys, &emails.encryption_keys)
        {
            return Err(ConfigError::Invalid(
                "auth.encryption_keys and emails.encryption_keys must have no key and no name of \
                 a key in common: the workers would hold the key of two-step sign-in",
            ));
        }
        if let Some(imports) = &self.imports {
            imports.validate(production)?;
            let others = [
                self.auth.as_ref().map(|auth| &auth.encryption_keys),
                self.emails.as_ref().map(|emails| &emails.encryption_keys),
            ];
            let mut others = others.into_iter().flatten();
            if others.any(|other| shares_a_key(&imports.encryption_keys, other)) {
                return Err(ConfigError::Invalid(
                    "imports.encryption_keys must have no key and no name of a key in common with \
                     auth.encryption_keys and emails.encryption_keys: they open the passwords of \
                     old mailboxes",
                ));
            }
        }
        if let Some(mailboxes) = &self.mailboxes {
            let others = [
                self.auth.as_ref().map(|auth| &auth.encryption_keys),
                self.emails.as_ref().map(|emails| &emails.encryption_keys),
                self.imports
                    .as_ref()
                    .map(|imports| &imports.encryption_keys),
            ];
            let mut others = others.into_iter().flatten();
            if others.any(|other| shares_a_key(&mailboxes.encryption_keys, other)) {
                return Err(ConfigError::Invalid(
                    "mailboxes.encryption_keys must have no key and no name of a key in common \
                     with the other encryption keys: another worker would read what sets up \
                     two-step sign-in of mailboxes",
                ));
            }
        }
        self.mail_names.validate()?;
        self.razorpay.validate(production)?;
        self.selling.validate(production)?;
        // Anybody could guess a short one and report alarms.
        let secret = self.monitoring.alerts_secret.as_ref();
        if secret.is_some_and(|secret| secret.expose_secret().len() < 16) {
            return Err(ConfigError::Invalid(
                "monitoring.alerts_secret needs at least 16 characters",
            ));
        }
        if let Some(smtp) = &self.smtp
            && production
            && smtp.tls == SmtpTls::None
        {
            return Err(ConfigError::Invalid("smtp.tls must be on in production"));
        }
        if production {
            self.validate_production()?;
        }
        Ok(())
    }
}

fn shares_a_key(one: &SecretString, other: &SecretString) -> bool {
    // The name in front of the first colon, and the key behind it.
    let parts = |keys: &str| -> Vec<(String, String)> {
        keys.split(',')
            .filter_map(|entry| entry.trim().split_once(':'))
            .map(|(id, key)| (id.to_owned(), key.to_owned()))
            .collect()
    };
    let other = parts(other.expose_secret());
    parts(one.expose_secret())
        .iter()
        .any(|(id, key)| other.iter().any(|(a, b)| a == id || b == key))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(vars: &[(&str, &str)]) -> Result<Settings, ConfigError> {
        Settings::from_variables(vars.iter().map(|(k, v)| (k.into(), v.into())))
    }

    const BASE: [(&str, &str); 3] = [
        ("RM__ENVIRONMENT", "development"),
        (
            "RM__DATABASE__URL",
            "postgres://app:hunter2-hunter2-hunter2@db/platform",
        ),
        ("RM__REDIS__URL", "redis://:hunter2-hunter2-hunter2@cache"),
    ];

    #[test]
    fn applies_defaults() {
        let settings = load(&BASE).unwrap();
        assert_eq!(settings.database.max_connections, 10);
        assert!(settings.mail.is_none());
    }

    #[test]
    fn missing_required_value_is_an_error() {
        // Without the environment, too: a default could turn checks off.
        for (index, missing) in BASE.iter().enumerate() {
            let mut vars = BASE.to_vec();
            vars.remove(index);
            // Redis is for the API only, which asks for it.
            let missed = load(&vars).and_then(|settings| settings.redis().map(drop));
            assert!(missed.is_err(), "{missing:?}");
        }
        assert!(load(&BASE).unwrap().redis().is_ok());
    }

    #[test]
    fn a_message_does_not_show_a_secret_in_the_wrong_place() {
        let mut vars = BASE.to_vec();
        vars.push(("RM__DATABASE__MAX_CONNECTIONS", "hunter2"));
        let error = load(&vars).unwrap_err();
        for text in [error.to_string(), format!("{error:?}")] {
            assert!(text.contains("database.max_connections"), "{text}");
            assert!(!text.contains("hunter2"), "{text}");
        }
    }

    #[test]
    fn secrets_come_from_files() {
        let folder = std::env::temp_dir().join(format!("resellermail-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = |name: &str, content: &str| {
            let path = folder.join(name);
            std::fs::write(&path, content).unwrap();
            path.to_str().unwrap().to_owned()
        };
        let (url, key, event) = (
            file("url", "postgres://app:from-a-file@db/platform\n"),
            file("key", "API_from-a-file\n"),
            file("event", &"e".repeat(32)),
        );
        let settings = load(&[
            ("RM__ENVIRONMENT", "development"),
            ("RM__DATABASE__URL__FILE", &url),
            ("RM__MAIL_NODES__NODE01__BASE_URL", "http://mail"),
            ("RM__MAIL_NODES__NODE01__API_KEY__FILE", &key),
            ("RM__MAIL_NODES__NODE01__EVENT_SECRET__FILE", &event),
            // Only empty: there is no second server.
            ("RM__MAIL_NODES__NODE02__API_KEY__FILE", ""),
        ]);
        std::fs::remove_dir_all(&folder).unwrap();
        let settings = settings.unwrap();
        assert!(
            settings
                .database
                .url
                .expose_secret()
                .ends_with("@db/platform")
        );
        assert_eq!(settings.mail_nodes.len(), 1);
        let node = &settings.mail_nodes["node01"];
        assert_eq!(node.api_key.expose_secret(), "API_from-a-file");
        assert!(node.event_secret.is_some());
        assert!(!format!("{settings:?}").contains("from-a-file"));
    }

    const PRODUCTION: [(&str, &str); 14] = [
        ("RM__ENVIRONMENT", "production"),
        BASE[1],
        BASE[2],
        ("RM__MAIL_NODES__NODE01__BASE_URL", "https://stalwart"),
        ("RM__MAIL_NODES__NODE01__API_KEY", "API_0123456789abcdef"),
        ("RM__MAIL_NODES__NODE01__HOSTNAME", "mail.example.com"),
        ("RM__MAIL_NAMES__ZONE", "mailzone.example.com"),
        ("RM__EMAILS__ENCRYPTION_KEYS", "k1:x"),
        ("RM__PORTALS__ADMIN_URL", "https://admin.example.com"),
        ("RM__PORTALS__RESELLER_URL", "https://reseller.example.com"),
        ("RM__PORTALS__CUSTOMER_URL", "https://my.example.com"),
        ("RM__PORTALS__BRAND_URL", "https://{brand}.example.com"),
        ("RM__PORTALS__WEBMAIL_URL", "https://webmail.example.com"),
        (
            "RM__PORTALS__BRAND_WEBMAIL_URL",
            "https://{brand}-mail.example.com",
        ),
    ];

    #[test]
    fn production_refuses_what_is_only_for_development() {
        load(&PRODUCTION).unwrap();
        for (name, value) in [
            ("RM__DATABASE__URL", "postgres://platform_app:test@db/x"),
            (
                "RM__DATABASE__MIGRATION_URL",
                "postgres://platform_owner:test@db/x",
            ),
            (
                "RM__DATABASE__URL",
                "postgres://app:hunter2-hunter2-hunter2@db.example.com/x",
            ),
            ("RM__REDIS__URL", "redis://redis/0"),
            ("RM__MAIL_NODES__NODE01__BASE_URL", "https://mail.localhost"),
            ("RM__MAIL_NODES__NODE01__HOSTNAME", "mail.platform.test"),
            ("RM__MAIL_NODES__NODE01__API_KEY", "none"),
            (
                "RM__MAIL_NODES__NODE01__CERTIFICATE_ADDRESS",
                "mail.platform.test:993",
            ),
            ("RM__MAIL_NAMES__ZONE", "mailzone.test"),
            ("RM__PORTALS__ADMIN_URL", "https://localhost"),
            ("RM__PORTALS__RESELLER_URL", "https://reseller.test"),
            ("RM__PORTALS__CUSTOMER_URL", "https://my.example"),
            ("RM__PORTALS__WEBMAIL_URL", "https://webmail.localhost"),
        ] {
            let mut vars = PRODUCTION.to_vec();
            vars.push((name, value));
            assert!(load(&vars).is_err(), "{name}={value}");
            // As before in development.
            vars.push(("RM__ENVIRONMENT", "development"));
            assert!(load(&vars).is_ok(), "{name}={value}");
        }
        // Both have the same domain, so they are wrong together.
        let mut vars = PRODUCTION.to_vec();
        vars.push(("RM__PORTALS__BRAND_URL", "https://{brand}.brands.test"));
        vars.push((
            "RM__PORTALS__BRAND_WEBMAIL_URL",
            "https://{brand}-mail.brands.test",
        ));
        let text = load(&vars).unwrap_err().to_string();
        assert!(text.contains("portals.brand_url"), "{text}");
    }

    #[test]
    fn keys_of_emails_and_of_two_step_sign_in_are_different() {
        let with = |auth: &str, emails: &str| {
            let mut vars = BASE.to_vec();
            vars.extend(PORTALS);
            vars.extend([
                ("RM__AUTH__SIGNING_KEY", "x"),
                ("RM__AUTH__ENCRYPTION_KEYS", auth),
                ("RM__EMAILS__ENCRYPTION_KEYS", emails),
            ]);
            load(&vars)
        };
        assert!(with("a1:x,a0:y", "m1:z,m0:w").is_ok());
        for (auth, emails) in [
            ("a1:x", "a1:x"),
            ("a1:x", "m1:x"),
            ("a1:x", "a1:z"),
            ("a1:x,a0:y", "m1:z, a0:y"),
        ] {
            let text = with(auth, emails).unwrap_err().to_string();
            assert!(text.contains("in common"), "{text}");
        }
    }

    #[test]
    fn a_process_refuses_the_secrets_of_others() {
        let mut vars = BASE.to_vec();
        vars.extend(PORTALS);
        vars.push(("RM__EMAILS__ENCRYPTION_KEYS", "m1:x"));
        let emails = ["emails.encryption_keys"];
        assert!(load(&vars).unwrap().refuse_secrets_except(&emails).is_ok());
        for (needed, name, value) in [
            ("auth", "RM__AUTH__ENCRYPTION_KEYS", "a1:hunter3"),
            (
                "database.migration_url",
                "RM__DATABASE__MIGRATION_URL",
                "postgres://hunter3",
            ),
            (
                "mail_names.cloudflare_token",
                "RM__MAIL_NAMES__CLOUDFLARE_TOKEN",
                "hunter3",
            ),
            (
                "razorpay.webhook_secret",
                "RM__RAZORPAY__WEBHOOK_SECRET",
                "hunter3-hunter3-hunter3",
            ),
            (
                "monitoring.alerts_secret",
                "RM__MONITORING__ALERTS_SECRET",
                "hunter3-hunter3-hunter3",
            ),
        ] {
            let mut vars = vars.clone();
            vars.extend([(name, value), ("RM__MAIL_NAMES__ZONE", "mail.example.com")]);
            if needed == "auth" {
                vars.push(("RM__AUTH__SIGNING_KEY", "x"));
            }
            let settings = load(&vars).unwrap();
            let refused = settings.refuse_secrets_except(&emails).unwrap_err();
            let text = refused.to_string();
            assert!(text.contains(needed) && !text.contains("hunter3"), "{text}");
            let all = [emails[0], needed];
            assert!(settings.refuse_secrets_except(&all).is_ok(), "{needed}");
        }
    }

    #[test]
    fn debug_output_hides_secrets() {
        let debug = format!("{:?}", load(&BASE).unwrap());
        assert!(!debug.contains("hunter2"), "{debug}");
    }

    #[test]
    fn production_refuses_plaintext_mail_api() {
        let mut vars = BASE.to_vec();
        vars.extend([
            ("RM__ENVIRONMENT", "production"),
            ("RM__MAIL_NODES__NODE01__BASE_URL", "http://mail:8080"),
            ("RM__MAIL_NODES__NODE01__API_KEY", "API_x"),
        ]);
        assert!(matches!(load(&vars), Err(ConfigError::Invalid(_))));
    }

    #[test]
    fn numeric_text_stays_text_and_numbers_still_parse() {
        let mut vars = BASE.to_vec();
        vars.extend([
            ("RM__DATABASE__MAX_CONNECTIONS", "7"),
            ("RM__MAIL_NODES__NODE01__BASE_URL", "http://mail"),
            ("RM__MAIL_NODES__NODE01__API_KEY", "1e5"),
        ]);
        let settings = load(&vars).unwrap();
        assert_eq!(settings.database.max_connections, 7);
        assert_eq!(settings.mail_nodes["node01"].api_key.expose_secret(), "1e5");
    }

    #[test]
    fn each_mail_node_has_a_name_a_host_and_a_key() {
        let nodes = |extra: &[(&'static str, &'static str)]| {
            let mut vars = BASE.to_vec();
            vars.extend([
                (
                    "RM__MAIL_NODES__NODE01__BASE_URL",
                    "http://mail.internal:8080/x",
                ),
                ("RM__MAIL_NODES__NODE01__API_KEY", "one"),
            ]);
            vars.extend(extra);
            load(&vars)
        };
        let one = nodes(&[]).unwrap();
        let found = one.mail_nodes().unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found["node01"].hostname().unwrap(), "mail.internal");
        let two = nodes(&[
            ("RM__MAIL_NODES__NODE02__BASE_URL", "http://10.0.0.2"),
            ("RM__MAIL_NODES__NODE02__API_KEY", "two"),
            ("RM__MAIL_NODES__NODE02__HOSTNAME", "mx2.example.com"),
        ])
        .unwrap();
        let second = &two.mail_nodes["node02"];
        assert_eq!(second.hostname().unwrap(), "mx2.example.com");
        assert_eq!(second.api_key.expose_secret(), "two");
        for wrong in [
            // No key, no address, a name that the database refuses, the old way.
            &[("RM__MAIL_NODES__NODE02__BASE_URL", "http://a")][..],
            &[("RM__MAIL_NODES__NODE02__API_KEY", "two")],
            &[("RM__MAIL_NODES__NODE01__BASE_URL", "nonsense")],
            &[
                ("RM__MAIL_NODES__NODE-2__BASE_URL", "http://a"),
                ("RM__MAIL_NODES__NODE-2__API_KEY", "two"),
            ],
            &[("RM__MAIL__BASE_URL", "http://a")],
        ] {
            assert!(nodes(wrong).is_err(), "{wrong:?}");
        }
        assert!(load(&BASE).unwrap().mail_nodes().is_err());
    }

    #[test]
    fn the_mail_log_is_kept_for_a_while_and_not_for_ever() {
        let days = |value: &'static str| {
            let mut vars = BASE.to_vec();
            vars.push(("RM__MAIL_LOG__DAYS", value));
            load(&vars).map(|settings| settings.mail_log.days)
        };
        assert_eq!(load(&BASE).unwrap().mail_log.days, 30);
        assert_eq!((days("7").unwrap(), days("180").unwrap()), (7, 180));
        for wrong in ["6", "181", "-1", "month"] {
            assert!(days(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn signs_of_abuse_have_safe_limits() {
        let abuse = |name: &'static str, value: &'static str| {
            let mut vars = BASE.to_vec();
            vars.push((name, value));
            load(&vars).map(|settings| settings.abuse)
        };
        let usual = load(&BASE).unwrap().abuse;
        assert_eq!(
            (usual.hourly_recipients, usual.blocklists().len()),
            (100, 3)
        );
        let set = abuse("RM__ABUSE__REFUSED_RECIPIENTS", "50").unwrap();
        assert_eq!((set.refused_recipients, set.refused_percent), (50, 25));
        assert!(
            abuse("RM__ABUSE__BLOCKLISTS", " ")
                .unwrap()
                .blocklists()
                .is_empty()
        );
        let own = abuse("RM__ABUSE__BLOCKLIST_RESOLVER", "10.0.0.2:53").unwrap();
        assert!(own.blocklist_resolver.is_some());
        for (name, value) in [
            ("RM__ABUSE__HOURS_AT_LIMIT", "1"),
            ("RM__ABUSE__NETWORKS", "2"),
            ("RM__ABUSE__HOURLY_RECIPIENTS", "0"),
            ("RM__ABUSE__REFUSED_PERCENT", "100"),
            ("RM__ABUSE__BLOCKLISTS", "http://bl.example"),
            ("RM__ABUSE__CUSTOMER_MAILBOXES", "2"),
            ("RM__ABUSE__CUSTOMER_MAILBOXES", "21"),
            ("RM__ABUSE__CUSTOMER_PERCENT", "0"),
            ("RM__ABUSE__CUSTOMER_HOURS", "169"),
            ("RM__ABUSE__BLOCKLIST_RESOLVER", "9.9.9.9:53"),
            ("RM__ABUSE__BLOCKLIST_RESOLVER", "10.0.0.2"),
        ] {
            assert!(abuse(name, value).is_err(), "{name}");
        }
    }

    #[test]
    fn dns_has_two_resolvers_over_https() {
        let dns = |environment, extra: &[(&'static str, &'static str)]| {
            let mut vars = BASE.to_vec();
            vars[0].1 = environment;
            vars.extend(extra);
            load(&vars)
        };
        assert!(dns("production", &[]).is_ok());
        for resolvers in [
            "https://a.example",
            "https://a.example,https://a.example",
            ",",
        ] {
            assert!(dns("development", &[("RM__DNS__RESOLVERS", resolvers)]).is_err());
        }
        let local = [(
            "RM__DNS__RESOLVERS",
            "http://127.0.0.1/a, http://127.0.0.1/b",
        )];
        let settings = dns("development", &local).unwrap();
        assert_eq!(
            settings.dns.resolver_urls().unwrap()[1],
            "http://127.0.0.1/b"
        );
        assert!(dns("production", &local).is_err());
        let plain = [("RM__DNS__CLOUDFLARE_URL", "http://127.0.0.1")];
        assert!(dns("production", &plain).is_err());
    }

    #[test]
    fn the_zone_of_the_mail_names_is_a_domain() {
        let names = |extra: &[(&'static str, &'static str)]| {
            load(&[&BASE[..], extra].concat()).map(|settings| settings.mail_names)
        };
        let token = ("RM__MAIL_NAMES__CLOUDFLARE_TOKEN", "hidden-token");
        assert!(names(&[]).unwrap().zone.is_none());
        let zone = ("RM__MAIL_NAMES__ZONE", "mail-zone.example");
        assert!(names(&[zone]).is_ok());
        let both = names(&[zone, token]).unwrap();
        assert_eq!(both.zone.as_deref(), Some("mail-zone.example"));
        assert!(both.cloudflare_token.is_some());
        assert!(!format!("{both:?}").contains("hidden"));
        assert!(names(&[token]).is_err());
        for wrong in [
            "example",
            "Zone.example",
            "zone.example.",
            "a..example",
            "-a.example",
            "a b.example",
        ] {
            assert!(
                names(&[("RM__MAIL_NAMES__ZONE", wrong)]).is_err(),
                "{wrong}"
            );
        }
    }

    #[test]
    fn the_link_to_the_portal_that_sells_is_a_safe_one() {
        let selling = |environment: &str, url| {
            let mut vars = match environment {
                "production" => PRODUCTION.to_vec(),
                _ => BASE.to_vec(),
            };
            vars.push(("RM__SELLING__ELSEWHERE", "true"));
            vars.push(("RM__SELLING__PORTAL_URL", url));
            load(&vars).map(|settings| settings.selling)
        };
        // As Compose passes them on.
        for (word, on) in [("on", true), ("off", false)] {
            let mut vars = BASE.to_vec();
            vars.push(("RM__SELLING__ELSEWHERE", word));
            assert_eq!(load(&vars).unwrap().selling.elsewhere, on);
        }
        let one = selling("production", "https://shop.example/plans").unwrap();
        assert!(one.elsewhere);
        assert!(selling("production", "").unwrap().elsewhere);
        assert!(selling("development", "http://localhost:4000").is_ok());
        for wrong in [
            "http://shop.example",
            "javascript:alert(1)",
            "https://shop.example@other.example",
            "https://shop.example/\"x",
            "https://a b.example",
        ] {
            assert!(selling("production", wrong).is_err(), "{wrong}");
        }
    }

    /// A person enters the address for messages. In production nothing may lead them inside.
    #[test]
    fn inner_networks_for_messages_are_for_development() {
        for (name, value) in [
            ("RM__SELLING__ALLOWED_NETWORKS", "10.0.0.0/8, 127.0.0.0/8"),
            ("RM__SELLING__EXTRA_CA_PATH", "/run/ca.crt"),
        ] {
            let with = |base: &[(&'static str, &'static str)]| {
                let mut vars = base.to_vec();
                vars.push((name, value));
                load(&vars)
            };
            assert!(with(&PRODUCTION).is_err(), "{name}");
            let networks = with(&BASE).unwrap().selling.allowed_networks().unwrap();
            assert!(networks.is_empty() || networks.len() == 2);
        }
        let mut vars = BASE.to_vec();
        vars.push(("RM__SELLING__ALLOWED_NETWORKS", "everything"));
        assert!(load(&vars).is_err());
    }

    #[test]
    fn online_payment_is_off_or_complete() {
        let razorpay = |environment, extra: &[(&'static str, &'static str)]| {
            let mut vars = BASE.to_vec();
            vars[0].1 = environment;
            vars.extend(extra);
            load(&vars).map(|settings| settings.razorpay)
        };
        let id = ("RM__RAZORPAY__KEY_ID", "rzp_live_a");
        let secret = ("RM__RAZORPAY__KEY_SECRET", "hidden-key");
        let hook = ("RM__RAZORPAY__WEBHOOK_SECRET", "hidden-hook-secret");
        let old = ("RM__RAZORPAY__PREVIOUS_WEBHOOK_SECRET", "hidden-old-secret");
        let url = ("RM__RAZORPAY__API_URL", "http://127.0.0.1/v1");
        let test = ("RM__RAZORPAY__KEY_ID", "rzp_test_a");

        assert!(razorpay("production", &[]).unwrap().key().is_none());
        let all = razorpay("production", &[id, secret, hook, old]).unwrap();
        assert_eq!(all.key().unwrap().0, "rzp_live_a");
        assert!(!format!("{all:?}").contains("hidden"));
        for wrong in [
            vec![id],
            vec![secret],
            vec![old],
            vec![("RM__RAZORPAY__WEBHOOK_SECRET", "too short")],
        ] {
            assert!(razorpay("development", &wrong).is_err(), "{wrong:?}");
        }
        for only_for_development in [vec![test, secret], vec![id, secret, url]] {
            assert!(razorpay("development", &only_for_development).is_ok());
            assert!(razorpay("production", &only_for_development).is_err());
        }
    }

    const PORTALS: [(&str, &str); 6] = [
        ("RM__PORTALS__ADMIN_URL", "https://admin.example.com"),
        ("RM__PORTALS__RESELLER_URL", "https://reseller.example.com"),
        ("RM__PORTALS__CUSTOMER_URL", "https://my.example.com"),
        (
            "RM__PORTALS__BRAND_URL",
            "https://{brand}.brands.example.com",
        ),
        (
            "RM__PORTALS__WEBMAIL_URL",
            "https://webmail.brands.example.com",
        ),
        (
            "RM__PORTALS__BRAND_WEBMAIL_URL",
            "https://{brand}-mail.brands.example.com",
        ),
    ];

    #[test]
    fn emails_need_no_signing_key() {
        let load_in = |environment, customer| {
            let mut vars = BASE.to_vec();
            vars[0].1 = environment;
            vars.push(("RM__EMAILS__ENCRYPTION_KEYS", "k1:hunter3"));
            vars.extend(PORTALS);
            vars.push(("RM__PORTALS__CUSTOMER_URL", customer));
            load(&vars)
        };
        let settings = load_in("production", "https://portal.example.com").unwrap();
        assert!(settings.auth.is_none() && settings.emails.is_some());
        assert!(!format!("{settings:?}").contains("hunter3"));
        assert!(load_in("production", "http://portal.example.com").is_err());
        assert!(load_in("development", "http://portal.example.com").is_ok());
    }

    #[test]
    fn whoever_upgrades_learns_what_to_set() {
        for section in [
            &[("RM__EMAILS__ENCRYPTION_KEYS", "k1:x")][..],
            &[
                ("RM__AUTH__ENCRYPTION_KEYS", "k1:x"),
                ("RM__AUTH__SIGNING_KEY", "x"),
            ],
        ] {
            let mut vars = BASE.to_vec();
            vars.extend(section);
            // The settings of the previous version, and then none at all.
            let mut old = vars.clone();
            let url = section[0].0.replace("ENCRYPTION_KEYS", "PORTAL_URL");
            old.push((&url, "https://portal.test"));
            let missing = load(&vars).unwrap_err().to_string();
            assert!(missing.contains("portals.admin_url"), "{missing}");
            let replaced = load(&old).unwrap_err().to_string();
            assert!(replaced.contains("no longer exist"), "{replaced}");
            // Also if only the old one was forgotten.
            old.extend(PORTALS);
            assert!(load(&old).is_err());
            vars.extend(PORTALS);
            assert!(load(&vars).is_ok());
        }
    }

    #[test]
    fn production_refuses_unencrypted_mail_delivery() {
        let mut vars = BASE.to_vec();
        vars.extend([
            ("RM__ENVIRONMENT", "production"),
            ("RM__SMTP__HOST", "mail"),
            ("RM__SMTP__PORT", "25"),
            ("RM__SMTP__TLS", "none"),
            ("RM__SMTP__FROM", "a@example.com"),
        ]);
        assert!(matches!(load(&vars), Err(ConfigError::Invalid(_))));
    }

    #[test]
    fn the_move_worker_has_keys_of_its_own() {
        let nodes = |vars: &[(&'static str, &'static str)]| {
            let mut all = BASE.to_vec();
            all.extend(vars);
            load(&all)
        };
        let one = [
            ("RM__MOVE_NODES__NODE01__BASE_URL", "http://mail1:8080"),
            ("RM__MOVE_NODES__NODE01__API_KEY", "secret-one"),
            ("RM__MOVE_NODES__NODE01__PROVISIONING_KEY", "secret-two"),
        ];
        let two = [
            ("RM__MOVE_NODES__NODE02__BASE_URL", "http://mail2:8080"),
            ("RM__MOVE_NODES__NODE02__API_KEY", "secret-three"),
            ("RM__MOVE_NODES__NODE02__PROVISIONING_KEY", "secret-four"),
        ];
        assert!(nodes(&one).unwrap().move_nodes().is_err());
        let both = nodes(&[one, two].concat()).unwrap();
        let names: Vec<_> = both.move_nodes().unwrap().keys().collect();
        assert_eq!(names, ["node01", "node02"]);
        assert!(!format!("{both:?}").contains("secret-"));
        assert!(nodes(&one[..2]).is_err());
        assert!(nodes(&[("RM__ENVIRONMENT", "production")]).is_ok());
        assert!(nodes(&[&one[..], &[("RM__ENVIRONMENT", "production")]].concat()).is_err());
    }

    #[test]
    fn the_import_worker_has_keys_of_its_own() {
        let node = [
            BASE[0],
            BASE[1],
            BASE[2],
            ("RM__IMPORT_NODES__NODE01__BASE_URL", "http://mail1:8080"),
            ("RM__IMPORT_NODES__NODE01__API_KEY", "secret-one"),
        ];
        let settings = load(&node).unwrap();
        assert_eq!(settings.import_nodes().unwrap().len(), 1);
        assert!(!format!("{settings:?}").contains("secret-"));
        let refused = settings.refuse_secrets_except(&["move_nodes"]).unwrap_err();
        assert!(refused.to_string().contains("import_nodes"));
        assert!(load(&BASE).unwrap().import_nodes().is_err());
        assert!(load(&[&node[..], &[("RM__ENVIRONMENT", "production")]].concat()).is_err());
        assert!(load(&node[..4]).is_err());
    }

    #[test]
    fn the_provisioning_worker_has_keys_for_automatic_replies() {
        let node = [
            BASE[0],
            BASE[1],
            BASE[2],
            ("RM__MAIL_NODES__NODE01__BASE_URL", "http://mail1:8080"),
            ("RM__MAIL_NODES__NODE01__API_KEY", "secret-one"),
            ("RM__ABSENCE_NODES__NODE01__API_KEY", "secret-two"),
        ];
        let settings = load(&node).unwrap();
        assert_eq!(settings.absence_nodes.len(), 1);
        assert!(!format!("{settings:?}").contains("secret-"));
        let refused = settings.refuse_secrets_except(&["mail_nodes.api_key"]);
        assert!(refused.unwrap_err().to_string().contains("absence_nodes"));
        assert!(
            settings
                .refuse_secrets_except(&["mail_nodes.api_key", "absence_nodes"])
                .is_ok()
        );
        // One of a server that was taken away stops nothing.
        let other = ("RM__ABSENCE_NODES__NODE02__API_KEY", "secret-two");
        assert!(load(&[&node[..5], &[other]].concat()).is_ok());
        let empty = ("RM__ABSENCE_NODES__NODE01__API_KEY", "");
        // As if there were none, which the alarm tells as soon as somebody needs it.
        let none = load(&[&node[..5], &[empty]].concat()).unwrap();
        assert!(none.absence_nodes.is_empty());
    }

    #[test]
    fn the_key_for_two_step_sign_in_of_mailboxes_is_its_own() {
        let name = "RM__MAILBOXES__ENCRYPTION_KEYS";
        let imports = ("RM__IMPORTS__ENCRYPTION_KEYS", "i1:a");
        let read = |keys| load(&[BASE[0], BASE[1], BASE[2], imports, (name, keys)]);
        for shared in ["i1:b", "m1:a", "m2:c,m1:a"] {
            let refused = read(shared).unwrap_err().to_string();
            assert!(refused.contains("mailboxes.encryption_keys"), "{refused}");
        }
        let settings = read("m1:b").unwrap();
        let refused = settings.refuse_secrets_except(&["imports.encryption_keys"]);
        assert!(
            refused
                .unwrap_err()
                .to_string()
                .contains("mailboxes.encryption_keys")
        );
    }

    #[test]
    fn imports_lead_nobody_into_our_networks() {
        let imports = |environment: &'static str, extra: &[(&'static str, &'static str)]| {
            let mut vars = vec![
                ("RM__ENVIRONMENT", environment),
                (
                    "RM__DATABASE__URL",
                    "postgres://app:hunter2-hunter2-hunter2@db/platform",
                ),
                ("RM__IMPORTS__ENCRYPTION_KEYS", "i1:abc"),
            ];
            vars.extend(extra);
            load(&vars)
        };
        let secret = (
            "RM__IMPORTS__MICROSOFT_CLIENT_SECRET",
            "secret-secret-secret",
        );
        let id = ("RM__IMPORTS__MICROSOFT_CLIENT_ID", "app");
        let network = ("RM__IMPORTS__ALLOWED_NETWORKS", "10.0.0.0/8, fd00::/8");
        let settings = imports("development", &[network, id, secret]).unwrap();
        assert!(!format!("{settings:?}").contains("secret-secret"));
        let refused = settings.refuse_secrets_except(&["imports.encryption_keys"]);
        assert!(refused.unwrap_err().to_string().contains("client_secret"));
        assert!(settings.refuse_secrets_except(&[]).is_err());
        let section = settings.imports.unwrap();
        assert_eq!(section.allowed_networks().unwrap().len(), 2);
        assert_eq!(section.microsoft().unwrap().0, "app");

        // The API has only the number.
        assert!(
            imports("production", &[id])
                .unwrap()
                .imports
                .unwrap()
                .microsoft()
                .is_none()
        );
        assert!(imports("production", &[id, secret]).is_ok());
        for wrong in [
            network,
            ("RM__IMPORTS__EXTRA_CA_PATH", "/ca.crt"),
            (
                "RM__IMPORTS__MICROSOFT_LOGIN_URL",
                "http://login.example.com",
            ),
            secret,
        ] {
            assert!(imports("production", &[wrong]).is_err(), "{wrong:?}");
        }
        for wrong in [
            ("RM__IMPORTS__ALLOWED_NETWORKS", "all"),
            ("RM__IMPORTS__MICROSOFT_LOGIN_URL", "x"),
        ] {
            assert!(imports("development", &[wrong]).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn passwords_of_old_mailboxes_have_a_key_of_their_own() {
        let mut vars = BASE.to_vec();
        vars.extend(PORTALS);
        vars.push(("RM__EMAILS__ENCRYPTION_KEYS", "e1:abc"));
        vars.push(("RM__IMPORTS__ENCRYPTION_KEYS", "i1:def"));
        assert!(load(&vars).is_ok());
        for shared in ["i1:abc", "e1:def"] {
            vars.pop();
            vars.push(("RM__IMPORTS__ENCRYPTION_KEYS", shared));
            assert!(load(&vars).is_err(), "{shared}");
        }
    }
}
