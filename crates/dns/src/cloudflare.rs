//! Sets records at Cloudflare with a customer's token.
//!
//! Endpoints and fields are those of Cloudflare's API reference (List Zones,
//! List DNS Records, Batch DNS Records). A batch runs in one database
//! transaction: if one part fails, nothing is changed.

use std::{collections::BTreeSet, fmt::Write, time::Duration};

use reqwest::{RequestBuilder, StatusCode, header};
use resellermail_crypto::sha256;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use url::Url;
use utoipa::ToSchema;

use crate::{
    CloudflareError, ExpectedRecord, RecordPurpose, RecordType, http,
    judge::{self, Verdict},
    text,
};

pub const CLOUDFLARE_API: &str = "https://api.cloudflare.com/client/v4";

/// A page of 100 records with long TXT values stays well below.
const MAX_BODY: usize = 4 * 1024 * 1024;
const ZONES_PER_PAGE: usize = 50;
/// For zones and for the records at one name. More are not normal.
const MAX_PAGES: usize = 20;
/// Records at one name: how many on a page, and how many pages.
pub(crate) const PAGES: (usize, usize) = (100, MAX_PAGES);
/// Each label costs a request while the zone is searched.
pub const MAX_LABELS: usize = 10;
const MAX_MESSAGE: usize = 300;

/// What a write would do. It holds until `fingerprint` changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = CloudflarePlan)]
pub struct Plan {
    pub zone: String,
    /// In the order of the expected records.
    pub changes: Vec<Change>,
    pub fingerprint: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = CloudflareChange)]
pub struct Change {
    pub purpose: RecordPurpose,
    pub name: String,
    #[serde(rename = "type")]
    pub record_type: RecordType,
    /// What will be there after the change. For SPF this can be the customer's
    /// record with ours added.
    pub value: String,
    pub action: ChangeAction,
    /// The records there now that concern this purpose, ready to be shown.
    pub existing: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = CloudflareChangeAction)]
pub enum ChangeAction {
    /// Already right.
    Keep,
    /// Also when values that we asked for earlier give way to the new one.
    Add,
    /// Existing records have to go first, which needs consent.
    Conflict,
    /// A conflict that only the owner of the zone can resolve: we could not show
    /// all that would be deleted, or could not take over what it does.
    Manual,
}

/// What the platform knows about the records of a domain.
#[derive(Clone, Copy, Debug, Default)]
pub struct Known<'a> {
    /// Names whose DKIM or DMARC record public DNS already shows to be right. An
    /// alias there leads to it and stays.
    pub confirmed: &'a [String],
    /// Values for MX and SPF that we asked for earlier. They give way without
    /// consent.
    pub former: &'a [ExpectedRecord],
}

/// Holds no credential. The token is passed to each call. Clones share their
/// connections.
#[derive(Clone, Debug)]
pub struct Cloudflare {
    pub(crate) http: reqwest::Client,
    base: Url,
}

#[derive(Deserialize)]
struct Envelope {
    success: bool,
    #[serde(default)]
    errors: Option<Vec<ApiError>>,
    #[serde(default)]
    result: Value,
    result_info: Option<ResultInfo>,
}

#[derive(Deserialize)]
struct ApiError {
    #[serde(default)]
    code: i64,
    #[serde(default)]
    message: String,
}

#[derive(Deserialize)]
pub(crate) struct ResultInfo {
    total_pages: Option<usize>,
}

#[derive(Deserialize)]
pub(crate) struct Zone {
    pub id: String,
    name: String,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Clone, Deserialize)]
pub(crate) struct Record {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    priority: Option<u16>,
    #[serde(default)]
    pub ttl: Option<u32>,
    #[serde(default)]
    pub proxied: Option<bool>,
    #[serde(default)]
    pub comment: Option<String>,
}

#[derive(Deserialize)]
struct Batch {
    #[serde(default)]
    posts: Option<Vec<Record>>,
}

impl Record {
    /// In the form of [`ExpectedRecord::value`].
    fn value(&self) -> String {
        match self.kind.as_str() {
            "MX" => format!("{} {}", self.priority.unwrap_or_default(), self.content),
            "TXT" => text::decode(&self.content),
            kind => format!("{kind} {}", self.content),
        }
    }
}

