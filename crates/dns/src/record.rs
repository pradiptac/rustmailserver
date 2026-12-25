use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Why a customer has to publish a record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecordPurpose {
    Ownership,
    Mx,
    Spf,
    Dkim,
    Dmarc,
}

impl RecordPurpose {
    pub const ALL: [Self; 5] = [
        Self::Ownership,
        Self::Mx,
        Self::Spf,
        Self::Dkim,
        Self::Dmarc,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ownership => "ownership",
            Self::Mx => "mx",
            Self::Spf => "spf",
            Self::Dkim => "dkim",
            Self::Dmarc => "dmarc",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|purpose| purpose.as_str() == text)
    }

    pub const fn record_type(self) -> RecordType {
        match self {
            Self::Mx => RecordType::Mx,
            Self::Ownership | Self::Spf | Self::Dkim | Self::Dmarc => RecordType::Txt,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecordState {
    /// Nobody sees a record.
    Missing,
    Incorrect,
    /// Right at one resolver, not yet at the other.
    Propagating,
    Verified,
    /// A resolver gave no answer, so nothing is known. Callers keep the
    /// previous state.
    ProviderFailure,
}

impl RecordState {
    pub const ALL: [Self; 5] = [
        Self::Missing,
        Self::Incorrect,
        Self::Propagating,
        Self::Verified,
        Self::ProviderFailure,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Incorrect => "incorrect",
            Self::Propagating => "propagating",
            Self::Verified => "verified",
            Self::ProviderFailure => "provider_failure",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == text)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "UPPERCASE")]
pub enum RecordType {
    Txt,
    Mx,
    Srv,
}

impl RecordType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Txt => "TXT",
            Self::Mx => "MX",
            Self::Srv => "SRV",
        }
    }

    /// Number in DNS answers.
    pub(crate) const fn code(self) -> u16 {
        match self {
            Self::Txt => 16,
            Self::Mx => 15,
            Self::Srv => 33,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ExpectedRecord {
    pub purpose: RecordPurpose,
    /// Fully qualified, in Punycode.
    pub name: String,
    /// TXT content without quotes, or `10 mail.example.net` for MX.
    pub value: String,
}

impl ExpectedRecord {
    pub const fn record_type(&self) -> RecordType {
        self.purpose.record_type()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Finding {
    pub state: RecordState,
    /// What the resolvers returned for this purpose. Few, short and without
    /// control characters, because strangers write it and we store and show it.
    pub found: Vec<String>,
    /// SPF only: the customer's record with ours added.
    pub suggestion: Option<String>,
}
