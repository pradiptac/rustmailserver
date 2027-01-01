//! Moving a domain between two running servers: `scripts/test-move-engine.sh`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout
)]

use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    io::{BufRead, BufReader, Write},
    net::TcpStream,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use resellermail_mail_engine::*;
use serde_json::{Value, json};
use uuid::Uuid;

const PASSWORD: &str = "moving-Horse-Battery-41";
/// The server shows a list as a person with this number, 32 bits further up.
const LIST_PRINCIPAL: u64 = 1;
const MIB: u64 = 1024 * 1024;

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
}

/// Keeps no connections, because each test has a runtime of its own.
fn http() -> reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = || {
        let builder = reqwest::Client::builder().no_proxy();
        builder.pool_max_idle_per_host(0).build().unwrap()
    };
    CLIENT.get_or_init(client).clone()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Node {
    Source,
    Target,
}
use Node::{Source, Target};

impl Node {
    const fn name(self) -> &'static str {
        match self {
            Source => "source",
            Target => "target",
        }
    }

    fn env(self, name: &str) -> String {
        env(&format!("MOVE_{}_{name}", self.name().to_uppercase()))
    }

    async fn post(self, credential: Option<(&str, &str)>, method: &str, arguments: Value) -> Value {
        let http = http();
        let request = http.post(format!("{}/jmap/", self.env("URL")));
        let request = match credential {
            Some((user, password)) => request.basic_auth(user, Some(password)),
            None => request.bearer_auth(self.env("KEY")),
        };
        let using = [
            "urn:ietf:params:jmap:core",
            "urn:stalwart:jmap",
            "urn:ietf:params:jmap:mail",
            "urn:ietf:params:jmap:submission",
            "urn:ietf:params:jmap:vacationresponse",
            "urn:ietf:params:jmap:sieve",
            "urn:ietf:params:jmap:contacts",
            "urn:ietf:params:jmap:calendars",
            "urn:ietf:params:jmap:filenode",
            "urn:ietf:params:jmap:blob",
        ];
        let body = json!({"using": using, "methodCalls": [[method, arguments, "0"]]});
        let response = request.json(&body).send().await.unwrap();
        let status = response.status();
        let mut body: Value = response
            .json()
            .await
            .unwrap_or_else(|_| panic!("{method}: {status}"));
        assert_eq!(status, 200, "{method}: {body}");
        body["methodResponses"][0][1].take()
    }

    /// Reads with the key of the mover, which may open every mailbox. Whatever
    /// people change is not done with it: it lacks the rights that a move does not
    /// need.
    async fn call(self, method: &str, arguments: Value) -> Value {
        let password = env("MOVE_ADMIN_PASSWORD");
        let person = method.ends_with("/set").then_some(("recovery", &*password));
        let result = self.post(person, method, arguments.clone()).await;
        for refused in ["notCreated", "notUpdated", "notDestroyed", "type"] {
            let error = result.get(refused);
            assert!(error.is_none(), "{method}: {refused} {error:?} {arguments}");
        }
        result
    }

    async fn admin(self, method: &str, arguments: Value) -> Value {
        let password = env("MOVE_ADMIN_PASSWORD");
        self.post(Some(("recovery", &password)), method, arguments)
            .await
    }

    /// Sends a request as administrator, and ends the connection after this time.
    async fn hang_up(self, method: &str, arguments: Value, after: Duration) {
        let password = env("MOVE_ADMIN_PASSWORD");
        let using = ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"];
        let request = http()
            .post(format!("{}/jmap/", self.env("URL")))
            .basic_auth("recovery", Some(password))
            .json(&json!({"using": using, "methodCalls": [[method, arguments, "0"]]}))
            .send();
        let _ = tokio::time::timeout(after, request).await;
        // Whatever the server still does with it.
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    async fn get(self, object: &str, account: &str) -> Vec<Value> {
        let arguments = json!({"accountId": account, "ids": null});
        let mut result = self.call(&format!("{object}/get"), arguments).await;
        match result["list"].take() {
            Value::Array(list) => list,
            other => panic!("{object}: {other}"),
        }
    }

    async fn create(self, object: &str, account: &str, value: Value) -> String {
        let arguments = json!({"accountId": account, "create": {"new": value}});
        let result = self.call(&format!("{object}/set"), arguments).await;
        result["created"]["new"]["id"].as_str().unwrap().to_owned()
    }

    async fn update(self, object: &str, account: &str, id: &str, patch: Value) {
        let arguments = json!({"accountId": account, "update": {id: patch}});
        self.call(&format!("{object}/set"), arguments).await;
    }

    async fn destroy(self, object: &str, account: &str, ids: &[String]) {
        let arguments = json!({"accountId": account, "destroy": ids});
        self.call(&format!("{object}/set"), arguments).await;
    }

    async fn upload(self, account: &str, content: Vec<u8>) -> String {
        let http = http();
        let response = http
            .post(format!("{}/jmap/upload/{account}/", self.env("URL")))
            .bearer_auth(self.env("KEY"))
            .body(content)
            .send()
            .await
            .unwrap();
        let body: Value = response.json().await.unwrap();
        body["blobId"]
            .as_str()
            .unwrap_or_else(|| panic!("{body}"))
            .to_owned()
    }

    async fn upload_all(self, account: &str, mails: &[Mail]) -> Vec<String> {
        let texts: Option<Vec<&str>> = mails
            .iter()
            .map(|mail| std::str::from_utf8(&mail.content).ok())
            .collect();
        if let Some(texts) = texts
            && texts.iter().map(|text| text.len()).sum::<usize>() < 2_000_000
        {
            // Many in one request are much faster.
            let create: serde_json::Map<String, Value> = texts
                .iter()
                .enumerate()
                .map(|(i, text)| (i.to_string(), json!({"data": [{"data:asText": text}]})))
                .collect();
            let arguments = json!({"accountId": account, "create": create});
            let result = self.admin("Blob/upload", arguments).await;
            return (0..mails.len())
                .map(|i| {
                    result["created"][i.to_string()]["id"]
                        .as_str()
                        .unwrap()
                        .to_owned()
                })
                .collect();
        }
        let mut blobs = vec![String::new(); mails.len()];
        let mut uploading = tokio::task::JoinSet::new();
        for (index, mail) in mails.iter().enumerate() {
            let (account, content) = (account.to_owned(), mail.content.clone());
            uploading.spawn(async move { (index, self.upload(&account, content).await) });
            if uploading.len() == 8 {
                let (index, blob) = uploading.join_next().await.unwrap().unwrap();
                blobs[index] = blob;
            }
        }
        while let Some(done) = uploading.join_next().await {
            let (index, blob) = done.unwrap();
            blobs[index] = blob;
        }
        blobs
    }

    /// Stores messages, all in one request.
    async fn store(self, account: &str, mails: &[Mail]) -> Vec<String> {
        let blobs = self.upload_all(account, mails).await;
        let mut emails = serde_json::Map::new();
        for (index, mail) in mails.iter().enumerate() {
            let folders: Value = mail
                .folders
                .iter()
                .map(|f| ((*f).to_owned(), json!(true)))
                .collect::<serde_json::Map<_, _>>()
                .into();
            let keywords: Value = mail
                .keywords
                .iter()
                .map(|f| ((*f).to_owned(), json!(true)))
                .collect::<serde_json::Map<_, _>>()
                .into();
            emails.insert(
                format!("{index:05}"),
                json!({
                    "blobId": blobs[index],
                    "mailboxIds": folders,
                    "keywords": keywords,
                    "receivedAt": mail.received_at,
                }),
            );
        }
        let arguments = json!({"accountId": account, "emails": emails});
        let result = self.call("Email/import", arguments).await;
        (0..mails.len())
            .map(|i| {
                result["created"][format!("{i:05}")]["id"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect()
    }

    async fn emails(self, account: &str) -> Vec<Value> {
        let mut ids: Vec<Value> = Vec::new();
        loop {
            let arguments = json!({"accountId": account, "limit": 5000, "position": ids.len()});
            let page = self.call("Email/query", arguments).await;
            let page = page["ids"].as_array().unwrap().clone();
            if page.is_empty() {
                break;
            }
            ids.extend(page);
        }
        let mut emails = Vec::new();
        for ids in ids.chunks(500) {
            let arguments = json!({"accountId": account, "ids": ids, "properties":
                ["id", "blobId", "mailboxIds", "keywords", "receivedAt", "size", "subject"]});
            let mut page = self.call("Email/get", arguments).await;
            emails.append(page["list"].as_array_mut().unwrap());
        }
        emails
    }

    async fn folder(self, account: &str, name: &str) -> String {
        let folders = self.get("Mailbox", account).await;
        let found = folders
            .iter()
            .find(|f| f["name"] == name || f["role"] == name);
        found.unwrap_or_else(|| panic!("no folder {name}"))["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn engine(self) -> StalwartEngine {
        let key = self.env("PROVISIONING_KEY").into();
        StalwartEngine::new(&self.env("URL"), key, None).unwrap()
    }

    /// Descriptions of the keys that a mover has made.
    async fn short_keys(self) -> Vec<String> {
        let keys = self.call("x:ApiKey/get", json!({"ids": null})).await;
        keys["list"]
            .as_array()
            .unwrap()
            .iter()
            .map(|key| key["description"].as_str().unwrap().to_owned())
            .filter(|description| description.starts_with("ResellerMail move "))
            .collect()
    }

    /// Whether the server shows password hashes.
    async fn reveals(self) -> bool {
        let accounts = self.admin("x:Account/get", json!({"ids": null})).await;
        accounts.to_string().contains("$argon2")
    }

    async fn reveal(self, on: bool) {
        let on = json!({"update": {"singleton": {"includeSecrets": on}}});
        self.admin("x:SystemSettings/set", on).await;
        self.act("ReloadSettings").await;
    }

    /// The hidden address behind each name of a list.
    async fn doors(self) -> BTreeMap<String, String> {
        let all = self.door_entries().await.into_iter();
        let text = |entry: &Value, key: &str| entry[key].as_str().unwrap().to_owned();
        all.map(|entry| (text(&entry, "key"), text(&entry, "value")))
            .collect()
    }

    async fn door_entries(self) -> Vec<Value> {
        let all = self
            .admin("x:MemoryLookupKeyValue/get", json!({"ids": null}))
            .await;
        let mut all = all["list"].as_array().unwrap().clone();
        all.retain(|entry| entry["namespace"] == "doors");
        all
    }

    async fn close_door(self, name: &str) {
        let all = self.door_entries().await;
        let entry = all.iter().find(|entry| entry["key"] == name).unwrap();
        let gone = json!({"destroy": [entry["id"]]});
        self.admin("x:MemoryLookupKeyValue/set", gone).await;
    }

    async fn names_of_list(self, id: &str) -> serde_json::Map<String, Value> {
        let found = self.admin("x:MailingList/get", json!({"ids": [id]})).await;
        found["list"][0]["aliases"].as_object().unwrap().clone()
    }

    async fn act(self, action: &str) {
        let action = json!({"create": {"new": {"@type": action}}});
        self.admin("x:Action/set", action).await;
    }

    fn docker(self, command: &str) {
        let done = Command::new("docker")
            .args([command, &self.env("CONTAINER")])
            .output()
            .unwrap();
        assert!(done.status.success(), "{done:?}");
    }

    async fn ready(self) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while self.engine().health().await.is_err() {
            assert!(Instant::now() < deadline, "{self:?} does not come back");
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// Delivers over SMTP like another mail server. Returns the last answer.
    fn deliver(self, from: &str, to: &str, content: &str) -> String {
        // The server takes five connections in a second from one address, and closes the next
        // ones without a word (MtaInboundThrottle).
        std::thread::sleep(Duration::from_millis(250));
        let port: u16 = self.env("SMTP").parse().unwrap();
        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(60)))
            .unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream;
        let mut answer = || {
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.len() < 4 || &line[3..4] != "-" {
                    return line;
                }
            }
        };
        let greeting = answer();
        assert!(greeting.starts_with("220"), "no greeting: {greeting:?}");
        let commands = [
            "EHLO sender.test".to_owned(),
            format!("MAIL FROM:<{from}>"),
            format!("RCPT TO:<{to}>"),
            "DATA".into(),
            format!("{content}\r\n."),
        ];
        for command in commands {
            write!(writer, "{command}\r\n").unwrap();
            let line = answer();
            if !line.starts_with(['2', '3']) {
                return line;
            }
        }
        "250".into()
    }

    /// Whether the password opens the mailbox over IMAP.
    fn signs_in(self, user: &str, password: &str) -> bool {
        self.imap(user, password, &[])
    }

    /// Signs in and gives these commands. Whether all were accepted.
    fn imap(self, user: &str, password: &str, commands: &[String]) -> bool {
        let port: u16 = self.env("IMAPS").parse().unwrap();
        let tls = native_tls::TlsConnector::builder()
            .danger_accept_invalid_certs(true)
            .danger_accept_invalid_hostnames(true)
            .build()
            .unwrap();
        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let mut stream = BufReader::new(tls.connect("localhost", stream).unwrap());
        let mut line = String::new();
        stream.read_line(&mut line).unwrap();
        let sign_in = format!("LOGIN \"{user}\" \"{password}\"");
        [sign_in].iter().chain(commands).all(|command| {
            let command = format!("a {command}\r\n");
            stream.get_mut().write_all(command.as_bytes()).unwrap();
            loop {
                let mut line = String::new();
                stream.read_line(&mut line).unwrap();
                if line.starts_with("a ") {
                    return line.starts_with("a OK");
                }
            }
        })
    }
}

struct Mail {
    content: Vec<u8>,
    folders: Vec<String>,
    keywords: Vec<&'static str>,
    received_at: String,
}

fn mail(subject: &str, folder: &str) -> Mail {
    Mail {
        content: format!(
            "From: a@outside.test\r\nTo: b@outside.test\r\nSubject: {subject}\r\n\
             Message-ID: <{}@outside.test>\r\n\r\nHello {subject}\r\n",
            Uuid::new_v4()
        )
        .into_bytes(),
        folders: vec![folder.to_owned()],
        keywords: Vec::new(),
        received_at: "2024-02-03T04:05:06Z".into(),
    }
}

fn settings(aliases: &[&str]) -> AccountSettings {
    AccountSettings {
        display_name: Some("Test Person".into()),
        quota_bytes: 100_000 * MIB,
        aliases: aliases.iter().map(|a| (*a).to_owned()).collect(),
        mirrored: Vec::new(),
        access: AccountAccess::Blocked,
        allowed: AccountUses::ALL,
        locked: false,
        networks: Vec::new(),
        programs_only: false,
        active_sync: false,
        app_password_place: false,
    }
}

fn movers() -> StalwartMovers {
    let node = |node: Node| MoveNode {
        name: node.name().into(),
        base_url: node.env("URL"),
        move_key: node.env("KEY").into(),
        provisioning_key: node.env("PROVISIONING_KEY").into(),
        ca_certificate: None,
    };
    StalwartMovers::new(vec![node(Source), node(Target)]).unwrap()
}

/// A domain at the source with mailboxes, and its move.
struct World {
    movers: StalwartMovers,
    job: MoveJob,
    items: Vec<MoveItem>,
}

impl World {
    async fn new(mailboxes: &[&str]) -> Self {
        // A failed test leaves servers that are stopped or hold mail back, and keys.
        for node in [Source, Target] {
            node.docker("start");
            node.ready().await;
        }
        Source.act("ResumeMtaQueue").await;
        let tag = Uuid::new_v4().simple().to_string();
        let domain = format!("m{}.test", &tag[..10]);
        let engine = Source.engine();
        let domain_id = Uuid::new_v4();
        let request = CreateDomainRequest {
            name: domain.clone(),
            owner_ref: domain_id,
        };
        let created = engine.create_domain(request).await.unwrap().value;
        let mut world = Self {
            movers: movers(),
            job: MoveJob {
                move_id: Uuid::new_v4(),
                source: "source".into(),
                target: "target".into(),
                domains: vec![MoveDomain {
                    id: domain_id,
                    name: domain,
                    source: created.id,
                    target: None,
                    deleted: false,
                    catch_all: None,
                    quiet: false,
                    elsewhere: false,
                }],
            },
            items: Vec::new(),
        };
        world.movers.tidy().await.unwrap();
        for mailbox in mailboxes {
            world.add(mailbox, &[]).await;
        }
        world
    }

    async fn add(&mut self, local_part: &str, aliases: &[&str]) {
        let id = Uuid::new_v4();
        let engine = Source.engine();
        let request = CreateAccountRequest {
            domain: self.domain(Source),
            local_part: local_part.into(),
            owner_ref: id,
            password: PASSWORD.into(),
            quota_bytes: 100_000 * MIB,
        };
        let account = engine.create_account(request).await.unwrap().value;
        let open = AccountSettings {
            access: AccountAccess::Full,
            ..settings(aliases)
        };
        engine.configure_account(&account, &open).await.unwrap();
        self.items.push(MoveItem {
            id,
            domain: self.main().id,
            address: account.address,
            source_id: account.id,
            target_id: None,
            what: MoveWhat::Mailbox(settings(aliases)),
        });
    }

    /// The domain that leads.
    fn main(&self) -> &MoveDomain {
        &self.job.domains[0]
    }

    fn domain(&self, node: Node) -> DomainRef {
        self.domain_at(node, 0)
    }

    fn domain_at(&self, node: Node, index: usize) -> DomainRef {
        let domain = &self.job.domains[index];
        let id = match node {
            Source => Some(domain.source.clone()),
            Target => domain.target.clone(),
        };
        DomainRef {
            id: id.unwrap(),
            owner_ref: domain.id,
        }
    }

    fn domain_of(&self, item: &MoveItem) -> usize {
        let mut domains = self.job.domains.iter();
        domains.position(|domain| domain.id == item.domain).unwrap()
    }

    async fn open(&self) -> Box<dyn Mover> {
        self.movers.open(&self.job).await.unwrap()
    }

    fn s(&self, index: usize) -> &str {
        &self.items[index].source_id
    }

    fn t(&self, index: usize) -> &str {
        self.items[index].target_id.as_ref().unwrap()
    }

    async fn prepare(&mut self) -> Box<dyn Mover> {
        let mover = self.open().await;
        for domain in &mut self.job.domains {
            domain.target = Some(mover.prepare_domain(domain.id).await.unwrap());
        }
        for item in &mut self.items {
            assert_eq!(mover.check_item(item).await.unwrap(), None);
            item.target_id = Some(mover.prepare_item(item).await.unwrap());
        }
        mover.end().await.unwrap();
        self.open().await
    }

    async fn copy(&self, mover: &dyn Mover) {
        for item in &self.items {
            copy(mover, item).await;
        }
        for item in &self.items {
            mover.copy_rest(item).await.unwrap();
        }
    }

    async fn check(&self, mover: &dyn Mover) {
        for item in &self.items {
            let result = mover.compare(item).await.unwrap();
            assert!(result.agrees(), "{result:?}");
        }
    }

    async fn remove(self) {
        for node in [Source, Target] {
            let engine = node.engine();
            for item in &self.items {
                let id = match node {
                    Source => Some(item.source_id.clone()),
                    Target => item.target_id.clone(),
                };
                let Some(id) = id else { continue };
                match item.what {
                    MoveWhat::Mailbox(_) | MoveWhat::Shared(_) => {
                        let account = AccountRef {
                            id,
                            address: item.address.clone(),
                            ..Default::default()
                        };
                        engine
                            .delete_account(&self.domain_at(node, self.domain_of(item)), &account)
                            .await
                            .unwrap();
                    }
                    MoveWhat::Forwarder(_) => {
                        engine
                            .delete_forwarder(&EngineForwarderId(id), item.id)
                            .await
                            .unwrap();
                    }
                }
            }
            for domain in &self.job.domains {
                if let Some(domain) = engine.find_domain(&domain.name).await.unwrap() {
                    engine.delete_domain(&domain.id).await.unwrap();
                }
            }
        }
        self.movers.tidy().await.unwrap();
    }
}

async fn copy(mover: &dyn Mover, item: &MoveItem) -> CopyStep {
    let mut progress = Progress::default();
    for _ in 0..200 {
        let step = mover.copy(item, &progress).await.unwrap();
        if step.done {
            return step;
        }
        progress = step.progress;
    }
    panic!("the copy does not come to an end");
}

/// Subject, content, flags, folders and time of all messages, by hand and not by
/// the comparison under test.
async fn inventory(node: Node, account: &str) -> Vec<String> {
    let folders = node.get("Mailbox", account).await;
    let path = |id: &str| {
        let mut path = Vec::new();
        let mut id = Some(id.to_owned());
        while let Some(current) = id {
            let folder = folders.iter().find(|f| f["id"] == *current).unwrap();
            path.push(folder["name"].as_str().unwrap().to_owned());
            id = folder["parentId"].as_str().map(str::to_owned);
        }
        path
    };
    let emails = node.emails(account).await;
    let blobs: Vec<&Value> = emails.iter().map(|email| &email["blobId"]).collect();
    let mut digests = BTreeMap::new();
    for ids in blobs.chunks(100) {
        let arguments = json!({"accountId": account, "ids": ids,
            "properties": ["digest:sha-256"]});
        let result = node.call("Blob/get", arguments).await;
        for blob in result["list"].as_array().unwrap() {
            digests.insert(blob["id"].to_string(), blob["digest:sha-256"].to_string());
        }
    }
    let mut all = Vec::new();
    for email in &emails {
        let mut names: Vec<_> = email["mailboxIds"]
            .as_object()
            .unwrap()
            .keys()
            .map(|id| path(id))
            .collect();
        names.sort();
        let keywords: BTreeSet<&String> = email["keywords"]
            .as_object()
            .unwrap()
            .keys()
            .filter(|k| !k.starts_with("rmv-"))
            .collect();
        all.push(format!(
            "{} {} {} {names:?} {keywords:?} {}",
            email["subject"],
            email["size"],
            email["receivedAt"],
            digests[&email["blobId"].to_string()]
        ));
    }
    all.sort();
    all
}

fn assert_same(left: &[String], right: &[String]) {
    let only = |a: &[String], b: &[String]| -> Vec<String> {
        a.iter().filter(|line| !b.contains(line)).cloned().collect()
    };
    assert_eq!(only(left, right), only(right, left));
    assert_eq!(left.len(), right.len());
}

// Mail ----------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs two running servers; use scripts/test-move-engine.sh"]
async fn mail_arrives_exactly_once_whatever_people_do_meanwhile() {
    let mut world = World::new(&["anna"]).await;
    let a = world.s(0).to_owned();
    let inbox = Source.folder(&a, "inbox").await;
    let trash = Source.folder(&a, "trash").await;
    let mut parent = Value::Null;
    let mut folders = vec![inbox.clone(), trash.clone()];
    for name in ["Projects", "2024 / \"old\" %*", "Ünïcode 日本 📬", "INBOX"] {
        let id = Source
            .create("Mailbox", &a, json!({"name": name, "parentId": parent}))
            .await;
        parent = json!(id);
        folders.push(id);
    }
    let empty = Source
        .create(
            "Mailbox",
            &a,
            json!({"name": "Empty", "sortOrder": 7, "isSubscribed": true}),
        )
        .await;
    let mut mails: Vec<Mail> = (0..300)
        .map(|i| {
            let mut mail = mail(&format!("number {i}"), &folders[i % folders.len()]);
            mail.received_at = format!("2023-01-02T03:{:02}:{:02}Z", i / 60, i % 60);
            mail
        })
        .collect();
    mails[1].folders = vec![inbox.clone(), folders[2].clone(), folders[4].clone()];
    mails[2].keywords = vec![
        "$seen",
        "$flagged",
        "$answered",
        "$draft",
        "$forwarded",
        "label+x_1",
        "work",
    ];
    // The same message twice is two messages.
    let twice = mails[3].content.clone();
    mails[4].content = twice;
    mails[4].received_at = mails[3].received_at.clone();
    mails[4].folders = mails[3].folders.clone();
    // No subject, no ID, eight-bit rubbish, and a line without an end.
    mails[5].content = b"From: x\r\n\r\n\xff\xfe\x00 rubbish without end".to_vec();
    mails[6].content = b"Subject: \xe4\xf6\r\n\r\n".to_vec();
    let ids = Source.store(&a, &mails).await;

    let mover = world.prepare().await;
    let item = world.items[0].clone();
    // One slice, then the changes.
    let step = mover.copy(&item, &Progress::default()).await.unwrap();
    assert_eq!(step.found, 300);
    let set = |id: &String, patch: Value| {
        let (a, id) = (a.clone(), id.clone());
        async move { Source.update("Email", &a, &id, patch).await }
    };
    set(&ids[10], json!({"keywords/$seen": true})).await;
    set(&ids[2], json!({"keywords": {}})).await;
    set(&ids[11], json!({"mailboxIds": {empty.clone(): true}})).await;
    Source.destroy("Email", &a, &ids[20..30]).await;
    Source.store(&a, &[mail("late", &inbox)]).await;
    // Folders change names in a circle, change roles, move and vanish.
    Source
        .update("Mailbox", &a, &folders[2], json!({"name": "tmp"}))
        .await;
    Source
        .update("Mailbox", &a, &empty, json!({"name": "projects"}))
        .await;
    Source
        .update(
            "Mailbox",
            &a,
            &folders[2],
            json!({"name": "Empty", "role": "archive"}),
        )
        .await;
    Source
        .update("Mailbox", &a, &folders[4], json!({"parentId": null}))
        .await;
    let gone = json!({"accountId": a, "destroy": [folders[5]], "onDestroyRemoveEmails": true});
    Source.call("Mailbox/set", gone).await;

    let step = copy(&*mover, &item).await;
    assert_eq!(step.copied, step.found);
    let wanted = inventory(Source, &a).await;
    assert_same(&wanted, &inventory(Target, world.t(0)).await);
    mover.copy_rest(&item).await.unwrap();
    world.check(&*mover).await;

    // A run that changes nothing really changes nothing.
    let before = Target.emails(world.t(0)).await;
    assert!(copy(&*mover, &item).await.done);
    assert_eq!(before, Target.emails(world.t(0)).await);

    // Marks go, and nothing else. After that nothing can be copied any more.
    mover.finish_item(&item).await.unwrap();
    mover.finish_item(&item).await.unwrap();
    let after = Target.emails(world.t(0)).await;
    assert!(!json!(after).to_string().contains("rmv-"));
    assert_same(&wanted, &inventory(Target, world.t(0)).await);
    for result in [
        mover.copy(&item, &Progress::default()).await.map(drop),
        mover.copy_rest(&item).await,
        mover.prepare_item(&item).await.map(drop),
        mover.drop_item(&item).await,
    ] {
        assert!(matches!(result, Err(MailError::Conflict(_))), "{result:?}");
    }
    mover.end().await.unwrap();
    world.remove().await;
}

#[tokio::test]
#[ignore = "needs two running servers; use scripts/test-move-engine.sh"]
async fn a_copy_that_is_killed_anywhere_loses_and_doubles_nothing() {
    let mut world = World::new(&["kill"]).await;
    let a = world.s(0).to_owned();
    let inbox = Source.folder(&a, "inbox").await;
    for part in 0..6 {
        let mails: Vec<Mail> = (0..400)
            .map(|i| {
                let mut mail = mail(&format!("{part} {i}"), &inbox);
                mail.content.extend(vec![b'x'; 3000]);
                mail
            })
            .collect();
        Source.store(&a, &mails).await;
    }
    let mover = world.prepare().await;
    let item = world.items[0].clone();
    // The task ends in the middle of whatever it does, later every time.
    let mut cut = 0;
    for milliseconds in (100..).step_by(170) {
        let progress = Progress::default();
        let copying = mover.copy(&item, &progress);
        match tokio::time::timeout(Duration::from_millis(milliseconds), copying).await {
            Err(_) => cut += 1,
            Ok(step) if step.as_ref().unwrap().done => break,
            Ok(_) => {}
        }
        if cut == 4 {
            Target.docker("kill");
            Target.docker("start");
            Target.ready().await;
        }
        if cut == 7 {
            Source.docker("kill");
            Source.docker("start");
            Source.ready().await;
        }
    }
    assert!(cut >= 7, "only {cut} cuts");
    copy(&*mover, &item).await;
    let wanted = inventory(Source, &a).await;
    assert_eq!(wanted.len(), 2400);
    assert_same(&wanted, &inventory(Target, world.t(0)).await);
    mover.copy_rest(&item).await.unwrap();
    world.check(&*mover).await;
    mover.end().await.unwrap();
    world.remove().await;
}

#[tokio::test]
#[ignore = "needs two running servers; use scripts/test-move-engine.sh"]
async fn a_folder_with_others_inside_moves_deep_down() {
    let mut world = World::new(&["deep"]).await;
    let a = world.s(0).to_owned();
    let chain = async |mut parent: Value, name: &str, count: usize| {
        let mut ids = Vec::new();
        for i in 0..count {
            let folder = json!({"name": format!("{name} {i}"), "parentId": parent});
            let id = Source.create("Mailbox", &a, folder).await;
            Source
                .store(&a, &[mail(&format!("in {name} {i}"), &id)])
                .await;
            parent = json!(id);
            ids.push(id);
        }
        ids
    };
    let drafts = Source.folder(&a, "drafts").await;
    let inside = chain(json!(drafts), "inside", 4).await;
    let mover = world.prepare().await;
    let item = world.items[0].clone();
    copy(&*mover, &item).await;
    Source
        .update("Mailbox", &a, &inside[0], json!({"parentId": null}))
        .await;
    let deep = chain(Value::Null, "down", 8).await;
    Source
        .update("Mailbox", &a, &drafts, json!({"parentId": deep[7]}))
        .await;
    // Eleven levels, which only moving can make.
    let patch = json!({"parentId": drafts});
    Source.update("Mailbox", &a, &inside[2], patch).await;
    let reason = mover.check_item(&item).await.unwrap();
    assert_eq!(reason, Some("folders_too_deep"));
    let patch = json!({"parentId": null});
    Source.update("Mailbox", &a, &inside[2], patch).await;
    assert_eq!(mover.check_item(&item).await.unwrap(), None);
    copy(&*mover, &item).await;
    let wanted = inventory(Source, &a).await;
    assert_same(&wanted, &inventory(Target, world.t(0)).await);
    mover.copy_rest(&item).await.unwrap();
    world.check(&*mover).await;
    mover.end().await.unwrap();
    world.remove().await;
}

/// Numbers that are the same in every run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.0 >> 33) as usize % limit
    }
}