/// One purpose with what has to be done for it.
struct Step<'a> {
    change: Change,
    /// All records that the decision rests on.
    seen: Vec<&'a Record>,
    /// Records in the way.
    delete: Vec<&'a Record>,
    add: bool,
}

impl Cloudflare {
    /// `base_url` is normally [`CLOUDFLARE_API`]. Uses the proxy of the
    /// environment, through which the connection stays encrypted.
    pub fn new(base_url: &str) -> Result<Self, CloudflareError> {
        Self::build(base_url, true)
    }

    pub fn without_proxy(base_url: &str) -> Result<Self, CloudflareError> {
        Self::build(base_url, false)
    }

    fn build(base_url: &str, system_proxy: bool) -> Result<Self, CloudflareError> {
        let base =
            Url::parse(base_url).map_err(|_| CloudflareError::Invalid("not an API address"))?;
        if !http::is_protected(&base) {
            return Err(CloudflareError::Invalid("the API address must be HTTPS"));
        }
        let http = http::client(
            Duration::from_secs(3),
            Duration::from_secs(10),
            system_proxy,
        )
        .map_err(|_| CloudflareError::Unavailable("HTTP client setup failed"))?;
        Ok(Self { http, base })
    }

    /// Only reads.
    pub async fn preview(
        &self,
        token: &SecretString,
        domain: &str,
        records: &[ExpectedRecord],
        known: Known<'_>,
    ) -> Result<Plan, CloudflareError> {
        let (zone, wanted, existing) = self.read(token, domain, records).await?;
        Ok(plan(&zone, &steps(&zone, &wanted, known, &existing)))
    }

    /// Adds what is missing, and replaces what is in the way for the purposes
    /// in `replace`. `fingerprint` comes from the preview that was confirmed.
    /// Returns the state afterwards.
    ///
    /// When the answer gets lost, the call can be repeated: if the records were
    /// written, it fails with [`CloudflareError::Changed`], and a new preview
    /// shows them as kept.
    pub async fn apply(
        &self,
        token: &SecretString,
        domain: &str,
        records: &[ExpectedRecord],
        known: Known<'_>,
        fingerprint: &str,
        replace: &[RecordPurpose],
    ) -> Result<Plan, CloudflareError> {
        let (zone, wanted, mut existing) = self.read(token, domain, records).await?;
        let steps = steps(&zone, &wanted, known, &existing);
        let before = plan(&zone, &steps);
        if before.fingerprint != fingerprint {
            return Err(CloudflareError::Changed);
        }

        let mut deletes = Vec::new();
        let mut posts = Vec::new();
        for step in &steps {
            match step.change.action {
                ChangeAction::Manual => continue,
                ChangeAction::Conflict if !replace.contains(&step.change.purpose) => continue,
                _ => {}
            }
            for record in &step.delete {
                // An alias can be in the way of two purposes.
                if !deletes.contains(&record.id) {
                    deletes.push(record.id.clone());
                }
            }
            if step.add {
                posts.push(new_record(&step.change)?);
            }
        }
        if deletes.is_empty() && posts.is_empty() {
            return Ok(before);
        }

        let mut body = json!({});
        if !deletes.is_empty() {
            let ids: Vec<Value> = deletes.iter().map(|id| json!({"id": id})).collect();
            body["deletes"] = json!(ids);
        }
        let added = posts.len();
        if !posts.is_empty() {
            body["posts"] = json!(posts);
        }
        let url = self.url(&["zones", &zone.id, "dns_records", "batch"], &[])?;
        let request = self.http.post(url).json(&body);
        let (batch, _): (Batch, _) = self.call(request, token, true).await?;
        let created = batch.posts.unwrap_or_default();
        if created.len() != added {
            return Err(CloudflareError::Protocol("the batch answer is incomplete"));
        }
        tracing::info!(
            zone = zone.name,
            added,
            deleted = deletes.len(),
            "Cloudflare records changed"
        );
        existing.retain(|record| !deletes.contains(&record.id));
        existing.extend(created);
        Ok(plan(&zone, &self::steps(&zone, &wanted, known, &existing)))
    }

