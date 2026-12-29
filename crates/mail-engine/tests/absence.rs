//! Automatic replies on a running server, and what their key can do: `scripts/test-move-engine.sh`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout
)]

use std::{
    io::{BufRead, BufReader, Write},
    net::TcpStream,
    time::Duration,
};

use base64::prelude::{BASE64_STANDARD, Engine as _};
use resellermail_mail_engine::*;
use serde_json::{Value, json};
use time::OffsetDateTime;
use uuid::Uuid;

const PASSWORD: &str = "absent-Horse-Battery-41";
const FILTERS: &str = "require [\"fileinto\", \"mailbox\"];\n\
    if header :contains \"subject\" \"invoice\" { fileinto :create \"Invoices\"; stop; }\n";

fn env(name: &str) -> String {
    std::env::var(format!("MOVE_{name}")).unwrap_or_else(|_| panic!("MOVE_{name} is not set"))
}

fn http() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

fn replies() -> StalwartAbsences {
    StalwartAbsences::new(&env("TARGET_URL"), env("TARGET_ABSENCE_KEY").into(), None).unwrap()
}

/// `None`: the key for automatic replies.
type Who<'a> = Option<&'a str>;

fn sign(request: reqwest::RequestBuilder, who: Who) -> reqwest::RequestBuilder {
    match who {
        Some(user) => request.basic_auth(user, Some(PASSWORD)),
        None => request.bearer_auth(env("TARGET_ABSENCE_KEY")),
    }
}

async fn ask(who: Who<'_>, method: &str, arguments: Value) -> Value {
    let using = [
        "core",
        "mail",
        "submission",
        "blob",
        "vacationresponse",
        "sieve",
        "principals",
        "quota",
        "calendars",
        "contacts",
        "filenode",
        "mdn",
    ];
    let mut using: Vec<_> = using
        .map(|name| format!("urn:ietf:params:jmap:{name}"))
        .into();
    using.push("urn:stalwart:jmap".into());
    let body = json!({"using": using, "methodCalls": [[method, arguments, "0"]]});
    let request = http().post(format!("{}/jmap/", env("TARGET_URL")));
    let answer = sign(request, who).json(&body).send().await.unwrap();
    let mut answer: Value = answer.json().await.unwrap();
    assert!(answer["methodResponses"].is_array(), "{method}: {answer}");
    answer["methodResponses"][0].take()
}

struct Mailbox {
    account: String,
    address: String,
}

