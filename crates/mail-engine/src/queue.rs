use std::collections::BTreeMap;

use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde_json::json;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::{MailError, client::JmapClient, moving::secrets::MASK, without_hidden_names};

/// Without the blob ID, which gives access to the content.
const PROPERTIES: [&str; 5] = ["createdAt", "nextRetry", "returnPath", "size", "recipients"];

/// Time of the next attempt.
const DUE: &str = "due";
/// Most messages that a search looks at.
const SEARCHED: u32 = 1000;
/// Most objects that Stalwart returns at once.
pub(crate) const BATCH: usize = 500;

const DIGITS: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz792013";

/// How the mail server writes a number in its API. Its events have the number itself.
pub fn id_text(mut number: u64) -> String {
    let mut text = Vec::new();
    loop {
        let digit = usize::try_from(number & 31).unwrap_or_default();
        text.push(char::from(DIGITS[digit]));
        number >>= 5;
        if number == 0 {
            return text.iter().rev().collect();
        }
    }
}

/// The other way round. `None` for a text that the server would not write.
pub fn number_of(text: &str) -> Option<u64> {
    let mut number: u64 = 0;
    for letter in text.bytes() {
        let digit = DIGITS.iter().position(|digit| *digit == letter)?;
        number = number.checked_mul(32)? | u64::try_from(digit).ok()?;
    }
    (!text.is_empty()).then_some(number)
}

/// Identifier assigned by the mail server to a message waiting for delivery.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct QueuedMessageId(pub(crate) String);

impl QueuedMessageId {
    /// IDs come back from clients, so their form is checked.
    pub fn parse(id: &str) -> Option<Self> {
        let valid = (1..=32).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        valid.then(|| Self(id.to_owned()))
    }

