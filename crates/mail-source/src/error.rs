/// Why an address is not contacted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddressProblem {
    /// No host name, or a port that is not for this protocol.
    Invalid,
    /// The name does not exist or has no address.
    Unknown,
    /// Leads into a network that is not public. Nobody outside learns more.
    Internal,
    /// One of our own servers.
    Own,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignInProblem {
    /// User or password is wrong, or IMAP is off: most providers do not say which.
    Refused,
    /// The provider says that it wants an app password.
    AppPasswordNeeded,
    /// The provider says that IMAP or POP3 is switched off for this mailbox.
    SwitchedOff,
    /// The token is right, but the app was not given this mailbox (Microsoft).
    NotPermitted,
    /// Neither a password nor a token can be sent there.
    NoWay,
}

/// What a server exceeded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    Bytes,
    Line,
    Folders,
    Messages,
}

/// Holds no word of the foreign server, except the names in its certificate, which are
/// reduced to the letters of host names.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SourceError {
    #[error("the address is not contacted: {0:?}")]
    Address(AddressProblem),
    #[error("nothing answers there")]
    Unreachable,
    #[error("no answer in time")]
    Timeout,
    #[error("the connection was cut")]
    Lost,
    #[error("the certificate is not valid for this name")]
    Certificate {
        /// Whose it is instead, at most ten. Empty if the names are right and something
        /// else is wrong, such as its end or who signed it.
        names: Vec<String>,
    },
    #[error("the server offers no encryption")]
    NoEncryption,
    #[error("sign-in failed: {0:?}")]
    SignIn(SignInProblem),
    /// Nobody at the customer's Microsoft 365 has accepted the app, or not any more.
    #[error("the app is not accepted at Microsoft")]
    MicrosoftConsent,
    /// The operator of the platform has to look after the app and its secret.
    #[error("Microsoft refuses the app of the platform")]
    MicrosoftApp,
    /// Too much was asked for, or somebody else is signed in. Later it works again.
    #[error("the server wants us to come back later")]
    Throttled,
    #[error("the folder is not there any more")]
    FolderGone,
    /// It may be there nevertheless, only damaged or closed for this user.
    #[error("the server does not open the folder")]
    FolderRefused,
    /// Google hides All Mail from IMAP. The owner can change that.
    #[error("All Mail is hidden")]
    AllMailHidden,
    #[error("the server exceeds a limit: {0:?}")]
    TooMuch(Limit),
    #[error("the server does not speak this protocol properly")]
    Protocol,
}

impl SourceError {
    /// For the database, the API and logs. Never changes for the same reason.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Address(AddressProblem::Invalid) => "address_invalid",
            Self::Address(AddressProblem::Unknown) => "address_unknown",
            Self::Address(AddressProblem::Internal | AddressProblem::Own) => "address_refused",
            Self::Unreachable => "unreachable",
            Self::Timeout => "timeout",
            Self::Lost => "connection_lost",
            Self::Certificate { .. } => "certificate",
            Self::NoEncryption => "no_encryption",
            Self::SignIn(SignInProblem::Refused) => "sign_in_refused",
            Self::SignIn(SignInProblem::AppPasswordNeeded) => "app_password_needed",
            Self::SignIn(SignInProblem::SwitchedOff) => "switched_off",
            Self::SignIn(SignInProblem::NotPermitted) => "microsoft_permission",
            Self::SignIn(SignInProblem::NoWay) => "no_sign_in_method",
            Self::MicrosoftConsent => "microsoft_consent",
            Self::MicrosoftApp => "microsoft_app",
            Self::Throttled => "throttled",
            Self::FolderGone => "folder_gone",
            Self::FolderRefused => "folder_refused",
            Self::AllMailHidden => "all_mail_hidden",
            // The sizes in its lists are wrong, or it never stops.
            Self::TooMuch(Limit::Bytes) => "wrong_sizes",
            Self::TooMuch(_) => "too_much",
            Self::Protocol => "protocol",
        }
    }

    /// Trying again without a change by a person makes no sense, and with a wrong password
    /// it can lock the account there.
    pub const fn needs_a_person(&self) -> bool {
        matches!(
            self,
            Self::Address(AddressProblem::Invalid | AddressProblem::Internal | AddressProblem::Own)
                | Self::Certificate { .. }
                | Self::NoEncryption
                | Self::SignIn(_)
                | Self::MicrosoftConsent
                | Self::AllMailHidden
        )
    }
}