/// Levels above a folder, and levels from it down to the deepest one inside.
fn levels(folders: &[Value], id: &str) -> (usize, usize) {
    let of = |id: &str| folders.iter().find(|f| f["id"] == id).unwrap();
    let above = |id: &str| {
        let mut above = vec![id.to_owned()];
        while let Some(parent) = of(above.last().unwrap())["parentId"].as_str() {
            above.push(parent.to_owned());
        }
        above
    };
    let inside = folders.iter().filter_map(|folder| {
        let above = above(folder["id"].as_str().unwrap());
        Some(above.iter().position(|a| a == id)? + 1)
    });
    (above(id).len() - 1, inside.max().unwrap())
}

/// Somebody who does everything at once with a mailbox, for some seconds.
async fn work_wildly(a: String, address: String, seconds: u64) -> usize {
    let mut dice = Dice(7);
    let end = Instant::now() + Duration::from_secs(seconds);
    let mut done = 0;
    // Refusals are normal here, such as for a folder that is in use.
    let set = async |object: &str, mut arguments: Value| {
        arguments["accountId"] = json!(a);
        Source.post(None, &format!("{object}/set"), arguments).await
    };
    while Instant::now() < end {
        let emails = Source.emails(&a).await;
        let folders = Source.get("Mailbox", &a).await;
        let pick = |dice: &mut Dice, all: &[Value]| {
            all[dice.below(all.len())]["id"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        for _ in 0..10 {
            let (email, folder) = (pick(&mut dice, &emails), pick(&mut dice, &folders));
            let name = format!("folder {}", dice.below(12));
            match dice.below(10) {
                0 | 1 => {
                    let new = [mail(&format!("new {done}"), &folder)];
                    let blob = Source.upload_all(&a, &new).await.remove(0);
                    let new = json!({"blobId": blob, "mailboxIds": {folder: true}});
                    let new = json!({"accountId": a, "emails": {"n": new}});
                    Source.post(None, "Email/import", new).await;
                }
                2 => {
                    let to = address.clone();
                    let subject = format!("delivered {done}");
                    let deliver = move || Source.deliver("x@outside.test", &to, &message(&subject));
                    tokio::task::spawn_blocking(deliver).await.unwrap();
                }
                3 => drop(set("Email", json!({"destroy": [email]})).await),
                4 => drop(
                    set(
                        "Email",
                        json!({"update": {email: {"mailboxIds": {folder: true}}}}),
                    )
                    .await,
                ),
                5 => {
                    let path = format!("mailboxIds/{folder}");
                    set("Email", json!({"update": {email: {path: true}}})).await;
                }
                6 => {
                    let path = format!("keywords/k{}", dice.below(5));
                    let value = if dice.below(2) == 0 {
                        json!(true)
                    } else {
                        Value::Null
                    };
                    set("Email", json!({"update": {email: {path: value}}})).await;
                }
                7 => drop(
                    set(
                        "Mailbox",
                        json!({"create": {"n": {"name": name, "parentId": folder}}}),
                    )
                    .await,
                ),
                8 => {
                    // As they are now, because others have just been moved.
                    let folders = Source.get("Mailbox", &a).await;
                    if !folders.iter().any(|f| f["id"] == folder) {
                        continue;
                    }
                    let parent = pick(&mut dice, &folders);
                    if levels(&folders, &parent).0 + 1 + levels(&folders, &folder).1 > 10 {
                        continue;
                    }
                    let patch = json!({"name": name, "parentId": parent});
                    set("Mailbox", json!({"update": {folder: patch}})).await;
                }
                _ => {
                    let gone = json!({"destroy": [folder], "onDestroyRemoveEmails": true});
                    set("Mailbox", gone).await;
                }
            }
            done += 1;
        }
    }
    done
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs two running servers; use scripts/test-move-engine.sh"]
async fn nothing_is_lost_while_people_go_on_working() {
    let mut world = World::new(&["busy"]).await;
    let a = world.s(0).to_owned();
    let inbox = Source.folder(&a, "inbox").await;
    let mails: Vec<Mail> = (0..500)
        .map(|i| mail(&format!("old {i}"), &inbox))
        .collect();
    Source.store(&a, &mails).await;
    let mover = world.prepare().await;
    let item = world.items[0].clone();
    let working = tokio::spawn(work_wildly(a.clone(), item.address.clone(), 40));
    let mut dice = Dice(3);
    let (mut cut, mut runs, mut refused) = (0, 0, 0);
    while !working.is_finished() {
        let progress = Progress::default();
        let limit = Duration::from_millis(200 + dice.below(6000) as u64);
        match tokio::time::timeout(limit, mover.copy(&item, &progress)).await {
            Err(_) => cut += 1,
            Ok(Ok(_)) => runs += 1,
            Ok(Err(MailError::Busy)) => refused += 1,
            Ok(Err(error)) => panic!("{error:?}"),
        }
    }
    println!(
        "{} changes, {runs} runs, {cut} cut off, {refused} busy",
        working.await.unwrap()
    );
    copy(&*mover, &item).await;
    assert_same(
        &inventory(Source, &a).await,
        &inventory(Target, world.t(0)).await,
    );
    mover.copy_rest(&item).await.unwrap();
    world.check(&*mover).await;
    mover.end().await.unwrap();
    world.remove().await;
}

/// After the redirection there is no way back, so a mailbox must come to its end
/// however much arrives there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs two running servers; use scripts/test-move-engine.sh"]
async fn mail_that_goes_on_arriving_keeps_no_mailbox_closed() {
    let mut world = World::new(&["info"]).await;
    let a = world.s(0).to_owned();
    let inbox = Source.folder(&a, "inbox").await;
    let mails: Vec<Mail> = (0..3000)
        .map(|i| mail(&format!("old {i}"), &inbox))
        .collect();
    for mails in mails.chunks(500) {
        Source.store(&a, mails).await;
    }
    let mover = world.prepare().await;
    let item = world.items[0].clone();
    world.copy(&*mover).await;
    world.check(&*mover).await;
    let wanted = inventory(Source, &a).await;
    mover.switch_target(world.main().id, true).await.unwrap();
    mover.redirect(world.main().id, false).await.unwrap();

    let t = world.t(0).to_owned();
    let inbox = Target.folder(&t, "inbox").await;
    let blobs = Target.upload_all(&t, &[mail("arrives", &inbox)]).await;
    let stop = Arc::new(AtomicBool::new(false));
    // As much for this small mailbox as a letter every few seconds for a large one.
    let mut arriving = tokio::task::JoinSet::new();
    for _ in 0..3 {
        let (stop, t, inbox, blob) = (stop.clone(), t.clone(), inbox.clone(), blobs[0].clone());
        arriving.spawn(async move {
            let mut count = 0;
            while !stop.load(Ordering::SeqCst) {
                let new = json!({"blobId": blob, "mailboxIds": {inbox.clone(): true}});
                let new = json!({"accountId": t, "emails": {"n": new}});
                Target.call("Email/import", new).await;
                count += 1;
            }
            count
        });
    }
    let begun = Instant::now();
    let last_round = async {
        let mut progress = Progress::default();
        loop {
            let step = mover.copy(&item, &progress).await.unwrap();
            if step.done {
                break;
            }
            progress = step.progress;
        }
        mover.copy_rest(&item).await.unwrap();
        let compared = loop {
            match mover.compare(&item).await {
                Err(MailError::Busy) => tokio::time::sleep(Duration::from_millis(100)).await,
                result => break result.unwrap(),
            }
        };
        assert!(compared.agrees(), "{compared:?}");
        while let Err(error) = mover.finish_item(&item).await {
            assert_eq!(error, MailError::Busy);
        }
    };
    let ended = tokio::time::timeout(Duration::from_secs(60), last_round).await;
    stop.store(true, Ordering::SeqCst);
    let arrived: usize = arriving.join_all().await.into_iter().sum();
    println!("{arrived} arrived in {:?}", begun.elapsed());
    ended.expect("the mailbox stays closed as long as mail arrives");

    let found = inventory(Target, &t).await;
    let (new, old): (Vec<_>, Vec<_>) = found.into_iter().partition(|line| line.contains("arrives"));
    assert_same(&wanted, &old);
    assert_eq!(new.len(), arrived);
    assert!(!json!(Target.emails(&t).await).to_string().contains("rmv-"));
    mover.end().await.unwrap();
    give_up(world).await;
}

/// A filter of the owner makes a folder for mail that arrives after the redirection.
#[tokio::test]
#[ignore = "needs two running servers; use scripts/test-move-engine.sh"]
async fn a_folder_that_a_filter_makes_later_is_no_difference() {
    let mut world = World::new(&["lists"]).await;
    let a = world.s(0).to_owned();
    let script = "require [\"fileinto\", \"mailbox\"];\r\n\
                  fileinto :create \"Lists/News\";\r\n";
    let blob = Source.upload(&a, script.into()).await;
    let script = json!({"name": "lists", "blobId": blob});
    let script = Source.create("SieveScript", &a, script).await;
    let activate = json!({"accountId": a, "onSuccessActivateScript": script});
    Source.call("SieveScript/set", activate).await;
    let mover = world.prepare().await;
    let item = world.items[0].clone();
    world.copy(&*mover).await;
    world.check(&*mover).await;
    mover.switch_target(world.main().id, true).await.unwrap();
    mover.redirect(world.main().id, false).await.unwrap();
    Source.deliver("x@outside.test", &item.address, &message("news"));
    eventually("passing on", || async {
        has(Target, world.t(0), "news").await == 1
    })
    .await;
    world.copy(&*mover).await;
    world.check(&*mover).await;
    let news = Target.folder(world.t(0), "News").await;
    let emails = Target.emails(world.t(0)).await;
    assert_eq!(emails[0]["mailboxIds"], json!({news: true}));
    // The filter makes the folder first. Nobody may take it away before its mail
    // is in it.
    let more = json!({"name": "More"});
    Target.create("Mailbox", world.t(0), more).await;
    world.copy(&*mover).await;
    world.check(&*mover).await;
    Target.folder(world.t(0), "More").await;
    mover.end().await.unwrap();
    give_up(world).await;
}

/// Removes everything of a move that was redirected.
async fn give_up(world: World) {
    let known = Source
        .admin("x:MemoryLookupKeyValue/get", json!({"ids": null}))
        .await;
    let entry = known["list"].as_array().unwrap().iter();
    let ids: Vec<&Value> = entry
        .filter(|entry| entry["key"] == *world.main().name)
        .map(|entry| &entry["id"])
        .collect();
    let gone = json!({"destroy": ids});
    Source.admin("x:MemoryLookupKeyValue/set", gone).await;
    Source.act("ReloadLookupStores").await;
    world.remove().await;
}

#[tokio::test]
#[ignore = "needs two running servers; use scripts/test-move-engine.sh"]
async fn a_full_mailbox_is_an_error_that_can_be_repeated() {
    let mut world = World::new(&["full"]).await;
    let a = world.s(0).to_owned();
    let inbox = Source.folder(&a, "inbox").await;
    let big = |size: usize| {
        let mut mail = mail("big", &inbox);
        let line = [b'y'; 75]
            .iter()
            .chain(b"\r\n")
            .copied()
            .collect::<Vec<u8>>();
        mail.content.extend(line.iter().cycle().take(size));
        mail
    };
    for size in [95, 30, 1] {
        Source.store(&a, &[big(size * MIB as usize)]).await;
    }
    let mover = world.prepare().await;
    let item = world.items[0].clone();
    let limit = |bytes: u64| {
        let account = world.t(0).to_owned();
        async move {
            let patch = json!({"update": {account: {"quotas": {"maxDiskQuota": bytes}}}});
            let done = Target.admin("x:Account/set", patch).await;
            assert!(done.get("notUpdated").is_none(), "{done}");
        }
    };
    limit(20 * MIB).await;
    let refused = mover.copy(&item, &Progress::default()).await;
    assert!(
        matches!(refused, Err(MailError::Unavailable(_))),
        "{refused:?}"
    );
    limit(0).await;
    copy(&*mover, &item).await;
    assert_same(
        &inventory(Source, &a).await,
        &inventory(Target, world.t(0)).await,
    );
    mover.copy_rest(&item).await.unwrap();
    world.check(&*mover).await;
    mover.end().await.unwrap();
    world.remove().await;
}

#[tokio::test]
#[ignore = "needs two running servers; use scripts/test-move-engine.sh"]
async fn a_message_that_the_target_refuses_is_named() {
    let mut world = World::new(&["odd"]).await;
    let a = world.s(0).to_owned();
    let append = |text: &str| format!("APPEND INBOX {{{}+}}\r\n{text}", text.len());
    let odd = [
        append("X-Odd: only an unknown header\r\n\r\nText"),
        append("Subject: last\r\n\r\nText"),
    ];
    assert!(Source.imap(&world.items[0].address, PASSWORD, &odd));
    let emails = Source.emails(&a).await;
    assert_eq!(emails.len(), 2);
    let mover = world.prepare().await;
    let item = world.items[0].clone();
    let refused = mover.copy(&item, &Progress::default()).await;
    let Err(MailError::InvalidInput { message, .. }) = refused else {
        panic!("{refused:?}")
    };
    println!("{message}");
    assert!(
        emails
            .iter()
            .any(|e| message.contains(e["id"].as_str().unwrap()))
    );
    // All others are there.
    assert_eq!(has(Target, world.t(0), "last").await, 1);
    mover.end().await.unwrap();
    world.remove().await;
}

// The comparison --------------------------------------------------------------

/// After a case has damaged the target: the comparison finds it, and copying once
/// more repairs it.
async fn is_found_and_repaired(mover: &dyn Mover, item: &MoveItem, what: &str) {
    let result = mover.compare(item).await.unwrap();
    assert!(!result.agrees(), "not found: {what}");
    println!("{what}: {result:?}");
    copy(mover, item).await;
    mover.copy_rest(item).await.unwrap();
    let result = mover.compare(item).await.unwrap();
    assert!(result.agrees(), "not repaired: {what} {result:?}");
}

#[tokio::test]
#[ignore = "needs two running servers; use scripts/test-move-engine.sh"]
async fn every_difference_of_mail_is_found() {
    let mut world = World::new(&["cmp", "friend"]).await;
    let a = world.s(0).to_owned();
    let friend = world.s(1).to_owned();
    fill(Source, &a, &friend).await;
    let mover = world.prepare().await;
    world.copy(&*mover).await;
    world.check(&*mover).await;
    let item = world.items[0].clone();
    let t = world.t(0).to_owned();
    let emails = Target.emails(&t).await;
    let id = |index: usize| emails[index]["id"].as_str().unwrap().to_owned();
    Target.destroy("Email", &t, &[id(0)]).await;
    is_found_and_repaired(&*mover, &item, "a missing message").await;
    for (what, patch) in [
        ("a flag less", json!({"keywords/$seen": null})),
        ("a flag more", json!({"keywords/$flagged": true})),
    ] {
        for email in Target.emails(&t).await {
            let seen = email["keywords"].get("$seen").is_some();
            if seen == (what == "a flag less") {
                let id = email["id"].as_str().unwrap();
                Target.update("Email", &t, id, patch.clone()).await;
                break;
            }
        }
        is_found_and_repaired(&*mover, &item, what).await;
    }
    let sent = Target.folder(&t, "sent").await;
    let one = Target.emails(&t).await[1]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    Target
        .update(
            "Email",
            &t,
            &one,
            json!({format!("mailboxIds/{sent}"): true}),
        )
        .await;
    is_found_and_repaired(&*mover, &item, "a folder more").await;
    let marks = |email: &Value| {
        let keywords = email["keywords"].as_object().unwrap();
        keywords
            .keys()
            .find(|k| k.starts_with("rmv-"))
            .unwrap()
            .clone()
    };
    // Another content, time or size under the mark of a message.
    for what in ["size", "letter", "time"] {
        let old = Target.emails(&t).await.remove(0);
        let mark = marks(&old);
        let account = json!({"accountId": t, "destroy": [old["id"]]});
        Target.call("Email/set", account).await;
        let folder = old["mailboxIds"]
            .as_object()
            .unwrap()
            .keys()
            .next()
            .unwrap()
            .clone();
        let mut new = mail("changed", &folder);
        let original = Source.emails(&a).await;
        let original = original
            .iter()
            .find(|e| e["subject"] == old["subject"])
            .unwrap();
        if what != "size" {
            new.content = download(Source, &a, original["blobId"].as_str().unwrap()).await;
        }
        if what == "letter" {
            // As long and as old as the original.
            let last = new.content.len() - 3;
            new.content[last] ^= 1;
        }
        if what == "time" {
            new.received_at = "2001-01-01T01:01:01Z".into();
        }
        let id = Target.store(&t, &[new]).await.remove(0);
        let mut keywords = old["keywords"].clone();
        keywords[mark] = json!(true);
        Target
            .update(
                "Email",
                &t,
                &id,
                json!({"keywords": keywords, "mailboxIds": old["mailboxIds"]}),
            )
            .await;
        is_found_and_repaired(&*mover, &item, &format!("another {what}")).await;
    }
    // A second copy, with and without the mark.
    for marked in [true, false] {
        let old = Target.emails(&t).await.remove(2);
        let content = download(Target, &t, old["blobId"].as_str().unwrap()).await;
        let folder = old["mailboxIds"]
            .as_object()
            .unwrap()
            .keys()
            .next()
            .unwrap()
            .clone();
        let mut double = mail("", &folder);
        double.content = content;
        double.received_at = old["receivedAt"].as_str().unwrap().into();
        let id = Target.store(&t, &[double]).await.remove(0);
        if marked {
            Target
                .update("Email", &t, &id, json!({"keywords": old["keywords"]}))
                .await;
            is_found_and_repaired(&*mover, &item, "a double").await;
        } else {
            let result = mover.compare(&item).await.unwrap();
            assert_eq!(result.extra, 1, "{result:?}");
            Target.destroy("Email", &t, &[id]).await;
        }
    }
    // Mail of the target itself is no difference, and no copy ever touches it.
    let inbox = Target.folder(&t, "inbox").await;
    let own = Target.store(&t, &[mail("own", &inbox)]).await.remove(0);
    copy(&*mover, &item).await;
    world.check(&*mover).await;
    assert!(Target.emails(&t).await.iter().any(|e| e["id"] == *own));

    // Deleted at the source after the copy.
    let last = Source.emails(&a).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    Source.destroy("Email", &a, &[last]).await;
    let result = mover.compare(&item).await.unwrap();
    assert_eq!(result.extra, 1, "{result:?}");
    is_found_and_repaired(&*mover, &item, "deleted at the source").await;

    Target.create("Mailbox", &t, json!({"name": "More"})).await;
    is_found_and_repaired(&*mover, &item, "a folder that is not at the source").await;
    for patch in [
        json!({"name": "Other"}),
        json!({"sortOrder": 99}),
        json!({"isSubscribed": false, "sortOrder": 3}),
        json!({"role": null}),
        json!({"shareWith": null}),
    ] {
        let id = Target.folder(&t, "Shared folder").await;
        Target.update("Mailbox", &t, &id, patch.clone()).await;
        is_found_and_repaired(&*mover, &item, &format!("folder {patch}")).await;
    }

    mover.end().await.unwrap();
    world.remove().await;
}

#[tokio::test]
#[ignore = "needs two running servers; use scripts/test-move-engine.sh"]
async fn every_difference_of_everything_else_is_found() {
    let mut world = World::new(&["cmp", "friend"]).await;
    let (a, friend) = (world.s(0).to_owned(), world.s(1).to_owned());
    fill(Source, &a, &friend).await;
    let mover = world.prepare().await;
    world.copy(&*mover).await;
    world.check(&*mover).await;
    let item = world.items[0].clone();
    let t = world.t(0).to_owned();
    for (object, patches) in [
        (
            "AddressBook",
            vec![
                json!({"name": "Other"}),
                json!({"description": "x"}),
                json!({"shareWith": null}),
            ],
        ),
        (
            "Calendar",
            vec![
                json!({"name": "Other"}),
                json!({"color": "#ff0000"}),
                json!({"shareWith": null}),
            ],
        ),
        (
            "ContactCard",
            vec![json!({"name": {"full": "Other"}}), json!({"media": null})],
        ),
        (
            "CalendarEvent",
            vec![
                json!({"title": "Other"}),
                json!({"start": "2030-01-01T00:00:00"}),
            ],
        ),
        (
            "FileNode",
            vec![json!({"name": "other"}), json!({"shareWith": null})],
        ),
        (
            "Identity",
            vec![json!({"textSignature": "Other"}), json!({"name": "Other"})],
        ),
        (
            "x:MailRule",
            vec![json!({"position": 9}), json!({"isEnabled": false})],
        ),
        ("x:BlockedSender", vec![]),
        ("x:SafeSender", vec![]),
    ] {
        for patch in patches {
            let all = Target.get(object, &t).await;
            let key = patch.as_object().unwrap().keys().next().unwrap().clone();
            let first = all
                .iter()
                .find(|o| !o[&key].is_null() || key == "description")
                .unwrap();
            let first = first["id"].as_str().unwrap();
            damage(&t, object, json!({"update": {first: patch}})).await;
            is_found_and_repaired(&*mover, &item, &format!("{object} {patch}")).await;
        }
        let all = Target.get(object, &t).await;
        // The last one: nothing is inside it.
        let id = all.last().unwrap()["id"].clone();
        let arguments = match object {
            "AddressBook" | "Calendar" => {
                json!({"destroy": [id], "onDestroyRemoveContents": true, "onDestroyRemoveEvents": true})
            }
            _ => json!({"destroy": [id]}),
        };
        damage(&t, object, arguments).await;
        is_found_and_repaired(&*mover, &item, &format!("a missing {object}")).await;
    }
    let other = Target.upload(&t, b"keep; # other\r\n".to_vec()).await;
    let scripts = Target.get("SieveScript", &t).await;
    let one = scripts.iter().find(|s| s["name"] == "one").unwrap();
    let id = one["id"].as_str().unwrap();
    let patch = json!({"update": {id: {"blobId": other}}});
    damage(&t, "SieveScript", patch).await;
    is_found_and_repaired(&*mover, &item, "another content of a script").await;
    let scripts = Target.get("SieveScript", &t).await;
    let one = scripts.iter().find(|s| s["name"] == "one").unwrap();
    damage(&t, "SieveScript", json!({"destroy": [one["id"]]})).await;
    is_found_and_repaired(&*mover, &item, "a missing script").await;
    let id = Target
        .get("SieveScript", &t)
        .await
        .into_iter()
        .find(|s| s["name"] == "one")
        .unwrap()["id"]
        .clone();
    damage(&t, "SieveScript", json!({"onSuccessActivateScript": id})).await;
    is_found_and_repaired(&*mover, &item, "another active script").await;
    damage(
        &t,
        "VacationResponse",
        json!({"update": {"singleton": {"textBody": "Other"}}}),
    )
    .await;
    is_found_and_repaired(&*mover, &item, "the holiday reply").await;
    damage(
        &t,
        "x:CalendarSettings",
        json!({"update": {"singleton": {"workingHours": {"enable": true, "timeZone": "Asia/Tokyo"}}}}),
    )
    .await;
    is_found_and_repaired(&*mover, &item, "working hours").await;
    mover.end().await.unwrap();
    world.remove().await;
}

/// The key of the mover may not change everything.
async fn damage(account: &str, object: &str, mut arguments: Value) {
    arguments["accountId"] = json!(account);
    let method = format!("{object}/set");
    let result = Target.admin(&method, arguments).await;
    for refused in ["notCreated", "notUpdated", "notDestroyed", "type"] {
        let error = result.get(refused);
        assert!(error.is_none(), "{method}: {refused} {error:?}");
    }
}

async fn download(node: Node, account: &str, blob: &str) -> Vec<u8> {
    let http = http();
    let url = format!("{}/jmap/download/{account}/{blob}/x", node.env("URL"));
    let response = http
        .get(url)
        .bearer_auth(node.env("KEY"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    response.bytes().await.unwrap().to_vec()
}

/// Something of everything.
async fn fill(node: Node, a: &str, friend: &str) {
    let share = |rights: &[&str]| {
        let rights: Value = rights
            .iter()
            .map(|r| ((*r).to_owned(), json!(true)))
            .collect::<serde_json::Map<_, _>>()
            .into();
        json!({friend: rights})
    };
    let inbox = node.folder(a, "inbox").await;
    let shared = node
        .create(
            "Mailbox",
            a,
            json!({"name": "Shared folder", "role": "archive", "sortOrder": 3,
            "isSubscribed": true, "shareWith": share(&["mayReadItems", "mayAddItems"])}),
        )
        .await;
    let mut mails: Vec<Mail> = (0..12)
        .map(|i| {
            mail(
                &format!("filled {i}"),
                if i % 2 == 0 { &inbox } else { &shared },
            )
        })
        .collect();
    for mail in &mut mails[..6] {
        mail.keywords = vec!["$seen"];
    }
    node.store(a, &mails).await;

    let photo = node.upload(a, vec![137, 80, 78, 71, 1, 2, 3]).await;
    let mut books = Vec::new();
    node.get("AddressBook", a).await;
    for (name, sort) in [("Friends", 1), ("Friends", 1), ("Work", 2)] {
        books.push(
            node.create("AddressBook", a, json!({"name": name, "sortOrder": sort}))
                .await,
        );
    }
    node.update(
        "AddressBook",
        a,
        &books[0],
        json!({"shareWith": share(&["mayRead"])}),
    )
    .await;
    for i in 0..3 {
        let card = json!({"@type": "Card", "version": "1.0", "kind": "individual",
            "name": {"full": format!("Person {i}")},
            "emails": {"e": {"address": format!("p{i}@outside.test")}},
            "media": {"m": {"@type": "Media", "kind": "photo", "mediaType": "image/png", "blobId": photo}},
            "addressBookIds": {books[i].clone(): true, books[2].clone(): true}});
        node.create("ContactCard", a, card).await;
    }
    let set = json!({"accountId": a, "onSuccessSetIsDefault": books[2]});
    node.call("AddressBook/set", set).await;

    node.get("Calendar", a).await;
    let calendar = node
        .create(
            "Calendar",
            a,
            json!({"name": "Shifts", "color": "#00ff00", "timeZone": "Europe/Berlin"}),
        )
        .await;
    node.update(
        "Calendar",
        a,
        &calendar,
        json!({"shareWith": share(&["mayReadFreeBusy", "mayReadItems"])}),
    )
    .await;
    for i in 0..3 {
        let event = json!({"@type": "Event", "calendarIds": {calendar.clone(): true},
            "title": format!("Event {i}"), "start": "2031-05-06T07:08:09", "timeZone": "Europe/Berlin",
            "duration": "PT1H", "recurrenceRule": {"@type": "RecurrenceRule", "frequency": "weekly", "count": 5},
            "recurrenceOverrides": {"2031-05-13T07:08:09": {"title": "moved"}},
            "alerts": {"a": {"@type": "Alert", "trigger": {"@type": "OffsetTrigger", "offset": "-PT15M"}, "action": "email"}},
            "keywords": {"k": true}});
        let arguments =
            json!({"accountId": a, "sendSchedulingMessages": false, "create": {"new": event}});
        node.call("CalendarEvent/set", arguments).await;
    }

    let mut parent = Value::Null;
    for name in ["Documents ä", "Deep"] {
        parent = json!(
            node.create(
                "FileNode",
                a,
                json!({"@type": "Directory", "name": name, "parentId": parent})
            )
            .await
        );
    }
    let blob = node.upload(a, b"content of a file".to_vec()).await;
    node.create("FileNode", a, json!({"@type": "File", "name": "a.txt", "parentId": parent, "blobId": blob, "mediaType": "text/plain", "executable": true})).await;
    node.create("FileNode", a, json!({"@type": "File", "name": "b.bin", "blobId": blob, "mediaType": "application/octet-stream"})).await;
    let top = node.get("FileNode", a).await;
    let top = top.iter().find(|f| f["name"] == "Documents ä").unwrap();
    let rights = json!({"shareWith": share(&["mayRead"])});
    node.update("FileNode", a, top["id"].as_str().unwrap(), rights)
        .await;

    let own = node.get("Identity", a).await;
    let email = own[0]["email"].clone();
    node.update(
        "Identity",
        a,
        own[0]["id"].as_str().unwrap(),
        json!({"textSignature": "Greetings", "htmlSignature": "<b>Greetings</b>"}),
    )
    .await;
    node.create("Identity", a, json!({"name": "Second", "email": email, "replyTo": [{"name": "R", "email": "r@outside.test"}]})).await;

    for (object, address) in [
        ("x:BlockedSender", "bad@outside.test"),
        ("x:SafeSender", "good@outside.test"),
    ] {
        node.create(object, a, json!({"address": address})).await;
    }
    for name in ["first", "second"] {
        let rule = json!({"name": name, "isEnabled": true, "position": 1,
            "conditions": {"matchAll": {"0": {"@type": "Subject", "operator": "contains", "values": {name: true}}}},
            "actions": {"moveTo": {shared.clone(): true}}});
        node.create("x:MailRule", a, rule).await;
    }
    let vacation = json!({"accountId": a, "update": {"singleton": {"isEnabled": true, "subject": "Away", "textBody": "Back soon"}}});
    node.call("VacationResponse/set", vacation).await;
    let mut script = String::new();
    for name in ["one", "two"] {
        let text = format!(
            "require [\"fileinto\", \"mailboxid\"];\r\nif header :is \"X-S\" \"{name}\" {{ fileinto :mailboxid \"{shared}\" \"Shared folder\"; }}\r\n"
        );
        let blob = node.upload(a, text.into_bytes()).await;
        script = node
            .create("SieveScript", a, json!({"name": name, "blobId": blob}))
            .await;
    }
    let activate = json!({"accountId": a, "onSuccessActivateScript": script});
    node.call("SieveScript/set", activate).await;
    let hours = json!({"workingHours": {"timeZone": "Europe/Berlin"}});
    node.update("x:CalendarSettings", a, "singleton", hours)
        .await;
}

// The whole way ---------------------------------------------------------------

async fn eventually<F: Future<Output = bool>>(what: &str, mut check: impl FnMut() -> F) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !check().await {
        assert!(Instant::now() < deadline, "{what} does not happen");
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn signing_keys(node: Node, domain: &EngineDomainId) -> Vec<String> {
    let all = node
        .admin("x:DkimSignature/get", json!({"ids": null}))
        .await;
    let mut keys: Vec<String> = all["list"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|key| key["domainId"] == domain.0)
        .map(|key| format!("{} {} {}", key["@type"], key["selector"], key["publicKey"]))
        .collect();
    keys.sort();
    keys
}

fn message(subject: &str) -> String {
    format!(
        "From: someone@outside.test\r\nTo: you@example.test\r\nSubject: {subject}\r\n\
         Message-ID: <{}@outside.test>\r\n\r\nHello",
        Uuid::new_v4()
    )
}

async fn has(node: Node, account: &str, subject: &str) -> usize {
    let emails = node.emails(account).await;
    emails.iter().filter(|e| e["subject"] == subject).count()
}

/// Programs leave things out that the server adds to everything that is made by JMAP.
#[tokio::test]
#[ignore = "needs two running servers; use scripts/test-move-engine.sh"]
async fn what_came_by_caldav_and_carddav_moves_too() {
    let mut world = World::new(&["anna"]).await;
    let anna = world.items[0].address.clone();
    let event = |id: &str, more: &str| {
        format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//test//EN\r\nBEGIN:VEVENT\r\n\
             UID:{id}\r\n{more}DTSTART:20310105T100000Z\r\nDTEND:20310105T110000Z\r\n\
             SUMMARY:{id}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        )
    };
    let card = |id: &str, more: &str| {
        format!("BEGIN:VCARD\r\nVERSION:3.0\r\nUID:{id}\r\n{more}FN:{id}\r\nEND:VCARD\r\n")
    };
    let stamp = "DTSTAMP:20261229T000000Z\r\n";
    let made = format!("{stamp}CREATED:20200101T000000Z\r\n");
    let weekly = format!("{stamp}RRULE:FREQ=WEEKLY;COUNT=4\r\n");
    let address = "N:Doe;Jane;M;Dr;\r\nADR;TYPE=HOME:;;Street 1;Town;;123;India\r\n";
    let all = [
        ("cal", "one.ics", "text/calendar", event("one", stamp)),
        ("cal", "two.ics", "text/calendar", event("two", "")),
        ("cal", "three.ics", "text/calendar", event("three", &made)),
        ("cal", "four.ics", "text/calendar", event("four", &weekly)),
        ("card", "one.vcf", "text/vcard", card("one", address)),
        ("card", "two.vcf", "text/vcard", card("two", "")),
        (
            "card",
            "three.vcf",
            "text/vcard",
            card("three", "N:Bert;;;;\r\n"),
        ),
    ];
    for (kind, name, content, text) in all {
        let url = format!("{}/dav/{kind}/{anna}/default/{name}", Source.env("URL"));
        let put = http().put(url).basic_auth(&anna, Some(PASSWORD));
        let answer = put.header("Content-Type", content).body(text).send().await;
        assert_eq!(answer.unwrap().status(), 201, "{name}");
    }
    let mover = world.prepare().await;
    world.copy(&*mover).await;
    world.check(&*mover).await;
    assert_eq!(Target.get("CalendarEvent", world.t(0)).await.len(), 4);
    assert_eq!(Target.get("ContactCard", world.t(0)).await.len(), 3);
    mover.end().await.unwrap();
    world.remove().await;
}

#[tokio::test]
#[ignore = "needs two running servers; use scripts/test-move-engine.sh"]
async fn a_domain_moves_with_everything() {
    // Somebody else at the target, whose numbers must never be mixed up.
    let mut other = World::new(&["stranger", "stranger2", "stranger3"]).await;
    other.prepare().await.end().await.unwrap();
    let strange = Target.folder(other.t(0), "inbox").await;
    Target.store(other.t(0), &[mail("strange", &strange)]).await;
    let strangers = Target.admin("x:Account/get", json!({"ids": null})).await;

    let mut world = World::new(&["anna"]).await;
    world.add("ben", &["info", "sales"]).await;
    let domain = world.main().name.clone();
    let (anna, ben) = (
        world.items[0].address.clone(),
        world.items[1].address.clone(),
    );
    let forwarder = Uuid::new_v4();
    let request = ForwarderRequest {
        domain: world.domain(Source),
        local_part: "team".into(),
        owner_ref: forwarder,
        list: None,
        destinations: vec![anna.clone(), "x@outside.test".into()],
        mirrored: Vec::new(),
    };
    let created = Source
        .engine()
        .provide_forwarder(request.clone())
        .await
        .unwrap();
    world.items.push(MoveItem {
        id: forwarder,
        domain: world.main().id,
        address: format!("team@{domain}"),
        source_id: created.0,
        target_id: None,
        what: MoveWhat::Forwarder(MoveForwarder {
            destinations: request.destinations,
            ..MoveForwarder::default()
        }),
    });
    // Cara has not set up two-step sign-in in time.
    world.add("cara", &[]).await;
    let cara = world.items[3].address.clone();
    let locked = AccountSettings {
        locked: true,
        ..settings(&[])
    };
    let at_source = AccountRef {
        id: world.s(3).into(),
        address: cara.clone(),
        ..Default::default()
    };
    let source = Source.engine();
    let state = source.configure_account(&at_source, &locked).await;
    assert!(state.unwrap().locked);
    world.items[3].what = MoveWhat::Mailbox(locked.clone());
    eventually("making signing keys", || async {
        signing_keys(Source, &world.main().source).await.len() == 2
    })
    .await;
    let a = world.s(0).to_owned();
    let b = world.s(1).to_owned();
    fill(Source, &a, &b).await;
    let anna_signs_in = (anna.as_str(), PASSWORD);
    let masked = Source
        .post(
            Some(anna_signs_in),
            "x:MaskedEmail/set",
            json!({"accountId": a, "create": {"new": {"emailPrefix": "shop"}}}),
        )
        .await["created"]["new"]["email"]
        .as_str()
        .unwrap()
        .to_owned();
    // Ben encrypts everything that arrives.
    let certificate = certificate();
    let key = json!({"description": "mine", "key": certificate});
    let key = Source.create("x:PublicKey", &b, key).await;
    let on = json!({"encryptionAtRest": {"@type": "Enabled", "publicKey": key,
        "encryptOnAppend": true}});
    Source
        .update("x:AccountSettings", &b, "singleton", on)
        .await;
    assert_eq!(
        Source.deliver("x@outside.test", &ben, &message("secret")),
        "250"
    );
    eventually("delivery", || async {
        has(Source, &b, "secret").await == 1
    })
    .await;

    // And he has a second factor.
    let factor = "otpauth://totp/Mail:ben?secret=JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP&issuer=Mail";
    let patch = json!({"update": {&b: {"credentials/0/otpUrl": factor}}});
    let done = Source.admin("x:Account/set", patch).await;
    assert!(done.get("notUpdated").is_none(), "{done}");

    let mover = world.prepare().await;
    world.copy(&*mover).await;
    world.check(&*mover).await;
    let target_domain = world.main().target.clone().unwrap();
    assert_eq!(
        signing_keys(Source, &world.main().source).await,
        signing_keys(Target, &target_domain).await
    );
    assert!(!Target.signs_in(&anna, PASSWORD), "the target is closed");

    // Later changes of the settings: an alias goes from Ben to Anna.
    let (
        AccountSettings {
            aliases: from_ben, ..
        },
        AccountSettings {
            aliases: to_anna, ..
        },
    ) = (settings(&["info"]), settings(&["sales"]));
    for (index, aliases) in [(1, from_ben), (0, to_anna)] {
        let account = AccountRef {
            id: world.s(index).into(),
            address: world.items[index].address.clone(),
            ..Default::default()
        };
        let wanted = AccountSettings {
            aliases,
            mirrored: Vec::new(),
            ..settings(&[])
        };
        Source
            .engine()
            .configure_account(&account, &wanted)
            .await
            .unwrap();
        world.items[index].what = MoveWhat::Mailbox(wanted);
    }
    // Closing changed the password of nobody, but Anna did before.
    let account = AccountRef {
        id: a.clone(),
        address: anna.clone(),
        ..Default::default()
    };
    let new_password = "moving-Staple-Correct-97";
    Source
        .engine()
        .set_password(&account, &new_password.into(), TwoStep::Keep)
        .await
        .unwrap();

    // What only holds after the redirection is refused before it.
    let item = world.items[0].clone();
    for refused in [
        mover.clean_item(&item).await,
        mover.clean_source().await,
        mover.redirect(world.main().id, false).await,
        mover.leave_source().await,
    ] {
        assert!(
            matches!(refused, Err(MailError::Conflict(_))),
            "{refused:?}"
        );
    }
    assert!(matches!(mover.settled().await, Err(MailError::Conflict(_))));

    // The last round. Something arrives until the end, and while the target is
    // away the source keeps it.
    for item in &world.items {
        mover.silence(item, true).await.unwrap();
        assert_eq!(
            mover.prepare_item(item).await.unwrap(),
            *item.target_id.as_ref().unwrap()
        );
    }
    assert!(alarms_are_off(Source, &a).await);
    mover.silence(&item, false).await.unwrap();
    assert!(!alarms_are_off(Source, &a).await);
    mover.silence(&item, true).await.unwrap();
    assert_eq!(
        Source.deliver("x@outside.test", &masked, &message("masked")),
        "250"
    );
    eventually("delivery", || async {
        has(Source, &a, "masked").await == 1
    })
    .await;
    world.copy(&*mover).await;
    world.check(&*mover).await;
    mover.switch_target(world.main().id, true).await.unwrap();
    mover.redirect(world.main().id, false).await.unwrap();
    mover.redirect(world.main().id, false).await.unwrap();
    mover.leave_source().await.unwrap();
    mover.leave_source().await.unwrap();
    eventually("settling", || async { mover.settled().await.unwrap() }).await;
    assert_eq!(
        Source.deliver("x@outside.test", &anna, &message("passed on")),
        "250"
    );
    eventually("passing on", || async {
        has(Target, world.t(0), "passed on").await == 1
    })
    .await;
    assert_eq!(has(Source, &a, "passed on").await, 0);
    world.copy(&*mover).await;
    world.check(&*mover).await;
    let refused = mover.drop_target().await;
    assert!(
        matches!(refused, Err(MailError::Conflict(_))),
        "{refused:?}"
    );
    let wanted = inventory(Source, &a).await;
    for item in &world.items {
        mover.finish_item(item).await.unwrap();
        mover.finish_item(item).await.unwrap();
        assert!(mover.compare(item).await.is_err() || item.id == forwarder);
    }
    assert!(!alarms_are_off(Target, world.t(0)).await);

    // The platform opens the mailboxes. Everything works as before.
    for index in 0..2 {
        let account = AccountRef {
            id: world.t(index).into(),
            address: world.items[index].address.clone(),
            ..Default::default()
        };
        let MoveWhat::Mailbox(settings) = &world.items[index].what else {
            panic!()
        };
        let open = AccountSettings {
            access: AccountAccess::Full,
            ..settings.clone()
        };
        let state = Target
            .engine()
            .configure_account(&account, &open)
            .await
            .unwrap();
        assert!(state.changed);
        let state = Target
            .engine()
            .configure_account(&account, &open)
            .await
            .unwrap();
        assert!(!state.changed, "masked addresses are no change");
        assert_eq!(state.two_step, index == 1);
    }
    // The lock comes along, it is not made again there.
    let account = AccountRef {
        id: world.t(3).into(),
        address: cara.clone(),
        ..Default::default()
    };
    let open = AccountSettings {
        access: AccountAccess::Full,
        ..locked
    };
    let there = Target.admin("x:Account/get", json!({"ids": [&account.id]}));
    let password = there.await["list"][0]["credentials"]["0"].clone();
    assert_eq!(password["expiresAt"], "2001-01-01T00:00:00Z");
    assert!(password["otpUrl"].is_string());
    let state = Target.engine().configure_account(&account, &open).await;
    assert!(state.unwrap().locked);
    assert!(!Target.signs_in(&cara, PASSWORD));
    assert!(Target.signs_in(&anna, new_password));
    assert!(!Target.signs_in(&anna, PASSWORD));
    assert!(!Target.signs_in(&ben, PASSWORD), "the code is missing");
    Target.reveal(true).await;
    let found = Target
        .admin("x:Account/get", json!({"ids": [world.t(1)]}))
        .await;
    assert!(found.to_string().contains(factor));
    Target.reveal(false).await;
    for (to, subject) in [
        (masked.as_str(), "to the masked address"),
        (&format!("sales@{domain}"), "to the alias"),
        (&format!("team@{domain}"), "to the team"),
        (&anna, "to Anna"),
    ] {
        for node in [Source, Target] {
            assert_eq!(
                node.deliver("x@outside.test", to, &message(subject)),
                "250",
                "{to}"
            );
        }
        eventually(subject, || async {
            has(Target, world.t(0), subject).await == 2
        })
        .await;
    }
    // What changes after the move counts also for mail that takes the old way: a new
    // address works, and one that is gone leads nowhere any more.
    let team = world
        .items
        .iter()
        .find(|item| item.id == forwarder)
        .unwrap();
    let team = EngineForwarderId(team.target_id.clone().unwrap());
    Target
        .engine()
        .delete_forwarder(&team, forwarder)
        .await
        .unwrap();
    let news_owner = Uuid::new_v4();
    let news = Target
        .engine()
        .provide_forwarder(ForwarderRequest {
            domain: world.domain(Target),
            local_part: "news".into(),
            owner_ref: news_owner,
            list: None,
            destinations: vec![anna.clone()],
            mirrored: Vec::new(),
        })
        .await
        .unwrap();
    for (name, subject) in [("team", "to the former team"), ("news", "to the news")] {
        let to = format!("{name}@{domain}");
        let answer = Source.deliver("x@outside.test", &to, &message(subject));
        assert_eq!(answer, "250", "{to}");
    }
    eventually("to the news", || async {
        has(Target, world.t(0), "to the news").await == 1
    })
    .await;
    assert_eq!(has(Target, world.t(0), "to the former team").await, 0);
    Target
        .engine()
        .delete_forwarder(&news, news_owner)
        .await
        .unwrap();
    let mut left = inventory(Source, &a).await;
    left.retain(|line| !wanted.contains(line));
    assert_eq!(left, Vec::<String>::new(), "nothing more at the source");
    // Mail for Ben is encrypted here too.
    assert_eq!(
        Target.deliver("x@outside.test", &ben, &message("secret 2")),
        "250"
    );
    eventually("delivery", || async {
        has(Target, world.t(1), "secret 2").await == 1
    })
    .await;
    let all = Target.emails(world.t(1)).await;
    let email = all.iter().find(|e| e["subject"] == "secret 2").unwrap();
    let content = download(Target, world.t(1), email["blobId"].as_str().unwrap()).await;
    let content = String::from_utf8_lossy(&content);
    assert!(content.contains("application/pkcs7-mime") && !content.contains("Hello"));

    // Something waits at the source.
    Source.act("PauseMtaQueue").await;
    assert_eq!(
        Source.deliver("x@outside.test", &anna, &message("waiting")),
        "250"
    );
    assert!(!mover.drained().await.unwrap());
    for item in &world.items {
        let expected = inventory(Source, &item.source_id);
        if item.id != forwarder {
            assert_eq!(
                mover.count_source(item).await.unwrap(),
                expected.await.len() as u64
            );
        }
        mover.clean_item(item).await.unwrap();
        mover.clean_item(item).await.unwrap();
        assert_eq!(mover.count_source(item).await.unwrap(), 0);
    }
    let refused = mover.clean_source().await;
    assert!(matches!(refused, Err(MailError::Busy)), "{refused:?}");
    Source.act("ResumeMtaQueue").await;
    eventually("the end of the queue", || async {
        mover.drained().await.unwrap()
    })
    .await;
    eventually("waiting mail", || async {
        has(Target, world.t(0), "waiting").await == 1
    })
    .await;
    mover.clean_source().await.unwrap();
    mover.clean_source().await.unwrap();
    assert_eq!(Source.engine().find_domain(&domain).await.unwrap(), None);
    mover.end().await.unwrap();
    assert!(Source.short_keys().await.is_empty() && Target.short_keys().await.is_empty());

    // The strangers noticed nothing.
    let ids: Vec<&str> = other
        .items
        .iter()
        .map(|i| i.target_id.as_deref().unwrap())
        .collect();
    let now = Target.admin("x:Account/get", json!({"ids": null})).await;
    for id in ids {
        let find = |all: &Value| {
            let mut found = all["list"]
                .as_array()
                .unwrap()
                .iter()
                .find(|x| x["id"] == id)
                .unwrap()
                .clone();
            found["usedDiskQuota"].take();
            found
        };
        assert_eq!(find(&strangers), find(&now));
    }
    assert_eq!(Target.emails(other.t(0)).await.len(), 1);

    // And back again: the domain is new at its old server.
    let back = World {
        movers: movers(),
        job: MoveJob {
            move_id: Uuid::new_v4(),
            source: "target".into(),
            target: "source".into(),
            domains: vec![MoveDomain {
                source: target_domain,
                target: None,
                ..world.main().clone()
            }],
        },
        items: world
            .items
            .iter()
            .map(|item| MoveItem {
                source_id: item.target_id.clone().unwrap(),
                target_id: None,
                ..item.clone()
            })
            .collect(),
    };
    let mover = back.open().await;
    let id = mover.prepare_domain(back.main().id).await.unwrap();
    let mut item = back.items[0].clone();
    item.target_id = Some(mover.prepare_item(&item).await.unwrap());
    copy(&*mover, &item).await;
    assert_same(
        &inventory(Target, &item.source_id).await,
        &inventory(Source, item.target_id.as_ref().unwrap()).await,
    );
    let content = async |node: Node, account: &str| {
        let all = node.emails(account).await;
        let found = all.iter().find(|e| e["subject"] == "passed on").unwrap();
        download(node, account, found["blobId"].as_str().unwrap()).await
    };
    assert_eq!(
        content(Target, &item.source_id).await,
        content(Source, item.target_id.as_ref().unwrap()).await
    );
    // Given up: the target of this move is empty again, with whatever is in it.
    mover.drop_target().await.unwrap();
    mover.drop_target().await.unwrap();
    assert_eq!(Source.engine().find_domain(&domain).await.unwrap(), None);
    assert_ne!(id.0, "");
    mover.end().await.unwrap();

    world.job.domains[0].source = EngineDomainId("none".into());
    remove_target(&world).await;
    other.remove().await;
}

async fn remove_target(world: &World) {
    let engine = Target.engine();
    for item in &world.items {
        let id = item.target_id.clone().unwrap();
        match item.what {
            MoveWhat::Mailbox(_) | MoveWhat::Shared(_) => {
                let address = item.address.clone();
                engine
                    .delete_account(
                        &world.domain(Target),
                        &AccountRef {
                            id,
                            address,
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
            }
            MoveWhat::Forwarder(_) => {
                engine
                    .delete_forwarder(&EngineForwarderId(id), item.id)
                    .await
                    .unwrap();
            }
        }
    }
    let domain = engine
        .find_domain(&world.main().name)
        .await
        .unwrap()
        .unwrap();
    engine.delete_domain(&domain.id).await.unwrap();
}

async fn alarms_are_off(node: Node, account: &str) -> bool {
    let found = node.admin("x:Account/get", json!({"ids": [account]})).await;
    let permissions = &found["list"][0]["permissions"]["disabledPermissions"];
    permissions["calendarAlarmsSend"] == true
}

/// A certificate for encrypted mail.
fn certificate() -> String {
    let made = Command::new("openssl")
        .args([
            "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "30",
        ])
        .args(["-subj", "/CN=ben/emailAddress=ben@example.test"])
        .args([
            "-addext",
            "keyUsage=keyEncipherment",
            "-addext",
            "subjectAltName=email:ben@example.test",
        ])
        .args(["-keyout", "/dev/null"])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    String::from_utf8(made.stdout).unwrap()
}

// Keys and secrets -------------------------------------------------------------

#[tokio::test]
#[ignore = "needs two running servers; use scripts/test-move-engine.sh"]
async fn whatever_a_killed_process_leaves_is_taken_back() {
    let mut world = World::new(&["left"]).await;
    let mover = world.prepare().await;
    // While the server reveals secrets, the caller goes away.
    for milliseconds in (5..150).step_by(12) {
        let item = &world.items[0];
        let preparing = mover.prepare_item(item);
        let _ = tokio::time::timeout(Duration::from_millis(milliseconds), preparing).await;
    }
    eventually("masking", || async { !Source.reveals().await }).await;
    world.movers.tidy().await.unwrap();
    assert!(Source.short_keys().await.is_empty());

    // The process is gone, and the server restarts with the wrong setting.
    let left = world.open().await;
    Source.reveal(true).await;
    Target.reveal(true).await;
    Source.docker("restart");
    Source.ready().await;
    assert!(Source.reveals().await && Target.reveals().await);
    assert!(!Source.short_keys().await.is_empty());
    movers().tidy().await.unwrap();
    for node in [Source, Target] {
        assert!(!node.reveals().await);
        assert!(node.short_keys().await.is_empty());
    }
    // The setting is really off: also after another restart.
    Source.docker("restart");
    Source.ready().await;
    assert!(!Source.reveals().await);
    drop(left);
    world.remove().await;
}

#[tokio::test]
#[ignore = "needs two running servers; use scripts/test-move-engine.sh"]
async fn monitoring_sees_shown_hashes_but_only_its_own() {
    let world = World::new(&["monitor", "other"]).await;
    let account = world.s(0);
    // The key of the platform belongs to an account of its own. No mailbox can have one.
    let allows = json!({"update": {account: {"quotas/maxApiKeys": 1}}});
    let done = Source.admin("x:Account/set", allows).await;
    assert!(done.get("notUpdated").is_none(), "{done}");
    // The rights of STALWART_MONITOR_KEY that this needs.
    let key = json!({"description": "monitoring", "permissions": {"@type": "Replace",
        "permissions": {"authenticate": true, "sysAccountPasswordGet": true}}});
    let made = Source
        .admin(
            "x:ApiKey/set",
            json!({"accountId": account, "create": {"new": key}}),
        )
        .await;
    let secret = made["created"]["new"]["secret"].as_str().unwrap();
    let monitor = StalwartQueue::new(&Source.env("URL"), secret.into(), None).unwrap();
    assert_eq!(monitor.shows_secrets().await, Ok(false));
    Source.reveal(true).await;
    let shows = monitor.shows_secrets().await;
    let read = async |method: &str, arguments: Value| {
        let body = json!({"using": ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"],
            "methodCalls": [[method, arguments, "0"]]});
        let reply = http()
            .post(format!("{}/jmap/", Source.env("URL")))
            .bearer_auth(secret)
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        reply.text().await.unwrap()
    };
    let other = read(
        "x:AccountPassword/get",
        json!({"accountId": world.s(1), "ids": ["singleton"]}),
    )
    .await;
    let all = read("x:Account/get", json!({"ids": null})).await;
    // What the move worker does when it starts.
    world.movers.tidy().await.unwrap();
    assert_eq!(shows, Ok(true));
    for answer in [other, all] {
        assert!(!answer.contains("$argon2") && answer.contains("error"));
    }
    assert_eq!(monitor.shows_secrets().await, Ok(false));
    world.remove().await;
}

/// The server stores a change, then forgets the old state. A connection that ends in
/// between leaves it with the old one, and repeating the change changes nothing.
#[tokio::test]
#[ignore = "needs two running servers; use scripts/test-move-engine.sh"]
async fn after_a_lost_answer_the_server_needs_a_refresh() {
    let engine = Target.engine();
    let name = format!("lost-{}.test", Uuid::new_v4().simple());
    let owner = Uuid::new_v4();
    let request = CreateDomainRequest {
        name: name.clone(),
        owner_ref: owner,
    };
    let domain = DomainRef {
        id: engine.create_domain(request).await.unwrap().value.id,
        owner_ref: owner,
    };
    let ann = json!({
        "@type": "User", "name": "ann", "domainId": domain.id.0,
        "credentials": {"0": {"@type": "Password", "secret": PASSWORD}},
    });
    let created = json!({"create": {"new": ann}});
    let created = Target.admin("x:Account/set", created).await;
    let account = created["created"]["new"]["id"].as_str().unwrap();
    let address = format!("ann@{name}");
    assert!(Target.signs_in(&address, PASSWORD));

    let stored = async || {
        let ids = json!({"ids": [domain.id.0], "properties": ["enable"]});
        let found = Target.admin("x:Domain/get", ids).await;
        found["list"][0]["enable"].as_bool().unwrap()
    };
    // Each way round, until it was cut off at the wrong moment.
    for wanted in [true, false] {
        let deadline = Instant::now() + Duration::from_secs(60);
        for attempt in 0_u64.. {
            assert!(
                Instant::now() < deadline,
                "never cut off in between: is the fault gone from this version?"
            );
            engine.set_domain_enabled(&domain, !wanted).await.unwrap();
            engine.refresh().await.unwrap();
            // Now the server knows the old state by heart.
            assert_eq!(Target.signs_in(&address, PASSWORD), !wanted);
            Target
                .hang_up(
                    "x:Domain/set",
                    json!({"update": {&domain.id.0: {"enable": wanted}}}),
                    Duration::from_micros(1000 + attempt * 370 % 5000),
                )
                .await;
            if stored().await == wanted && Target.signs_in(&address, PASSWORD) != wanted {
                break;
            }
        }
        let again = json!({"update": {&domain.id.0: {"enable": wanted}}});
        Target.admin("x:Domain/set", again).await;
        assert_ne!(Target.signs_in(&address, PASSWORD), wanted);
        engine.set_domain_enabled(&domain, wanted).await.unwrap();
        // Closing changes each account too, and that makes the server read the domain again.
        // Opening does not.
        assert!(!Target.signs_in(&address, PASSWORD));
        engine.refresh().await.unwrap();
        assert_eq!(Target.signs_in(&address, PASSWORD), wanted);
    }
    Target
        .admin("x:Account/set", json!({"destroy": [account]}))
        .await;
    engine.delete_domain(&domain.id).await.unwrap();
}

#[tokio::test]
#[ignore = "needs two running servers; use scripts/test-move-engine.sh"]
async fn two_names_for_one_server_are_refused() {
    let world = World::new(&[]).await;
    let node = |name: &str| MoveNode {
        name: name.into(),
        base_url: Source.env("URL"),
        move_key: Source.env("KEY").into(),
        provisioning_key: Source.env("PROVISIONING_KEY").into(),
        ca_certificate: None,
    };
    let same = StalwartMovers::new(vec![node("source"), node("target")]).unwrap();
    let refused = same.open(&world.job).await.map(drop);
    assert!(
        matches!(refused, Err(MailError::Conflict(_))),
        "{refused:?}"
    );
    assert!(Source.short_keys().await.is_empty());
    let missing = MoveJob {
        target: "third".into(),
        ..world.job.clone()
    };
    let refused = same.open(&missing).await.map(drop);
    assert!(
        matches!(refused, Err(MailError::Conflict(_))),
        "{refused:?}"
    );
    world.remove().await;
}

#[tokio::test]
#[ignore = "needs two running servers; use scripts/test-move-engine.sh"]
async fn what_belongs_to_others_is_never_touched() {
    let mut world = World::new(&["mine"]).await;
    let mover = world.open().await;
    let target = Target.engine();
    // The domain exists at the target for somebody else.
    let foreign = CreateDomainRequest {
        name: world.main().name.clone(),
        owner_ref: Uuid::new_v4(),
    };
    let foreign = target.create_domain(foreign).await.unwrap().value;
    for refused in [
        mover.prepare_domain(world.main().id).await.map(drop),
        mover.switch_target(world.main().id, true).await,
        mover.drop_target().await,
    ] {
        assert!(
            matches!(refused, Err(MailError::Conflict(_))),
            "{refused:?}"
        );
    }
    assert!(
        target
            .find_domain(&world.main().name)
            .await
            .unwrap()
            .is_some()
    );
    target.delete_domain(&foreign.id).await.unwrap();
    // Or it is ours, but open: then it is no copy.
    let request = CreateDomainRequest {
        name: world.main().name.clone(),
        owner_ref: world.main().id,
    };
    let open = target.create_domain(request).await.unwrap().value;
    let refused = mover.prepare_domain(world.main().id).await;
    assert!(
        matches!(refused, Err(MailError::Conflict(_))),
        "{refused:?}"
    );
    target.delete_domain(&open.id).await.unwrap();

    let id = mover.prepare_domain(world.main().id).await.unwrap();
    assert_eq!(mover.prepare_domain(world.main().id).await.unwrap(), id);
    world.job.domains[0].target = Some(id.clone());
    let mover = world.open().await;
    // A mailbox with this address that another owner has made.
    let request = CreateAccountRequest {
        domain: world.domain(Target),
        local_part: "mine".into(),
        owner_ref: Uuid::new_v4(),
        password: PASSWORD.into(),
        quota_bytes: MIB,
    };
    let account = target.create_account(request).await.unwrap().value;
    let item = world.items[0].clone();
    for refused in [
        mover.prepare_item(&item).await.map(drop),
        mover.drop_item(&item).await,
        mover.copy_rest(&item).await,
    ] {
        assert!(
            matches!(refused, Err(MailError::Conflict(_))),
            "{refused:?}"
        );
    }
    target
        .delete_account(&world.domain(Target), &account)
        .await
        .unwrap();
    // The source gives a number of a deleted mailbox to somebody else.
    let mut gone = item.clone();
    gone.id = Uuid::new_v4();
    gone.address = format!("gone@{}", world.main().name);
    assert_eq!(
        mover.prepare_item(&gone).await.map(drop),
        Err(MailError::NotFound)
    );
    assert_eq!(mover.count_source(&gone).await, Ok(0));
    mover.end().await.unwrap();
    world.remove().await;
}

// Shared mailboxes, lists and second domains --------------------------------------

/// A main domain with two people, a shared mailbox and two lists, and a second domain in which
/// all of them have a name and somebody has a mailbox of his own.
struct Company {
    world: World,
    main: String,
    second: String,
}

/// Places in `World::items`. The list `news` is the last one.
const ANNA: usize = 0;
const BEN: usize = 1;
const SALES: usize = 2;
const OWN: usize = 3;
const STAFF: usize = 4;

impl Company {
    async fn new() -> Self {
        let mut world = World::new(&[]).await;
        let main = world.main().name.clone();
        let second = format!("second-{main}");
        let id = Uuid::new_v4();
        let request = CreateDomainRequest {
            name: second.clone(),
            owner_ref: id,
        };
        let engine = Source.engine();
        let created = engine.create_domain(request).await.unwrap().value;
        world.job.domains.push(MoveDomain {
            id,
            name: second.clone(),
            source: created.id,
            catch_all: Some(format!("anna@{second}")),
            ..world.main().clone()
        });
        world.job.domains[0].catch_all = Some(format!("anna@{main}"));
        world.add("anna", &["office"]).await;
        world.add("ben", &[]).await;
        let id = Uuid::new_v4();
        let request = CreateGroupRequest {
            domain: world.domain(Source),
            local_part: "sales".into(),
            owner_ref: id,
            quota_bytes: 100_000 * MIB,
        };
        let sales = engine.create_group(request).await.unwrap().value;
        world.items.push(MoveItem {
            id,
            domain: world.main().id,
            address: sales.address.clone(),
            source_id: sales.id,
            target_id: None,
            what: MoveWhat::Shared(AccountSettings {
                display_name: Some("Sales".into()),
                ..settings(&["orders"])
            }),
        });
        let mut company = Self {
            world,
            main,
            second,
        };
        for (index, names) in [
            (ANNA, &["anna", "office"][..]),
            (BEN, &["ben"]),
            (SALES, &["sales", "orders"]),
        ] {
            let mirrored = company.mirrored(names);
            let (MoveWhat::Mailbox(settings) | MoveWhat::Shared(settings)) =
                &mut company.world.items[index].what
            else {
                panic!()
            };
            settings.mirrored = mirrored;
        }
        company.configure(Source, AccountAccess::Full).await;
        company.set_members(Source, &[ANNA, BEN]).await;

        let id = Uuid::new_v4();
        let request = CreateAccountRequest {
            domain: company.world.domain_at(Source, 1),
            local_part: "own".into(),
            owner_ref: id,
            password: PASSWORD.into(),
            quota_bytes: 100_000 * MIB,
        };
        let own = engine.create_account(request).await.unwrap().value;
        company.world.items.push(MoveItem {
            id,
            domain: company.world.job.domains[1].id,
            address: own.address,
            source_id: own.id,
            target_id: None,
            what: MoveWhat::Mailbox(settings(&[])),
        });
        let ours = BTreeSet::from([company.main.clone(), company.second.clone()]);
        company.add_list("staff", ListWriters::Only(ours)).await;
        company.add_list("news", ListWriters::Everybody).await;
        for index in 0..2 {
            let address = company.world.job.domains[index].catch_all.clone();
            let domain = company.world.domain_at(Source, index);
            engine
                .set_catch_all(&domain, address.as_deref())
                .await
                .unwrap();
        }
        company
    }

    async fn provide_list(&self, node: Node, item: &MoveItem) -> EngineForwarderId {
        let MoveWhat::Forwarder(what) = &item.what else {
            panic!()
        };
        let request = ForwarderRequest {
            domain: self.world.domain(node),
            local_part: item.address.split('@').next().unwrap().into(),
            owner_ref: item.id,
            list: what.hidden_name,
            destinations: what.destinations.clone(),
            mirrored: what.mirrored.clone(),
        };
        node.engine().provide_forwarder(request).await.unwrap()
    }

    fn mirrored(&self, names: &[&str]) -> Vec<MirroredName> {
        let name = |name: &&str| MirroredName {
            local_part: (*name).to_owned(),
            domain: self.world.domain_at(Source, 1),
        };
        names.iter().map(name).collect()
    }

    /// Anna and somebody outside.
    async fn add_list(&mut self, name: &str, writers: ListWriters) {
        let what = MoveForwarder {
            hidden_name: Some(HiddenName::new(Uuid::new_v4())),
            // Not Anna: she gets the mail to unknown names, and that would look the same.
            destinations: vec![format!("ben@{}", self.main), "x@outside.test".into()],
            mirrored: self.mirrored(&[name]),
            // `staff` is a list of everybody.
            everyone: matches!(writers, ListWriters::Only(_)),
            writers: Some(writers),
        };
        let engine = Source.engine();
        for at in [&self.main, &self.second] {
            let address = format!("{name}@{at}");
            engine
                .set_list(&address, what.writers.as_ref())
                .await
                .unwrap();
        }
        let mut item = MoveItem {
            id: Uuid::new_v4(),
            domain: self.world.main().id,
            address: format!("{name}@{}", self.main),
            source_id: String::new(),
            target_id: None,
            what: MoveWhat::Forwarder(what),
        };
        item.source_id = self.provide_list(Source, &item).await.0;
        if matches!(&item.what, MoveWhat::Forwarder(what) if what.everyone) {
            engine.set_everyone(&item.address, true).await.unwrap();
        }
        self.world.items.push(item);
    }

    fn account(&self, node: Node, index: usize) -> AccountRef {
        let id = match node {
            Source => self.world.s(index),
            Target => self.world.t(index),
        };
        AccountRef {
            id: id.to_owned(),
            address: self.world.items[index].address.clone(),
            ..Default::default()
        }
    }

    /// What the provisioning worker does.
    async fn configure(&self, node: Node, access: AccountAccess) {
        for (index, item) in self.world.items.iter().enumerate() {
            let Some(wanted) = item.what.settings() else {
                continue;
            };
            let mut wanted = AccountSettings {
                access,
                ..wanted.clone()
            };
            if index == OWN || node == Target {
                for name in &mut wanted.mirrored {
                    name.domain = self.world.domain_at(node, 1);
                }
            }
            let account = self.account(node, index);
            let engine = node.engine();
            engine.configure_account(&account, &wanted).await.unwrap();
        }
    }

    async fn set_members(&self, node: Node, members: &[usize]) {
        let members: Vec<_> = members.iter().map(|m| self.account(node, *m)).collect();
        let sales = self.account(node, SALES);
        node.engine().set_members(&sales, &members).await.unwrap();
    }

    async fn take_over(&self, mover: &dyn Mover) {
        mover.prepare_rules().await.unwrap();
        for domain in &self.world.job.domains {
            mover.switch_target(domain.id, true).await.unwrap();
            mover.redirect(domain.id, false).await.unwrap();
            self.lists_work("redirected", &domain.name).await;
        }
        // The process may end after each call, and then the old server stays like this.
        Source
            .engine()
            .set_domain_enabled(&self.world.domain_at(Source, 1), false)
            .await
            .unwrap();
        self.lists_work("the second one left", "").await;
        mover.leave_source().await.unwrap();
        mover.leave_source().await.unwrap();
        self.lists_work("left", "").await;
        mover.refresh().await.unwrap();
        eventually("settling", || async { mover.settled().await.unwrap() }).await;
    }

    /// The old server brings mail for a list to its members at every moment of a move, and
    /// not to whoever gets the mail to unknown names.
    async fn lists_work(&self, when: &str, domain: &str) {
        for at in [&self.main, &self.second] {
            let subject = format!("{when} {domain}: news at {at}");
            let to = format!("news@{at}");
            let answer = Source.deliver("y@outside.test", &to, &message(&subject));
            assert_eq!(answer, "250", "{subject}");
            eventually(&subject, || async {
                assert_eq!(
                    has(Target, self.world.t(ANNA), &subject).await,
                    0,
                    "{subject}"
                );
                has(Target, self.world.t(BEN), &subject).await == 1
            })
            .await;
            // Strangers stay outside meanwhile.
            let to = format!("staff@{at}");
            let answer = Source.deliver("y@outside.test", &to, &message("no"));
            assert!(answer.starts_with("550 5.7.1"), "{subject}: {answer}");
        }
    }

    /// Mail from outside arrives at both servers for each of these.
    async fn arrives(&self, to: &str, index: usize) {
        for node in [Source, Target] {
            let subject = format!("{to} by {node:?}");
            assert_eq!(
                node.deliver("y@outside.test", to, &message(&subject)),
                "250",
                "{to}"
            );
            eventually(&subject, || async {
                has(Target, self.world.t(index), &subject).await == 1
            })
            .await;
        }
    }
}

/// Opens this folder over IMAP as this person.
fn opens(node: Node, user: &str, folder: &str) -> bool {
    node.imap(user, PASSWORD, &[format!("SELECT \"{folder}\"")])
}

#[tokio::test]
#[ignore = "needs two running servers; use scripts/test-move-engine.sh"]
async fn a_company_moves_with_shared_mailboxes_lists_and_second_names() {
    let mut company = Company::new().await;
    let (main, second) = (company.main.clone(), company.second.clone());
    let sales = company.world.s(SALES).to_owned();
    // In the shared mailbox: folders, flags, a signature under its second name, a share.
    let inbox = Source.folder(&sales, "inbox").await;
    let offers = Source
        .create("Mailbox", &sales, json!({"name": "Offers"}))
        .await;
    let mut mails: Vec<Mail> = (0..60)
        .map(|i| {
            mail(
                &format!("order {i}"),
                if i % 2 == 0 { &inbox } else { &offers },
            )
        })
        .collect();
    mails[1].keywords = vec!["$seen", "$flagged", "work"];
    Source.store(&sales, &mails).await;
    let own = company.world.s(OWN).to_owned();
    let folder = Source.folder(&own, "inbox").await;
    Source.store(&own, &[mail("mine", &folder)]).await;
    let signature = json!({"name": "Sales", "email": format!("orders@{second}"),
        "textSignature": "Your sales team"});
    Source.create("Identity", &sales, signature).await;
    let rights = json!({own.clone(): {"mayReadItems": true}});
    Source
        .update("Mailbox", &sales, &offers, json!({"shareWith": rights}))
        .await;
    let shared = format!("Shared Folders/sales@{main}/INBOX");
    assert!(opens(Source, &format!("anna@{main}"), &shared));

    let mover = company.world.prepare().await;
    company.world.copy(&*mover).await;
    company.world.check(&*mover).await;
    let wanted = inventory(Source, &sales).await;
    assert_eq!(wanted.len(), 60);
    assert_same(&wanted, &inventory(Target, company.world.t(SALES)).await);
    let identities = Target.get("Identity", company.world.t(SALES)).await;
    assert!(json!(identities).to_string().contains("Your sales team"));

    // The comparison finds a rule that is missing and a name that nobody has any more.
    let staff = company.world.items[STAFF].clone();
    let address = format!("staff@{second}");
    Target
        .engine()
        .set_list(&address, Some(&ListWriters::Everybody))
        .await
        .unwrap();
    assert_eq!(mover.compare(&staff).await.unwrap().different, 1);
    mover.prepare_item(&staff).await.unwrap();
    assert!(mover.compare(&staff).await.unwrap().agrees());
    // A name without the way to the list, and one that leads there without asking the rules.
    Target.close_door(&format!("staff@{main}")).await;
    assert_eq!(mover.compare(&staff).await.unwrap().different, 1);
    mover.prepare_item(&staff).await.unwrap();
    assert!(mover.compare(&staff).await.unwrap().agrees());
    // Whether everybody is a member, which only a restore of the platform asks.
    let all = format!("staff@{main}");
    Target.engine().set_everyone(&all, false).await.unwrap();
    assert_eq!(mover.compare(&staff).await.unwrap().different, 1);
    mover.prepare_item(&staff).await.unwrap();
    assert!(mover.compare(&staff).await.unwrap().agrees());
    Source.engine().set_everyone(&all, false).await.unwrap();
    assert_eq!(mover.compare(&staff).await.unwrap().different, 1);
    let mut chosen = staff.clone();
    if let MoveWhat::Forwarder(what) = &mut chosen.what {
        what.everyone = false;
    }
    mover.prepare_item(&chosen).await.unwrap();
    assert!(mover.compare(&chosen).await.unwrap().agrees());
    Source.engine().set_everyone(&all, true).await.unwrap();
    mover.prepare_item(&staff).await.unwrap();
    assert!(mover.compare(&staff).await.unwrap().agrees());
    let list = staff.target_id.clone().unwrap();
    let mut names = Target.names_of_list(&list).await;
    assert_eq!(names.len(), 2);
    for alias in names.values_mut() {
        assert_eq!(alias["enable"], false, "{alias}");
        alias["enable"] = true.into();
    }
    let patch = json!({"update": {list.clone(): {"aliases": names}}});
    let done = Target.admin("x:MailingList/set", patch).await;
    assert!(done["updated"].is_object(), "{done}");
    assert!(!mover.compare(&staff).await.unwrap().agrees());
    mover.prepare_item(&staff).await.unwrap();
    assert!(mover.compare(&staff).await.unwrap().agrees());
    Source.engine().set_list(&address, None).await.unwrap();
    assert_eq!(mover.compare(&staff).await.unwrap().different, 1);
    let ours = BTreeSet::from([main.clone(), second.clone()]);
    Source
        .engine()
        .set_list(&address, Some(&ListWriters::Only(ours)))
        .await
        .unwrap();
    company.provide_list(Source, &staff).await;
    assert!(mover.compare(&staff).await.unwrap().agrees());

    // Closed, as the provisioning worker does it.
    company.configure(Source, AccountAccess::Blocked).await;
    company.set_members(Source, &[]).await;
    for item in &company.world.items {
        mover.silence(item, true).await.unwrap();
        mover.prepare_item(item).await.unwrap();
    }
    company.world.copy(&*mover).await;
    company.world.check(&*mover).await;
    company.take_over(&*mover).await;
    for at in [&main, &second] {
        for (name, index) in [
            ("anna", ANNA),
            ("office", ANNA),
            ("nobody-has-this", ANNA),
            ("ben", BEN),
            ("sales", SALES),
            ("orders", SALES),
            ("news", BEN),
        ] {
            company.arrives(&format!("{name}@{at}"), index).await;
        }
        // Only its own people write to this list.
        for node in [Source, Target] {
            let to = format!("staff@{at}");
            let answer = node.deliver("y@outside.test", &to, &message("no"));
            assert!(answer.starts_with("550 5.7.1"), "{node:?} {to}: {answer}");
        }
    }
    company.arrives(&format!("own@{second}"), OWN).await;
    assert_same(&wanted, &inventory(Source, &sales).await);

    company.world.copy(&*mover).await;
    company.world.check(&*mover).await;
    for item in &company.world.items {
        mover.finish_item(item).await.unwrap();
        mover.finish_item(item).await.unwrap();
    }
    company.configure(Target, AccountAccess::Full).await;
    assert!(
        !opens(Target, &format!("anna@{main}"), &shared),
        "no member yet"
    );
    company.set_members(Target, &[ANNA, BEN]).await;
    for person in [format!("anna@{main}"), format!("ben@{main}")] {
        assert!(opens(Target, &person, &shared), "{person}");
    }
    let offers = format!("Shared Folders/sales@{main}/Offers");
    assert!(
        opens(Target, &format!("own@{second}"), &offers),
        "the share"
    );
    assert!(!opens(Target, &format!("own@{second}"), &shared));

    // The old copy goes, each domain by itself, the second one first.
    let world = &company.world;
    for index in [1, 0] {
        let job = MoveJob {
            domains: vec![world.job.domains[index].clone()],
            ..world.job.clone()
        };
        let mover = world.movers.open(&job).await.unwrap();
        assert!(mover.drained().await.unwrap());
        for item in world
            .items
            .iter()
            .filter(|item| item.domain == job.domains[0].id)
        {
            mover.clean_item(item).await.unwrap();
        }
        mover.clean_source().await.unwrap();
        mover.clean_source().await.unwrap();
        mover.end().await.unwrap();
    }
    let left = Source.engine().lookups().await.unwrap();
    assert!(
        !left.lists.keys().any(|address| address.ends_with(&main)),
        "{left:?}"
    );
    let there = Target.engine().lookups().await.unwrap().everyone;
    assert!(there.contains(&format!("staff@{main}")), "{there:?}");
    assert!(!there.contains(&format!("news@{main}")), "{there:?}");
    assert!(
        !left.everyone.iter().any(|name| name.ends_with(&main)),
        "{left:?}"
    );
    let doors = Source.doors().await;
    assert!(!doors.keys().any(|name| name.ends_with(&main)), "{doors:?}");
    let mut doors = Target.doors().await;
    doors.retain(|name, _| name.ends_with(&main));
    assert_eq!(doors.len(), 4);
    for (name, hidden) in &doors {
        // Nobody can write to a list by its hidden name.
        assert!(hidden.starts_with("resellermail-list-"), "{name}: {hidden}");
        let answer = Target.deliver("y@outside.test", hidden, &message("no"));
        assert!(answer.starts_with("550"), "{hidden}: {answer}");
    }
    assert!(
        Source
            .engine()
            .find_domain(&second)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        Target
            .engine()
            .lookups()
            .await
            .unwrap()
            .lists
            .keys()
            .filter(|address| address.ends_with(&main))
            .count(),
        4
    );
    mover.end().await.unwrap();
    company.remove().await;
}

impl Company {
    /// Members first, or the shared mailbox stays.
    async fn remove(mut self) {
        for node in [Source, Target] {
            let is_there = node
                .engine()
                .find_domain(&self.main)
                .await
                .unwrap()
                .is_some();
            if is_there && (node == Source || self.world.items[SALES].target_id.is_some()) {
                self.set_members(node, &[]).await;
            }
            let all = format!("staff@{}", self.main);
            node.engine().set_everyone(&all, false).await.unwrap();
            for name in ["staff", "news"] {
                for at in [&self.main, &self.second] {
                    let address = format!("{name}@{at}");
                    node.engine().set_list(&address, None).await.unwrap();
                }
            }
        }
        if Source
            .engine()
            .find_domain(&self.main)
            .await
            .unwrap()
            .is_none()
        {
            for item in &mut self.world.items {
                if let Some(id) = &item.target_id {
                    let engine = Target.engine();
                    if item.what.settings().is_some() {
                        let account = AccountRef {
                            id: id.clone(),
                            address: item.address.clone(),
                            ..Default::default()
                        };
                        let index = self
                            .world
                            .job
                            .domains
                            .iter()
                            .position(|d| d.id == item.domain);
                        let domain = &self.world.job.domains[index.unwrap()];
                        let domain = DomainRef {
                            id: domain.target.clone().unwrap(),
                            owner_ref: domain.id,
                        };
                        engine.delete_account(&domain, &account).await.unwrap();
                    } else {
                        engine
                            .delete_forwarder(&EngineForwarderId(id.clone()), item.id)
                            .await
                            .unwrap();
                    }
                }
            }
            self.world.items.clear();
        }
        self.world.remove().await;
    }
}

#[tokio::test]
#[ignore = "needs two running servers; use scripts/test-move-engine.sh"]
async fn a_second_domain_can_be_taken_out_of_a_copy() {
    let mut company = Company::new().await;
    let mover = company.world.prepare().await;
    mover.end().await.unwrap();
    // Only the second one is given up: whoever has his mailbox in the main one keeps it.
    let world = &company.world;
    let one = |index: usize| MoveJob {
        domains: vec![world.job.domains[index].clone()],
        ..world.job.clone()
    };
    let mover = world.movers.open(&one(1)).await.unwrap();
    mover.drop_target().await.unwrap();
    mover.drop_target().await.unwrap();
    mover.end().await.unwrap();
    let engine = Target.engine();
    assert!(engine.find_domain(&company.second).await.unwrap().is_none());
    let accounts = Target
        .admin("x:Account/get", json!({"ids": null}))
        .await
        .to_string();
    for name in ["anna", "ben", "sales"] {
        assert!(
            accounts.contains(&format!("{name}@{}", company.main)),
            "{name}"
        );
    }
    let lists = engine.lookups().await.unwrap().lists;
    assert!(lists.contains_key(&format!("staff@{}", company.main)));
    assert!(!lists.contains_key(&format!("staff@{}", company.second)));
    let doors = Target.doors().await;
    assert!(doors.contains_key(&format!("staff@{}", company.main)));
    assert!(!doors.contains_key(&format!("staff@{}", company.second)));
    let everyone = engine.lookups().await.unwrap().everyone;
    assert!(everyone.contains(&format!("staff@{}", company.main)));
    // The name that stays is still switched off, or it would lead past the rules.
    for item in &world.items[STAFF..] {
        let names = Target.names_of_list(item.target_id.as_ref().unwrap()).await;
        assert_eq!(names.len(), 1, "{names:?}");
        assert!(
            names.values().all(|alias| alias["enable"] == false),
            "{names:?}"
        );
    }
    // And then everything.
    let mover = world.movers.open(&one(0)).await.unwrap();
    // A list that ended during the copy leaves nothing behind.
    mover.drop_item(&world.items[STAFF]).await.unwrap();
    let left = engine.lookups().await.unwrap();
    let staff = format!("staff@{}", company.main);
    assert!(!left.lists.contains_key(&staff) && !left.everyone.contains(&staff));
    assert!(!left.doors.contains_key(&staff));
    mover.drop_target().await.unwrap();
    mover.end().await.unwrap();
    assert!(engine.find_domain(&company.main).await.unwrap().is_none());
    let lists = engine.lookups().await.unwrap().lists;
    assert!(!lists.keys().any(|address| address.ends_with(&company.main)));
    let doors = Target.doors().await;
    assert!(!doors.keys().any(|name| name.ends_with(&company.main)));
    let everyone = engine.lookups().await.unwrap().everyone;
    assert!(!everyone.iter().any(|name| name.ends_with(&company.main)));
    for item in &mut company.world.items {
        item.target_id = None;
    }
    company.remove().await;
}

/// Everything that a person can read in his mailbox, headers included.
async fn read_all(node: Node, account: &str) -> String {
    let mut all = String::new();
    for email in node.emails(account).await {
        let blob = email["blobId"].as_str().unwrap();
        all += &String::from_utf8(download(node, account, blob).await).unwrap();
    }
    all
}

/// Somebody signed in writes to this address, and reads what became of it.
async fn writes(node: Node, account: &AccountRef, to: &str, subject: &str) -> String {
    let who = Some((&*account.address, PASSWORD));
    let a = &*account.id;
    let drafts = node.folder(a, "drafts").await;
    let own = format!(
        "From: {}\r\nTo: {to}\r\nSubject: {subject}\r\n\r\nHello\r\n",
        account.address
    );
    let letter = Mail {
        content: own.into_bytes(),
        ..mail(subject, &drafts)
    };
    let mail = node.store(a, &[letter]).await;
    let identity = json!({"accountId": a, "create": {"i": {"name": "", "email": account.address}}});
    let identity = node.post(who, "Identity/set", identity).await;
    let sent = json!({"accountId": a, "create": {"s": {
        "identityId": identity["created"]["i"]["id"], "emailId": mail[0],
        "envelope": {"mailFrom": {"email": account.address}, "rcptTo": [{"email": to}]}}}});
    let answer = node.post(who, "EmailSubmission/set", sent).await;
    assert!(answer["created"]["s"].is_object(), "{answer}");
    let all = json!({"accountId": a, "ids": null});
    let status = node.post(who, "EmailSubmission/get", all).await;
    format!("{answer} {status}")
}

/// Whoever knows the hidden name of a list gets around the question who may write to it, because
/// the server asks no rule when it passes mail on by itself. That cannot be refused there. So
/// nobody may learn the name. It was made of the ID of the list, which former staff know.
#[tokio::test]
#[ignore = "needs two running servers; use scripts/test-move-engine.sh"]
async fn who_knows_the_id_of_a_list_does_not_reach_it_past_its_rules() {
    let mut world = World::new(&["member", "eve", "boss"]).await;
    let (member, eve, boss) = (0, 1, 2);
    let engine = Source.engine();
    let home = world.domain(Source);
    let name = world.main().name.clone();
    let at = |local_part: &str| format!("{local_part}@{name}");
    let account = |index: usize| AccountRef {
        id: world.items[index].source_id.clone(),
        address: world.items[index].address.clone(),
        ..Default::default()
    };
    let (member, eve, boss) = (account(member), account(eve), account(boss));
    // Nor may he get what nobody else gets: he reads mail to unknown names.
    engine
        .set_catch_all(&home, Some(&boss.address))
        .await
        .unwrap();

    let list = Uuid::new_v4();
    let request =
        |local_part: &str, owner_ref, hidden: Option<Uuid>, to: &[String]| ForwarderRequest {
            domain: home.clone(),
            local_part: local_part.into(),
            owner_ref,
            list: hidden.map(HiddenName::new),
            destinations: to.to_vec(),
            mirrored: Vec::new(),
        };
    let staff = at("staff");
    let only = ListWriters::Only([name.clone()].into());
    engine.set_list(&staff, Some(&only)).await.unwrap();
    let before = request(
        "staff",
        list,
        Some(list),
        std::slice::from_ref(&member.address),
    );
    let id = engine.provide_forwarder(before.clone()).await.unwrap();
    let known = at(&HiddenName::new(list).local_part());

    // Three ways past the rule: a forwarding address, a filter, and an address of another list.
    let forwarder = Uuid::new_v4();
    let way = request("way", forwarder, None, std::slice::from_ref(&known));
    let forwarder = (engine.provide_forwarder(way).await.unwrap(), forwarder);
    let other = Uuid::new_v4();
    engine
        .set_list(&at("other"), Some(&ListWriters::Everybody))
        .await
        .unwrap();
    let to = [known.clone(), boss.address.clone()];
    let nested = request("other", other, Some(Uuid::new_v4()), &to);
    let other = (engine.provide_forwarder(nested).await.unwrap(), other);
    let script = format!("redirect \"{known}\";\r\n");
    let blob = Source.upload(&eve.id, script.into()).await;
    let script = json!({"name": "way", "blobId": blob});
    let script = Source.create("SieveScript", &eve.id, script).await;
    let activate = json!({"accountId": eve.id, "onSuccessActivateScript": script});
    Source.call("SieveScript/set", activate).await;

    let ways = [at("way"), at("other"), eve.address.clone()];
    let send = |when: &str| {
        for way in &ways {
            let answer = Source.deliver("y@outside.test", way, &message(&format!("{when} {way}")));
            assert_eq!(answer, "250", "{way}");
        }
    };
    send("old");
    for way in &ways {
        let subject = format!("old {way}");
        eventually(&subject, || async {
            has(Source, &member.id, &subject).await == 1
        })
        .await;
    }
    for email in Source.emails(&member.id).await {
        let id = [email["id"].as_str().unwrap().to_owned()];
        Source.destroy("Email", &member.id, &id).await;
    }

    // The same list with a name of its own. It stays the same object, and mail to it is never
    // lost, also if the work is cut off in the middle.
    let secret = HiddenName::new(Uuid::new_v4());
    let after = ForwarderRequest {
        list: Some(secret),
        ..before.clone()
    };
    for _ in 0..2 {
        assert_eq!(engine.provide_forwarder(after.clone()).await.unwrap(), id);
        let there = engine.lookups().await.unwrap().doors;
        assert_eq!(there.get(&staff), Some(&secret));
    }
    let all = engine.list_forwarders().await.unwrap();
    let found = all.iter().find(|f| f.id == id).unwrap();
    assert_eq!(
        (&*found.address, found.hidden_name),
        (&*staff, Some(secret))
    );
    // Now the name is like any that is unknown. The boss gets what the filter sends there, and his
    // own copy of the other list; the server refuses what the forwarding address sends there.
    send("new");
    for way in &ways[1..] {
        let subject = format!("new {way}");
        eventually(&subject, || async {
            has(Source, &boss.id, &subject).await == 1
        })
        .await;
    }
    let strangers = Source.deliver("y@outside.test", &staff, &message("no"));
    assert!(strangers.starts_with("550 5.7.1"), "{strangers}");
    for direct in [
        known,
        at(&secret.local_part()),
        at(&secret.local_part().to_uppercase()),
    ] {
        let answer = Source.deliver("y@outside.test", &direct, &message("no"));
        assert!(answer.starts_with("550 5.1.1"), "{answer}");
    }
    assert_eq!(Source.emails(&member.id).await.len(), 0);

    // A colleague reaches it, and neither he nor a member learns the name.
    let seen = writes(Source, &eve, &staff, "from a colleague").await;
    eventually("the list works", || async {
        has(Source, &member.id, "from a colleague").await == 1
    })
    .await;
    // Later than all the others, and the only one.
    assert_eq!(Source.emails(&member.id).await.len(), 1);
    let mut seen = seen + &read_all(Source, &member.id).await;
    // The public name is there, so the headers were really read.
    assert!(seen.contains(&staff), "{seen}");
    // Nor does the directory of the server say it, also when asked for a list by its number.
    let who = Some((&*eve.address, PASSWORD));
    let number = (0..100_000).find(|n| id_text(*n) == id.0).unwrap();
    let by_number = id_text((LIST_PRINCIPAL << 32) | number);
    for (method, arguments) in [
        ("Principal/get", json!({"accountId": eve.id, "ids": null})),
        (
            "Principal/get",
            json!({"accountId": eve.id, "ids": [by_number]}),
        ),
        ("Principal/query", json!({"accountId": eve.id})),
        (
            "Principal/query",
            json!({"accountId": eve.id, "filter": {"email": staff}}),
        ),
        (
            "x:MailingList/get",
            json!({"accountId": eve.id, "ids": null}),
        ),
        (
            "x:MailingList/get",
            json!({"accountId": eve.id, "ids": [id.0]}),
        ),
        (
            "x:MemoryLookupKeyValue/get",
            json!({"accountId": eve.id, "ids": null}),
        ),
        ("Identity/get", json!({"accountId": eve.id, "ids": null})),
    ] {
        seen += &Source.post(who, method, arguments).await.to_string();
    }
    let looks_like_it = "resellermail-list-";
    assert!(!seen.contains(looks_like_it), "{seen}");

    engine.delete_forwarder(&id, list).await.unwrap();
    let left = engine.lookups().await.unwrap().doors;
    assert!(!left.contains_key(&staff), "{left:?}");
    for (id, owner) in [forwarder, other] {
        engine.delete_forwarder(&id, owner).await.unwrap();
    }
    for address in [staff, at("other")] {
        engine.set_list(&address, None).await.unwrap();
    }
    engine.set_catch_all(&home, None).await.unwrap();
    world
        .items
        .iter_mut()
        .for_each(|item| item.target_id = None);
    world.remove().await;
}

#[tokio::test]
#[ignore = "needs two running servers; use scripts/test-move-engine.sh"]
async fn a_domain_with_its_mx_somewhere_else_moves_as_well() {
    let mut world = World::new(&["here"]).await;
    let name = world.main().name.clone();
    let source = Source.engine();
    source
        .set_elsewhere(&world.domain(Source), true)
        .await
        .unwrap();
    source.refresh().await.unwrap();
    let unknown = format!("there@{name}");
    let refused = Source.deliver("y@outside.test", &unknown, &message("no"));
    assert!(refused.starts_with("550"), "{refused}");
    world.job.domains[0].elsewhere = true;
    let mover = world.prepare().await;
    world.copy(&*mover).await;
    world.check(&*mover).await;
    mover.prepare_rules().await.unwrap();
    mover.switch_target(world.main().id, true).await.unwrap();
    mover.redirect(world.main().id, false).await.unwrap();
    mover.leave_source().await.unwrap();
    mover.refresh().await.unwrap();
    // Moved and elsewhere at once: a mailbox gets its mail whichever server it reaches.
    let here = world.items[0].address.clone();
    for node in [Source, Target] {
        let subject = format!("by {node:?}");
        assert_eq!(
            node.deliver("y@outside.test", &here, &message(&subject)),
            "250"
        );
        eventually(&subject, || async {
            has(Target, world.t(0), &subject).await == 1
        })
        .await;
    }
    assert!(!source.lookups().await.unwrap().elsewhere.contains(&name));
    assert!(
        Target
            .engine()
            .lookups()
            .await
            .unwrap()
            .elsewhere
            .contains(&name)
    );
    // Nobody has this name here, and it must not go round in circles.
    let refused = Target.deliver("y@outside.test", &unknown, &message("no"));
    assert!(refused.starts_with("550"), "{refused}");
    Source.deliver("y@outside.test", &unknown, &message("no"));
    eventually("the end of the queue", || async {
        mover.drained().await.unwrap()
    })
    .await;
    mover.end().await.unwrap();
    Target
        .engine()
        .set_elsewhere(&world.domain(Target), false)
        .await
        .unwrap();
    give_up(world).await;
}

// Speed -------------------------------------------------------------------------

/// `MOVE_SPEED=MESSAGES,BYTES,FOLDERS`
#[tokio::test]
#[ignore = "takes long; use MOVE_SPEED=50000,2000,5 scripts/test-move-engine.sh speed"]
async fn speed() {
    let Ok(wanted) = std::env::var("MOVE_SPEED") else {
        return;
    };
    let wanted: Vec<usize> = wanted.split(',').map(|n| n.parse().unwrap()).collect();
    let (count, size) = (wanted[0], wanted[1]);
    let mut world = World::new(&["speed"]).await;
    let a = world.s(0).to_owned();
    let mut folders = vec![Source.folder(&a, "inbox").await];
    for i in 1..wanted[2] {
        folders.push(
            Source
                .create("Mailbox", &a, json!({"name": format!("f{i}")}))
                .await,
        );
    }
    // Each upload is used many times, but each message is one of its own.
    let started = Instant::now();
    let numbers: Vec<usize> = (0..count).collect();
    let mut line = [0_u8; 78];
    let mut storing = tokio::task::JoinSet::new();
    for numbers in numbers.chunks((40_000_000 / size).clamp(1, 400)) {
        let mails: Vec<Mail> = numbers
            .iter()
            .map(|i| {
                let mut mail = mail(&format!("number {i}"), &folders[i % folders.len()]);
                while mail.content.len() < size {
                    for (at, byte) in line.iter_mut().enumerate() {
                        *byte = b'A' + ((i * 31 + at * 7 + mail.content.len() * 13) % 53) as u8;
                    }
                    line[76..].copy_from_slice(b"\r\n");
                    mail.content.extend(line);
                }
                mail.received_at = format!(
                    "2024-01-{:02}T{:02}:{:02}:{:02}Z",
                    1 + i / 86400,
                    i / 3600 % 24,
                    i / 60 % 60,
                    i % 60
                );
                mail
            })
            .collect();
        let a = a.clone();
        storing.spawn(async move { Source.store(&a, &mails).await });
        if storing.len() == 3 {
            storing.join_next().await.unwrap().unwrap();
        }
    }
    storing.join_all().await;
    println!("stored after {:?}", started.elapsed());
    let mover = world.prepare().await;
    let item = world.items[0].clone();
    let started = Instant::now();
    let mut slices = 0;
    loop {
        let slice = Instant::now();
        let step = mover.copy(&item, &Progress::default()).await.unwrap();
        slices += 1;
        println!(
            "slice {:?}: {}/{} after {:?}",
            slice.elapsed(),
            step.copied,
            step.found,
            started.elapsed()
        );
        if step.done {
            break;
        }
    }
    let seconds = started.elapsed().as_secs_f64();
    println!(
        "{count} messages of {size} bytes: {seconds:.0} s, {:.0} messages/s, {:.1} MB/s, {slices} slices",
        count as f64 / seconds,
        (count * size) as f64 / seconds / 1e6
    );
    let started = Instant::now();
    copy(&*mover, &item).await;
    println!("a run without changes: {:?}", started.elapsed());
    mover.copy_rest(&item).await.unwrap();
    let started = Instant::now();
    world.check(&*mover).await;
    println!("comparison: {:?}", started.elapsed());
    // More changes than the server remembers.
    let started = Instant::now();
    let emails = Source.emails(&a).await;
    for emails in emails[..count / 3].chunks(500) {
        let patch: serde_json::Map<String, Value> = emails
            .iter()
            .map(|e| {
                (
                    e["id"].as_str().unwrap().to_owned(),
                    json!({"keywords/$seen": true}),
                )
            })
            .collect();
        Source
            .call("Email/set", json!({"accountId": a, "update": patch}))
            .await;
    }
    println!("{} flags set in {:?}", count / 3, started.elapsed());
    let started = Instant::now();
    copy(&*mover, &item).await;
    println!("copied in {:?}", started.elapsed());
    world.check(&*mover).await;
    let started = Instant::now();
    mover.finish_item(&item).await.unwrap();
    println!("finished in {:?}", started.elapsed());
    mover.end().await.unwrap();
    world.remove().await;
}
