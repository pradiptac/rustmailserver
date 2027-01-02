//! The outside world of the domain tests: two DNS resolvers, Cloudflare with one
//! zone of a customer and one of the platform, and a mail server that keeps its data in memory.

use std::{
    collections::{BTreeMap, BTreeSet},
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
use secrecy::{ExposeSecret, SecretString};
use serde_json::{Value, json};
use uuid::Uuid;

/// Name and type of a record.
type Key = (String, &'static str);

/// As the real server writes them, and no two alike.
fn account_id() -> String {
    id_text(u64::try_from(Uuid::new_v4().as_u128() >> 72).unwrap())
}

#[derive(Default)]
pub struct Zones {
    /// What each of the two resolvers sees.
    pub seen: [BTreeMap<Key, Vec<String>>; 2],
    /// Resolvers that answer with an error.
    pub down: [bool; 2],
    pub asked: Vec<String>,
    /// How long the resolvers think.
    pub slow: Duration,
    /// How long Cloudflare takes to answer after a change.
    pub slow_change: Duration,
    /// Records of both zones at Cloudflare. Changes there are published at once.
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
/// The same for the platform's own names.
pub const OWN_ZONE: &str = "mailzone.example";
pub const OWN_TOKEN: &str = "cf-own-token-9876543210";

/// ID, name and token of each zone.
const ZONES: [(&str, &str, &str); 2] = [("z1", ZONE, TOKEN), ("z2", OWN_ZONE, OWN_TOKEN)];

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
            .route("/cloudflare/zones/{zone}/dns_records", get(list_records))
            .route(
                "/cloudflare/zones/{zone}/dns_records/batch",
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
            "A" => "A",
            "AAAA" => "AAAA",
            "SRV" => "SRV",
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

    /// Instead of everything else of this name and kind.
    pub fn publish_instead(&self, resolvers: &[usize], record: &Value) {
        let name = record["name"].as_str().unwrap();
        for resolver in resolvers {
            let mut zones = self.zones.lock().unwrap();
            zones.seen[*resolver].retain(|(at, kind), _| at != name || *kind != record["type"]);
        }
        self.publish_at(resolvers, record);
    }

    /// Name, type, content of the platform's entries at Cloudflare, sorted.
    pub fn own_entries(&self) -> Vec<(String, String, String)> {
        let zones = self.zones.lock().unwrap();
        let text = |record: &Value, field: &str| record[field].as_str().unwrap().to_owned();
        let mut found: Vec<_> = zones
            .cloudflare
            .iter()
            .filter(|record| text(record, "name").ends_with(OWN_ZONE))
            .map(|r| (text(r, "name"), text(r, "type"), text(r, "content")))
            .collect();
        found.sort();
        found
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
        "A" => ("A", 1),
        "AAAA" => ("AAAA", 28),
        "SRV" => ("SRV", 33),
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
fn enter(
    zones: &mut Zones,
    headers: &HeaderMap,
    zone: Option<&str>,
    call: String,
    change: bool,
) -> Result<(), Answer> {
    zones.calls.push(call);
    match zones.fails {
        Some((status, fails)) if change || fails == Fails::Always => {
            return Err(refused(status, 1, "not now"));
        }
        _ => {}
    }
    let fits = |token: &str| headers["authorization"] == format!("Bearer {token}");
    let known = ZONES
        .iter()
        .any(|(id, _, token)| zone.is_none_or(|zone| zone == *id) && fits(token));
    if !known {
        return Err(refused(StatusCode::FORBIDDEN, 9109, "Invalid access token"));
    }
    Ok(())
}

type Shared = State<Arc<Mutex<Zones>>>;
type Filter = Query<BTreeMap<String, String>>;

async fn find_zone(State(zones): Shared, headers: HeaderMap, Query(query): Filter) -> Answer {
    let name = &query["name"];
    let mut zones = zones.lock().unwrap();
    if let Err(answer) = enter(&mut zones, &headers, None, format!("zone {name}"), false) {
        return answer;
    }
    let fits = |token: &str| headers["authorization"] == format!("Bearer {token}");
    let found: Vec<Value> = ZONES
        .iter()
        .filter(|(_, zone, token)| name == zone && fits(token))
        .map(|(id, zone, _)| json!({"id": id, "name": zone, "status": "active"}))
        .collect();
    answer(json!(found))
}

async fn list_records(
    State(zones): Shared,
    Path(zone): Path<String>,
    headers: HeaderMap,
    Query(query): Filter,
) -> Answer {
    let mut zones = zones.lock().unwrap();
    let (all, filter) = match query.get("name.endswith") {
        Some(end) => (true, end),
        None => (false, &query["name.exact"]),
    };
    let call = format!("list {filter}");
    if let Err(answer) = enter(&mut zones, &headers, Some(&zone), call, false) {
        return answer;
    }
    let number = |field: &str| query[field].parse::<usize>().unwrap();
    let found = zones.cloudflare.iter().filter(|record| {
        let name = record["name"].as_str().unwrap();
        name == filter || all && name.ends_with(filter)
    });
    let page = found
        .skip((number("page") - 1) * number("per_page"))
        .take(number("per_page"));
    answer(json!(page.cloned().collect::<Vec<_>>()))
}

async fn change_records(
    State(zones): Shared,
    Path(zone): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Answer {
    let (added, slow) = {
        let mut zones = zones.lock().unwrap();
        if let Err(answer) = enter(&mut zones, &headers, Some(&zone), "change".into(), true) {
            return answer;
        }
        let all = |field: &str| body[field].as_array().cloned().unwrap_or_default();
        let gone: Vec<Value> = all("deletes").iter().map(|d| d["id"].clone()).collect();
        zones
            .cloudflare
            .retain(|record| !gone.contains(&record["id"]));
        for patch in all("patches") {
            let mut records = zones.cloudflare.iter_mut();
            let found = records.find(|record| record["id"] == patch["id"]).unwrap();
            let fields = patch.as_object().unwrap().clone();
            found.as_object_mut().unwrap().extend(fields);
        }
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
                "A" => ("A", content.to_owned()),
                "AAAA" => ("AAAA", content.to_owned()),
                _ => ("TXT", content.to_owned()),
            };
            let name = record["name"].as_str().unwrap().to_owned();
            seen.entry((name, kind)).or_default().push(data);
        }
        let elsewhere = |(name, _): &Key| !ZONES.iter().any(|(_, zone, _)| name.ends_with(zone));
        for resolver in &mut zones.seen {
            resolver.retain(|key, _| elsewhere(key));
            resolver.extend(seen.clone());
        }
        (added, zones.slow_change)
    };
    tokio::time::sleep(slow).await;
    answer(json!({"deletes": [], "patches": [], "puts": [], "posts": added}))
}

#[derive(Clone, Debug)]
pub struct Account {
    pub id: String,
    /// The owner marker, until the first settings arrive.
    pub new_for: Option<Uuid>,
    /// As the platform sent it.
    pub password: String,
    pub settings: AccountSettings,
    pub used_bytes: u64,
    /// Made by the owner of the mailbox.
    pub credentials: Vec<AccountCredential>,
    /// That of the owner, not the lock.
    pub two_step: bool,
    /// What the app of the owner was given, if it was set up through the platform.
    pub two_step_secret: Option<String>,
    /// The password alone opens nothing.
    pub locked: bool,
    /// App passwords that the owner may still make.
    pub places: usize,
    /// Addresses of those who can open it, if it is a shared mailbox.
    pub members: Option<Vec<String>>,
    /// The permanent mark. `None`: an account from before 0.13.
    pub mark: Option<Uuid>,
}

impl Account {
    /// A password is enough for whoever has it. A shared mailbox has none.
    pub fn opens_with_a_password(&self) -> bool {
        self.members.is_none()
            && !self.locked
            && !self.two_step
            && self.new_for.is_none()
            && matches!(
                self.settings.access,
                AccountAccess::Full | AccountAccess::NoSending
            )
    }

    /// As the server does it: only the settings open one that is locked, or a code of the owner.
    pub fn change_two_step(&mut self, two_step: &TwoStep) {
        match two_step {
            TwoStep::Keep => {}
            TwoStep::Remove => {
                self.two_step = false;
                self.two_step_secret = None;
            }
            TwoStep::Lock => {
                self.two_step = false;
                self.two_step_secret = None;
                self.locked = true;
            }
            TwoStep::Set(secret) => {
                self.two_step = true;
                self.two_step_secret = Some(secret.expose_secret().into());
                self.locked = false;
            }
        }
    }
}

/// Mail in the mailboxes, and which of them are open for a copy.
#[derive(Default)]
pub struct Letters {
    /// By the ID of the account. Each with its second, text, and folder.
    pub mail: BTreeMap<String, Vec<(i64, String, String)>>,
    /// The closed account and the shared one that it can see. `None`: it can sign in, but was taken
    /// out of that.
    pub open: BTreeMap<String, Option<String>>,
    pub encrypted: bool,
    /// Texts that the server does not take.
    pub refused: Vec<String>,
    /// Requests until the server fails.
    pub works_for: Option<usize>,
    pub fails: Option<MailError>,
    /// How much the shared mailbox holds.
    pub used: u64,
    pub requests: usize,
    /// How often any mailbox was opened.
    pub opened: usize,
}

const SENDS: usize = 3;
pub const LETTER_BYTES: u64 = 1000;

struct Copying {
    letters: Arc<Mutex<Letters>>,
    from: String,
    to: String,
    folder: String,
}

impl Copying {
    /// As the real one: whoever is closed out gets no answer.
    fn enter(&self) -> Result<std::sync::MutexGuard<'_, Letters>, MailError> {
        let letters = self.letters.lock().unwrap();
        match letters.open.get(&self.from) {
            Some(Some(to)) if *to == self.to => Ok(letters),
            Some(_) => Err(MailError::Forbidden("not a member".into())),
            None => Err(MailError::Unauthorized),
        }
    }
}

#[async_trait::async_trait]
impl OldMail for Copying {
    async fn count(&self) -> Result<OldMailCount, MailError> {
        let letters = self.enter()?;
        Ok(OldMailCount {
            messages: letters.mail.get(&self.from).map_or(0, Vec::len) as u64,
            unreadable: 1,
        })
    }
    async fn next(
        &self,
        after: Option<time::OffsetDateTime>,
    ) -> Result<Option<OldMailBatch>, MailError> {
        let letters = self.enter()?;
        let after = after.map_or(i64::MIN, time::OffsetDateTime::unix_timestamp);
        let mut mail = letters.mail.get(&self.from).cloned().unwrap_or_default();
        mail.retain(|(at, ..)| *at > after);
        mail.sort();
        let Some((until, ..)) = mail.get(4).or(mail.last()).cloned() else {
            return Ok(None);
        };
        mail.retain(|(at, ..)| *at <= until);
        let mut there = letters.mail.get(&self.to).cloned().unwrap_or_default();
        let mut missing = Vec::new();
        for (at, text, folder) in &mail {
            let known = there.iter().position(|(a, t, _)| (a, t) == (at, text));
            if let Some(known) = known {
                there.remove(known);
                continue;
            }
            missing.push(OldMessage {
                blob: text.clone(),
                folders: vec![format!("{}/{folder}", self.folder)],
                keywords: Vec::new(),
                received_at: at.to_string(),
                size: LETTER_BYTES,
            });
        }
        Ok(Some(OldMailBatch {
            until: time::OffsetDateTime::from_unix_timestamp(until).unwrap(),
            messages: mail.len() as u64,
            bytes: missing.len() as u64 * LETTER_BYTES,
            parts: missing
                .chunks(SENDS)
                .map(|part| OldMailPart(part.to_vec()))
                .collect(),
        }))
    }
    async fn used(&self) -> Result<u64, MailError> {
        Ok(self.letters.lock().unwrap().used)
    }
    async fn copy(&self, part: &OldMailPart) -> Result<Copied, MailError> {
        let mut copied = Copied::default();
        for message in &part.0 {
            {
                let mut letters = self.enter()?;
                letters.requests += 1;
                if let Some(error) = letters.fails.clone() {
                    match &mut letters.works_for {
                        Some(left) if *left > 0 => *left -= 1,
                        _ => return Err(error),
                    }
                }
                if letters.refused.contains(&message.blob) {
                    copied.refused += 1;
                    continue;
                }
                letters.used += message.size;
                let at = message.received_at.parse().unwrap();
                let letter = (at, message.blob.clone(), message.folders[0].clone());
                letters
                    .mail
                    .entry(self.to.clone())
                    .or_default()
                    .push(letter);
            }
            // Somebody can kill the worker between two messages.
            tokio::task::yield_now().await;
        }
        Ok(copied)
    }
}

#[derive(Default)]
pub struct FakeEngine {
    pub letters: Arc<Mutex<Letters>>,
    /// A mailbox that is open for a copy cannot be closed.
    pub cannot_shut: Mutex<bool>,
    pub domains: Mutex<BTreeMap<String, EngineDomain>>,
    /// Answer to every call from now on.
    pub fails: Mutex<Option<MailError>>,
    /// Takes effect, but the answer never arrives.
    pub hangs: Mutex<bool>,
    /// Told when a call begins to hang.
    pub hung: tokio::sync::Notify,
    /// A call without an answer was stored, and the server still acts on the old
    /// state, as the real one may.
    pub stale: Mutex<bool>,
    /// Answer to `refresh` alone.
    pub cannot_refresh: Mutex<Option<MailError>>,
    /// How long every change takes.
    pub slow: Mutex<Option<Duration>>,
    /// Domains with mailboxes that the platform does not know.
    pub in_use: Mutex<bool>,
    /// By address.
    pub accounts: Mutex<BTreeMap<String, Account>>,
    /// Addresses and account ids that a password alone could open at any moment.
    pub open: Mutex<BTreeSet<String>>,
    pub forwarders: Mutex<BTreeMap<String, (Uuid, Vec<String>)>>,
    /// Names of the forwarding addresses in second domains.
    pub mirrored: Mutex<BTreeMap<String, Vec<MirroredName>>>,
    /// What it calls a list, by the ID of the list.
    pub hidden_names: Mutex<BTreeMap<Uuid, HiddenName>>,
    pub lookups: Mutex<Lookups>,
    /// Rules of companies for their mail, by domain.
    pub company_rules: Mutex<BTreeMap<String, RuleEntries>>,
    /// The server was set up with an older version.
    pub old_rules: Mutex<bool>,
    /// DKIM keys that exist so far.
    pub keys: Mutex<Option<usize>>,
    /// Senders of the messages in the queue.
    pub waiting: Mutex<BTreeMap<u64, String>>,
    /// Recipients of others.
    pub waiting_to: Mutex<BTreeMap<u64, String>>,
    pub cannot_cancel: Mutex<Option<MailError>>,
    pub calls: Mutex<Vec<String>>,
    /// By the ID of the account. No entry: ActiveSync is off at this server.
    pub phones: Mutex<BTreeMap<String, Vec<EnginePhone>>>,
    /// It answers everything except questions about phones.
    pub no_phones: Mutex<bool>,
}

impl FakeEngine {
    /// Lets the worker reach the server, which does what it is asked, and cuts it off
    /// before the answer. Waits for the call itself: on a busy machine it takes a while.
    pub async fn cut_off<T: std::fmt::Debug>(&self, work: impl Future<Output = T>) {
        let hung = self.hung.notified();
        *self.hangs.lock().unwrap() = true;
        tokio::select! {
            done = work => {
                let calls = self.calls.lock().unwrap().clone();
                panic!("the worker finished: {done:?} {calls:?}");
            }
            () = hung => {}
            () = tokio::time::sleep(Duration::from_secs(30)) => panic!("nothing asked the server"),
        }
        *self.hangs.lock().unwrap() = false;
    }

    fn called(&self, call: String) -> Result<(), MailError> {
        self.calls.lock().unwrap().push(call);
        self.fails.lock().unwrap().clone().map_or(Ok(()), Err)
    }

    fn needs_rules(&self) -> Result<(), MailError> {
        if *self.old_rules.lock().unwrap() {
            return Err(MailError::Conflict("no rules for this yet".into()));
        }
        Ok(())
    }

    /// Without the `@`.
    fn name_of(&self, domain: &DomainRef) -> Result<String, MailError> {
        Ok(self.address(domain, "")?.split_off(1))
    }

    async fn answer(&self) {
        // A little time, so that parallel work overlaps.
        let slow = self
            .slow
            .lock()
            .unwrap()
            .unwrap_or(Duration::from_millis(5));
        tokio::time::sleep(slow).await;
        if *self.hangs.lock().unwrap() {
            *self.stale.lock().unwrap() = true;
            self.hung.notify_waiters();
            std::future::pending::<()>().await;
        }
    }

    /// Refuses the domain of somebody else, as the real one does.
    fn address(&self, domain: &DomainRef, local_part: &str) -> Result<String, MailError> {
        let domains = self.domains.lock().unwrap();
        let found = domains.values().find(|found| found.id == domain.id);
        let found = found.ok_or(MailError::NotFound)?;
        if found.owner_ref != Some(domain.owner_ref) {
            return Err(MailError::Conflict("belongs to another owner".into()));
        }
        Ok(format!("{local_part}@{}", found.name))
    }

    fn with_account<T>(
        &self,
        account: &AccountRef,
        change: impl FnOnce(&mut Account) -> T,
    ) -> Result<T, MailError> {
        let mut accounts = self.accounts.lock().unwrap();
        let found = accounts.iter_mut().find(|(address, found)| {
            found.id == account.id
                && match (found.mark, account.mailbox) {
                    (Some(mark), Some(mailbox)) => mark == mailbox,
                    _ => **address == account.address || account.former.contains(address),
                }
        });
        let (address, found) = found.ok_or(MailError::NotFound)?;
        let done = change(found);
        if found.opens_with_a_password() {
            self.open.lock().unwrap().insert(address.clone());
            self.open.lock().unwrap().insert(found.id.clone());
        }
        Ok(done)
    }

    /// The real one has every name once, whether it is the first or a further one.
    fn rename(&self, account: &AccountRef, settings: &AccountSettings) -> Result<(), MailError> {
        self.with_account(account, |_| ())?;
        let mut accounts = self.accounts.lock().unwrap();
        let domain = account.address.rsplit_once('@').unwrap().1;
        let aliases = settings.aliases.iter();
        let mut names: Vec<String> = aliases.map(|name| format!("{name}@{domain}")).collect();
        names.push(account.address.clone());
        let forwarders = self.forwarders.lock().unwrap();
        let taken = names.iter().any(|name| {
            forwarders.contains_key(name)
                || accounts.iter().any(|(address, other)| {
                    let at = address.rsplit_once('@').unwrap().1;
                    let mut aliases = other.settings.aliases.iter();
                    other.id != account.id
                        && (address == name || aliases.any(|a| format!("{a}@{at}") == *name))
                })
        });
        let before = accounts.iter().find(|(_, found)| found.id == account.id);
        let before = before.map(|(address, _)| address.clone()).unwrap();
        if taken {
            let found = accounts.get_mut(&before).unwrap();
            if matches!(
                settings.access,
                AccountAccess::Refused | AccountAccess::Blocked
            ) {
                found.settings.access = settings.access;
            }
            return Err(MailError::Conflict("somebody else has this name".into()));
        }
        if before != account.address {
            let found = accounts.remove(&before).unwrap();
            accounts.insert(account.address.clone(), found);
            for members in accounts.values_mut().filter_map(|a| a.members.as_mut()) {
                for member in members.iter_mut().filter(|member| **member == before) {
                    member.clone_from(&account.address);
                }
                members.sort();
            }
        }
        Ok(())
    }

    pub fn access(&self, address: &str) -> Option<AccountAccess> {
        self.account(address).map(|account| account.settings.access)
    }

    /// Who can open a shared mailbox.
    pub fn members(&self, address: &str) -> Option<Vec<String>> {
        self.account(address)?.members
    }

    /// Destinations of a forwarding address.
    pub fn forwards(&self, address: &str) -> Option<Vec<String>> {
        let forwarders = self.forwarders.lock().unwrap();
        forwarders.get(address).map(|(_, to)| to.clone())
    }

    pub fn account(&self, address: &str) -> Option<Account> {
        self.accounts.lock().unwrap().get(address).cloned()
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
    async fn refresh(&self) -> Result<(), MailError> {
        self.called("refresh".into())?;
        if let Some(error) = self.cannot_refresh.lock().unwrap().clone() {
            return Err(error);
        }
        *self.stale.lock().unwrap() = false;
        Ok(())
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
                    catch_all: None,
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
    async fn list_domains(&self) -> Result<Vec<EngineDomain>, MailError> {
        self.called("domains".into())?;
        Ok(self.domains.lock().unwrap().values().cloned().collect())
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
    async fn set_domain_enabled(&self, domain: &DomainRef, enabled: bool) -> Result<(), MailError> {
        self.address(domain, "")?;
        self.called(format!("enabled {enabled}"))?;
        {
            let mut domains = self.domains.lock().unwrap();
            let found = domains.values_mut().find(|found| found.id == domain.id);
            found.ok_or(MailError::NotFound)?.enabled = enabled;
        }
        self.answer().await;
        Ok(())
    }
    async fn delete_domain(&self, id: &EngineDomainId) -> Result<(), MailError> {
        self.called("delete".into())?;
        let domains = self.domains.lock().unwrap().clone();
        let left = |name: &str| {
            let of = format!("@{name}");
            let accounts = self.accounts.lock().unwrap();
            let forwarders = self.forwarders.lock().unwrap();
            accounts.keys().any(|address| address.ends_with(&of))
                || forwarders.keys().any(|address| address.ends_with(&of))
        };
        // As the real one does.
        let used = domains.iter().any(|(name, d)| d.id == *id && left(name));
        if used || *self.in_use.lock().unwrap() {
            return Err(MailError::InUse);
        }
        self.domains
            .lock()
            .unwrap()
            .retain(|_, domain| domain.id != *id);
        self.answer().await;
        Ok(())
    }
    async fn rules(&self) -> Result<u32, MailError> {
        // Asked every few seconds, so it is not worth a note.
        self.fails.lock().unwrap().clone().map_or(Ok(()), Err)?;
        Ok(self.needs_rules().map_or(0, |()| RULES))
    }
    async fn set_catch_all(
        &self,
        domain: &DomainRef,
        address: Option<&str>,
    ) -> Result<(), MailError> {
        let name = self.name_of(domain)?;
        self.called(format!("catch-all {name} {}", address.unwrap_or("-")))?;
        if address.is_some() {
            self.needs_rules()?;
        }
        if let Some(found) = self.domains.lock().unwrap().get_mut(&name) {
            found.catch_all = address.map(str::to_owned);
        }
        self.answer().await;
        Ok(())
    }
    async fn set_elsewhere(&self, domain: &DomainRef, elsewhere: bool) -> Result<(), MailError> {
        let name = self.name_of(domain)?;
        self.called(format!("elsewhere {name} {elsewhere}"))?;
        if elsewhere {
            self.needs_rules()?;
            self.lookups.lock().unwrap().elsewhere.insert(name);
        } else {
            self.lookups.lock().unwrap().elsewhere.remove(&name);
        }
        self.answer().await;
        Ok(())
    }
    async fn set_quiet(&self, domain: &DomainRef, quiet: bool) -> Result<(), MailError> {
        let name = self.name_of(domain)?;
        self.called(format!("quiet {name} {quiet}"))?;
        if quiet {
            self.needs_rules()?;
            self.lookups.lock().unwrap().quiet.insert(name);
        } else {
            self.lookups.lock().unwrap().quiet.remove(&name);
        }
        self.answer().await;
        Ok(())
    }
    async fn set_list(
        &self,
        address: &str,
        writers: Option<&ListWriters>,
    ) -> Result<(), MailError> {
        self.called(format!("list {address} {writers:?}"))?;
        if let Some(writers) = writers {
            self.needs_rules()?;
            let entry = (address.to_owned(), writers.clone());
            self.lookups.lock().unwrap().lists.extend([entry]);
        } else {
            let mut lookups = self.lookups.lock().unwrap();
            lookups.lists.remove(address);
            lookups.doors.remove(address);
        }
        self.answer().await;
        Ok(())
    }
    async fn set_everyone(&self, address: &str, everyone: bool) -> Result<(), MailError> {
        self.called(format!("everyone {address} {everyone}"))?;
        let entry = address.to_owned();
        {
            let mut lookups = self.lookups.lock().unwrap();
            if everyone {
                lookups.everyone.insert(entry);
            } else {
                lookups.everyone.remove(&entry);
            }
        }
        self.answer().await;
        Ok(())
    }
    async fn lookups(&self) -> Result<Lookups, MailError> {
        self.called("lookups".into())?;
        Ok(self.lookups.lock().unwrap().clone())
    }
    async fn set_company_rules(
        &self,
        domains: &BTreeMap<String, DomainRules>,
    ) -> Result<(), MailError> {
        let names: Vec<&str> = domains.keys().map(String::as_str).collect();
        self.called(format!("rules {}", names.join(" ")))?;
        for (domain, rules) in domains {
            let entries = rules.entries(domain)?;
            if !entries.is_empty() {
                self.needs_rules()?;
            }
            let mut known = self.company_rules.lock().unwrap();
            if entries.is_empty() {
                known.remove(domain);
            } else {
                known.insert(domain.clone(), entries);
            }
        }
        self.answer().await;
        Ok(())
    }
    async fn company_rules(&self) -> Result<BTreeMap<String, RuleEntries>, MailError> {
        self.called("company rules".into())?;
        Ok(self.company_rules.lock().unwrap().clone())
    }
    async fn create_account(
        &self,
        request: CreateAccountRequest,
    ) -> Result<Provisioned<AccountRef>, MailError> {
        let address = self.address(&request.domain, &request.local_part)?;
        self.called(format!("create {address}"))?;
        let result = {
            let mut accounts = self.accounts.lock().unwrap();
            let created = !accounts.contains_key(&address);
            let account = accounts.entry(address.clone()).or_insert_with(|| Account {
                id: account_id(),
                new_for: Some(request.owner_ref),
                password: request.password.expose_secret().into(),
                settings: AccountSettings {
                    display_name: None,
                    quota_bytes: request.quota_bytes,
                    aliases: Vec::new(),
                    mirrored: Vec::new(),
                    access: AccountAccess::Refused,
                    allowed: AccountUses::ALL,
                    locked: false,
                    networks: Vec::new(),
                    programs_only: false,
                    active_sync: false,
                    app_password_place: false,
                },
                used_bytes: 0,
                credentials: Vec::new(),
                two_step: false,
                two_step_secret: None,
                locked: false,
                places: 0,
                members: None,
                mark: Some(request.owner_ref),
            });
            if account.new_for == Some(request.owner_ref) {
                let id = account.id.clone();
                Ok(Provisioned {
                    value: AccountRef {
                        id,
                        address,
                        mailbox: Some(request.owner_ref),
                        ..Default::default()
                    },
                    created,
                })
            } else {
                Err(MailError::Conflict("belongs to another owner".into()))
            }
        };
        self.answer().await;
        result
    }
    async fn find_new_account(
        &self,
        domain: &DomainRef,
        local_part: &str,
        owner_ref: Uuid,
    ) -> Result<Option<AccountRef>, MailError> {
        let address = self.address(domain, local_part)?;
        self.called(format!("find {address}"))?;
        let accounts = self.accounts.lock().unwrap();
        let found = accounts.get(&address);
        Ok(found
            .filter(|account| account.new_for == Some(owner_ref))
            .map(|account| AccountRef {
                id: account.id.clone(),
                address,
                ..Default::default()
            }))
    }
    async fn check_account(&self, account: &AccountRef) -> Result<(), MailError> {
        self.fails.lock().unwrap().clone().map_or(Ok(()), Err)?;
        self.with_account(account, |_| ())
    }
    async fn configure_account(
        &self,
        account: &AccountRef,
        settings: &AccountSettings,
    ) -> Result<AccountState, MailError> {
        self.called(format!("configure {}", account.address))?;
        self.rename(account, settings)?;
        self.letters.lock().unwrap().open.remove(&account.id);
        let state = self.with_account(account, |found| {
            // Ways to sign in are ours alone, so nobody else can have changed them.
            let as_before = AccountSettings {
                locked: found.settings.locked,
                networks: found.settings.networks.clone(),
                programs_only: found.settings.programs_only,
                active_sync: found.settings.active_sync,
                app_password_place: found.settings.app_password_place,
                ..settings.clone()
            };
            let changed = found.settings != as_before;
            found.settings = settings.clone();
            found.locked = settings.locked && !found.two_step && found.members.is_none();
            found.places = usize::from(settings.app_password_place);
            found.new_for = None;
            found.mark = account.mailbox.or(found.mark);
            AccountState {
                used_bytes: found.used_bytes,
                changed,
                credentials: found.credentials.clone(),
                two_step: found.two_step,
                locked: found.locked,
            }
        });
        self.answer().await;
        state
    }
    async fn set_password(
        &self,
        account: &AccountRef,
        password: &SecretString,
        two_step: TwoStep,
    ) -> Result<(), MailError> {
        self.called(format!("password {}", account.address))?;
        let result = self.with_account(account, |found| {
            found.password = password.expose_secret().into();
            found.credentials.clear();
            found.change_two_step(&two_step);
        });
        self.answer().await;
        result
    }
    async fn set_two_step(
        &self,
        account: &AccountRef,
        password: &SecretString,
        secret: Option<&SecretString>,
    ) -> Result<(), MailError> {
        self.called(format!("two-step {}", account.address))?;
        let result = self.with_account(account, |found| {
            found.password = password.expose_secret().into();
            let two_step = secret.map_or(TwoStep::Remove, |secret| TwoStep::Set(secret.clone()));
            found.change_two_step(&two_step);
        });
        self.answer().await;
        result
    }
    async fn remove_app_passwords(
        &self,
        account: &AccountRef,
        ids: &[String],
    ) -> Result<(), MailError> {
        self.called(format!("remove app passwords {}", account.address))?;
        self.with_account(account, |found| {
            found.credentials.retain(|one| !ids.contains(&one.id));
        })
    }
    async fn old_mail_is_encrypted(&self, account: &AccountRef) -> Result<bool, MailError> {
        self.called(format!("encrypted {}", account.address))?;
        self.with_account(account, |_| ())?;
        Ok(self.letters.lock().unwrap().encrypted)
    }
    async fn open_old_mail(
        &self,
        from: &AccountRef,
        to: &AccountRef,
        folder: &str,
    ) -> Result<Box<dyn OldMail>, MailError> {
        self.called(format!("open {} {}", from.address, to.address))?;
        self.with_account(to, |found| found.members.is_some())?
            .then_some(())
            .ok_or(MailError::Conflict("not a shared mailbox".into()))?;
        self.with_account(from, |found| {
            assert_eq!(found.settings.access, AccountAccess::Refused);
            found.password = Uuid::new_v4().to_string();
            found.credentials.clear();
            found.change_two_step(&TwoStep::Remove);
            // The lock goes with the password: whoever closes it again asks for it anew.
            found.locked = false;
        })?;
        {
            let mut letters = self.letters.lock().unwrap();
            letters.open.insert(from.id.clone(), Some(to.id.clone()));
            letters.opened += 1;
        }
        self.answer().await;
        Ok(Box::new(Copying {
            letters: Arc::clone(&self.letters),
            from: from.id.clone(),
            to: to.id.clone(),
            folder: folder.to_owned(),
        }))
    }
    async fn close_old_mail(&self, from: &AccountRef) -> Result<(), MailError> {
        self.called(format!("shut {}", from.address))?;
        if *self.cannot_shut.lock().unwrap() {
            return Err(MailError::Unavailable("no answer".into()));
        }
        self.with_account(from, |found| {
            found.password = Uuid::new_v4().to_string();
            found.settings.access = AccountAccess::Refused;
        })?;
        self.letters.lock().unwrap().open.remove(&from.id);
        self.answer().await;
        Ok(())
    }
    async fn revoke_app_passwords(&self, account: &AccountRef) -> Result<(), MailError> {
        self.called(format!("revoke {}", account.address))?;
        let result = self.with_account(account, |found| found.credentials.clear());
        self.answer().await;
        result
    }
    async fn waiting_from(&self, sender: &str) -> Result<Vec<QueuedMessageId>, MailError> {
        self.called(format!("waiting {sender}"))?;
        let waiting = self.waiting.lock().unwrap();
        let from = waiting.iter().filter(|(_, from)| from.contains(sender));
        Ok(from
            .map(|(id, _)| QueuedMessageId::from_number(*id))
            .collect())
    }
    async fn waiting_to(&self, recipient: &str) -> Result<Vec<QueuedMessageId>, MailError> {
        self.called(format!("waiting to {recipient}"))?;
        let waiting = self.waiting_to.lock().unwrap();
        let to = waiting.iter().filter(|(_, to)| to.contains(recipient));
        Ok(to
            .map(|(id, _)| QueuedMessageId::from_number(*id))
            .collect())
    }
    async fn cancel_waiting(&self, messages: &[QueuedMessageId]) -> Result<TakenOut, MailError> {
        self.called(format!("cancel {}", messages.len()))?;
        if let Some(error) = self.cannot_cancel.lock().unwrap().clone() {
            return Err(error);
        }
        let mut waiting = self.waiting.lock().unwrap();
        let here: Vec<_> = waiting
            .keys()
            .copied()
            .map(QueuedMessageId::from_number)
            .collect();
        waiting.retain(|id, _| !messages.contains(&QueuedMessageId::from_number(*id)));
        let mut gone = messages.to_vec();
        gone.retain(|id| !here.contains(id));
        Ok(TakenOut {
            gone,
            problem: None,
        })
    }
    async fn delete_account(
        &self,
        domain: &DomainRef,
        account: &AccountRef,
    ) -> Result<(), MailError> {
        self.called(format!("delete {}", account.address))?;
        if self.with_account(account, |_| ()).is_err() {
            self.address(domain, "")?;
            let holder = self.account(&account.address);
            // Of somebody else, who has the address now.
            if holder.is_some_and(|holder| holder.mark.is_none() || holder.mark == account.mailbox)
            {
                return Err(MailError::Conflict("has another ID".into()));
            }
        }
        let mut accounts = self.accounts.lock().unwrap().clone();
        accounts.retain(|_, found| found.id != account.id);
        for found in accounts.values_mut().filter_map(|a| a.members.as_mut()) {
            found.retain(|member| *member != account.address);
        }
        *self.accounts.lock().unwrap() = accounts;
        self.answer().await;
        Ok(())
    }
    async fn list_accounts(&self, domain: &DomainRef) -> Result<Vec<String>, MailError> {
        let end = self.address(domain, "")?;
        self.called(format!("list {end}"))?;
        let accounts = self.accounts.lock().unwrap();
        Ok(accounts
            .keys()
            .filter(|address| address.ends_with(&end))
            .cloned()
            .collect())
    }
    async fn describe_accounts(&self, domain: &DomainRef) -> Result<Vec<EngineAccount>, MailError> {
        let end = self.address(domain, "")?;
        self.called(format!("describe {end}"))?;
        let open = self.letters.lock().unwrap().open.clone();
        let accounts = self.accounts.lock().unwrap();
        let found = accounts.iter().filter(|(name, _)| name.ends_with(&end));
        Ok(found
            .map(|(address, found)| {
                let mut settings = found.settings.clone();
                settings.locked = found.locked;
                settings.allowed.sending &= settings.access == AccountAccess::Full;
                if settings.access == AccountAccess::NoSending {
                    settings.access = AccountAccess::Full;
                }
                EngineAccount {
                    account: AccountRef {
                        id: found.id.clone(),
                        address: address.clone(),
                        mailbox: found.mark,
                        ..Default::default()
                    },
                    owner_ref: found.new_for,
                    two_step: found.two_step,
                    settings,
                    kind: if found.members.is_some() {
                        AccountKind::Shared
                    } else {
                        AccountKind::Person
                    },
                    copying: open.contains_key(&found.id),
                    member_of: accounts
                        .values()
                        .filter(|group| group.members.iter().flatten().any(|m| m == address))
                        .map(|group| group.id.clone())
                        .chain(open.get(&found.id).cloned().flatten())
                        .collect(),
                }
            })
            .collect())
    }
    async fn create_group(
        &self,
        request: CreateGroupRequest,
    ) -> Result<Provisioned<AccountRef>, MailError> {
        let address = self.address(&request.domain, &request.local_part)?;
        self.called(format!("group {address}"))?;
        let created = self.accounts.lock().unwrap().get(&address).is_none();
        let made = {
            let mut accounts = self.accounts.lock().unwrap();
            let account = accounts.entry(address.clone()).or_insert_with(|| Account {
                id: account_id(),
                new_for: Some(request.owner_ref),
                password: String::new(),
                settings: AccountSettings {
                    display_name: None,
                    quota_bytes: request.quota_bytes,
                    aliases: Vec::new(),
                    mirrored: Vec::new(),
                    access: AccountAccess::Refused,
                    allowed: AccountUses::ALL,
                    locked: false,
                    networks: Vec::new(),
                    programs_only: false,
                    active_sync: false,
                    app_password_place: false,
                },
                used_bytes: 0,
                credentials: Vec::new(),
                two_step: false,
                two_step_secret: None,
                locked: false,
                places: 0,
                members: Some(Vec::new()),
                mark: Some(request.owner_ref),
            });
            if account.new_for != Some(request.owner_ref) || account.members.is_none() {
                return Err(MailError::Conflict("belongs to another owner".into()));
            }
            AccountRef {
                id: account.id.clone(),
                address,
                ..Default::default()
            }
        };
        self.answer().await;
        Ok(Provisioned {
            value: made,
            created,
        })
    }
    async fn set_members(
        &self,
        group: &AccountRef,
        members: &[AccountRef],
    ) -> Result<bool, MailError> {
        let mut wanted: Vec<String> = members.iter().map(|m| m.address.clone()).collect();
        wanted.sort();
        self.called(format!("members {} {}", group.address, wanted.join(",")))?;
        for member in members {
            if self.with_account(member, |_| ()).is_err() {
                return Err(MailError::Conflict("a member is missing".into()));
            }
        }
        for member in self.letters.lock().unwrap().open.iter_mut() {
            let stays = members.iter().any(|one| one.id == *member.0);
            if member.1.as_ref() == Some(&group.id) && !stays {
                *member.1 = None;
            }
        }
        let changed = self.with_account(group, |found| {
            let before = found.members.replace(wanted.clone());
            before.map(|before| before != wanted)
        })?;
        self.answer().await;
        changed.ok_or(MailError::Conflict("not a shared mailbox".into()))
    }
    async fn list_forwarders(&self) -> Result<Vec<EngineForwarder>, MailError> {
        self.called("forwarders".into())?;
        let forwarders = self.forwarders.lock().unwrap();
        Ok(forwarders
            .iter()
            .map(|(address, (owner, to))| EngineForwarder {
                id: EngineForwarderId(address.clone()),
                address: address.clone(),
                owner_ref: Some(*owner),
                hidden_name: self.hidden_names.lock().unwrap().get(owner).copied(),
                destinations: to.clone(),
                mirrored: self
                    .mirrored
                    .lock()
                    .unwrap()
                    .get(address)
                    .cloned()
                    .unwrap_or_default(),
            })
            .collect())
    }
    async fn provide_forwarder(
        &self,
        request: ForwarderRequest,
    ) -> Result<EngineForwarderId, MailError> {
        let address = self.address(&request.domain, &request.local_part)?;
        self.called(format!("provide {address}"))?;
        let refused = |to: &String| to.ends_with(".refused");
        if request.destinations.iter().any(refused) {
            return Err(MailError::InvalidInput {
                message: "Invalid email address".into(),
                properties: vec!["recipients".into()],
            });
        }
        let owner = self
            .forwarders
            .lock()
            .unwrap()
            .get(&address)
            .map(|(owner, _)| *owner);
        if owner.is_some_and(|owner| owner != request.owner_ref) {
            return Err(MailError::Conflict("belongs to another owner".into()));
        }
        self.forwarders
            .lock()
            .unwrap()
            .insert(address.clone(), (request.owner_ref, request.destinations));
        if let Some(hidden) = request.list {
            let domains = self.domains.lock().unwrap();
            let second = request.mirrored.iter().map(|name| {
                let mut all = domains.values();
                let domain = all.find(|d| d.id == name.domain.id).unwrap();
                format!("{}@{}", name.local_part, domain.name)
            });
            let doors = &mut self.lookups.lock().unwrap().doors;
            let mut known = self.hidden_names.lock().unwrap();
            let before = known.insert(request.owner_ref, hidden).unwrap_or(hidden);
            doors.retain(|_, list| ![before, hidden].contains(list));
            let names = second.chain([address.clone()]);
            doors.extend(names.map(|name| (name, hidden)));
        }
        self.mirrored
            .lock()
            .unwrap()
            .insert(address.clone(), request.mirrored);
        self.answer().await;
        Ok(EngineForwarderId(address))
    }
    async fn delete_forwarder(
        &self,
        id: &EngineForwarderId,
        owner_ref: Uuid,
    ) -> Result<(), MailError> {
        self.called(format!("delete {}", id.0))?;
        self.forwarders
            .lock()
            .unwrap()
            .retain(|address, (owner, _)| *address != id.0 || *owner != owner_ref);
        let hidden = self.hidden_names.lock().unwrap().remove(&owner_ref);
        let led_there = |_: &String, list: &mut HiddenName| Some(*list) != hidden;
        self.lookups.lock().unwrap().doors.retain(led_there);
        if !self.forwarders.lock().unwrap().contains_key(&id.0) {
            self.mirrored.lock().unwrap().remove(&id.0);
        }
        self.answer().await;
        Ok(())
    }
    async fn phones(&self, account: &AccountRef) -> Result<Option<Vec<EnginePhone>>, MailError> {
        self.called(format!("phones {}", account.address))?;
        if *self.no_phones.lock().unwrap() {
            return Err(MailError::Unavailable("HTTP 503".into()));
        }
        self.with_account(account, |_| ())?;
        Ok(self.phones.lock().unwrap().get(&account.id).cloned())
    }
    async fn remove_phone(&self, account: &AccountRef, slot: u16) -> Result<(), MailError> {
        self.called(format!("remove phone {slot} of {}", account.address))?;
        self.with_account(account, |_| ())?;
        if let Some(phones) = self.phones.lock().unwrap().get_mut(&account.id) {
            phones.retain(|phone| phone.slot != slot);
        }
        Ok(())
    }
}

/// How owners sign in to the same mail server.
pub struct FakeOwners(pub Arc<FakeEngine>);

fn is_password(password: &str, hash: &str) -> bool {
    use argon2::PasswordVerifier;
    let hash = argon2::password_hash::phc::PasswordHash::new(hash).unwrap();
    argon2::Argon2::default()
        .verify_password(password.as_bytes(), &hash)
        .is_ok()
}

#[async_trait::async_trait]
impl Owners for FakeOwners {
    async fn check(&self, who: &OwnerSignIn) -> Result<OwnerCheck, MailError> {
        self.0
            .called(format!("owner {} {}", who.address, who.from))?;
        let Some(account) = self.0.account(&who.address) else {
            return Ok(OwnerCheck::Wrong);
        };
        let inside = account.settings.networks.is_empty()
            || account.settings.networks.iter().any(|network| {
                let network: ipnet::IpNet = network.parse().unwrap();
                network.contains(&who.from)
            });
        let open = matches!(
            account.settings.access,
            AccountAccess::Full | AccountAccess::NoSending
        );
        if !inside || !open || !is_password(who.password.expose_secret(), &account.password) {
            return Ok(OwnerCheck::Wrong);
        }
        let Some(code) = &who.code else {
            let more = account.two_step || account.locked;
            return Ok(if more {
                OwnerCheck::CodeNeeded
            } else {
                OwnerCheck::Right
            });
        };
        let secret = account.two_step_secret.unwrap_or_default();
        let right = !account.locked
            && (!account.two_step || crate::world::code(&secret, 0) == code.expose_secret());
        Ok(if right {
            OwnerCheck::Right
        } else {
            OwnerCheck::Wrong
        })
    }

    async fn make_app_password(
        &self,
        who: &OwnerSignIn,
        account: &str,
        new: &NewAppPassword,
    ) -> Result<MadeAppPassword, MailError> {
        if self.check(who).await? != OwnerCheck::Right {
            return Err(MailError::Unauthorized);
        }
        let mut accounts = self.0.accounts.lock().unwrap();
        let found = accounts.get_mut(&who.address).unwrap();
        assert_eq!(found.id, account);
        if found.places == 0 {
            return Err(MailError::Busy);
        }
        found.places -= 1;
        assert_eq!(found.settings.networks, new.networks);
        let id = account_id();
        found.credentials.push(AccountCredential {
            id: id.clone(),
            kind: CredentialKind::AppPassword,
            description: new.description.clone(),
            created_at: Some(time::OffsetDateTime::now_utc()),
            expires_at: new.expires_at,
            active_sync: new.active_sync,
        });
        Ok(MadeAppPassword {
            password: format!("app_{id}").into(),
            id,
        })
    }
}
