//! What others report about mail from our domains: complaints of recipients (ARF) and
//! daily figures (DMARC). Anybody can send such a report, and the mail server does not
//! say whether the sender was proven.

use std::{collections::BTreeMap, net::IpAddr};

use secrecy::SecretString;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::json;
use time::{Date, OffsetDateTime};

use crate::{
    MailError,
    client::{JmapClient, ignore_missing},
};

/// Small enough that a page of large reports stays below the limit of an answer.
const PAGE: u32 = 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalReport {
    pub id: ReportId,
    pub about: ReportAbout,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReportId {
    Complaint(String),
    Dmarc(String),
}

impl ReportId {
    fn parts(&self) -> (&'static str, &str) {
        match self {
            Self::Complaint(id) => (ARF, id),
            Self::Dmarc(id) => (DMARC, id),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReportAbout {
    Complaint {
        /// Sender of the envelope, if the report names it.
        sender: Option<String>,
        domains: Vec<String>,
        /// Server that the message came from.
        source: Option<IpAddr>,
    },
    Dmarc {
        domain: String,
        day: Date,
        sources: Vec<DmarcSource>,
    },
    /// Of a kind that does not concern us. It only has to go.
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmarcSource {
    pub address: Option<IpAddr>,
    pub messages: u64,
    pub passed: bool,
}

/// The reports that a mail server has collected. Its key can do nothing else.
#[async_trait::async_trait]
pub trait MailReports: Send + Sync {
    /// Some of the reports that wait, not in a particular order.
    async fn waiting(&self) -> Result<Vec<ExternalReport>, MailError>;
    async fn delete(&self, id: &ReportId) -> Result<(), MailError>;
}

const ARF: &str = "ArfExternalReport";
const DMARC: &str = "DmarcExternalReport";

pub struct StalwartReports {
    client: JmapClient,
}

#[derive(Deserialize)]
struct Stored<T> {
    report: T,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Complaint {
    feedback_type: String,
    original_mail_from: Option<String>,
    #[serde(default)]
    reported_domains: BTreeMap<String, bool>,
    source_ip: Option<IpAddr>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Dmarc {
    policy_domain: String,
    #[serde(with = "time::serde::rfc3339")]
    date_range_start: OffsetDateTime,
    #[serde(default)]
    records: BTreeMap<String, DmarcRecord>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DmarcRecord {
    source_ip: Option<IpAddr>,
    count: u64,
    evaluated_dkim: String,
    evaluated_spf: String,
}

/// Strangers write these texts. PostgreSQL refuses a NUL, and one such report would keep all
/// others waiting for ever.
fn is_text(text: &str) -> bool {
    !text.is_empty() && !text.contains(char::is_control)
}

impl From<Complaint> for ReportAbout {
    fn from(report: Complaint) -> Self {
        // The others say that something is no spam, or that a check failed.
        if !matches!(report.feedback_type.as_str(), "abuse" | "fraud" | "virus") {
            return Self::Other;
        }
        Self::Complaint {
            sender: report
                .original_mail_from
                .map(|sender| sender.trim_matches(['<', '>', ' ']).to_owned())
                .filter(|sender| is_text(sender)),
            domains: report
                .reported_domains
                .into_keys()
                .filter(|text| is_text(text))
                .collect(),
            source: report.source_ip,
        }
    }
}

impl From<Dmarc> for ReportAbout {
    fn from(report: Dmarc) -> Self {
        if !is_text(&report.policy_domain) {
            return Self::Other;
        }
        let sources = report.records.into_values().map(|record| DmarcSource {
            address: record.source_ip,
            messages: record.count,
            // One of the two is enough for DMARC.
            passed: [record.evaluated_dkim, record.evaluated_spf]
                .iter()
                .any(|result| result == "pass"),
        });
        Self::Dmarc {
            domain: report.policy_domain,
            day: report.date_range_start.date(),
            sources: sources.collect(),
        }
    }
}

impl StalwartReports {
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

    async fn read<T>(
        &self,
        object: &str,
        id: fn(String) -> ReportId,
    ) -> Result<Vec<ExternalReport>, MailError>
    where
        T: DeserializeOwned + Into<ReportAbout>,
    {
        let ids = self.client.query(object, json!({}), PAGE).await?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        // One that nobody can understand must not stop the others, and only has to go.
        // The answer has parts of the message. They stay in memory.
        let found: Vec<serde_json::Value> = self
            .client
            .get_many(object, &ids, &["id", "report"])
            .await?;
        Ok(found
            .into_iter()
            .filter_map(|value| {
                let name = value.get("id")?.as_str()?.to_owned();
                let about = serde_json::from_value::<Stored<T>>(value)
                    .map_or(ReportAbout::Other, |stored| stored.report.into());
                Some(ExternalReport {
                    id: id(name),
                    about,
                })
            })
            .collect())
    }
}

#[async_trait::async_trait]
impl MailReports for StalwartReports {
    async fn waiting(&self) -> Result<Vec<ExternalReport>, MailError> {
        let mut found = self.read::<Complaint>(ARF, ReportId::Complaint).await?;
        found.extend(self.read::<Dmarc>(DMARC, ReportId::Dmarc).await?);
        Ok(found)
    }

    async fn delete(&self, id: &ReportId) -> Result<(), MailError> {
        let (object, id) = id.parts();
        ignore_missing(self.client.destroy(object, id).await)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::{Value, json};

    use super::*;

    /// What a stranger can write, also what no database can store.
    fn text() -> impl Strategy<Value = String> {
        "[\\x00-\\x1f<> @.a-zé]{0,20}|\\PC{0,20}"
    }
    fn clean(text: &str) -> bool {
        !text.chars().any(char::is_control)
    }

    proptest! {
        #[test]
        fn whatever_a_complaint_says_can_be_stored(
            kind in "abuse|fraud|virus|not-spam|\\PC{0,8}", sender in proptest::option::of(text()),
            domains in proptest::collection::btree_map(text(), any::<bool>(), 0..5), source in any::<Option<IpAddr>>(),
        ) {
            let report: Complaint = serde_json::from_value(json!({
                "feedbackType": kind, "originalMailFrom": sender, "reportedDomains": domains, "sourceIp": source,
            })).unwrap();
            if let ReportAbout::Complaint { sender, domains, source: seen } = report.into() {
                assert!(sender.is_none_or(|sender| clean(&sender) && !sender.is_empty()));
                assert!(domains.iter().all(|domain| clean(domain)));
                assert_eq!(seen, source);
            }
        }

        #[test]
        fn whatever_a_daily_report_says_can_be_stored(
            domain in text(), records in proptest::collection::vec((any::<Option<IpAddr>>(), any::<u64>(), "pass|fail|\\PC{0,5}"), 0..6),
        ) {
            let listed: BTreeMap<String, Value> = records.iter().enumerate().map(|(at, (ip, count, dkim))| (at.to_string(), json!({
                "sourceIp": ip, "count": count, "evaluatedDkim": dkim, "evaluatedSpf": "fail",
            }))).collect();
            let report: Dmarc = serde_json::from_value(json!({
                "policyDomain": domain, "dateRangeStart": "2026-12-24T00:00:00Z", "records": listed,
            })).unwrap();
            match ReportAbout::from(report) {
                ReportAbout::Dmarc { domain, sources, .. } => {
                    assert!(clean(&domain));
                    assert_eq!(sources.len(), records.len());
                    for (seen, (address, messages, dkim)) in sources.iter().zip(&records) {
                        assert_eq!((seen.address, seen.messages, seen.passed), (*address, *messages, dkim == "pass"));
                    }
                }
                other => assert_eq!(other, ReportAbout::Other),
            }
        }
    }
}
