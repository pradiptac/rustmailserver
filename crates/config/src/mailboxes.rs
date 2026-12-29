use secrecy::SecretString;
use serde::Deserialize;

/// The page where owners of mailboxes set up two-step sign-in. The API seals what the app of the
/// owner gets, and the provisioning worker opens it to tell the mail server.
#[derive(Clone, Debug, Deserialize)]
pub struct MailboxSettings {
    /// As `emails.encryption_keys`, but others. Without them nobody can set it up.
    pub encryption_keys: SecretString,
}