    /// From the number in an event.
    pub fn from_number(number: u64) -> Self {
        Self(id_text(number))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// As in the events. `None` for a text that the server would not write.
    pub fn number(&self) -> Option<u64> {
        number_of(&self.0)
    }
}

/// Envelope of a waiting message. It never holds the subject or the content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedMessage {
    pub id: QueuedMessageId,
    /// `<>` for bounces and other automatic messages.
    pub sender: String,
    pub size: u64,
    pub created_at: OffsetDateTime,
    pub next_attempt_at: Option<OffsetDateTime>,
    pub recipients: Vec<QueuedRecipient>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedRecipient {
    pub address: String,
    pub status: DeliveryStatus,
    pub attempts: u64,
    /// Answer of the other server, or the reason why none was reached.
    pub last_error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeliveryStatus {
    Waiting,
    /// Failed and will be tried again.
    Delayed,
    Delivered,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuePage {
    /// The messages whose next attempt comes first.
    pub messages: Vec<QueuedMessage>,
    /// Number of all matching messages.
    pub total: u64,
    /// False if the queue was too long to search as a whole. There may then be
    /// further matches.
    pub complete: bool,
}

/// The queue of messages that a mail server still has to deliver.
///
/// Reading messages needs a key that could also download their content, because
/// Stalwart has one permission for both. Processes that only watch the queue
/// must use a key without it; [`MailQueue::queue_length`] works with either.
#[async_trait::async_trait]
pub trait MailQueue: Send + Sync {
    /// Also proves that the server answers and accepts the credential.
    async fn queue_length(&self) -> Result<u64, MailError>;
    /// Whether the server shows password hashes to whoever may read accounts. Asks
    /// for that of the own account, and tells nobody what it is.
    async fn shows_secrets(&self) -> Result<bool, MailError>;
    /// `address` matches parts of the sender or of any recipient, whatever the
    /// case.
    async fn queued_messages(
        &self,
        address: Option<&str>,
        limit: u32,
    ) -> Result<QueuePage, MailError>;
    /// Moves the next delivery attempt to now. Fails with
    /// [`MailError::NotFound`] when the message has left the queue.
    async fn retry_message(&self, id: &QueuedMessageId) -> Result<(), MailError>;
    /// Removes the message for good, without notice to its sender. Fails with
    /// [`MailError::NotFound`] when it has left the queue, because then it may
    /// have been delivered.
    async fn cancel_message(&self, id: &QueuedMessageId) -> Result<(), MailError>;
}

#[derive(Deserialize)]
struct OwnPassword {
    #[serde(default)]
    secret: Option<SecretString>,
}

pub struct StalwartQueue {
    client: JmapClient,
}

impl StalwartQueue {
    /// `ca_certificate` is an extra trusted CA in PEM format.
    pub fn new(
        base_url: &str,
        api_key: SecretString,
        ca_certificate: Option<&[u8]>,
    ) -> Result<Self, MailError> {
        Ok(Self {
            client: JmapClient::new(base_url, api_key, ca_certificate)?,
        })
    }

    /// In the order of `ids`. Messages that left the queue are simply missing.
    async fn read(&self, ids: &[String]) -> Result<Vec<QueuedMessage>, MailError> {
        let mut messages = Vec::with_capacity(ids.len());
        for ids in ids.chunks(BATCH) {
            let mut found: BTreeMap<String, RawMessage> = self
                .client
                .get_many::<RawMessage>("QueuedMessage", ids, &PROPERTIES)
                .await?
                .into_iter()
                .map(|message| (message.id.clone(), message))
                .collect();
            messages.extend(ids.iter().filter_map(|id| found.remove(id)).map(Into::into));
        }
        Ok(messages)
    }
}

impl QueuedMessage {
    /// `text` must be in lower case.
    fn mentions(&self, text: &str) -> bool {
        let mut addresses = self.recipients.iter().map(|r| &r.address);
        self.sender.to_lowercase().contains(text)
            || addresses.any(|address| address.to_lowercase().contains(text))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMessage {
    id: String,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[serde(default, with = "time::serde::rfc3339::option")]
    next_retry: Option<OffsetDateTime>,
    return_path: String,
    size: u64,
    recipients: BTreeMap<String, RawRecipient>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRecipient {
    retry_count: u64,
    status: RawStatus,
}

#[derive(Deserialize)]
#[serde(tag = "@type")]
enum RawStatus {
    Scheduled,
    Completed,
    TemporaryFailure(RawError),
    PermanentFailure(RawError),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawError {
    error_type: String,
    error_message: Option<String>,
    response_code: Option<u64>,
    response_message: Option<String>,
}

impl From<RawError> for String {
    fn from(raw: RawError) -> Self {
        let text = match (raw.response_code, raw.response_message, raw.error_message) {
            (Some(code), Some(message), _) => format!("{code} {message}"),
            (_, _, Some(message)) => message,
            _ => raw.error_type,
        };
        without_hidden_names(&text)
    }
}

impl From<RawMessage> for QueuedMessage {
    fn from(raw: RawMessage) -> Self {
        Self {
            id: QueuedMessageId(raw.id),
            sender: raw.return_path,
            size: raw.size,
            created_at: raw.created_at,
            next_attempt_at: raw.next_retry,
            recipients: raw
                .recipients
                .into_iter()
                .map(|(address, recipient)| {
                    let (status, last_error) = match recipient.status {
                        RawStatus::Scheduled => (DeliveryStatus::Waiting, None),
                        RawStatus::Completed => (DeliveryStatus::Delivered, None),
                        RawStatus::TemporaryFailure(e) => (DeliveryStatus::Delayed, Some(e.into())),
                        RawStatus::PermanentFailure(e) => (DeliveryStatus::Failed, Some(e.into())),
                    };
                    QueuedRecipient {
                        address: without_hidden_names(&address),
                        status,
                        attempts: recipient.retry_count,
                        last_error,
                    }
                })
                .collect(),
        }
    }
}

#[async_trait::async_trait]
impl MailQueue for StalwartQueue {
    async fn queue_length(&self) -> Result<u64, MailError> {
        self.client
            .query_total("QueuedMessage", json!({}), DUE, 1)
            .await
            .map(|(_, total)| total)
    }

    async fn shows_secrets(&self) -> Result<bool, MailError> {
        let own: OwnPassword = self
            .client
            .get("AccountPassword", "singleton", &["secret"])
            .await?;
        // An account without a password proves nothing.
        own.secret
            .filter(|secret| !secret.expose_secret().is_empty())
            .map(|secret| secret.expose_secret() != MASK)
            .ok_or_else(|| MailError::Protocol("our own account has no password".into()))
    }

    async fn queued_messages(
        &self,
        address: Option<&str>,
        limit: u32,
    ) -> Result<QueuePage, MailError> {
        let Some(text) = address.map(str::trim).filter(|text| !text.is_empty()) else {
            let (ids, total) = self
                .client
                .query_total("QueuedMessage", json!({}), DUE, limit)
                .await?;
            return Ok(QueuePage {
                messages: self.read(&ids).await?,
                total,
                complete: true,
            });
        };
        // Stalwart compares the case, and keeps it in the part before the `@`.
        // So it finds the domain, and the rest is compared here.
        let text = text.to_lowercase();
        let filter = match text.rfind('@') {
            Some(at) => json!({"text": &text[at..]}),
            None => json!({}),
        };
        let (ids, candidates) = self
            .client
            .query_total("QueuedMessage", filter, DUE, SEARCHED)
            .await?;
        let mut messages = self.read(&ids).await?;
        messages.retain(|message| message.mentions(&text));
        let total = messages.len() as u64;
        messages.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        Ok(QueuePage {
            messages,
            total,
            complete: candidates <= u64::from(SEARCHED),
        })
    }

    async fn retry_message(&self, id: &QueuedMessageId) -> Result<(), MailError> {
        let now = OffsetDateTime::now_utc()
            .replace_nanosecond(0)
            .unwrap_or_else(|_| OffsetDateTime::now_utc())
            .format(&Rfc3339)
            .map_err(|e| MailError::Protocol(format!("cannot format the time: {e}")))?;
        self.client
            .update("QueuedMessage", &id.0, json!({"nextRetry": now}))
            .await
    }

    async fn cancel_message(&self, id: &QueuedMessageId) -> Result<(), MailError> {
        self.client.destroy("QueuedMessage", &id.0).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// From the tests of the library that the mail server uses.
    #[test]
    fn numbers_are_written_as_by_the_server() {
        for (number, text) in [
            (0, "a"),
            (4, "e"),
            (20_080_258_862_541, "singleton"),
            ((1000 << 32) | 5000, "d0aaaae2i"),
            (u64::MAX, "p333333333333"),
        ] {
            assert_eq!(id_text(number), text);
            assert_eq!(QueuedMessageId(text.into()).number(), Some(number));
        }
        for wrong in ["8", "A", "p3333333333333"] {
            assert_eq!(QueuedMessageId(wrong.into()).number(), None, "{wrong}");
        }
    }
}
