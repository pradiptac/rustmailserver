//! Typed configuration, read from `RM__SECTION__KEY` environment variables.

use std::{net::SocketAddr, path::PathBuf};

use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("invalid configuration: {0}")]
    Load(#[from] config::ConfigError),
    #[error("invalid configuration: {0}")]
    Invalid(&'static str),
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
    pub redis: RedisSettings,
    /// Only processes that talk to the mail engine need this section.
    pub mail: Option<MailSettings>,
    /// The API and the notification worker.
    pub auth: Option<AuthSettings>,
    /// The notification worker.
    pub smtp: Option<SmtpSettings>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct HttpSettings {
    pub bind: SocketAddr,
    /// Comma-separated networks whose `X-Forwarded-For` header is believed.
    #[serde(default)]
    pub trusted_proxies: String,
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
    /// Provisioning in the API, counting the queue in the monitoring worker.
    pub api_key: SecretString,
    /// Lists, retries and cancels waiting messages. Only for the API: it could
    /// also download their content.
    pub queue_key: Option<SecretString>,
    /// PEM file with a private CA that signed the mail node's certificate.
    pub ca_certificate_path: Option<PathBuf>,
    /// Name under which the monitoring worker registers the node. The API works
    /// on the queue of the node with this name only.
    #[serde(default = "default_node_name")]
    pub node_name: String,
    /// Shown to administrators. The host of `base_url` if absent.
    pub node_hostname: Option<String>,
}

fn default_node_name() -> String {
    "node01".into()
}

impl MailSettings {
    pub fn hostname(&self) -> Result<String, ConfigError> {
        let host = match &self.node_hostname {
            Some(host) => Some(host.clone()),
            None => url::Url::parse(&self.base_url)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned)),
        };
        host.filter(|host| (1..=253).contains(&host.chars().count()))
            .ok_or(ConfigError::Invalid(
                "mail.base_url or mail.node_hostname has no valid host name",
            ))
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct AuthSettings {
    /// Ed25519 private key for access tokens, PKCS#8 DER in base64.
    pub signing_key: SecretString,
    /// Public keys (base64, comma-separated) whose tokens are still accepted
    /// after a rotation.
    #[serde(default)]
    pub previous_public_keys: String,
    /// `id:base64` pairs, comma-separated. The first encrypts; all decrypt.
    pub encryption_keys: SecretString,
    /// Origin of the portal: used in links and to check the `Origin` header.
    pub portal_url: String,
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
        Self::from_source(
            config::Environment::with_prefix("RM")
                .prefix_separator("__")
                .separator("__")
                .ignore_empty(true),
        )
    }

    fn from_source(source: config::Environment) -> Result<Self, ConfigError> {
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

    fn validate(&self) -> Result<(), ConfigError> {
        if self.database.max_connections == 0 {
            return Err(ConfigError::Invalid(
                "database.max_connections must be positive",
            ));
        }
        if let Some(mail) = &self.mail {
            if mail.api_key.expose_secret().is_empty() {
                return Err(ConfigError::Invalid("mail.api_key must not be empty"));
            }
            if !(1..=100).contains(&mail.node_name.chars().count()) {
                return Err(ConfigError::Invalid(
                    "mail.node_name must have 1 to 100 characters",
                ));
            }
            mail.hostname()?;
            if self.environment == Environment::Production && !mail.base_url.starts_with("https://")
            {
                return Err(ConfigError::Invalid(
                    "mail.base_url must use https in production",
                ));
            }
        }
        let production = self.environment == Environment::Production;
        if let Some(auth) = &self.auth
            && production
            && !auth.portal_url.starts_with("https://")
        {
            return Err(ConfigError::Invalid(
                "auth.portal_url must use https in production",
            ));
        }
        if let Some(smtp) = &self.smtp
            && production
            && smtp.tls == SmtpTls::None
        {
            return Err(ConfigError::Invalid("smtp.tls must be on in production"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(vars: &[(&str, &str)]) -> Result<Settings, ConfigError> {
        let vars = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Settings::from_source(
            config::Environment::with_prefix("RM")
                .prefix_separator("__")
                .separator("__")
                .source(Some(vars)),
        )
    }

    const BASE: [(&str, &str); 3] = [
        ("RM__ENVIRONMENT", "development"),
        ("RM__DATABASE__URL", "postgres://app:hunter2@db/platform"),
        ("RM__REDIS__URL", "redis://cache"),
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
            assert!(load(&vars).is_err(), "{missing:?}");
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
            ("RM__MAIL__BASE_URL", "http://mail:8080"),
            ("RM__MAIL__API_KEY", "API_x"),
        ]);
        assert!(matches!(load(&vars), Err(ConfigError::Invalid(_))));
    }

    #[test]
    fn numeric_text_stays_text_and_numbers_still_parse() {
        let mut vars = BASE.to_vec();
        vars.extend([
            ("RM__DATABASE__MAX_CONNECTIONS", "7"),
            ("RM__MAIL__BASE_URL", "http://mail"),
            ("RM__MAIL__API_KEY", "1e5"),
        ]);
        let settings = load(&vars).unwrap();
        assert_eq!(settings.database.max_connections, 7);
        assert_eq!(settings.mail.unwrap().api_key.expose_secret(), "1e5");
    }

    #[test]
    fn mail_node_has_a_name_and_a_host() {
        let mail = |extra: &[(&'static str, &'static str)]| {
            let mut vars = BASE.to_vec();
            vars.extend([
                ("RM__MAIL__BASE_URL", "http://mail.internal:8080/x"),
                ("RM__MAIL__API_KEY", "k"),
            ]);
            vars.extend(extra);
            load(&vars).map(|settings| settings.mail.unwrap())
        };
        let default = mail(&[]).unwrap();
        assert_eq!(default.node_name, "node01");
        assert_eq!(default.hostname().unwrap(), "mail.internal");
        let named = mail(&[
            ("RM__MAIL__NODE_NAME", "node02"),
            ("RM__MAIL__NODE_HOSTNAME", "mx.example.com"),
        ])
        .unwrap();
        assert_eq!(named.node_name, "node02");
        assert_eq!(named.hostname().unwrap(), "mx.example.com");
        assert!(mail(&[("RM__MAIL__BASE_URL", "nonsense")]).is_err());
        assert!(mail(&[("RM__MAIL__NODE_NAME", "")]).is_err());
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
}