impl Mailbox {
    async fn new() -> Self {
        let key = env("TARGET_PROVISIONING_KEY");
        let engine = StalwartEngine::new(&env("TARGET_URL"), key.into(), None).unwrap();
        let name = format!("r{}.example", Uuid::new_v4().simple());
        let owner_ref = Uuid::new_v4();
        let request = CreateDomainRequest {
            name: name.clone(),
            owner_ref,
        };
        let id = engine.create_domain(request).await.unwrap().value.id;
        let request = CreateAccountRequest {
            domain: DomainRef { id, owner_ref },
            local_part: "anna".into(),
            owner_ref: Uuid::new_v4(),
            password: PASSWORD.into(),
            quota_bytes: 50_000_000,
        };
        let account = engine.create_account(request).await.unwrap().value;
        let made = Self {
            account: account.id,
            address: format!("anna@{name}"),
        };
        made.may(&engine, AccountAccess::Full).await;
        engine.check_account(&made.as_ref()).await.unwrap();
        let other = AccountRef {
            address: format!("ben@{name}"),
            ..made.as_ref()
        };
        assert_eq!(engine.check_account(&other).await, Err(MailError::NotFound));
        made
    }
    fn as_ref(&self) -> AccountRef {
        AccountRef {
            id: self.account.clone(),
            address: self.address.clone(),
            ..Default::default()
        }
    }
    async fn may(&self, engine: &StalwartEngine, access: AccountAccess) {
        let settings = AccountSettings {
            display_name: None,
            quota_bytes: 50_000_000,
            aliases: vec![],
            mirrored: vec![],
            access,
            allowed: AccountUses::ALL,
            locked: false,
            networks: Vec::new(),
            programs_only: false,
            active_sync: false,
            app_password_place: false,
        };
        engine
            .configure_account(&self.as_ref(), &settings)
            .await
            .unwrap();
    }
    async fn upload(&self, who: Who<'_>, content: &str) -> String {
        let url = format!("{}/jmap/upload/{}/", env("TARGET_URL"), self.account);
        let request = sign(http().post(url), who).body(content.to_owned());
        let answer: Value = request.send().await.unwrap().json().await.unwrap();
        answer["blobId"].as_str().unwrap().to_owned()
    }
    /// The owner writes filters and lets them run.
    async fn filter(&self, name: &str, content: &str) -> String {
        let blob = self.upload(Some(&self.address), content).await;
        let arguments = json!({"accountId": self.account, "onSuccessActivateScript": "#s",
            "create": {"s": {"name": name, "blobId": blob}}});
        let made = ask(Some(&self.address), "SieveScript/set", arguments).await;
        made[1]["created"]["s"]["id"]
            .as_str()
            .expect("a script")
            .to_owned()
    }
    async fn active(&self) -> Option<String> {
        let arguments = json!({"accountId": self.account, "ids": null});
        let found = ask(Some(&self.address), "SieveScript/get", arguments).await;
        let scripts = found[1]["list"].as_array().unwrap();
        let active = scripts.iter().find(|script| script["isActive"] == true)?;
        Some(active["name"].as_str().unwrap().to_owned())
    }
    /// What the owner does with the reply in the webmail.
    async fn reply(&self, change: Value) {
        let arguments = json!({"accountId": self.account, "update": {"singleton": change}});
        let done = ask(Some(&self.address), "VacationResponse/set", arguments).await;
        assert!(done[1]["updated"].is_object(), "{done}");
    }
    async fn count(&self, folder: &str) -> usize {
        let owner = Some(&*self.address);
        let arguments = json!({"accountId": self.account, "ids": null});
        let folders = ask(owner, "Mailbox/get", arguments).await;
        let folders = folders[1]["list"].as_array().unwrap().iter();
        let count = |folder: &Value| folder["totalEmails"].as_u64().unwrap();
        let mut found = folders.filter(|one| one["name"] == folder);
        usize::try_from(found.next().map_or(0, count)).unwrap()
    }
}

/// A stranger writes. Every sender gets only one answer.
fn write(to: &str, subject: &str) -> String {
    let from = format!("s{}@outside.example", Uuid::new_v4().simple());
    let port: u16 = env("TARGET_SMTP").parse().unwrap();
    let mut line = BufReader::new(TcpStream::connect(("127.0.0.1", port)).unwrap());
    let mut text = String::new();
    line.read_line(&mut text).unwrap();
    let content = format!(
        "From: {from}\r\nTo: {to}\r\nSubject: {subject}\r\nMessage-ID: <{from}>\r\n\r\nhello\r\n."
    );
    for say in [
        "EHLO client.example",
        &format!("MAIL FROM:<{from}>"),
        &format!("RCPT TO:<{to}>"),
        "DATA",
        &content,
        "QUIT",
    ] {
        let say = format!("{say}\r\n");
        line.get_mut().write_all(say.as_bytes()).unwrap();
        loop {
            text.clear();
            line.read_line(&mut text).unwrap();
            if text.as_bytes().get(3) != Some(&b'-') {
                break;
            }
        }
        assert!(text.starts_with(['2', '3']), "{say}: {text}");
    }
    from
}

/// IMAP takes keys by OAUTHBEARER.
fn opens_by_imap(address: &str) -> bool {
    let port: u16 = env("TARGET_IMAPS").parse().unwrap();
    let mut tls = native_tls::TlsConnector::builder();
    tls.danger_accept_invalid_certs(true);
    tls.danger_accept_invalid_hostnames(true);
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let stream = tls.build().unwrap().connect("localhost", stream).unwrap();
    let mut line = BufReader::new(stream);
    let mut text = String::new();
    line.read_line(&mut text).unwrap();
    assert!(text.contains("OAUTHBEARER"), "{text}");
    let key = env("TARGET_ABSENCE_KEY");
    let proof = format!("n,a={address},\u{1}auth=Bearer {key}\u{1}\u{1}");
    let say = format!(
        "a AUTHENTICATE OAUTHBEARER {}\r\n",
        BASE64_STANDARD.encode(proof)
    );
    line.get_mut().write_all(say.as_bytes()).unwrap();
    text.clear();
    // The server may also hang up.
    let _ = line.read_line(&mut text);
    println!("IMAP says: {text:?}");
    text.starts_with("a OK")
}

