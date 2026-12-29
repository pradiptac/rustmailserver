//! Adding old mail to a mailbox of a running server: `scripts/test-move-engine.sh`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout
)]

use resellermail_mail_engine::*;
use serde_json::{Value, json};
use uuid::Uuid;

const PASSWORD: &str = "importing-Horse-Battery-41";
const AT: i64 = 1_600_000_000;

fn env(name: &str) -> String {
    std::env::var(format!("MOVE_{name}")).unwrap_or_else(|_| panic!("MOVE_{name} is not set"))
}

fn importers() -> StalwartImporters {
    StalwartImporters::new(vec![ImportNode {
        name: "node01".into(),
        base_url: env("TARGET_URL"),
        api_key: env("TARGET_IMPORT_KEY").into(),
        ca_certificate: None,
    }])
    .unwrap()
}

/// With a password, or with the key of the importer.
async fn ask(password: Option<(&str, &str)>, method: &str, arguments: Value) -> Value {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let request = client.post(format!("{}/jmap/", env("TARGET_URL")));
    let request = match password {
        Some((user, password)) => request.basic_auth(user, Some(password)),
        None => request.bearer_auth(env("TARGET_IMPORT_KEY")),
    };
    let using = [
        "urn:ietf:params:jmap:core",
        "urn:ietf:params:jmap:mail",
        "urn:ietf:params:jmap:blob",
        "urn:stalwart:jmap",
    ];
    let body = json!({"using": using, "methodCalls": [[method, arguments, "0"]]});
    let mut answer: Value = request
        .json(&body)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(answer["methodResponses"].is_array(), "{method}: {answer}");
    answer["methodResponses"][0].take()
}

struct Mailbox {
    account: String,
    address: String,
}

impl Mailbox {
    async fn new(quota_bytes: u64) -> Self {
        let engine = StalwartEngine::new(
            &env("TARGET_URL"),
            env("TARGET_PROVISIONING_KEY").into(),
            None,
        )
        .unwrap();
        let name = format!("i{}.example", Uuid::new_v4().simple());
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
            quota_bytes,
        };
        let account = engine.create_account(request).await.unwrap().value;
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
        engine.configure_account(&account, &settings).await.unwrap();
        Self {
            account: account.id,
            address: format!("anna@{name}"),
        }
    }

    fn place(&self) -> ImportPlace {
        ImportPlace {
            node: "node01".into(),
            account: self.account.clone(),
            addresses: vec![self.address.clone()],
        }
    }

    async fn open(&self) -> Box<dyn Importer> {
        importers().open(&self.place()).await.unwrap()
    }

    /// What the owner sees.
    async fn list(&self, object: &str) -> Vec<Value> {
        let arguments = json!({"accountId": self.account, "ids": null});
        let owner = Some((&*self.address, PASSWORD));
        let mut answer = ask(owner, &format!("{object}/get"), arguments).await;
        serde_json::from_value(answer[1]["list"].take()).unwrap()
    }
}

fn mail(number: i64, folder: &str) -> ImportMessage {
    let content = format!("Subject: old {number:04}\r\n\r\nbody\r\n").into_bytes();
    ImportMessage {
        stamp: Stamp {
            at: AT + number,
            bytes: content.len() as u64,
        },
        content,
        folders: vec![folder.into()],
        keywords: vec![],
    }
}

