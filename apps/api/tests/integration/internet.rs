//! The outside world of the domain tests: two DNS resolvers, Cloudflare with one
//! zone, and a mail server that keeps its domains in memory.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use resellermail_mail_engine::*;
use secrecy::SecretString;
use serde_json::{Value, json};
use uuid::Uuid;

/// Name and type of a record.
type Key = (String, &'static str);

#[derive(Default)]
pub struct Zones {
    /// What each of the two resolvers sees.
    pub seen: [BTreeMap<Key, Vec<String>>; 2],
    /// Resolvers that answer with an error.
    pub down: [bool; 2],
    pub asked: Vec<String>,
    /// How long the resolvers think.
    pub slow: Duration,
    /// Records of the zone at Cloudflare. Changes there are published at once.
    pub cloudflare: Vec<Value>,
    /// Requests to Cloudflare, without the token.
    pub calls: Vec<String>,
    /// Answers instead of Cloudflare, for changes only or for everything.
    pub fails: Option<(StatusCode, Fails)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Fails {
    Always,
    OnlyChanges,
}

/// The zone at Cloudflare, and the only token that can change it.
pub const ZONE: &str = "zone.example";
pub const TOKEN: &str = "cf-secret-token-0123456789";

pub struct Internet {
    pub zones: Arc<Mutex<Zones>>,
    pub url: String,
}

impl Internet {
    pub async fn start() -> Self {
        let zones = Arc::new(Mutex::new(Zones::default()));
        let router = Router::new()
            .route("/dns/{resolver}", get(resolve))
            .route("/cloudflare/zones", get(find_zone))
            .route("/cloudflare/zones/z1/dns_records", get(list_records))
            .route(
                "/cloudflare/zones/z1/dns_records/batch",
                post(change_records),
            )
            .with_state(Arc::clone(&zones));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self { zones, url }
    }

    /// Publishes a record as the API describes it, where these resolvers see it.
    pub fn publish_at(&self, resolvers: &[usize], record: &Value) {
        let mut zones = self.zones.lock().unwrap();
        let name = record["name"].as_str().unwrap().to_owned();
        let kind = match record["type"].as_str().unwrap() {
            "MX" => "MX",
            _ => "TXT",
        };
        for resolver in resolvers {
            zones.seen[*resolver]
                .entry((name.clone(), kind))
                .or_default()
                .push(record["value"].as_str().unwrap().to_owned());
        }
    }

    pub fn publish(&self, record: &Value) {
        self.publish_at(&[0, 1], record);
    }

    pub fn down(&self, down: [bool; 2]) {
        self.zones.lock().unwrap().down = down;
    }
}

async fn resolve(
    State(zones): State<Arc<Mutex<Zones>>>,
    Path(resolver): Path<usize>,
    Query(query): Query<BTreeMap<String, String>>,
) -> Result<Json<Value>, StatusCode> {
    let slow = zones.lock().unwrap().slow;
    tokio::time::sleep(slow).await;
    let mut zones = zones.lock().unwrap();
    let name = query["name"].trim_end_matches('.').to_owned();
    zones.asked.push(name.clone());
    if zones.down[resolver] {
        return Err(StatusCode::BAD_GATEWAY);
    }
    let (kind, code) = match query["type"].as_str() {
        "MX" | "15" => ("MX", 15),
        "TXT" | "16" => ("TXT", 16),
        other => panic!("unexpected type {other}"),
    };
    let answer: Vec<Value> = zones.seen[resolver]
        .get(&(name.clone(), kind))
        .into_iter()
        .flatten()
        .map(|data| json!({"name": name, "type": code, "TTL": 60, "data": data}))
        .collect();
    let status = if answer.is_empty() { 3 } else { 0 };
    Ok(Json(
        json!({"Status": status, "TC": false, "RD": true, "RA": true, "AD": false,
        "CD": false, "Question": [{"name": name, "type": code}], "Answer": answer}),
    ))
}

type Answer = (StatusCode, Json<Value>);

fn refused(status: StatusCode, code: i64, message: &str) -> Answer {
    let errors = json!([{"code": code, "message": message}]);
    (
        status,
        Json(json!({"success": false, "errors": errors, "messages": [], "result": null})),
    )
}

fn answer(result: Value) -> Answer {
    let body = json!({"success": true, "errors": [], "messages": [], "result": result});
    (StatusCode::OK, Json(body))
}

/// Checks the token, as the real one does before anything else.
fn enter(zones: &mut Zones, headers: &HeaderMap, call: String, change: bool) -> Result<(), Answer> {
    zones.calls.push(call);
    match zones.fails {
        Some((status, fails)) if change || fails == Fails::Always => {
            return Err(refused(status, 1, "not now"));
        }
        _ => {}
    }
    if headers["authorization"] != format!("Bearer {TOKEN}") {
        return Err(refused(StatusCode::FORBIDDEN, 9109, "Invalid access token"));
    }
    Ok(())
}

type Shared = State<Arc<Mutex<Zones>>>;
type Filter = Query<BTreeMap<String, String>>;

async fn find_zone(State(zones): Shared, headers: HeaderMap, Query(query): Filter) -> Answer {
    let name = &query["name"];
    let mut zones = zones.lock().unwrap();
    if let Err(answer) = enter(&mut zones, &headers, format!("zone {name}"), false) {
        return answer;
    }
    let found = (name == ZONE).then(|| json!({"id": "z1", "name": ZONE, "status": "active"}));
    answer(json!(found.into_iter().collect::<Vec<_>>()))
}

async fn list_records(State(zones): Shared, headers: HeaderMap, Query(query): Filter) -> Answer {
    let name = &query["name.exact"];
    let mut zones = zones.lock().unwrap();
    if let Err(answer) = enter(&mut zones, &headers, format!("list {name}"), false) {
        return answer;
    }
    let found = zones
        .cloudflare
        .iter()
        .filter(|record| record["name"] == **name);
    answer(json!(found.cloned().collect::<Vec<_>>()))
}

async fn change_records(
    State(zones): Shared,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Answer {
    let mut zones = zones.lock().unwrap();
    if let Err(answer) = enter(&mut zones, &headers, "change".into(), true) {
        return answer;
    }
    let all = |field: &str| body[field].as_array().cloned().unwrap_or_default();
    let gone: Vec<Value> = all("deletes").iter().map(|d| d["id"].clone()).collect();
    zones
        .cloudflare
        .retain(|record| !gone.contains(&record["id"]));
    let mut added = all("posts");
    for record in &mut added {
        record["id"] = json!(Uuid::new_v4().simple().to_string());
    }
    zones.cloudflare.extend(added.iter().cloned());
    let mut seen: BTreeMap<Key, Vec<String>> = BTreeMap::new();
    for record in &zones.cloudflare {
        let content = record["content"].as_str().unwrap();
        let (kind, data) = match record["type"].as_str().unwrap() {
            "MX" => ("MX", format!("{} {content}.", record["priority"])),
            _ => ("TXT", content.to_owned()),
        };
        let name = record["name"].as_str().unwrap().to_owned();
        seen.entry((name, kind)).or_default().push(data);
    }
    zones.seen = [seen.clone(), seen];
    answer(json!({"deletes": [], "patches": [], "puts": [], "posts": added}))
}

#[derive(Default)]
pub struct FakeEngine {
    pub domains: Mutex<BTreeMap<String, EngineDomain>>,
    /// Answer to every call from now on.
    pub fails: Mutex<Option<MailError>>,
    /// Takes effect, but the answer never arrives.
    pub hangs: Mutex<bool>,
    /// Domains with mailboxes.
    pub in_use: Mutex<bool>,
    /// DKIM keys that exist so far.
    pub keys: Mutex<Option<usize>>,
    pub calls: Mutex<Vec<String>>,
}

impl FakeEngine {
    fn called(&self, call: String) -> Result<(), MailError> {
        self.calls.lock().unwrap().push(call);
        self.fails.lock().unwrap().clone().map_or(Ok(()), Err)
    }

    async fn answer(&self) {
        // A little time, so that parallel work overlaps.
        tokio::time::sleep(Duration::from_millis(5)).await;
        if *self.hangs.lock().unwrap() {
            std::future::pending::<()>().await;
        }
    }

    pub fn has(&self, name: &str) -> Option<bool> {
        let domains = self.domains.lock().unwrap();
        domains.get(name).map(|domain| domain.enabled)
    }
}

#[async_trait::async_trait]
impl MailEngine for FakeEngine {
    async fn health(&self) -> Result<(), MailError> {
        self.called("health".into())
    }
    async fn create_domain(
        &self,
        request: CreateDomainRequest,
    ) -> Result<Provisioned<EngineDomain>, MailError> {
        self.called(format!("create {}", request.name))?;
        let result = {
            let mut domains = self.domains.lock().unwrap();
            let created = !domains.contains_key(&request.name);
            let domain = domains
                .entry(request.name.clone())
                .or_insert_with(|| EngineDomain {
                    id: EngineDomainId(Uuid::new_v4().to_string()),
                    name: request.name.clone(),
                    enabled: true,
                    owner_ref: Some(request.owner_ref),
                })
                .clone();
            if domain.owner_ref == Some(request.owner_ref) {
                Ok(Provisioned {
                    value: domain,
                    created,
                })
            } else {
                Err(MailError::Conflict("belongs to another owner".into()))
            }
        };
        self.answer().await;
        result
    }
    async fn find_domain(&self, name: &str) -> Result<Option<EngineDomain>, MailError> {
        self.called(format!("find {name}"))?;
        Ok(self.domains.lock().unwrap().get(name).cloned())
    }
    async fn get_domain_dns_records(
        &self,
        id: &EngineDomainId,
    ) -> Result<Vec<DnsRecord>, MailError> {
        self.called("records".into())?;
        let domains = self.domains.lock().unwrap();
        let domain = domains.values().find(|domain| domain.id == *id);
        let name = domain.ok_or(MailError::NotFound)?.name.clone();
        let record = |name: String, record_type: &str, value: &str| DnsRecord {
            name,
            record_type: record_type.into(),
            value: value.into(),
        };
        let keys = [
            record(
                format!("e1._domainkey.{name}"),
                "TXT",
                "v=DKIM1; k=ed25519; p=ZWQ=",
            ),
            record(
                format!("r1._domainkey.{name}"),
                "TXT",
                "v=DKIM1; k=rsa; p=cnNh",
            ),
        ];
        let count = self.keys.lock().unwrap().unwrap_or(2);
        let mut records = vec![
            record(name.clone(), "MX", "10 mx.platform.test."),
            record(name.clone(), "TXT", "v=spf1 mx -all"),
            record(format!("_dmarc.{name}"), "TXT", "v=DMARC1; p=reject"),
        ];
        records.extend(keys.into_iter().take(count));
        Ok(records)
    }
    async fn set_domain_enabled(
        &self,
        id: &EngineDomainId,
        enabled: bool,
    ) -> Result<(), MailError> {
        self.called(format!("enabled {enabled}"))?;
        {
            let mut domains = self.domains.lock().unwrap();
            let domain = domains.values_mut().find(|domain| domain.id == *id);
            domain.ok_or(MailError::NotFound)?.enabled = enabled;
        }
        self.answer().await;
        Ok(())
    }
    async fn delete_domain(&self, id: &EngineDomainId) -> Result<(), MailError> {
        self.called("delete".into())?;
        if *self.in_use.lock().unwrap() {
            return Err(MailError::InUse);
        }
        self.domains
            .lock()
            .unwrap()
            .retain(|_, domain| domain.id != *id);
        self.answer().await;
        Ok(())
    }
    async fn create_account(
        &self,
        _: CreateAccountRequest,
    ) -> Result<Provisioned<EngineAccount>, MailError> {
        unimplemented!()
    }
    async fn get_account(&self, _: &EngineAccountId) -> Result<EngineAccount, MailError> {
        unimplemented!()
    }
    async fn update_account(
        &self,
        _: &EngineAccountId,
        _: UpdateAccountRequest,
    ) -> Result<(), MailError> {
        unimplemented!()
    }
    async fn reset_password(&self, _: &EngineAccountId, _: &SecretString) -> Result<(), MailError> {
        unimplemented!()
    }
    async fn set_aliases(&self, _: &EngineAccountId, _: &[AccountAlias]) -> Result<(), MailError> {
        unimplemented!()
    }
    async fn suspend_account(
        &self,
        _: &EngineAccountId,
        _: SuspensionLevel,
    ) -> Result<(), MailError> {
        unimplemented!()
    }
    async fn restore_account(&self, _: &EngineAccountId) -> Result<(), MailError> {
        unimplemented!()
    }
    async fn delete_account(&self, _: &EngineAccountId) -> Result<(), MailError> {
        unimplemented!()
    }
    async fn get_account_usage(&self, _: &EngineAccountId) -> Result<AccountUsage, MailError> {
        unimplemented!()
    }
    async fn create_forwarder(
        &self,
        _: CreateForwarderRequest,
    ) -> Result<Provisioned<EngineForwarder>, MailError> {
        unimplemented!()
    }
    async fn get_forwarder(&self, _: &EngineForwarderId) -> Result<EngineForwarder, MailError> {
        unimplemented!()
    }
    async fn set_forwarder_destinations(
        &self,
        _: &EngineForwarderId,
        _: &[String],
    ) -> Result<(), MailError> {
        unimplemented!()
    }
    async fn delete_forwarder(&self, _: &EngineForwarderId) -> Result<(), MailError> {
        unimplemented!()
    }
}
