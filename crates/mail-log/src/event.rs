//! What a mail server reports, as far as the log needs it.

use std::net::IpAddr;

use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::Value;
use time::OffsetDateTime;

#[derive(Deserialize)]
struct Batch {
    /// As plain values, so that one event with a surprise does not cost the others.
    events: Vec<Value>,
}

/// `None`: not a batch at all.
pub fn read(body: &[u8]) -> Option<Vec<Event>> {
    let batch: Batch = serde_json::from_slice(body).ok()?;
    Some(
        batch
            .events
            .into_iter()
            .filter_map(|event| serde_json::from_value(event).ok())
            .collect(),
    )
}

#[derive(Clone, Debug, Deserialize)]
pub struct Event {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(rename = "createdAt", with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    #[serde(default)]
    pub data: Data,
}

/// Fields of other events can have the same name and another type.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Data {
    #[serde(deserialize_with = "lenient")]
    pub account_id: Option<u64>,
    #[serde(deserialize_with = "lenient")]
    span_id: Option<u64>,
    #[serde(deserialize_with = "lenient")]
    queue_id: Option<u64>,
    #[serde(deserialize_with = "lenient")]
    pub listener_id: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub remote_ip: Option<IpAddr>,
    #[serde(deserialize_with = "lenient")]
    from: Option<String>,
    #[serde(deserialize_with = "lenient")]
    to: Option<Recipients>,
    #[serde(deserialize_with = "lenient")]
    pub size: Option<i64>,
    #[serde(deserialize_with = "lenient")]
    next_retry: Option<Moment>,
    #[serde(deserialize_with = "lenient")]
    pub code: Option<i16>,
    #[serde(deserialize_with = "lenient")]
    pub details: Option<String>,
    /// Name of a rule.
    #[serde(deserialize_with = "lenient")]
    script: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub reason: Option<String>,
    #[serde(deserialize_with = "lenient")]
    caused_by: Option<Cause>,
    #[serde(deserialize_with = "lenient")]
    queue_name: Option<String>,
    #[serde(deserialize_with = "lenient")]
    hostname: Option<String>,
    /// The folders that a message was put into.
    #[serde(deserialize_with = "lenient")]
    pub mailbox_id: Option<Vec<u32>>,
    /// Of an app password. Other events have a text here.
    #[serde(deserialize_with = "lenient")]
    pub id: Option<u64>,
    /// How often it was tried, for a message that was given up.
    #[serde(deserialize_with = "lenient")]
    pub total: Option<u64>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
enum Recipients {
    One(String),
    Many(Vec<String>),
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(transparent)]
struct Moment(#[serde(with = "time::serde::rfc3339")] OffsetDateTime);

#[derive(Clone, Debug, Deserialize)]
struct Cause {
    data: CauseData,
}

#[derive(Clone, Debug, Deserialize)]
struct CauseData {
    reason: String,
}

fn lenient<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

/// `<Name@Domain>` in small letters, as it is compared and stored. `None`: no address, or none
/// that could be stored.
pub fn address(text: &str) -> Option<String> {
    let text = text.trim_matches(['<', '>']);
    let (local, domain) = text.rsplit_once('@')?;
    let fine = !local.is_empty()
        && !domain.is_empty()
        && text.chars().count() <= 320
        && !text.contains(char::is_control);
    fine.then(|| text.to_lowercase())
}

impl Data {
    /// Whether a delivery is one to our own mailboxes. The name of the queue says it only
    /// before the first try: later ones, and mail that is passed on, can be in either.
    pub fn is_here(&self) -> bool {
        match (&self.hostname, &self.queue_name) {
            (Some(host), _) => host == "localhost",
            (None, queue) => queue.as_deref() == Some("local"),
        }
    }

    /// Zero for what the webmail sends, because there is no connection.
    pub fn span(&self) -> Option<i64> {
        self.span_id.map(|id| i64::from_ne_bytes(id.to_ne_bytes()))
    }

    pub fn queue_id(&self) -> Option<u64> {
        self.queue_id.filter(|id| *id != 0)
    }

    /// `None` for automatic notices, which come from `<>`.
    pub fn sender(&self) -> Option<String> {
        self.from.as_deref().and_then(address)
    }

    pub fn recipients(&self) -> impl Iterator<Item = String> + '_ {
        let all: &[String] = match &self.to {
            Some(Recipients::One(one)) => std::slice::from_ref(one),
            Some(Recipients::Many(many)) => many,
            None => &[],
        };
        all.iter().filter_map(|to| address(to))
    }

    /// Whom a rule refused because nobody has the address. For a domain whose mail goes to
    /// another provider, `scripts/stalwart_bootstrap.py` has such a rule, and the event has its
    /// answer and no recipient. Rules that people write have other names.
    pub fn refused_by_rule(&self) -> Option<String> {
        let of_ours = self.script.as_deref() == Some("resellermail-unknown");
        let details = self.details.as_deref().filter(|_| of_ours)?;
        let text = details.strip_prefix("550 5.1.1 Mailbox does not exist: ")?;
        address(text.trim_end())
    }

    pub fn next_try(&self) -> Option<OffsetDateTime> {
        self.next_retry.map(|moment| moment.0)
    }

    pub fn cause(&self) -> Option<&str> {
        self.caused_by
            .as_ref()
            .map(|cause| cause.data.reason.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_strange_event_does_not_cost_the_others() {
        let body = br#"{"events":[
            {"type":"a","createdAt":"not a time","data":{}},
            7,
            {"type":"b","createdAt":"2026-12-25T10:30:09Z","data":{"queueId":"text","to":{"x":1},"from":"<>"}},
            {"type":"c","createdAt":"2026-12-25T10:30:09Z","data":{"to":["Anna@One.test","nobody"],"id":"FAMF0"}},
            {"type":"d","createdAt":"2026-12-25T10:30:09Z"}]}"#;
        let events = read(body).unwrap();
        let kinds: Vec<_> = events.iter().map(|event| event.kind.as_str()).collect();
        assert_eq!(kinds, ["b", "c", "d"]);
        assert_eq!(events[0].data.queue_id(), None);
        assert_eq!(events[0].data.sender(), None);
        let to: Vec<_> = events[1].data.recipients().collect();
        assert_eq!(to, ["anna@one.test"]);
        assert_eq!(events[1].data.id, None);
        assert!(read(b"[]").is_none());
        assert!(read(b"nothing").is_none());
    }

    #[test]
    fn what_cannot_be_stored_is_no_address() {
        assert_eq!(address("<A+b@C.test>").as_deref(), Some("a+b@c.test"));
        let long = format!("{}@one.test", "x".repeat(400));
        for text in [
            "",
            "<>",
            "x",
            "@one.test",
            "a@",
            "a\0@one.test",
            "a\n@one.test",
            &long,
        ] {
            assert_eq!(address(text), None, "{text:?}");
        }
    }
}