#[tokio::test]
#[ignore = "needs scripts/test-move-engine.sh"]
async fn old_mail_arrives_with_folder_time_and_flags() {
    let mailbox = Mailbox::new(50_000_000).await;
    let importer = mailbox.open().await;
    let inbox = ImportFolder::Role(ImportRole::Inbox);
    let inbox = importer.folder(&inbox).await.unwrap();
    // By default the server makes no archive.
    let archive = ImportFolder::Role(ImportRole::Archive);
    let archive = importer.folder(&archive).await.unwrap();
    let path =
        |names: &[&str]| ImportFolder::Path(names.iter().map(|name| (*name).to_owned()).collect());
    let projects = path(&["INBOX", "Projekte \u{e4}", "2024"]);
    let projects = importer.folder(&projects).await.unwrap();
    let again = mailbox.open().await;
    let same = path(&["projekte \u{c4}", "2024"]);
    assert_eq!(again.folder(&same).await.unwrap(), projects);

    let mut first = mail(1, &inbox);
    first.keywords = ["$seen", "$flagged", "Work", "$junk", "[Gmail]"]
        .map(String::from)
        .into();
    let mut second = mail(2, &projects);
    second.folders.push(archive.clone());
    let odd = fit_to_import(b"no headers".to_vec(), AT + 3);
    let third = ImportMessage {
        stamp: Stamp {
            at: AT + 3,
            bytes: odd.len() as u64,
        },
        content: odd,
        folders: vec![inbox.clone()],
        keywords: vec![],
    };
    let stamps = [first.stamp, second.stamp, third.stamp, mail(4, "").stamp];
    assert_eq!(importer.count(&stamps).await.unwrap(), [0, 0, 0, 0]);
    let taken = importer.add(vec![first, second, third]).await.unwrap();
    assert_eq!(taken, [Taken::Yes; 3]);
    assert_eq!(importer.count(&stamps).await.unwrap(), [1, 1, 1, 0]);
    // The size as well as the time has to be right.
    let larger = Stamp {
        bytes: stamps[0].bytes + 1,
        ..stamps[0]
    };
    assert_eq!(importer.count(&[larger, stamps[0]]).await.unwrap(), [0, 1]);

    let mut mails = mailbox.list("Email").await;
    mails.sort_by_key(|mail| mail["receivedAt"].as_str().unwrap().to_owned());
    assert_eq!(mails.len(), 3);
    assert_eq!(mails[0]["receivedAt"], "2020-09-13T12:26:41Z");
    // The server says itself whether there are attachments.
    let keywords = json!({"$seen": true, "$flagged": true, "work": true,
        "$hasnoattachment": true});
    assert_eq!(mails[0]["keywords"], keywords);
    assert_eq!(mails[0]["mailboxIds"], json!({ inbox: true }));
    let folders = json!({ projects: true, archive: true });
    assert_eq!(mails[1]["mailboxIds"], folders);
    let keywords = json!({"$hasnoattachment": true});
    assert_eq!(mails[1]["keywords"], keywords);
}

#[tokio::test]
#[ignore = "needs scripts/test-move-engine.sh"]
async fn messages_are_taken_in_their_order_until_the_mailbox_is_full() {
    let mailbox = Mailbox::new(300_000).await;
    let importer = mailbox.open().await;
    let inbox = ImportFolder::Role(ImportRole::Inbox);
    let inbox = importer.folder(&inbox).await.unwrap();
    let large = |number| {
        let mut large = mail(number, &inbox);
        large.content.extend(vec![b'x'; 60_000]);
        large.stamp.bytes = large.content.len() as u64;
        large
    };
    let mut mails: Vec<_> = (0..8).map(large).collect();
    mails[1] = mail(1, &inbox);
    mails[1].content = b"not a message".to_vec();
    let taken = importer.add(mails).await.unwrap();
    let full = taken.iter().position(|t| *t == Taken::Full).unwrap();
    assert!((4..8).contains(&full), "{taken:?}");
    let mut expected = [Taken::Full; 8];
    expected[..full].fill(Taken::Yes);
    expected[1] = Taken::Refused;
    assert_eq!(taken, expected);
    let room = importer.room().await.unwrap();
    assert_eq!(room.limit, Some(300_000));
    assert!(room.used > 180_000 && room.used <= 300_000, "{room:?}");
}