/// The answer that the stranger got, as it arrived.
async fn answered(to: &str, wait: u64) -> Option<Value> {
    let url = format!("{}/api/v1/search?query=to:{to}", env("MAILPIT_URL"));
    for _ in 0..wait * 4 {
        let found: Value = http().get(&url).send().await.unwrap().json().await.unwrap();
        if let Some(id) = found["messages"][0]["ID"].as_str() {
            let url = format!("{}/api/v1/message/{id}", env("MAILPIT_URL"));
            return http().get(url).send().await.unwrap().json().await.ok();
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    None
}

fn reply(ends_in: i64) -> AbsenceReply {
    let now = OffsetDateTime::now_utc().replace_nanosecond(0).unwrap();
    AbsenceReply {
        subject: "Away \"now\" \\ नमस्ते ${x}".into(),
        text: "Line \"one\"\nनमस्ते\n.\nEnd ${y} \\".into(),
        starts_at: Some(now - time::Duration::minutes(1)),
        ends_at: Some(now + time::Duration::seconds(ends_in)),
    }
}

/// `false` for a while is normal: a delivery and the change before it can overlap.
async fn sorted_and_answered(mailbox: &Mailbox) -> (bool, bool) {
    let before = mailbox.count("Invoices").await;
    let from = write(&mailbox.address, "an invoice");
    let answered = answered(&from, 4).await.is_some();
    (mailbox.count("Invoices").await > before, answered)
}

#[tokio::test]
#[ignore = "needs scripts/test-move-engine.sh"]
async fn a_reply_rests_the_filters_and_gives_them_back() {
    let mailbox = Mailbox::new().await;
    let id = &mailbox.account;
    let replies = replies();
    replies.closed().await.unwrap();
    mailbox.filter("mine", FILTERS).await;
    let seen = replies.look(id).await.unwrap();
    assert!(!seen.on);
    let mine = Filters {
        name: "mine".into(),
        with_reply: false,
    };
    assert_eq!(seen.filters, Some(mine));
    assert_eq!(sorted_and_answered(&mailbox).await, (true, false));

    // The owner was faster.
    let wanted = reply(3600);
    mailbox.reply(json!({"subject": "by the owner"})).await;
    let late = replies.put(id, &seen, &wanted).await;
    assert!(
        matches!(late, Err(AbsenceError::Mail(MailError::Busy))),
        "{late:?}"
    );

    let seen = replies.look(id).await.unwrap();
    replies.put(id, &seen, &wanted).await.unwrap();
    let seen = replies.look(id).await.unwrap();
    assert!(seen.on);
    assert_eq!(seen.reply, wanted);
    assert_eq!(seen.filters, None);
    let from = write(&mailbox.address, "are you there");
    let got = answered(&from, 20).await.expect("an answer");
    assert_eq!(got["Subject"], wanted.subject);
    let text = got["Text"].as_str().unwrap().replace("\r\n", "\n");
    assert_eq!(text.trim_end(), wanted.text);

    replies.end(id, Some("mine")).await.unwrap();
    replies.end(id, Some("mine")).await.unwrap();
    assert_eq!(mailbox.active().await.as_deref(), Some("mine"));
    assert_eq!(sorted_and_answered(&mailbox).await, (true, false));
    // The text stays, so that it is known whose it was.
    let seen = replies.look(id).await.unwrap();
    assert_eq!((seen.on, seen.reply), (false, wanted));
    // Filters that are gone, or that the owner has replaced.
    mailbox.filter("other", FILTERS).await;
    replies.end(id, Some("mine")).await.unwrap();
    assert_eq!(mailbox.active().await.as_deref(), Some("other"));
    let seen = replies.look(id).await.unwrap();
    replies.put(id, &seen, &reply(3600)).await.unwrap();
    replies.end(id, Some("gone")).await.unwrap();
    assert_eq!(mailbox.active().await, None);
}

#[tokio::test]
#[ignore = "needs scripts/test-move-engine.sh"]
async fn the_last_day_stops_the_answers_and_not_the_rest() {
    let mailbox = Mailbox::new().await;
    let id = &mailbox.account;
    let replies = replies();
    mailbox.filter("mine", FILTERS).await;
    let seen = replies.look(id).await.unwrap();
    replies.put(id, &seen, &reply(1)).await.unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    // Why the worker has to end it.
    assert_eq!(sorted_and_answered(&mailbox).await, (false, false));
    assert!(replies.look(id).await.unwrap().on);

    // One that the owner has turned off is off for us, and one that was changed is another.
    mailbox
        .reply(json!({"toDate": null, "htmlBody": "<b>x</b>"}))
        .await;
    let seen = replies.look(id).await.unwrap();
    assert!(seen.on && seen.reply.ends_at.is_none());
    mailbox.reply(json!({"isEnabled": false})).await;
    assert!(!replies.look(id).await.unwrap().on);
    mailbox.reply(json!({"isEnabled": true})).await;
    mailbox.filter("newer", FILTERS).await;
    assert!(!replies.look(id).await.unwrap().on, "other filters end it");
}

#[tokio::test]
#[ignore = "needs scripts/test-move-engine.sh"]
async fn filters_that_include_the_reply_go_on_with_it() {
    let mailbox = Mailbox::new().await;
    let id = &mailbox.account;
    let replies = replies();
    let content = FILTERS.replace("\"mailbox\"]", "\"mailbox\", \"include\"]")
        + "include :personal :optional \"managed\";\n";
    mailbox.filter("both", &content).await;
    let seen = replies.look(id).await.unwrap();
    let both = Filters {
        name: "both".into(),
        with_reply: true,
    };
    assert_eq!(seen.filters, Some(both.clone()));
    replies.put(id, &seen, &reply(3600)).await.unwrap();
    let seen = replies.look(id).await.unwrap();
    assert_eq!((seen.on, seen.filters), (true, Some(both)));
    let from = write(&mailbox.address, "are you there");
    assert!(answered(&from, 20).await.is_some());
    replies.end(id, None).await.unwrap();
    assert_eq!(mailbox.active().await.as_deref(), Some("both"));
    assert!(!replies.look(id).await.unwrap().on);
}

/// A suspended mailbox answers nobody, and its reply can still be ended.
#[tokio::test]
#[ignore = "needs scripts/test-move-engine.sh"]
async fn a_blocked_mailbox_answers_nobody() {
    let mailbox = Mailbox::new().await;
    let id = &mailbox.account;
    let replies = replies();
    let key = env("TARGET_PROVISIONING_KEY");
    let engine = StalwartEngine::new(&env("TARGET_URL"), key.into(), None).unwrap();
    let seen = replies.look(id).await.unwrap();
    replies.put(id, &seen, &reply(3600)).await.unwrap();
    for access in [AccountAccess::NoSending, AccountAccess::Blocked] {
        mailbox.may(&engine, access).await;
        let from = write(&mailbox.address, "are you there");
        assert!(answered(&from, 6).await.is_none(), "{access:?}");
        assert!(replies.look(id).await.unwrap().on, "{access:?}");
    }
    replies.end(id, None).await.unwrap();
    assert!(!replies.look(id).await.unwrap().on);
    let seen = replies.look(id).await.unwrap();
    replies.put(id, &seen, &reply(3600)).await.unwrap();
    mailbox.may(&engine, AccountAccess::Full).await;
    let from = write(&mailbox.address, "are you there");
    assert!(answered(&from, 20).await.is_some());
}

#[tokio::test]
#[ignore = "needs scripts/test-move-engine.sh"]
async fn the_key_neither_reads_writes_nor_redirects_mail() {
    let mailbox = Mailbox::new().await;
    let id = mailbox.account.as_str();
    let address = mailbox.address.as_str();
    let script = mailbox.filter("mine", FILTERS).await;
    write(address, "a secret");
    let mut mail = None;
    for _ in 0..40 {
        let found = ask(Some(address), "Email/query", json!({"accountId": id})).await;
        mail = found[1]["ids"][0].as_str().map(str::to_owned);
        if mail.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let mail = mail.expect("the mail");
    let folders = json!({"accountId": id, "ids": null});
    let folders = ask(Some(address), "Mailbox/get", folders).await;
    let inbox = folders[1]["list"][0]["id"].as_str().unwrap().to_owned();
    let thief = "redirect \"thief@outside.test\";";
    let blob = mailbox.upload(None, thief).await;
    let message = "From: x@outside.test\r\nSubject: x\r\n\r\nx\r\n";
    let letter = mailbox.upload(None, message).await;

    let get = json!({"accountId": id, "ids": null});
    let query = json!({"accountId": id});
    let destroy = json!({"accountId": id, "destroy": [mail]});
    let rule = json!({"accountId": id, "create": {"r": {"name": "f", "isEnabled": true, "position": 0,
        "conditions": {"@type": "All"},
        "actions": {"redirect": {"addresses": {"thief@outside.test": true}, "keepCopy": true}}}}});
    let password = json!({"accountId": id, "create": {"p": {"description": "x"}}});
    let mut calls = vec![
        ("Email/get", json!({"accountId": id, "ids": [mail]})),
        ("Email/query", query.clone()),
        ("Email/changes", json!({"accountId": id, "sinceState": "n"})),
        ("Email/set", destroy),
        (
            "Email/import",
            json!({"accountId": id, "emails": {"m": {"blobId": letter, "mailboxIds": {inbox: true}}}}),
        ),
        ("Email/parse", json!({"accountId": id, "blobIds": [letter]})),
        (
            "Email/copy",
            json!({"accountId": id, "fromAccountId": id, "create": {}}),
        ),
        ("Mailbox/query", query.clone()),
        (
            "Mailbox/set",
            json!({"accountId": id, "create": {"m": {"name": "x"}}}),
        ),
        (
            "SearchSnippet/get",
            json!({"accountId": id, "emailIds": [mail]}),
        ),
        ("EmailSubmission/query", query.clone()),
        (
            "EmailSubmission/set",
            json!({"accountId": id, "create": {"s": {"emailId": mail, "identityId": "a"}}}),
        ),
        ("Identity/set", json!({"accountId": id, "create": {}})),
        ("SieveScript/query", query.clone()),
        (
            "SieveScript/set",
            json!({"accountId": id, "create": {"s": {"name": "thief", "blobId": blob}},
                   "onSuccessActivateScript": "#s"}),
        ),
        (
            "SieveScript/set",
            json!({"accountId": id, "update": {&script: {"blobId": blob}}}),
        ),
        (
            "SieveScript/validate",
            json!({"accountId": id, "blobId": blob}),
        ),
        ("PushSubscription/set", json!({"create": {}})),
        ("x:MailRule/set", rule),
        ("x:AppPassword/set", password.clone()),
        ("x:ApiKey/set", password),
        (
            "x:Account/set",
            json!({"update": {id: {"description": "x"}}}),
        ),
        ("x:Account/query", json!({"filter": {}})),
        ("x:Domain/query", json!({"filter": {}})),
        ("x:QueuedMessage/query", json!({"filter": {}})),
    ];
    for object in [
        "Mailbox",
        "Thread",
        "Identity",
        "EmailSubmission",
        "Principal",
        "Quota",
        "Calendar",
        "CalendarEvent",
        "AddressBook",
        "ContactCard",
        "FileNode",
        "ParticipantIdentity",
        "ShareNotification",
        "x:MailRule",
        "x:AppPassword",
        "x:ApiKey",
        "x:AccountSettings",
        "x:Account",
        "x:Domain",
    ] {
        calls.push((format!("{object}/get").leak(), get.clone()));
    }
    let count = calls.len();
    for (method, arguments) in calls {
        let got = ask(None, method, arguments).await;
        assert_eq!(
            (&got[0], &got[1]["type"]),
            (&json!("error"), &json!("forbidden")),
            "{method}: {got}"
        );
    }
    println!("{count} calls refused");
    // By the same methods the owner gets what the key does not.
    let got = ask(
        Some(address),
        "Email/get",
        json!({"accountId": id, "ids": [mail]}),
    )
    .await;
    let content = got[1]["list"][0]["blobId"].as_str().unwrap().to_owned();
    assert_eq!(got[1]["list"][0]["subject"], "a secret");

    let url = env("TARGET_URL");
    let about = sign(http().get(format!("{url}/api/account")), None);
    let about: Value = about.send().await.unwrap().json().await.unwrap();
    let mut may: Vec<String> = serde_json::from_value(about["permissions"].clone()).unwrap();
    may.sort();
    // With `jmapSieveScriptCreate` or `Update` it could send all mail to strangers.
    let six: [String; 6] = [
        "authenticate",
        "impersonate",
        "jmapSieveScriptDestroy",
        "jmapSieveScriptGet",
        "jmapVacationResponseGet",
        "jmapVacationResponseUpdate",
    ]
    .map(Into::into);
    assert_eq!(may, six);

    // Mail programs and files.
    assert!(!opens_by_imap(address), "IMAP takes the key");
    for (method, path) in [
        ("PROPFIND", format!("/dav/cal/{address}/")),
        ("PROPFIND", format!("/dav/card/{address}/")),
        ("PROPFIND", format!("/dav/file/{address}/")),
        ("GET", "/ews/exchange.asmx".into()),
    ] {
        let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let request = http().request(method, format!("{url}{path}"));
        let status = sign(request, None).send().await.unwrap().status();
        println!("{path}: {status}");
        assert!(status.is_client_error(), "{path}: {status}");
    }
    // docs/11 says so: whoever knows the long number of a message gets it. The key learns none.
    let path = format!("{url}/jmap/download/{id}/{content}/x");
    let got = sign(http().get(path), None).send().await.unwrap().status();
    println!("a message whose number is known: {got}");

    assert_eq!(mailbox.active().await.as_deref(), Some("mine"));
    // Without a sign-in it is asked before each use; with one, too, there is no Exchange.
    replies().closed().await.unwrap();
}

/// Of the server, then it takes effect.
async fn exchange(on: bool) {
    let calls = json!([
        ["x:Exchange/set", {"update": {"singleton": {"enable": on}}}, "0"],
        ["x:Action/set", {"create": {"a": {"@type": "ReloadSettings"}}}, "1"],
    ]);
    let body =
        json!({"using": ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"], "methodCalls": calls});
    let request = http().post(format!("{}/jmap/", env("TARGET_URL")));
    let request = request.basic_auth("recovery", Some(env("ADMIN_PASSWORD")));
    let answer = request.json(&body).send().await.unwrap();
    let answer: Value = answer.json().await.unwrap();
    let done = &answer["methodResponses"];
    assert!(done[0][1]["updated"].is_object(), "{answer}");
    assert!(done[1][1]["created"].is_object(), "{answer}");
    tokio::time::sleep(Duration::from_secs(1)).await;
}

async fn as_administrator(calls: Value) -> Value {
    let body =
        json!({"using": ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"], "methodCalls": calls});
    let request = http().post(format!("{}/jmap/", env("TARGET_URL")));
    let request = request.basic_auth("recovery", Some(env("ADMIN_PASSWORD")));
    let answer = request.json(&body).send().await.unwrap();
    answer.json().await.unwrap()
}

/// The rule from before. It says which addresses of the mail server answer.
async fn rule(new: Value) -> Value {
    let asked = json!([["x:Http/get", {"ids": ["singleton"]}, "0"]]);
    let mut before = as_administrator(asked).await;
    let before = before["methodResponses"][0][1]["list"][0]["allowedEndpoints"].take();
    assert!(before["match"].is_object(), "{before}");
    rule_back(new).await;
    before
}

async fn rule_back(rule: Value) {
    let done = as_administrator(json!([
        ["x:Http/set", {"update": {"singleton": {"allowedEndpoints": rule}}}, "0"],
        ["x:Action/set", {"create": {"a": {"@type": "ReloadSettings"}}}, "1"],
    ]))
    .await;
    let updated = &done["methodResponses"][0][1]["updated"];
    assert!(updated.is_object(), "{done}");
    tokio::time::sleep(Duration::from_secs(1)).await;
}

#[tokio::test]
#[ignore = "needs scripts/test-move-engine.sh"]
async fn with_exchange_open_the_key_is_not_used() {
    let mailbox = Mailbox::new().await;
    let id = &mailbox.account;
    let replies = replies();
    let seen = replies.look(id).await.unwrap();
    let ways = async || {
        [
            replies.closed().await.err(),
            replies.look(id).await.err(),
            replies.put(id, &seen, &reply(3600)).await.err(),
            replies.end(id, None).await.err(),
        ]
    };
    exchange(true).await;
    // For phones Exchange is on, and the rule closes everything that the key could open.
    let with_rule = ways().await;
    let rule = rule(json!({"match": {}, "else": "200"})).await;
    let without = ways().await;
    exchange(false).await;
    rule_back(rule).await;
    for error in with_rule {
        assert!(error.is_none(), "{error:?}");
    }
    for error in without {
        assert!(
            matches!(error, Some(AbsenceError::Exchange(401))),
            "{error:?}"
        );
    }
    assert!(!replies.look(id).await.unwrap().on);
}
