//! Phones that synchronize by ActiveSync. The mail server has no JMAP object for them, only an
//! address of its own on the port for management.

use reqwest::{Method, StatusCode};
use serde::Deserialize;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::{AccountRef, MailError, client::JmapClient};

const DEVICES: &str = "/Microsoft-Server-ActiveSync/devices";

/// A phone that has signed in once. It says about itself what it wants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnginePhone {
    /// Its place in the list of the server, which another phone can have later.
    pub slot: u16,
    /// What it calls itself, once in each mailbox.
    pub device_id: String,
    /// Such as `iPhone` or `SAMSUNGSMS926B`.
    pub kind: String,
    pub first_seen_at: Option<OffsetDateTime>,
    pub last_seen_at: Option<OffsetDateTime>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPhone {
    /// A number, written as text.
    id: String,
    #[serde(default)]
    device_id: String,
    #[serde(default)]
    device_type: String,
    #[serde(default)]
    created_at: Option<String>,
    last_seen_at: Option<String>,
}

fn time(text: Option<String>) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(&text?, &Rfc3339).ok()
}

impl TryFrom<RawPhone> for EnginePhone {
    type Error = std::num::ParseIntError;

    fn try_from(raw: RawPhone) -> Result<Self, Self::Error> {
        Ok(Self {
            slot: raw.id.parse()?,
            device_id: raw.device_id,
            kind: raw.device_type,
            first_seen_at: time(raw.created_at),
            last_seen_at: time(raw.last_seen_at),
        })
    }
}

/// The server gave the ID, so this only makes sure.
fn of(account: &AccountRef) -> Result<String, MailError> {
    let plain = |c: char| c.is_ascii_alphanumeric();
    if account.id.is_empty() || !account.id.chars().all(plain) {
        return Err(MailError::Protocol("the ID of an account".into()));
    }
    Ok(format!("?account={}", account.id))
}

/// `None`: ActiveSync is off at this server.
pub(crate) async fn list(
    client: &JmapClient,
    account: &AccountRef,
) -> Result<Option<Vec<EnginePhone>>, MailError> {
    let path = format!("{DEVICES}{}", of(account)?);
    let (status, body) = client.rest(Method::GET, &path).await?;
    if status == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    crate::client::check_status(status)?;
    let unknown = || MailError::Protocol("the list of phones".into());
    let phones: Vec<RawPhone> = serde_json::from_slice(&body).map_err(|_| unknown())?;
    let phones = phones.into_iter().map(TryInto::try_into);
    let phones: Result<_, _> = phones.collect();
    Ok(Some(phones.map_err(|_| unknown())?))
}

/// Only what the phone and the server had in common ends. Nothing is erased on the phone: that
/// order is never given.
pub(crate) async fn remove(
    client: &JmapClient,
    account: &AccountRef,
    slot: u16,
) -> Result<(), MailError> {
    let path = format!("{DEVICES}/{slot}{}", of(account)?);
    let (status, _) = client.rest(Method::DELETE, &path).await?;
    if status == StatusCode::NOT_FOUND {
        return Ok(());
    }
    crate::client::check_status(status)
}