#[tokio::test]
#[ignore = "needs scripts/test-move-engine.sh"]
async fn folders_that_the_server_would_refuse_find_a_place() {
    let mailbox = Mailbox::new(50_000_000).await;
    let importer = mailbox.open().await;
    assert!(!importer.encrypts().await.unwrap());
    let deep = (1..=13).map(|n| format!("f{n}")).collect();
    let deep = importer.folder(&ImportFolder::Path(deep)).await.unwrap();
    let long = ImportFolder::Path(vec!["\u{20ac}".repeat(300)]);
    importer.folder(&long).await.unwrap();
    // More than the server allows. Those without a place go to the one above.
    let many = |n| ImportFolder::Path(vec!["Many".into(), format!("m{n}")]);
    let parent = ImportFolder::Path(vec!["Many".into()]);
    let parent = importer.folder(&parent).await.unwrap();
    let mut last = String::new();
    for n in 0..260 {
        last = importer.folder(&many(n)).await.unwrap();
    }
    assert_eq!(last, parent);
    let folders = mailbox.list("Mailbox").await;
    let name = |id: &str| {
        let folder = folders.iter().find(|folder| folder["id"] == id);
        folder.unwrap()["name"].clone()
    };
    assert_eq!(name(&deep), "f10 - f11 - f12 - f13");

    // One that its owner deletes in the meantime.
    let gone = importer.folder(&many(1)).await.unwrap();
    let arguments = json!({"accountId": mailbox.account, "destroy": [gone]});
    ask(Some((&mailbox.address, PASSWORD)), "Mailbox/set", arguments).await;
    let error = importer.add(vec![mail(1, &gone)]).await.unwrap_err();
    assert!(matches!(error, MailError::Busy), "{error:?}");
    let anew = importer.folder(&many(1)).await.unwrap();
    assert_ne!(anew, parent);
    let taken = importer.add(vec![mail(1, &anew)]).await.unwrap();
    assert_eq!(taken, [Taken::Yes]);
}

#[tokio::test]
#[ignore = "needs scripts/test-move-engine.sh"]
async fn another_owner_of_the_number_gets_nothing() {
    let mailbox = Mailbox::new(50_000_000).await;
    let mut place = mailbox.place();
    place.addresses = vec!["bert@elsewhere.example".into()];
    let error = importers().open(&place).await.err().unwrap();
    assert!(matches!(error, MailError::Conflict(_)), "{error:?}");
    place = mailbox.place();
    place.account = "zzzz".into();
    assert!(importers().open(&place).await.is_err());
}

#[tokio::test]
#[ignore = "needs scripts/test-move-engine.sh"]
async fn encryption_is_seen() {
    let mailbox = Mailbox::new(50_000_000).await;
    let importer = mailbox.open().await;
    let key = json!({"accountId": mailbox.account, "create": {"new": {
        "description": "x", "key": include_str!("importing-key.asc")}}});
    let owner = Some((&*mailbox.address, PASSWORD));
    let key = ask(owner, "x:PublicKey/set", key).await;
    let id = key[1]["created"]["new"]["id"].as_str();
    let id = id.unwrap_or_else(|| panic!("{key}"));
    let on = json!({"accountId": mailbox.account, "update": {"singleton": {"encryptionAtRest":
        {"@type": "Enabled", "publicKey": id, "encryptOnAppend": true, "allowSpamTraining": false}}}});
    let done = ask(owner, "x:AccountSettings/set", on).await;
    assert!(done[1]["updated"].is_object(), "{done}");
    assert!(importer.encrypts().await.unwrap());
}

