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
                .filter(|sender| !sender.is_empty()),
            domains: report.reported_domains.into_keys().collect(),
            source: report.source_ip,
        }
    }
}

impl From<Dmarc> for ReportAbout {
    fn from(report: Dmarc) -> Self {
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