    /// The zone, the checked records, and what exists at their names.
    async fn read(
        &self,
        token: &SecretString,
        domain: &str,
        records: &[ExpectedRecord],
    ) -> Result<(Zone, Vec<ExpectedRecord>, Vec<Record>), CloudflareError> {
        let (domain, wanted) = validate(domain, records)?;
        let zone = self.find_zone(token, &domain).await?;
        let names: BTreeSet<&str> = wanted.iter().map(|record| record.name.as_str()).collect();
        let mut existing = Vec::new();
        for name in names {
            let path = ["zones", &zone.id, "dns_records"];
            let found: Vec<Record> = self
                .list(token, &path, ("name.exact", name), PAGES, true)
                .await?;
            // A filter that is ignored must not widen what we touch.
            existing.extend(found.into_iter().filter(|r| same_name(&r.name, name)));
        }
        Ok((zone, wanted, existing))
    }

    /// The longest suffix of the domain that is a zone visible to the token.
    pub(crate) async fn find_zone(
        &self,
        token: &SecretString,
        domain: &str,
    ) -> Result<Zone, CloudflareError> {
        // A header cannot hold anything else, and no real token does.
        let text = token.expose_secret();
        if text.is_empty() || !text.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(CloudflareError::Unauthorized);
        }
        let mut candidate = domain;
        while let Some((_, parent)) = candidate.split_once('.') {
            let zones: Vec<Zone> = self
                .list(
                    token,
                    &["zones"],
                    ("name", candidate),
                    (ZONES_PER_PAGE, MAX_PAGES),
                    false,
                )
                .await?;
            // Another account may have a pending zone of the same name.
            let zone = zones
                .into_iter()
                .filter(|zone| same_name(&zone.name, candidate))
                .min_by_key(|zone| (zone.status.as_deref() != Some("active"), zone.id.clone()));
            if let Some(zone) = zone {
                // It becomes part of the address of further calls.
                if zone.id.is_empty() || !zone.id.bytes().all(|b| b.is_ascii_alphanumeric()) {
                    return Err(CloudflareError::Protocol("invalid zone ID"));
                }
                return Ok(Zone {
                    name: candidate.to_owned(),
                    ..zone
                });
            }
            candidate = parent;
        }
        Err(CloudflareError::ZoneNotFound)
    }

    pub(crate) async fn list<T: DeserializeOwned>(
        &self,
        token: &SecretString,
        path: &[&str],
        filter: (&str, &str),
        (per_page, max_pages): (usize, usize),
        zone_known: bool,
    ) -> Result<Vec<T>, CloudflareError> {
        let mut all = Vec::new();
        for page in 1..=max_pages {
            let (page_text, per_page_text) = (page.to_string(), per_page.to_string());
            let query = [
                filter,
                ("page", page_text.as_str()),
                ("per_page", per_page_text.as_str()),
            ];
            let request = self.http.get(self.url(path, &query)?);
            let (items, info): (Vec<T>, _) = self.call(request, token, zone_known).await?;
            let full = items.len() >= per_page;
            all.extend(items);
            // The number of pages is optional in the documentation.
            let more = match info.and_then(|info| info.total_pages) {
                Some(pages) => page < pages,
                None => full,
            };
            if !more {
                return Ok(all);
            }
        }
        Err(CloudflareError::Protocol("too many records"))
    }

    pub(crate) fn url(
        &self,
        path: &[&str],
        query: &[(&str, &str)],
    ) -> Result<Url, CloudflareError> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|()| CloudflareError::Invalid("not an API address"))?
            .pop_if_empty()
            .extend(path);
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        Ok(url)
    }

    /// Neither bodies nor raw errors are logged or returned. `zone_known` says
    /// that the token has already proved itself.
    pub(crate) async fn call<T: DeserializeOwned>(
        &self,
        request: RequestBuilder,
        token: &SecretString,
        zone_known: bool,
    ) -> Result<(T, Option<ResultInfo>), CloudflareError> {
        let lost = |e: reqwest::Error| CloudflareError::Unavailable(http::reason(&e));
        let response = request
            .bearer_auth(token.expose_secret())
            .send()
            .await
            .map_err(lost)?;
        let status = response.status();
        tracing::debug!(status = status.as_u16(), "Cloudflare call");
        if status == StatusCode::TOO_MANY_REQUESTS {
            let retry_after = response.headers().get(header::RETRY_AFTER);
            return Err(CloudflareError::RateLimited {
                retry_after: retry_after.and_then(|value| value.to_str().ok()?.parse().ok()),
            });
        }
        if status.is_server_error() {
            return Err(CloudflareError::Unavailable("server error"));
        }
        if !status.is_success() && !status.is_client_error() {
            return Err(CloudflareError::Protocol("unexpected status"));
        }
        let body = http::read_body(response, MAX_BODY)
            .await
            .map_err(|e| match e {
                http::ReadError::TooLarge => CloudflareError::Protocol("response too large"),
                http::ReadError::Lost(e) => lost(e),
            })?;
        let envelope = serde_json::from_slice::<Envelope>(&body);
        if status.is_client_error() {
            let errors = envelope.ok().and_then(|envelope| envelope.errors);
            return Err(refusal(
                status,
                &errors.unwrap_or_default(),
                token,
                zone_known,
            ));
        }
        let undocumented = |_| CloudflareError::Protocol("not the documented JSON");
        let envelope = envelope.map_err(undocumented)?;
        if !envelope.success {
            let errors = envelope.errors.unwrap_or_default();
            return Err(CloudflareError::Refused(message(status, &errors, token)));
        }
        let result = serde_json::from_value(envelope.result).map_err(undocumented)?;
        Ok((result, envelope.result_info))
    }
}

