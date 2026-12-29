//! Old mail comes from one running mail server to another one, brought by the real program,
//! which is killed again and again: `scripts/test-imports.sh`. Without the servers there is
//! nothing to test.

use std::{
    collections::BTreeMap,
    process::Command,
    time::{Duration, Instant},
};

use resellermail_mail_engine::{
    AccountAccess, AccountRef, AccountSettings, AccountUses, CreateAccountRequest,
    CreateDomainRequest, DomainRef, MailEngine, StalwartEngine,
};
use resellermail_mail_imports::password_context;
use secrecy::ExposeSecret;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    imports_work::{Lab, sealer},
    moves_live::env,
    world::{encryption_keys, two_step_keys},
};

/// Of the old mailbox and the new one.
const PASSWORD: &str = "live-Horse-Battery-41";
const DAY: i64 = 86_400;

/// A mailbox on one of the two servers, as its owner sees it.
struct Owner {
    server: &'static str,
    address: String,
    account: AccountRef,
    engine: StalwartEngine,
}

impl Owner {
    async fn new(server: &'static str, address: &str) -> Self {
        let key = env(server, "PROVISIONING_KEY");
        let engine = StalwartEngine::new(&env(server, "URL"), key.into(), None).unwrap();
        let (local, name) = address.split_once('@').unwrap();
        let owner_ref = Uuid::new_v4();
        let request = CreateDomainRequest {
            name: name.into(),
            owner_ref,
        };
        let id = engine.create_domain(request).await.unwrap().value.id;
        let request = CreateAccountRequest {
            domain: DomainRef { id, owner_ref },
            local_part: local.into(),
            owner_ref: Uuid::new_v4(),
            password: PASSWORD.into(),
            quota_bytes: 100_000_000,
        };
        let account = engine.create_account(request).await.unwrap().value;
        let owner = Self {
            server,
            address: address.into(),
            account,
            engine,
        };
        owner.quota(100_000_000).await;
        owner
    }

    async fn quota(&self, quota_bytes: u64) {
        let settings = AccountSettings {
            display_name: None,
            quota_bytes,
            aliases: vec![],
            mirrored: vec![],
            access: AccountAccess::Full,
            allowed: AccountUses::ALL,
            locked: false,
            networks: Vec::new(),
            programs_only: false,
            active_sync: false,
            app_password_place: false,
        };
        let done = self
            .engine
            .configure_account(&self.account, &settings)
            .await;
        done.unwrap();
    }

    async fn call(&self, method: &str, mut arguments: Value) -> Value {
        arguments["accountId"] = json!(self.account.id);
        let using = [
            "urn:ietf:params:jmap:core",
            "urn:ietf:params:jmap:mail",
            "urn:ietf:params:jmap:blob",
        ];
        let body = json!({"using": using, "methodCalls": [[method, arguments, "0"]]});
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let request = client
            .post(format!("{}/jmap/", env(self.server, "URL")))
            .basic_auth(&self.address, Some(PASSWORD));
        let reply = request.json(&body).send().await.unwrap();
        let mut reply: Value = reply.json().await.unwrap();
        let answer = &mut reply["methodResponses"][0];
        assert_eq!(answer[0], method, "{answer}");
        for wrong in ["notCreated", "notUpdated", "notDestroyed"] {
            let none = answer[1][wrong]
                .as_object()
                .is_none_or(serde_json::Map::is_empty);
            assert!(none, "{method}: {answer}");
        }
        answer[1].take()
    }

    /// By role, or by path.
    async fn folders(&self) -> BTreeMap<String, String> {
        let list = self.call("Mailbox/get", json!({"ids": null})).await;
        let list = list["list"].as_array().unwrap();
        let path = |id: &Value| {
            let mut names = Vec::new();
            let mut next = id.clone();
            while let Some(folder) = list.iter().find(|folder| folder["id"] == next) {
                if let Some(role) = folder["role"].as_str() {
                    names.push(role.to_owned());
                    break;
                }
                names.push(folder["name"].as_str().unwrap().to_owned());
                next = folder["parentId"].clone();
            }
            names.reverse();
            names.join("/")
        };
        let named = |folder: &Value| (path(&folder["id"]), text(&folder["id"]));
        list.iter().map(named).collect()
    }

    async fn folder(&self, name: &str, parent: Option<&str>) -> String {
        let new = json!({"create": {"n": {"name": name, "parentId": parent}}});
        text(&self.call("Mailbox/set", new).await["created"]["n"]["id"])
    }

