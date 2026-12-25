//! Lookups with the JSON form of DNS over HTTPS. It has no RFC; the format is
//! the one that Google and Cloudflare document, checked against real answers.

use std::time::Duration;

use reqwest::{StatusCode, header};
use serde::Deserialize;
use url::Url;

use crate::{
    DnsError, ExpectedRecord, Finding, OwnEntry, RecordState, RecordType, http,
    judge::{Judgement, Verdict, judge, judge_service},
    own::judge_own,
    text,
};

/// Strangers decide how much TXT data there is.
const MAX_BODY: usize = 64 * 1024;

const NOERROR: u32 = 0;
const NXDOMAIN: u32 = 3;

#[derive(Clone, Debug)]
pub struct DnsSettings {
    /// Two independent resolvers.
    pub endpoints: [String; 2],
    pub connect_timeout: Duration,
    /// For the whole request.
    pub timeout: Duration,
    /// Whether to use the proxy of the environment (`HTTPS_PROXY`).
    pub system_proxy: bool,
}

impl Default for DnsSettings {
    fn default() -> Self {
        Self {
            endpoints: [
                "https://cloudflare-dns.com/dns-query".to_owned(),
                "https://dns.google/resolve".to_owned(),
            ],
            connect_timeout: Duration::from_secs(3),
            timeout: Duration::from_secs(5),
            system_proxy: true,
        }
    }
}

/// Clones share their connections.
#[derive(Clone)]
pub struct Resolver {
    http: reqwest::Client,
    endpoints: [Url; 2],
}

#[derive(Deserialize)]
struct Response {
    #[serde(rename = "Status")]
    status: u32,
    #[serde(rename = "TC", default)]
    truncated: bool,
    #[serde(rename = "Answer", default)]
    answers: Vec<Answer>,
}

#[derive(Deserialize)]
struct Answer {
    #[serde(rename = "type")]
    kind: u16,
    data: String,
}

impl Resolver {
    pub fn new(settings: &DnsSettings) -> Result<Self, DnsError> {
        let parse = |endpoint: &String| {
            Url::parse(endpoint)
                .ok()
                .filter(http::is_protected)
                .ok_or(DnsError::Settings("a resolver needs an HTTPS address"))
        };
        let endpoints = [
            parse(&settings.endpoints[0])?,
            parse(&settings.endpoints[1])?,
        ];
        if endpoints[0] == endpoints[1] {
            return Err(DnsError::Settings("the two resolvers must differ"));
        }
        Ok(Self {
            http: http::client(
                settings.connect_timeout,
                settings.timeout,
                settings.system_proxy,
            )
            .map_err(|_| DnsError::Client)?,
            endpoints,
        })
    }

    /// Asks both resolvers at the same time.
    pub async fn check(&self, expected: &ExpectedRecord) -> Finding {
        let [first, second] = &self.endpoints;
        let kind = expected.record_type();
        let ask = async |endpoint| {
            self.ask(endpoint, &expected.name, (kind.as_str(), kind.code()))
                .await
                .map(|answers| judge(expected, &answers))
        };
        let (first, second) = tokio::join!(ask(first), ask(second));
        combine(first, second)
    }

    /// The same for an SRV record with this value, such as `0 1 993 mail.example.net`.
    pub async fn check_service(&self, name: &str, value: &str) -> Finding {
        let [first, second] = &self.endpoints;
        let kind = RecordType::Srv;
        let ask = async |endpoint| {
            self.ask(endpoint, name, (kind.as_str(), kind.code()))
                .await
                .map(|answers| judge_service(value, &answers))
        };
        let (first, second) = tokio::join!(ask(first), ask(second));
        combine(first, second)
    }

    /// The same for an entry in the platform's own zone.
    pub async fn check_own(&self, entry: &OwnEntry) -> Finding {
        let [first, second] = &self.endpoints;
        let kind = entry.kind;
        let ask = async |endpoint| {
            self.ask(endpoint, &entry.name, (kind.as_str(), kind.code()))
                .await
                .map(|answers| judge_own(entry, &answers))
        };
        let (first, second) = tokio::join!(ask(first), ask(second));
        combine(first, second)
    }

    /// The IPv4 addresses of a name as each resolver sees them, for blocklists. A name that
    /// does not exist has none.
    pub async fn addresses(&self, name: &str) -> [Option<Vec<String>>; 2] {
        let [first, second] = &self.endpoints;
        let ask = |endpoint| self.ask(endpoint, name, ("A", 1));
        let (first, second) = tokio::join!(ask(first), ask(second));
        [first, second]
    }

    /// All values of the type. None if the resolver gave no usable answer.
    async fn ask(&self, endpoint: &Url, name: &str, kind: (&str, u16)) -> Option<Vec<String>> {
        match self.lookup(endpoint, name, kind).await {
            Ok(answers) => Some(answers),
            Err(reason) => {
                let resolver = endpoint.host_str().unwrap_or_default();
                tracing::warn!(resolver, ?name, reason, "DNS lookup failed");
                None
            }
        }
    }

    async fn lookup(
        &self,
        endpoint: &Url,
        name: &str,
        (kind, code): (&str, u16),
    ) -> Result<Vec<String>, &'static str> {
        let mut url = endpoint.clone();
        url.query_pairs_mut()
            .append_pair("name", name)
            .append_pair("type", kind);
        let response = self
            .http
            .get(url)
            .header(header::ACCEPT, "application/dns-json")
            .send()
            .await
            .map_err(|e| http::reason(&e))?;
        if response.status() != StatusCode::OK {
            return Err("unexpected HTTP status");
        }
        let body = http::read_body(response, MAX_BODY)
            .await
            .map_err(|e| match e {
                http::ReadError::TooLarge => "answer too large",
                http::ReadError::Lost(e) => http::reason(&e),
            })?;
        let response: Response =
            serde_json::from_slice(&body).map_err(|_| "answer is not DNS JSON")?;
        // A part of the records proves nothing: a foreign one may be missing.
        if response.truncated {
            return Err("answer truncated");
        }
        match response.status {
            NOERROR => {}
            NXDOMAIN => return Ok(Vec::new()),
            _ => return Err("the resolver reports a failure"),
        }
        // The resolvers follow aliases and return them next to the records.
        let answers = response.answers.into_iter();
        Ok(answers
            .filter(|answer| answer.kind == code)
            .map(|answer| match kind {
                "TXT" => text::decode(&answer.data),
                _ => answer.data,
            })
            .collect())
    }
}

fn combine(first: Option<Judgement>, second: Option<Judgement>) -> Finding {
    let state = match (&first, &second) {
        (Some(a), Some(b)) => match (a.verdict, b.verdict) {
            (Verdict::Right, Verdict::Right) => RecordState::Verified,
            (Verdict::Right, _) | (_, Verdict::Right) => RecordState::Propagating,
            (Verdict::Nothing, Verdict::Nothing) => RecordState::Missing,
            _ => RecordState::Incorrect,
        },
        _ => RecordState::ProviderFailure,
    };
    let judged: Vec<Judgement> = first.into_iter().chain(second).collect();
    let found = judged.iter().flat_map(|judgement| &judgement.found);
    Finding {
        state,
        found: text::clean_all(found.map(String::as_str)),
        // While ours is spreading, or when nothing is known, there is nothing
        // to change.
        suggestion: (state == RecordState::Incorrect)
            .then(|| {
                judged
                    .into_iter()
                    .find_map(|judgement| judgement.suggestion)
            })
            .flatten(),
    }
}