fn refusal(
    status: StatusCode,
    errors: &[ApiError],
    token: &SecretString,
    zone_known: bool,
) -> CloudflareError {
    // Unknown tokens get 403 from some endpoints and 401 from others, malformed
    // ones 400. The code 9109 also stands for missing permissions.
    let bad_token = errors.iter().any(|error| {
        error.code == 6003
            || error.code == 9109
                && error
                    .message
                    .to_lowercase()
                    .contains("invalid access token")
    });
    if bad_token || status == StatusCode::UNAUTHORIZED && !zone_known {
        return CloudflareError::Unauthorized;
    }
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => CloudflareError::Forbidden,
        _ => CloudflareError::Refused(message(status, errors, token)),
    }
}

fn message(status: StatusCode, errors: &[ApiError], token: &SecretString) -> String {
    let mut text = String::new();
    for error in errors {
        let separator = if text.is_empty() { "" } else { "; " };
        // Writing to a string cannot fail.
        let _ = write!(text, "{separator}{} ({})", error.message, error.code);
    }
    if text.is_empty() {
        return format!("HTTP {}", status.as_u16());
    }
    // It has no reason to repeat the token, but we would store it.
    text::clean(
        &text.replace(token.expose_secret(), "[REDACTED]"),
        MAX_MESSAGE,
    )
}

pub(crate) fn same_name(a: &str, b: &str) -> bool {
    a.trim_end_matches('.')
        .eq_ignore_ascii_case(b.trim_end_matches('.'))
}

/// Lower case and without the last dot. None if it is no host name; labels may
/// start with an underscore.
fn normalize(name: &str) -> Option<String> {
    let name = name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase();
    let label = |label: &str| {
        (1..=63).contains(&label.len())
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    };
    (name.len() <= 253 && name.contains('.') && name.split('.').all(label)).then_some(name)
}