    async fn add(&self, content: &str, at: i64, folder: &str, keywords: &[&str]) -> String {
        let blob = json!({"create": {"b": {"data": [{"data:asText": content}]}}});
        let blob = self.call("Blob/upload", blob).await["created"]["b"]["id"].take();
        let at = time::OffsetDateTime::from_unix_timestamp(at).unwrap();
        let at = at
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap();
        let keywords: BTreeMap<_, _> = keywords.iter().map(|word| (*word, true)).collect();
        let mail = json!({"blobId": blob, "mailboxIds": {folder: true}, "receivedAt": at,
            "keywords": keywords});
        let done = self
            .call("Email/import", json!({"emails": {"m": mail}}))
            .await;
        text(&done["created"]["m"]["id"])
    }

    async fn change(&self, what: Value) {
        self.call("Email/set", what).await;
    }

    async fn ids(&self) -> Vec<String> {
        let mut ids: Vec<Value> = Vec::new();
        loop {
            let query = json!({"limit": 500, "position": ids.len()});
            let page = self.call("Email/query", query).await["ids"].take();
            let page = page.as_array().unwrap().clone();
            if page.is_empty() {
                return ids.iter().map(text).collect();
            }
            ids.extend(page);
        }
    }

    /// Content, folder, time and flags of each message, sorted.
    async fn all(&self, leave_out: &[&str]) -> Vec<String> {
        let folders = self.folders().await;
        let name = |id: &String| folders.iter().find(|(_, known)| *known == id).unwrap().0;
        let mut found = Vec::new();
        for ids in self.ids().await.chunks(100) {
            let properties = ["blobId", "mailboxIds", "receivedAt", "keywords", "size"];
            let get = json!({"ids": ids, "properties": properties});
            let mails = self.call("Email/get", get).await["list"].take();
            let blobs: Vec<_> = mails
                .as_array()
                .unwrap()
                .iter()
                .map(|m| &m["blobId"])
                .collect();
            let get = json!({"ids": blobs, "properties": ["digest:sha-256"]});
            let digests = self.call("Blob/get", get).await["list"].take();
            let digests = digests.as_array().unwrap();
            for mail in mails.as_array().unwrap() {
                let digest = digests
                    .iter()
                    .find(|blob| blob["id"] == mail["blobId"])
                    .unwrap();
                let keys = |field: &str| -> Vec<String> {
                    mail[field].as_object().unwrap().keys().cloned().collect()
                };
                let mut keywords = keys("keywords");
                // The server's own.
                keywords.retain(|word| !word.starts_with("$has"));
                keywords.sort();
                let mailboxes = keys("mailboxIds");
                let folders: Vec<&str> = mailboxes.iter().map(|id| &**name(id)).collect();
                if folders.iter().any(|folder| leave_out.contains(folder)) {
                    continue;
                }
                found.push(format!(
                    "{} {} {} {folders:?} {keywords:?}",
                    text(&digest["digest:sha-256"]),
                    mail["size"],
                    text(&mail["receivedAt"])
                ));
            }
        }
        found.sort();
        found
    }
}

fn text(value: &Value) -> String {
    let text = value.as_str();
    text.unwrap_or_else(|| panic!("no text: {value}"))
        .to_owned()
}

/// Of many sizes, some with the same one.
fn letter(number: usize) -> String {
    let filler = "All work and no play. ".repeat(match number % 7 {
        0 => 4000,
        1 => 0,
        rest => rest * 11,
    });
    format!(
        "From: Bert <bert@outside.test>\r\nTo: anna@old.test\r\nSubject: Letter {number:05}\r\n\
         Date: Mon, 14 Sep 2020 12:{:02}:00 +0000\r\nMessage-ID: <{number}@outside.test>\r\n\r\n{filler}\r\n",
        number % 60
    )
}

/// The old mailbox, the new one, and the database between them.
struct Live {
    lab: Lab,
    old: Owner,
    new: Owner,
    worker: String,
}

