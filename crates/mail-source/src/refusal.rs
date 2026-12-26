//! What a server means when it says no. Its own words stay here.

use crate::error::{SignInProblem, SourceError};

fn has(text: &str, any: &[&str]) -> bool {
    any.iter().any(|part| text.contains(part))
}

/// Codes of IMAP and POP3, and words that providers use besides.
const LATER: [&str; 21] = [
    "[limit]",
    "[inuse]",
    "[in-use]",
    "[login-delay",
    "[sys/temp]",
    "[unavailable]",
    "[throttled]",
    "[overquota]",
    "[serverbug]",
    "too many",
    "too much",
    "try again",
    "try later",
    "rate limit",
    "throttl",
    "temporar",
    "exceeded",
    "maximum number",
    "bandwidth",
    "server busy",
    "maildrop already locked",
];

pub(crate) fn is_later(text: &[u8]) -> bool {
    has(&small(text), &LATER)
}

fn small(text: &[u8]) -> String {
    String::from_utf8_lossy(&text[..text.len().min(1000)]).to_lowercase()
}

pub(crate) fn of_sign_in(text: &[u8]) -> SourceError {
    let text = small(text);
    if has(
        &text,
        &[
            "application-specific",
            "application specific",
            "app-specific",
            "app specific password",
            "app password",
        ],
    ) {
        return SourceError::SignIn(SignInProblem::AppPasswordNeeded);
    }
    let about_access = has(&text, &["imap", "pop"]);
    if about_access
        && has(
            &text,
            &[
                "enable",
                "disabled",
                "turned off",
                "not allowed",
                "switched off",
            ],
        )
    {
        return SourceError::SignIn(SignInProblem::SwitchedOff);
    }
    if has(&text, &LATER) {
        return SourceError::Throttled;
    }
    SourceError::SignIn(SignInProblem::Refused)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_refusals() {
        use SignInProblem::{AppPasswordNeeded, Refused, SwitchedOff};
        for (text, wanted) in [
            (
                "[AUTHENTICATIONFAILED] Invalid credentials (Failure)",
                SourceError::SignIn(Refused),
            ),
            (
                "[ALERT] Application-specific password required: https://support.google.com/x (Failure)",
                SourceError::SignIn(AppPasswordNeeded),
            ),
            (
                "[ALERT] Your account is not enabled for IMAP use. Please visit your Gmail settings page",
                SourceError::SignIn(SwitchedOff),
            ),
            (
                "[SYS/PERM] Your account is not enabled for POP access.",
                SourceError::SignIn(SwitchedOff),
            ),
            (
                "[ALERT] You are yet to enable IMAP for your account. Please contact your administrator",
                SourceError::SignIn(SwitchedOff),
            ),
            ("LOGIN failed.", SourceError::SignIn(Refused)),
            (
                "[AUTH] Username and password not accepted.",
                SourceError::SignIn(Refused),
            ),
            (
                "[ALERT] Too many simultaneous connections. (Failure)",
                SourceError::Throttled,
            ),
            (
                "[UNAVAILABLE] Temporary authentication failure",
                SourceError::Throttled,
            ),
            ("[IN-USE] maildrop already locked", SourceError::Throttled),
            ("", SourceError::SignIn(Refused)),
        ] {
            assert_eq!(of_sign_in(text.as_bytes()), wanted, "{text}");
        }
        assert!(is_later(
            b"[ALERT] Account exceeded command or bandwidth limits. (Failure)"
        ));
        assert!(!is_later(b"Some of the requested messages no longer exist"));
    }
}