/// The names end up in requests and the values in a customer's zone.
fn validate(
    domain: &str,
    records: &[ExpectedRecord],
) -> Result<(String, Vec<ExpectedRecord>), CloudflareError> {
    let domain = normalize(domain)
        .filter(|domain| domain.split('.').count() <= MAX_LABELS)
        .ok_or(CloudflareError::Invalid("not a domain name"))?;
    let mut wanted: Vec<ExpectedRecord> = Vec::with_capacity(records.len());
    for record in records {
        let name = normalize(&record.name)
            .filter(|name| {
                name.strip_suffix(domain.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
            })
            .ok_or(CloudflareError::Invalid("a record outside of the domain"))?;
        let valid = text::is_printable(&record.value)
            && judge::is_right(record, &record.value)
            && (record.purpose != RecordPurpose::Mx || mx_parts(&record.value).is_some());
        if !valid {
            return Err(CloudflareError::Invalid("the value of a record"));
        }
        // Each would see the other as a foreign record.
        if wanted
            .iter()
            .any(|known| known.purpose == record.purpose && known.name == name)
        {
            return Err(CloudflareError::Invalid("two records for one purpose"));
        }
        wanted.push(ExpectedRecord {
            name,
            ..record.clone()
        });
    }
    Ok((domain, wanted))
}

fn mx_parts(value: &str) -> Option<(u16, String)> {
    let (priority, host) = value.split_once(' ')?;
    Some((priority.parse().ok()?, normalize(host)?))
}

fn steps<'a>(
    zone: &Zone,
    wanted: &[ExpectedRecord],
    known: Known<'_>,
    existing: &'a [Record],
) -> Vec<Step<'a>> {
    // `mx` in our earlier SPF record also allows the mail server of someone else,
    // as long as the domain has an MX record for it.
    let foreign_mx = wanted
        .iter()
        .filter(|record| record.purpose == RecordPurpose::Mx)
        .any(|ours| {
            let ours = [std::slice::from_ref(ours), known.former].concat();
            existing
                .iter()
                .filter(|record| record.kind == "MX")
                .any(|record| !is_former(&ours, RecordPurpose::Mx, &record.value()))
        });
    let former: Vec<ExpectedRecord> = known
        .former
        .iter()
        .filter(|old| !(foreign_mx && old.purpose == RecordPurpose::Spf))
        .cloned()
        .collect();
    let known = Known {
        former: &former,
        ..known
    };
    wanted
        .iter()
        .map(|expected| step(zone, expected, known, existing))
        .collect()
}

/// Whether a published value is one that we asked for earlier. Without a word
/// more in SPF: that would be the customer's.
fn is_former(former: &[ExpectedRecord], purpose: RecordPurpose, value: &str) -> bool {
    former
        .iter()
        .filter(|old| old.purpose == purpose)
        .any(|old| match purpose {
            RecordPurpose::Mx => judge::is_right(old, value),
            RecordPurpose::Spf => old.value.eq_ignore_ascii_case(value.trim()),
            _ => false,
        })
}