impl Live {
    async fn new(protocol: &str) -> Self {
        let code = Uuid::new_v4().simple().to_string();
        let new = Owner::new("target", &format!("anna@n{code}.example")).await;
        let old = Owner::new("source", &format!("anna@o{code}.example")).await;
        let mut lab = Lab::at(&format!("n{code}.example")).await;
        lab.w.sql("DELETE FROM imports.jobs").await;
        lab.import(protocol, "running").await;
        let sealed = sealer().seal(&password_context(lab.id), PASSWORD.as_bytes());
        sqlx::query("UPDATE imports.mailboxes SET password_sealed = $1, source_user = $2")
            .bind(sealed.unwrap())
            .bind(&old.address)
            .execute(&lab.w.root)
            .await
            .unwrap();
        sqlx::query("UPDATE mail.mailboxes SET engine_id = $1")
            .bind(&new.account.id)
            .execute(&lab.w.root)
            .await
            .unwrap();
        lab.w
            .sql("UPDATE imports.jobs SET host = 'mail.source.test', hold_days = 0")
            .await;
        Self {
            lab,
            old,
            new,
            worker: format!(
                "{}worker-{}",
                std::env::var("IMPORT_PREFIX").unwrap(),
                &code[..8]
            ),
        }
    }

    /// Starts the real program in the network of the servers.
    async fn start(&self) {
        // The lease of a killed one has ended. That takes three minutes, and what counts of them:
        // for five seconds the mail server does not say what a request brought that was broken
        // off while it was stored.
        if self
            .is("EXISTS (SELECT 1 FROM imports.batches WHERE done_at IS NULL)")
            .await
        {
            tokio::time::sleep(Duration::from_secs(6)).await;
        }
        self.lab
            .w
            .sql(
                "UPDATE imports.worker SET seen_at = now() - interval '3 minutes';
                 UPDATE imports.mailboxes SET leased_until = NULL, next_run_at = now()",
            )
            .await;
        self.remove();
        let database: String = sqlx::query_scalar("SELECT current_database()::text")
            .fetch_one(&self.lab.w.root)
            .await
            .unwrap();
        let of = |name: &str| std::env::var(name).unwrap();
        let settings = [
            ("RM__ENVIRONMENT", "development".to_owned()),
            (
                "RM__DATABASE__URL",
                format!(
                    "postgres://platform_app:test@{}/{database}",
                    of("IMPORT_DATABASE")
                ),
            ),
            (
                "RM__EMAILS__ENCRYPTION_KEYS",
                two_step_keys().expose_secret().into(),
            ),
            (
                "RM__IMPORTS__ENCRYPTION_KEYS",
                encryption_keys().expose_secret().into(),
            ),
            ("RM__IMPORTS__ALLOWED_NETWORKS", of("IMPORT_NETWORK")),
            ("RM__IMPORTS__EXTRA_CA_PATH", "/ca.crt".into()),
            ("RM__IMPORT_NODES__NODE01__BASE_URL", of("IMPORT_TARGET")),
            (
                "RM__IMPORT_NODES__NODE01__API_KEY",
                env("target", "IMPORT_KEY"),
            ),
            ("RM__PORTALS__ADMIN_URL", "https://admin.test".into()),
            ("RM__PORTALS__RESELLER_URL", "https://reseller.test".into()),
            ("RM__PORTALS__CUSTOMER_URL", "https://portal.test".into()),
            (
                "RM__PORTALS__BRAND_URL",
                "https://{brand}.brands.test".into(),
            ),
            ("RM__PORTALS__WEBMAIL_URL", "https://webmail.test".into()),
            (
                "RM__PORTALS__BRAND_WEBMAIL_URL",
                "https://{brand}-mail.brands.test".into(),
            ),
        ];
        let mut command = Command::new("docker");
        command.args([
            "run",
            "-d",
            "--name",
            &self.worker,
            "--memory",
            "1g",
            "--cpus",
            "1",
        ]);
        command.args([
            "--read-only",
            "--cap-drop",
            "ALL",
            "--network",
            &of("IMPORT_DOCKER_NETWORK"),
        ]);
        command.args(["-v", &format!("{}:/worker:ro", of("IMPORT_WORKER"))]);
        command.args(["-v", &format!("{}:/ca.crt:ro", of("IMPORT_CA"))]);
        for (name, value) in settings {
            command.env(name, value).args(["-e", name]);
        }
        command.args([&of("IMPORT_IMAGE"), "/worker"]);
        let done = command.output().unwrap();
        assert!(
            done.status.success(),
            "{}",
            String::from_utf8_lossy(&done.stderr)
        );
    }

    fn docker(&self, command: &str) -> String {
        let done = Command::new("docker")
            .args([command, &self.worker])
            .output()
            .unwrap();
        String::from_utf8_lossy(&done.stdout).into_owned() + &String::from_utf8_lossy(&done.stderr)
    }

