//! How long the mail log is kept: `RM__MAIL_LOG__DAYS`, for the API and the usage worker.

use serde::Deserialize;

use crate::ConfigError;

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(default)]
pub struct MailLogSettings {
    /// Days. The usage worker deletes older ones, and the API says so.
    pub days: u16,
}

impl Default for MailLogSettings {
    fn default() -> Self {
        Self { days: 30 }
    }
}

impl MailLogSettings {
    pub(crate) const fn validate(self) -> Result<(), ConfigError> {
        // Fewer would not cover a holiday, and more is for nobody's good: it says who writes
        // to whom.
        if self.days < 7 || self.days > 180 {
            return Err(ConfigError::Invalid("mail_log.days: 7 to 180"));
        }
        Ok(())
    }
}
