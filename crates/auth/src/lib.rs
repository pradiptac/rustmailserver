//! Sign-in, sessions, second factor, password and invitation links.
//!
//! Knows nothing about HTTP. Every operation that changes something writes its
//! audit entry in the same transaction.

mod account_emails;
mod address;
mod confirm;
mod countries;
mod delay;
mod emails;
mod jwt;
mod keys;
mod keys_ending;
mod links;
mod login;
mod mfa;
mod password;
mod renewal;
mod sessions;

use base64::{Engine, engine::general_purpose::STANDARD};
use resellermail_audit::{Action, Event};
use resellermail_config::{AuthSettings, EmailSettings, Portals};
use resellermail_core::{Client, UserId};
use resellermail_countries::Countries;
use resellermail_crypto::{CryptoError, Sealer};
use resellermail_notifications::QueueError;
use resellermail_rbac::{Db, RbacError, Role, Tenant};
use secrecy::ExposeSecret;
use sqlx::PgConnection;

pub use account_emails::AccountEmails;
pub use confirm::{CONFIRMED_MINUTES, Confirm};
pub use countries::tell_new_countries;
pub use emails::{Notice, moment};
pub use keys::{
    API_KEY_PREFIX, ApiKey, NewApiKey, revoke_all as revoke_all_api_keys, valid_networks,
};
pub use keys_ending::warn_of_ending_keys;
pub use login::{LoginResult, Tokens};
pub use mfa::{MfaSetup, code_for_tests, remove as remove_mfa};
pub use renewal::{MissingKey, MissingKeys, Renewed};
pub use sessions::{LoginRecord, NEEDS_SESSION, SessionInfo, end_all as end_all_sessions};

/// Lifetime of an access token.
pub const ACCESS_TOKEN_SECONDS: u64 = 600;
/// A refresh token that is not used for this long expires.
pub const REFRESH_TOKEN_DAYS: i32 = 30;
/// A session ends after this long, however active it is.
pub const SESSION_DAYS: i32 = 90;

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("wrong address or password")]
    InvalidCredentials,
    #[error("wrong or used code")]
    InvalidCode,
    #[error("too many attempts; try again in {retry_after} seconds")]
    Delayed { retry_after: u64 },
    /// What to enter, or what was wrong, for each of the two.
    #[error("the own password has to be entered again")]
    ConfirmationNeeded {
        password: Option<&'static str>,
        code: Option<&'static str>,
    },
    #[error("the session has ended")]
    SessionEnded,
    #[error("the link is invalid, used or expired")]
    InvalidLink,
    #[error("{0}")]
    WeakPassword(&'static str),
    #[error("{0}")]
    NotAllowed(&'static str),
    #[error("{0}")]
    Conflict(&'static str),
    #[error("{message}")]
    Invalid {
        field: &'static str,
        message: &'static str,
    },
    #[error("not found")]
    NotFound,
    #[error("too many password checks at once")]
    Busy,
    #[error("invalid auth settings: {0}")]
    Settings(&'static str),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Crypto(#[from] CryptoError),
    #[error(transparent)]
    Queue(#[from] QueueError),
    #[error(transparent)]
    Rbac(#[from] RbacError),
    #[error("internal error: {0}")]
    Internal(&'static str),
}

pub struct Auth {
    db: Db,
    /// Only for the secrets of two-step sign-in.
    sealer: Sealer,
    jwt: jwt::Jwt,
    hasher: password::Hasher,
    emails: AccountEmails,
    countries: Countries,
}

/// What the operations need to know about a user.
struct UserRow {
    id: UserId,
    email: String,
    role: Role,
    tenant: Tenant,
}

impl Auth {
    pub fn new(
        db: Db,
        settings: &AuthSettings,
        emails: &EmailSettings,
        portals: Portals,
    ) -> Result<Self, AuthError> {
        let signing_key = STANDARD
            .decode(settings.signing_key.expose_secret().trim())
            .map_err(|_| AuthError::Settings("auth.signing_key is not base64"))?;
        Ok(Self {
            emails: AccountEmails::new(db.clone(), emails, portals)?,
            db,
            sealer: Sealer::new(&settings.encryption_keys)?,
            jwt: jwt::Jwt::new(&signing_key, &settings.previous_public_keys)?,
            hasher: password::Hasher::new()?,
            countries: Countries::none(),
        })
    }

    /// Without it, sign-ins are shown without a country, and nobody is warned about a new one.
    #[must_use]
    pub fn with_countries(mut self, countries: Countries) -> Self {
        self.countries = countries;
        self
    }

    pub const fn countries(&self) -> &Countries {
        &self.countries
    }

    pub fn db(&self) -> &Db {
        &self.db
    }

    pub const fn emails(&self) -> &AccountEmails {
        &self.emails
    }

    /// For emails to users that are queued.
    pub const fn email_sealer(&self) -> &Sealer {
        self.emails.sealer()
    }

    pub const fn portals(&self) -> &Portals {
        self.emails.portals()
    }

    /// Checks a new password by the rules for users. `context` holds words that
    /// make it guessable, such as the address it is for.
    pub async fn check_password(
        &self,
        password: &secrecy::SecretString,
        context: Vec<String>,
    ) -> Result<(), AuthError> {
        self.hasher.check_policy(password, context).await
    }

    /// Argon2id hash in the form that the mail server accepts as well.
    pub async fn hash_password(
        &self,
        password: &secrecy::SecretString,
    ) -> Result<String, AuthError> {
        self.hasher.hash(password).await
    }

    /// Queues an email about an account in the caller's transaction.
    pub async fn notify(
        &self,
        conn: &mut PgConnection,
        user: UserId,
        email: &str,
        notice: Notice<'_>,
    ) -> Result<(), AuthError> {
        self.emails.notify(conn, user, email, notice).await
    }
}

/// Audit entry for something a user did to their own account.
async fn record_own(
    conn: &mut PgConnection,
    action: Action,
    user: &UserRow,
    client: Option<&Client>,
    detail: serde_json::Value,
) -> Result<(), sqlx::Error> {
    resellermail_audit::record(
        conn,
        Event {
            action,
            actor: Some(user.id),
            resource: ("user", user.id.as_uuid()),
            tenant: user.tenant,
            client,
            detail,
        },
    )
    .await
}

/// Lower case and trimmed, the form stored in the database. `None` if it cannot
/// be an address.
pub fn normalize_email(email: &str) -> Option<String> {
    let email = email.trim().to_lowercase();
    let (local, domain) = email.rsplit_once('@')?;
    let valid = !local.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && email.len() <= 254
        && !email
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "<>,;\"\\()[]:".contains(c));
    (valid && local.find('@').is_none()).then_some(email)
}

#[cfg(test)]
mod tests {
    use super::normalize_email;

    #[test]
    fn normalizes_addresses() {
        assert_eq!(
            normalize_email("  Ann.Lee@Example.COM ").as_deref(),
            Some("ann.lee@example.com")
        );
    }

    #[test]
    fn refuses_what_is_not_a_single_address() {
        for text in [
            "",
            "a",
            "a@b",
            "@example.com",
            "a@b@example.com",
            "a b@example.com",
            "a@example.com\r\nBcc: x@example.com",
            "a@example.com,b@example.com",
            "Ann <a@example.com>",
        ] {
            assert_eq!(normalize_email(text), None, "{text}");
        }
    }
}