/// Fails if the key of `scripts/stalwart_bootstrap.py` can do more than it should.
#[tokio::test]
#[ignore = "needs scripts/test-move-engine.sh"]
async fn the_key_can_neither_open_nor_change_nor_delete_mail() {
    let mailbox = Mailbox::new(50_000_000).await;
    let importer = mailbox.open().await;
    let inbox = ImportFolder::Role(ImportRole::Inbox);
    let inbox = importer.folder(&inbox).await.unwrap();
    importer.add(vec![mail(1, &inbox)]).await.unwrap();
    let there = mailbox.list("Email").await;
    let (id, blob) = (
        there[0]["id"].as_str().unwrap(),
        there[0]["blobId"].as_str().unwrap(),
    );
    let account = &mailbox.account;
    let refused = [
        ("Email/get", json!({"ids": [id]})),
        ("Email/changes", json!({"sinceState": "sae"})),
        ("Email/parse", json!({"blobIds": [blob]})),
        ("Blob/get", json!({"ids": [blob]})),
        (
            "Blob/lookup",
            json!({"ids": [blob], "typeNames": ["Email"]}),
        ),
        ("Thread/get", json!({"ids": [there[0]["threadId"]]})),
        (
            "SearchSnippet/get",
            json!({"emailIds": [id], "filter": {"text": "old"}}),
        ),
        ("x:Account/get", json!({"ids": null})),
        ("x:ApiKey/get", json!({"ids": null})),
        ("x:PublicKey/get", json!({"ids": null})),
    ];
    for (method, mut arguments) in refused {
        arguments["accountId"] = json!(account);
        let answer = ask(None, method, arguments).await;
        let told = answer[1]["type"] == "forbidden" || answer[1]["type"] == "unknownMethod";
        assert!(answer[0] == "error" && told, "{method}: {answer}");
    }
    // These calls answer for each object.
    let sets = [
        ("Email/set", json!({"destroy": [id]})),
        ("Email/set", json!({"update": {id: {"keywords": {}}}})),
        ("Mailbox/set", json!({"destroy": [inbox]})),
        ("Mailbox/set", json!({"update": {&inbox: {"name": "x"}}})),
        (
            "x:ApiKey/set",
            json!({"create": {"n": {"description": "x"}}}),
        ),
    ];
    for (method, mut arguments) in sets {
        arguments["accountId"] = json!(account);
        let answer = ask(None, method, arguments).await.to_string();
        assert!(answer.contains("forbidden"), "{method}: {answer}");
    }
    // Whoever names the fingerprint of a whole message may download it. The key is told
    // none but those of messages that it adds itself.
    let arguments = json!({"accountId": account, "filter": {"text": "old"}});
    let found = ask(None, "Email/query", arguments).await;
    assert_eq!(found[1]["ids"], json!([id]));
    assert!(!found.to_string().contains(blob), "{found}");
    assert_eq!(mailbox.list("Email").await, there);
}

#[tokio::test]
#[ignore = "needs scripts/test-move-engine.sh"]
async fn a_shared_mailbox_takes_old_mail_too() {
    let key = env("TARGET_PROVISIONING_KEY").into();
    let engine = StalwartEngine::new(&env("TARGET_URL"), key, None).unwrap();
    let name = format!("i{}.example", Uuid::new_v4().simple());
    let owner_ref = Uuid::new_v4();
    let request = CreateDomainRequest {
        name: name.clone(),
        owner_ref,
    };
    let id = engine.create_domain(request).await.unwrap().value.id;
    let request = CreateGroupRequest {
        domain: DomainRef { id, owner_ref },
        local_part: "support".into(),
        owner_ref: Uuid::new_v4(),
        quota_bytes: 10_000_000,
    };
    let account = engine.create_group(request).await.unwrap().value;
    let settings = AccountSettings {
        display_name: None,
        quota_bytes: 10_000_000,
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
    engine.configure_account(&account, &settings).await.unwrap();
    let mailbox = Mailbox {
        account: account.id,
        address: format!("support@{name}"),
    };
    let importer = mailbox.open().await;
    let room = importer.room().await.unwrap();
    assert_eq!(room.limit, Some(10_000_000));
    assert!(!importer.encrypts().await.unwrap());
    let inbox = ImportFolder::Role(ImportRole::Inbox);
    let inbox = importer.folder(&inbox).await.unwrap();
    let path = ImportFolder::Path(vec!["Projects".into()]);
    let projects = importer.folder(&path).await.unwrap();
    let mails = vec![mail(1, &inbox), mail(2, &projects)];
    let stamps = [mails[0].stamp, mails[1].stamp];
    assert_eq!(importer.add(mails).await.unwrap(), [Taken::Yes; 2]);
    assert_eq!(importer.count(&stamps).await.unwrap(), [1, 1]);
}