    fn kill(&self) {
        self.docker("kill");
    }

    fn remove(&self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", &self.worker])
            .output();
    }

    async fn is(&self, condition: &str) -> bool {
        let sql = format!("SELECT coalesce({condition}, false) FROM imports.mailboxes i");
        let is = sqlx::query_scalar(sqlx::AssertSqlSafe(sql));
        is.fetch_one(&self.lab.w.root).await.unwrap()
    }

    async fn until(&self, condition: &str) {
        let end = Instant::now() + Duration::from_secs(180);
        while !self.is(condition).await {
            if Instant::now() > end {
                let state = self.lab.state().await;
                panic!("not {condition}: {state:?}\n{}", self.docker("logs"));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Kills the program after this time, and starts it again. `false`: it was done before.
    async fn cut(&self, rounds: i64, milliseconds: u64) -> bool {
        self.start().await;
        // From the moment on when it works.
        self.until(&format!("leased_until IS NOT NULL OR rounds >= {rounds}"))
            .await;
        tokio::time::sleep(Duration::from_millis(milliseconds)).await;
        self.kill();
        !self.is(&format!("rounds >= {rounds}")).await
    }

    async fn round(&self, rounds: i64) {
        self.start().await;
        self.until(&format!("rounds >= {rounds}")).await;
        self.kill();
    }

    async fn assert_same(&self) {
        let out = ["trash", "junk"];
        let (old, new) = (self.old.all(&out).await, self.new.all(&[]).await);
        let missing: Vec<_> = old.iter().filter(|mail| !new.contains(mail)).collect();
        let more: Vec<_> = new.iter().filter(|mail| !old.contains(mail)).collect();
        assert!(
            old == new,
            "{} there, {} here\nmissing {missing:#?}\nmore {more:#?}",
            old.len(),
            new.len()
        );
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.remove();
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn imap_killed_again_and_again() {
    if std::env::var("IMPORT_WORKER").is_err() {
        return;
    }
    let live = Live::new("imap").await;
    let old = &live.old;
    let first = old.folders().await;
    let project = old.folder("Projects", None).await;
    let year = old.folder("Größe & Büro/2024", Some(&project)).await;
    let now = live.lab.now;
    let places = [
        &first["inbox"],
        &first["sent"],
        &project,
        &year,
        &first["trash"],
        &first["junk"],
    ];
    let flags: [&[&str]; 4] = [
        &["$seen"],
        &[],
        &["$seen", "$answered"],
        &["$flagged", "project-7"],
    ];
    let mut ids = Vec::new();
    for number in 0..400 {
        // Several in one second.
        let at = now - 900 * DAY + (number / 3) as i64 * 7000;
        let place = places[number % places.len()];
        ids.push(old.add(&letter(number), at, place, flags[number % 4]).await);
    }
    // The same content twice, at the same time.
    old.add(&letter(1), now - 900 * DAY, &project, &[]).await;
    old.add(&letter(1), now - 900 * DAY, &project, &[]).await;

    let (mut kills, mut open) = (0, 0);
    for step in 0..40 {
        if !live.cut(1, 60 + step * 45 % 700).await {
            break;
        }
        kills += 1;
        open += i32::from(
            live.is("EXISTS (SELECT 1 FROM imports.batches WHERE done_at IS NULL)")
                .await,
        );
    }
    live.round(1).await;
    println!("round 1: killed {kills} times, {open} times with a batch under way");
    assert!(kills >= 5 && open >= 1, "{kills} {open}");
    live.assert_same().await;

    // Meanwhile at the old mailbox: messages moved, a folder renamed and made anew.
    let rename = json!({"update": {project.clone(): {"name": "Former projects"}}});
    old.call("Mailbox/set", rename).await;
    let again = old.folder("Projects", None).await;
    let mut update = serde_json::Map::new();
    for id in ids.iter().skip(2).step_by(6) {
        update.insert(id.clone(), json!({"mailboxIds": {again.clone(): true}}));
    }
    // The first one of the inbox.
    update.insert(ids[0].clone(), json!({"mailboxIds": {year.clone(): true}}));
    let first_round = live.new.ids().await;
    let before = first_round.len();
    old.change(json!({"update": update})).await;
    for number in 400..430 {
        old.add(&letter(number), now - DAY, &first["inbox"], &[])
            .await;
    }
    let mut kills = 0;
    while kills < 8 && live.cut(2, 100 + kills * 90).await {
        kills += 1;
    }
    live.round(2).await;
    println!("round 2: killed {kills} times");
    let contents = |all: Vec<String>| {
        // Without folder: what was moved there stays here where it was.
        let mut all: Vec<_> = all
            .iter()
            .map(|m| m.split(" [").next().unwrap().to_owned())
            .collect();
        all.sort();
        all
    };
    let there = contents(old.all(&["trash", "junk"]).await);
    let here = contents(live.new.all(&[]).await);
    assert_eq!(here.len(), before + 30);
    assert_eq!(there, here);

    // As after a restore of both: the notes are gone, and at the new server what came last.
    // Time and size decide then. That is right because a server loses the end, not the middle.
    let mut lost = live.new.ids().await;
    lost.retain(|id| !first_round.contains(id));
    assert_eq!(lost.len(), 30);
    live.new.change(json!({"destroy": lost})).await;
    live.lab
        .w
        .sql(
            "DELETE FROM imports.batches;
             UPDATE imports.mailboxes SET careful = true;
             UPDATE imports.folders SET cursor = NULL",
        )
        .await;
    let mut kills = 0;
    while kills < 8 && live.cut(3, 100 + kills * 90).await {
        kills += 1;
    }
    live.round(3).await;
    println!("round 3, after a restore: killed {kills} times");
    assert_eq!(contents(live.new.all(&[]).await), there);
    // The new one can be read, and the program said nothing about passwords.
    let logs = live.docker("logs");
    assert!(!logs.contains(PASSWORD) && !logs.contains(&env("target", "IMPORT_KEY")));
    assert!(logs.contains("import-worker"), "{logs}");
}

#[tokio::test]
#[ignore = "needs services"]
async fn pop3_killed_again_and_again() {
    if std::env::var("IMPORT_WORKER").is_err() {
        return;
    }
    let live = Live::new("pop3").await;
    let inbox = live.old.folders().await["inbox"].clone();
    // The time comes from the topmost Received line, or else from Date.
    let date = 1_600_084_800;
    for number in 0..150 {
        let at = date + (number % 60) as i64 * 60;
        live.old.add(&letter(number), at, &inbox, &["$seen"]).await;
    }
    let mut kills = 0;
    while kills < 12 && live.cut(1, 50 + kills * 60).await {
        kills += 1;
    }
    live.round(1).await;
    println!("killed {kills} times");
    live.assert_same().await;
    live.old
        .add(&letter(200), date + 1200, &inbox, &["$seen"])
        .await;
    live.round(2).await;
    live.assert_same().await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_full_mailbox_and_a_suspended_customer_wait() {
    if std::env::var("IMPORT_WORKER").is_err() {
        return;
    }
    let live = Live::new("imap").await;
    let inbox = live.old.folders().await["inbox"].clone();
    for number in 0..120 {
        let at = live.lab.now - 400 * DAY + number as i64;
        live.old.add(&letter(number * 7), at, &inbox, &[]).await;
    }
    // 120 letters of 88 KB.
    live.new.quota(8_000_000).await;
    live.start().await;
    live.until("problem = 'mailbox_full'").await;
    let some = live.new.all(&[]).await.len();
    // Never more than 90 %.
    assert!((1..=81).contains(&some), "{some}");
    live.lab
        .w
        .sql("UPDATE customer.customers SET status = 'suspended', suspension_reason = 'billing'")
        .await;
    live.new.quota(100_000_000).await;
    let due = "UPDATE imports.mailboxes SET next_run_at = now()";
    live.lab.w.sql(due).await;
    live.until("problem = 'suspended'").await;
    assert_eq!(live.new.all(&[]).await.len(), some);
    live.lab
        .w
        .sql("UPDATE customer.customers SET status = 'active', suspension_reason = NULL")
        .await;
    live.lab.w.sql(due).await;
    live.until("rounds = 1").await;
    live.assert_same().await;
    // Ends in peace, and makes room at once for the next one.
    let done = Command::new("docker")
        .args(["stop", "-t", "20", &live.worker])
        .output();
    assert!(done.unwrap().status.success());
    let free: bool = sqlx::query_scalar("SELECT instance IS NULL FROM imports.worker")
        .fetch_one(&live.lab.w.root)
        .await
        .unwrap();
    assert!(free, "{}", live.docker("logs"));
}
