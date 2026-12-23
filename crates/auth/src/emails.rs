use resellermail_notifications::{Envelope, Message};

/// Emails about an account. Plain text, so they look the same everywhere.
pub enum Notice<'a> {
    Invitation { token: &'a str, days: i32 },
    PasswordReset { token: &'a str, minutes: i32 },
    PasswordChanged,
    ApiKeyCreated { name: &'a str },
    MfaEnabled,
    MfaDisabled,
    MfaReset,
    RecoveryCodeUsed { left: i64 },
}

const NOT_YOU: &str = "If this was not you, reset your password now and tell your administrator.";

/// Link to a portal page. The token is in the fragment, which browsers do not
/// send to servers, so it stays out of access logs and referrers.
pub(crate) fn link(portal: &str, page: &str, token: &str) -> String {
    format!("{portal}/{page}#token={token}")
}

impl Notice<'_> {
    pub(crate) fn message(&self, to: &str, envelope: &Envelope) -> Message {
        let Envelope {
            portal, product, ..
        } = envelope;
        let account = format!("Your {product} account");
        let reset = format!("Reset your {product} password");
        let changed = format!("Your {product} password was changed");
        let (subject, text) = match self {
            Self::Invitation { token, days } => (
                account.as_str(),
                format!(
                    "You have been invited to {product}.\n\nSet your password here:\n{}\n\n\
                     The link works once and for {days} days. If you did not expect this \
                     email, ignore it.",
                    link(portal, "accept-invitation", token)
                ),
            ),
            Self::PasswordReset { token, minutes } => (
                reset.as_str(),
                format!(
                    "Someone asked to reset the password of this account.\n\nChoose a new \
                     password here:\n{}\n\nThe link works once and for {minutes} minutes. If you \
                     did not ask for it, ignore this email; your password stays the same.",
                    link(portal, "reset-password", token)
                ),
            ),
            Self::PasswordChanged => (
                changed.as_str(),
                format!(
                    "Your password was changed. Your other sessions were ended and your API keys \
                     were revoked.\n\n{NOT_YOU}"
                ),
            ),
            Self::ApiKeyCreated { name } => (
                "An API key was created",
                format!(
                    "The API key \"{name}\" was created for your account. It works without your \
                     password until it expires or you revoke it.\n\n{NOT_YOU}"
                ),
            ),
            Self::MfaEnabled => (
                "Two-step verification is on",
                format!("Two-step verification was set up for your account.\n\n{NOT_YOU}"),
            ),
            Self::MfaDisabled => (
                "Two-step verification is off",
                format!("Two-step verification was turned off for your account.\n\n{NOT_YOU}"),
            ),
            Self::MfaReset => (
                "Two-step verification was reset",
                "An administrator removed two-step verification from your account, ended your \
                 sessions and revoked your API keys. You can set it up again after signing in.\n\nIf you did not ask for \
                 this, tell your administrator."
                    .to_owned(),
            ),
            Self::RecoveryCodeUsed { left } => (
                "A recovery code was used",
                format!(
                    "Someone signed in to your account with a recovery code. You have {left} \
                     left.\n\n{NOT_YOU}"
                ),
            ),
        };
        envelope.message(to, subject, format!("{text}\n"))
    }
}
