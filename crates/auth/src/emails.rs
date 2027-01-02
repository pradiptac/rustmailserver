use resellermail_crypto::sha256;
use resellermail_notifications::{Envelope, Message, Validity};
use time::OffsetDateTime;

/// Emails about an account. Plain text, so they look the same everywhere.
pub enum Notice<'a> {
    Invitation {
        token: &'a str,
        days: i32,
    },
    PasswordReset {
        token: &'a str,
        minutes: i32,
    },
    /// With how many API keys ended with it.
    PasswordChanged {
        keys: u64,
    },
    ApiKeyCreated {
        name: &'a str,
    },
    ApiKeyEnds {
        name: &'a str,
        prefix: &'a str,
        at: OffsetDateTime,
    },
    MfaSetupCode {
        code: &'a str,
        minutes: i32,
    },
    MfaEnabled,
    MfaDisabled,
    MfaReset,
    RecoveryCodeUsed {
        left: i64,
    },
    ConfirmEmail {
        token: &'a str,
        hours: i32,
    },
    EmailTaken,
    EmailChangeRequested {
        new: &'a str,
    },
    EmailChanged {
        new: &'a str,
    },
    /// Names of the countries, and when it was the last time.
    NewCountry {
        countries: &'a str,
        at: OffsetDateTime,
    },
}

const NOT_YOU: &str = "If this was not you, reset your password now and tell your administrator.";

/// Link to a portal page. The token is in the fragment, which browsers do not
/// send to servers, so it stays out of access logs and referrers.
pub(crate) fn link(portal: &str, page: &str, token: &str) -> String {
    format!("{portal}/{page}#token={token}")
}

/// People of one company can be in many time zones.
pub fn moment(at: OffsetDateTime) -> String {
    let at = at.to_offset(time::UtcOffset::UTC);
    let (day, month, year) = (at.day(), at.month(), at.year());
    format!(
        "{day} {month} {year} at {:02}:{:02} UTC",
        at.hour(),
        at.minute()
    )
}

impl Notice<'_> {
    /// How long the link or the code in it works. Later the email is not sent any more.
    pub(crate) fn validity(&self) -> Option<Validity> {
        let (minutes, token) = match self {
            Self::Invitation { token, days } => (days * 24 * 60, Some(token)),
            Self::PasswordReset { token, minutes } => (*minutes, Some(token)),
            Self::ConfirmEmail { token, hours } => (hours * 60, Some(token)),
            Self::MfaSetupCode { minutes, .. } => (*minutes, None),
            _ => return None,
        };
        let link = token.map(|token| sha256(token.as_bytes()));
        Some(Validity { minutes, link })
    }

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
            Self::PasswordChanged { keys } => {
                let keys = match keys {
                    0 => String::new(),
                    1 => "\n\nYour API key was revoked. The program that used it can do nothing \
                          here until you make a new key and enter it there."
                        .into(),
                    _ => format!(
                        "\n\nYour {keys} API keys were revoked. The programs that used them can do \
                         nothing here until you make new keys and enter them there."
                    ),
                };
                (
                    changed.as_str(),
                    format!(
                        "Your password was changed. Your other sessions were ended.{keys}\n\n{NOT_YOU}"
                    ),
                )
            }
            Self::ApiKeyEnds { name, prefix, at } => (
                "An API key ends soon",
                format!(
                    "Your API key \"{name}\" ({prefix}...) ends on {}. From then on the program \
                     that uses it can do nothing here.\n\nMake a new key in your account, enter it in \
                     the program, and then revoke the old one. If nothing uses it any more, \
                     there is nothing to do.",
                    moment(*at)
                ),
            ),
            Self::ApiKeyCreated { name } => (
                "An API key was created",
                format!(
                    "The API key \"{name}\" was created for your account. It works without your \
                     password until it expires or you revoke it.\n\n{NOT_YOU}"
                ),
            ),
            Self::MfaSetupCode { code, minutes } => (
                "Your code to set up two-step sign-in",
                format!(
                    "Enter this code to set up two-step sign-in for your account:\n\n{code}\n\n\
                     It works once and for {minutes} minutes. Never give it to anybody, also not \
                     to support.\n\n\
                     If you did not ask for it, somebody knows your password: reset it now and \
                     tell your administrator."
                ),
            ),
            Self::MfaEnabled => (
                "Two-step sign-in is on",
                format!("Two-step sign-in was set up for your account.\n\n{NOT_YOU}"),
            ),
            Self::MfaDisabled => (
                "Two-step sign-in is off",
                format!("Two-step sign-in was turned off for your account.\n\n{NOT_YOU}"),
            ),
            Self::MfaReset => (
                "Two-step sign-in was reset",
                "An administrator removed two-step sign-in from your account, ended your \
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
            Self::ConfirmEmail { token, hours } => (
                "Confirm your new address",
                format!(
                    "Someone wants to use this address to sign in to {product}.\n\nConfirm it \
                     here:\n{}\n\nThe link works once and for {hours} hours. If you did not ask \
                     for it, ignore this email; nothing changes.",
                    link(portal, "confirm-email", token)
                ),
            ),
            Self::EmailTaken => (
                "Your address is already in use",
                format!(
                    "Someone wanted to use this address for another {product} account. It already \
                     belongs to an account, so nothing was changed. If this was not you, ignore \
                     this email."
                ),
            ),
            Self::EmailChangeRequested { new } => (
                "Your address is about to change",
                format!(
                    "Someone who knows your password asked to change the address of your account \
                     to {new}. It changes when the link in the email to that address is used.\n\n\
                     If this was not you, change your password now. The link then stops working."
                ),
            ),
            Self::NewCountry { countries, at } => (
                "Sign-in from a new country",
                format!(
                    "Somebody signed in to your {product} account from a country that is new for \
                     it: {countries}. The last time was on {}.\n\n\
                     If this was you, there is nothing to do. We guess the country by the network \
                     address, which can be wrong, for example with a VPN or in a mobile network \
                     abroad.\n\n{NOT_YOU}\n\n\
                     You find all your sign-ins in your account:\n{portal}/account/security",
                    moment(*at)
                ),
            ),
            Self::EmailChanged { new } => (
                "Your address was changed",
                format!(
                    "From now on, sign in to your account with {new}. Your other sessions were \
                     ended.\n\nIf this was not you, tell your administrator at once."
                ),
            ),
        };
        envelope.message(to, subject, format!("{text}\n"))
    }
}