fn step<'a>(
    zone: &Zone,
    expected: &ExpectedRecord,
    known: Known<'_>,
    existing: &'a [Record],
) -> Step<'a> {
    let confirmed = known
        .confirmed
        .iter()
        .any(|name| same_name(name, &expected.name));
    let here = || {
        existing
            .iter()
            .filter(|record| same_name(&record.name, &expected.name))
    };
    // At the apex Cloudflare answers with the address behind the alias, so other
    // records work next to it. Removing it would take the website down.
    let aliases: Vec<&Record> = here()
        .filter(|record| record.kind == "CNAME" && !same_name(&expected.name, &zone.name))
        .collect();
    let (former, relevant): (Vec<_>, Vec<(&Record, String)>) = here()
        .filter(|record| record.kind == expected.record_type().as_str())
        .map(|record| (record, record.value()))
        .filter(|(_, value)| judge::is_relevant(expected, value))
        .partition(|(_, value)| {
            is_former(known.former, expected.purpose, value) && !judge::is_right(expected, value)
        });
    let values: Vec<String> = relevant.iter().map(|(_, value)| value.clone()).collect();
    let judged = judge::judge(expected, &values);

    let right = relevant
        .iter()
        .filter(|(_, value)| judge::is_right(expected, value));
    let kept: Vec<&(&Record, String)> = match (expected.purpose, judged.verdict) {
        (_, Verdict::Right) | (RecordPurpose::Ownership | RecordPurpose::Mx, _) => right.collect(),
        // All of them go into the merged record.
        (RecordPurpose::Spf, _) => Vec::new(),
        // Never weaken a policy.
        (RecordPurpose::Dkim | RecordPurpose::Dmarc, _) => right
            .max_by_key(|(_, value)| judge::dmarc_policy(value))
            .into_iter()
            .collect(),
    };
    // Only at names that exist for one record alone.
    let leads_to_it = confirmed
        && !aliases.is_empty()
        && relevant.is_empty()
        && matches!(expected.purpose, RecordPurpose::Dkim | RecordPurpose::Dmarc);
    let conflict = !leads_to_it && !aliases.is_empty()
        || judged.verdict == Verdict::Wrong && expected.purpose != RecordPurpose::Ownership;
    let shown: Vec<String> = aliases
        .iter()
        .map(|alias| alias.value())
        .chain(former.iter().map(|(_, value)| value.clone()))
        .chain(values.iter().cloned())
        .collect();
    let existing = text::clean_all(shown.iter().map(String::as_str));
    let all_shown = shown.iter().collect::<BTreeSet<_>>().len() <= existing.len();
    let senders_lost = expected.purpose == RecordPurpose::Spf
        && judged.verdict == Verdict::Wrong
        && judged.suggestion.is_none();
    let action = if conflict && (!all_shown || senders_lost) {
        ChangeAction::Manual
    } else if conflict {
        ChangeAction::Conflict
    } else if kept.is_empty() && !leads_to_it || !former.is_empty() {
        ChangeAction::Add
    } else {
        ChangeAction::Keep
    };
    let value = match (expected.purpose, kept.first()) {
        (RecordPurpose::Dmarc, Some((_, value))) if conflict => text::clean(value, MAX_MESSAGE),
        _ => judged.suggestion.unwrap_or_else(|| expected.value.clone()),
    };
    let mut delete: Vec<&Record> = former.iter().map(|(record, _)| *record).collect();
    if conflict {
        delete.extend(&aliases);
    }
    if conflict && expected.purpose != RecordPurpose::Ownership {
        let stays = |record: &Record| kept.iter().any(|(kept, _)| kept.id == record.id);
        delete.extend(relevant.iter().map(|(r, _)| *r).filter(|r| !stays(r)));
    }
    Step {
        change: Change {
            purpose: expected.purpose,
            name: expected.name.clone(),
            record_type: expected.record_type(),
            value,
            action,
            existing,
        },
        add: kept.is_empty() && !leads_to_it,
        seen: aliases
            .into_iter()
            .chain(former.iter().chain(&relevant).map(|(record, _)| *record))
            .collect(),
        delete,
    }
}

/// The fingerprint covers all that the preview was based on: zone, offered
/// values and the records concerned. Unrelated records may change.
fn plan(zone: &Zone, steps: &[Step<'_>]) -> Plan {
    let covered: Vec<Value> = steps
        .iter()
        .map(|step| {
            let mut seen: Vec<_> = step
                .seen
                .iter()
                .map(|r| (&r.id, &r.kind, &r.content, r.priority))
                .collect();
            seen.sort();
            json!([
                step.change.purpose,
                step.change.name,
                step.change.value,
                step.change.action,
                seen
            ])
        })
        .collect();
    let covered = json!([zone.id, zone.name, covered]).to_string();
    let mut fingerprint = String::with_capacity(64);
    for byte in sha256(covered.as_bytes()) {
        let _ = write!(fingerprint, "{byte:02x}");
    }
    Plan {
        zone: zone.name.clone(),
        changes: steps.iter().map(|step| step.change.clone()).collect(),
        fingerprint,
    }
}

fn new_record(change: &Change) -> Result<Value, CloudflareError> {
    let mut record = json!({
        "type": change.record_type,
        "name": change.name,
        "content": text::encode(&change.value),
        // Automatic.
        "ttl": 1,
        "proxied": false,
        // Without our name, because resellers sell under their own.
        "comment": format!("Mail hosting: {}", change.purpose.as_str()),
    });
    if change.record_type == RecordType::Mx {
        let (priority, host) =
            mx_parts(&change.value).ok_or(CloudflareError::Invalid("the value of a record"))?;
        record["priority"] = json!(priority);
        record["content"] = json!(host);
    }
    Ok(record)
}
