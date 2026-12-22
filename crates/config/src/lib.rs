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
    pub environment: Environment,
    pub http: HttpSettings,
    pub database: DatabaseSettings,
    pub redis: RedisSettings,
    /// Only processes that talk to the mail engine need this section.
    pub mail: Option<MailSettings>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct HttpSettings {
    pub bind: SocketAddr,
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
    pub api_key: SecretString,
    /// PEM file with a private CA that signed the mail node's certificate.
    pub ca_certificate_path: Option<PathBuf>,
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
            .set_default("environment", "development")?
            .set_default("http.bind", "0.0.0.0:8000")?
            .set_default("database.max_connections", 10)?
            .add_source(source.try_parsing(true))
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
            if self.environment == Environment::Production && !mail.base_url.starts_with("https://")
            {
                return Err(ConfigError::Invalid(
                    "mail.base_url must use https in production",
                ));
            }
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

    const BASE: [(&str, &str); 2] = [
        ("RM__DATABASE__URL", "postgres://app:hunter2@db/platform"),
        ("RM__REDIS__URL", "redis://cache"),
    ];

    #[test]
    fn applies_defaults() {
        let settings = load(&BASE).unwrap();
        assert_eq!(settings.environment, Environment::Development);
        assert_eq!(settings.database.max_connections, 10);
        assert!(settings.mail.is_none());
    }

    #[test]
    fn missing_required_value_is_an_error() {
        assert!(load(&BASE[..1]).is_err());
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
}
