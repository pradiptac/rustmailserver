use std::path::PathBuf;

use ipnet::IpNet;
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use url::Url;

use crate::{ConfigError, production};

/// Old mail from other providers. The API seals the passwords and only the import worker
/// opens them.
#[derive(Clone, Debug, Deserialize)]
pub struct ImportSettings {
    /// As `emails.encryption_keys`, but others. Without them nothing can be imported.
    pub encryption_keys: SecretString,
    /// The app of the operator at Microsoft. Without it there is no import from Microsoft 365.
    /// The API needs the number, the worker also the secret.
    #[serde(default)]
    pub microsoft_client_id: Option<String>,
    #[serde(default)]
    pub microsoft_client_secret: Option<SecretString>,
    #[serde(default = "microsoft_login_url")]
    pub microsoft_login_url: String,
    /// Networks that may be contacted although they are not public, separated by commas.
    /// Only for development and tests.
    #[serde(default)]
    pub allowed_networks: String,
    /// A further authority for certificates of old mail servers. Only for development and
    /// tests.
    #[serde(default)]
    pub extra_ca_path: Option<PathBuf>,
}

fn microsoft_login_url() -> String {
    "https://login.microsoftonline.com".into()
}

impl ImportSettings {
    /// Number and secret of the app at Microsoft, for the worker.
    pub fn microsoft(&self) -> Option<(&str, &SecretString)> {
        self.microsoft_client_id
            .as_deref()
            .zip(self.microsoft_client_secret.as_ref())
    }

    pub fn allowed_networks(&self) -> Result<Vec<IpNet>, ConfigError> {
        self.allowed_networks
            .split(',')
            .map(str::trim)
            .filter(|network| !network.is_empty())
            .map(|network| {
                network.parse().map_err(|_| {
                    ConfigError::Invalid(
                        "imports.allowed_networks must be networks such as 10.0.0.0/8",
                    )
                })
            })
            .collect()
    }

    pub(crate) fn validate(&self, production: bool) -> Result<(), ConfigError> {
        let empty = |text: &str| text.trim().is_empty();
        if empty(self.encryption_keys.expose_secret())
            || self.microsoft_client_id.as_deref().is_some_and(empty)
        {
            return Err(ConfigError::Invalid(
                "imports.encryption_keys and imports.microsoft_client_id must not be empty",
            ));
        }
        if let Some(secret) = &self.microsoft_client_secret {
            if self.microsoft_client_id.is_none() {
                return Err(ConfigError::Invalid(
                    "imports.microsoft_client_secret needs imports.microsoft_client_id",
                ));
            }
            if production {
                production::not_guessable("imports.microsoft_client_secret", secret)?;
            }
        }
        // It gets the secret of the app.
        let url = Url::parse(&self.microsoft_login_url);
        if !url.is_ok_and(|url| url.scheme() == "https" || !production && url.scheme() == "http") {
            return Err(ConfigError::Invalid(
                "imports.microsoft_login_url must be an address with https",
            ));
        }
        self.allowed_networks()?;
        // Customers name the servers: this would lead them into our networks.
        if production && (!empty(&self.allowed_networks) || self.extra_ca_path.is_some()) {
            return Err(ConfigError::Invalid(
                "imports.allowed_networks and imports.extra_ca_path are for development and must \
                 not be set in production",
            ));
        }
        Ok(())
    }
}
