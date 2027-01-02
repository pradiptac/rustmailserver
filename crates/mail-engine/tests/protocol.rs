//! Failure handling against a scripted HTTP server.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use resellermail_mail_engine::*;
use serde_json::{Value, json};
use wiremock::{
    Mock, MockServer, Request, Respond, ResponseTemplate,
    matchers::{header, method, path},
};

fn engine(server: &MockServer) -> StalwartEngine {
    StalwartEngine::new(&server.uri(), "API_test-key".into(), None).unwrap()
}

fn reply(method: &str, body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .set_body_json(json!({"methodResponses": [[method, body, "0"]], "sessionState": "s"}))
}

/// Answers each call with the next (expected method, response) pair.
struct Script(std::sync::Mutex<std::vec::IntoIter<(&'static str, ResponseTemplate)>>);

impl Respond for Script {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let body: Value = request.body_json().unwrap();
        let (expected, response) = self.0.lock().unwrap().next().expect("unexpected call");
        assert_eq!(body["methodCalls"][0][0], expected);
        response
    }
}

async fn server(script: Vec<(&'static str, ResponseTemplate)>) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/jmap/"))
        .and(header("authorization", "Bearer API_test-key"))
        .respond_with(Script(std::sync::Mutex::new(script.into_iter())))
        .mount(&server)
        .await;
    server
}

fn domain(owner_ref: uuid::Uuid) -> CreateDomainRequest {
    CreateDomainRequest {
        name: "example.test".into(),
        owner_ref,
    }
}

/// The domain of [`found`].
fn domain_of(owner_ref: uuid::Uuid) -> DomainRef {
    DomainRef {
        id: EngineDomainId("c".into()),
        owner_ref,
    }
}

fn found(owner: uuid::Uuid) -> ResponseTemplate {
    reply(
        "x:Domain/get",
        json!({"list": [{"id": "c", "name": "example.test", "enable": true,
            "description": format!("resellermail:{owner}")}], "notFound": []}),
    )
}

#[tokio::test]
async fn lost_create_response_is_recovered_by_rereading() {
    let owner = uuid::Uuid::new_v4();
    let server = server(vec![
        (
            "x:Domain/query",
            reply("x:Domain/query", json!({"ids": []})),
        ),
        ("x:Domain/set", ResponseTemplate::new(503)),
        (
            "x:Domain/query",
            reply("x:Domain/query", json!({"ids": ["c"]})),
        ),
        ("x:Domain/get", found(owner)),
        // It may have stored the domain and still think that there is none.
        (
            "x:Action/set",
            reply("x:Action/set", json!({"created": {"new": {"id": "a"}}})),
        ),
    ])
    .await;
    let result = engine(&server).create_domain(domain(owner)).await.unwrap();
    assert_eq!(result.value.id.0, "c");
    assert!(!result.created);
    let last = server.received_requests().await.unwrap().pop().unwrap();
    let last: Value = last.body_json().unwrap();
    assert_eq!(
        last["methodCalls"][0][1]["create"]["new"],
        json!({"@type": "InvalidateCaches"})
    );
}

#[tokio::test]
async fn another_owners_domain_is_never_adopted() {
    let server = server(vec![
        (
            "x:Domain/query",
            reply("x:Domain/query", json!({"ids": ["c"]})),
        ),
        ("x:Domain/get", found(uuid::Uuid::new_v4())),
    ])
    .await;
    let error = engine(&server)
        .create_domain(domain(uuid::Uuid::new_v4()))
        .await
        .unwrap_err();
    assert!(matches!(error, MailError::Conflict(_)), "{error:?}");
}

#[tokio::test]
async fn object_errors_inside_http_200_are_reported() {
    let refusal = json!({"notUpdated": {"b": {"type": "forbidden", "description": "no"}}});
    let server = server(vec![
        ("x:Account/get", account("bob@example.test")),
        ("x:Account/set", reply("x:Account/set", refusal)),
    ])
    .await;
    let bob = AccountRef {
        id: "b".into(),
        address: "bob@example.test".into(),
        ..Default::default()
    };
    let settings = AccountSettings {
        display_name: None,
        quota_bytes: 1,
        aliases: Vec::new(),
        mirrored: Vec::new(),
        access: AccountAccess::Full,
        allowed: AccountUses::ALL,
        locked: false,
        networks: Vec::new(),
        programs_only: false,
        active_sync: false,
        app_password_place: false,
    };
    let error = engine(&server)
        .configure_account(&bob, &settings)
        .await
        .unwrap_err();
    assert_eq!(error, MailError::Forbidden("no".into()));
}

#[tokio::test]
async fn method_and_http_errors_are_classified() {
    for (response, retryable) in [
        (
            reply(
                "error",
                json!({"type": "unknownMethod", "description": "x"}),
            ),
            false,
        ),
        (reply("error", json!({"type": "serverUnavailable"})), true),
        (ResponseTemplate::new(429), true),
        (ResponseTemplate::new(401), false),
        (ResponseTemplate::new(200).set_body_string("<html>"), false),
    ] {
        let server = server(vec![("x:Domain/query", response)]).await;
        let error = engine(&server).health().await.unwrap_err();
        assert_eq!(error.is_retryable(), retryable, "{error:?}");
    }
}

fn account(address: &str) -> ResponseTemplate {
    reply(
        "x:Account/get",
        json!({"list": [{"id": "b", "emailAddress": address, "domainId": "c",
            "permissions": {"@type": "Inherit"}}], "notFound": []}),
    )
}

#[tokio::test]
async fn deleting_a_missing_account_succeeds() {
    let gone = json!({"notDestroyed": {"b": {"type": "notFound"}}});
    let owner = uuid::Uuid::new_v4();
    let nobody = || reply("x:Account/query", json!({"ids": []}));
    for script in [
        vec![
            ("x:Account/get", missing("x:Account/get")),
            ("x:Domain/get", found(owner)),
            ("x:Account/query", nobody()),
        ],
        vec![
            ("x:Account/get", account("bob@example.test")),
            ("x:Account/set", reply("x:Account/set", gone)),
        ],
        // The ID belongs to someone else by now: no deletion is sent.
        vec![
            ("x:Account/get", account("carol@example.test")),
            ("x:Domain/get", found(owner)),
            ("x:Account/query", nobody()),
        ],
    ] {
        let server = server(script).await;
        let result = engine(&server)
            .delete_account(&domain_of(owner), &bob())
            .await;
        assert_eq!(result, Ok(()));
    }
}

fn missing(method: &str) -> ResponseTemplate {
    reply(method, json!({"list": [], "notFound": ["b"]}))
}

fn bob() -> AccountRef {
    AccountRef {
        id: "b".into(),
        address: "bob@example.test".into(),
        ..Default::default()
    }
}

/// Another ID than the server has, or another server: the mailbox is still there.
#[tokio::test]
async fn deleting_with_a_wrong_number_is_an_error() {
    let owner = uuid::Uuid::new_v4();
    let elsewhere = uuid::Uuid::new_v4();
    let ids = || reply("x:Account/query", json!({"ids": ["z"]}));
    let none = || reply("x:Account/query", json!({"ids": []}));
    for (script, expected) in [
        (
            vec![
                ("x:Account/get", account("carol@example.test")),
                ("x:Domain/get", found(owner)),
                ("x:Account/query", ids()),
                ("x:Account/query", none()),
                ("x:Account/get", account("bob@example.test")),
            ],
            "conflict",
        ),
        (
            vec![
                ("x:Account/get", missing("x:Account/get")),
                ("x:Domain/get", found(elsewhere)),
            ],
            "conflict",
        ),
        (
            vec![
                ("x:Account/get", missing("x:Account/get")),
                ("x:Domain/get", missing("x:Domain/get")),
            ],
            "missing",
        ),
    ] {
        let server = server(script).await;
        let result = engine(&server)
            .delete_account(&domain_of(owner), &bob())
            .await;
        match expected {
            "missing" => assert_eq!(result, Err(MailError::NotFound)),
            _ => assert!(matches!(result, Err(MailError::Conflict(_))), "{result:?}"),
        }
    }
}

fn marked(id: &str, name: &str, mailbox: uuid::Uuid) -> Value {
    let mut account = person(id, name);
    let mark = format!("resellermail-id-{mailbox}");
    account["aliases"] = json!({"0": {"name": mark, "domainId": "c", "enable": false}});
    account
}

/// An account that is still there under another name is not gone: its mail would stay on the
/// server for ever. The server finds only main names, so the whole domain is read.
#[tokio::test]
async fn deleting_never_overlooks_an_account_with_another_name() {
    let (owner, mailbox) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let mut with_alias = person("z", "bob.berg");
    with_alias["aliases"] = json!({"0": {"name": "bob", "domainId": "c", "enable": true}});
    let bob = AccountRef {
        mailbox: Some(mailbox),
        former: vec!["robert@example.test".into()],
        ..bob()
    };
    for there in [
        with_alias,
        marked("z", "anybody", mailbox),
        person("z", &closed_name(mailbox)),
        person("z", "robert"),
    ] {
        let server = server(vec![
            ("x:Account/get", missing("x:Account/get")),
            ("x:Domain/get", found(owner)),
            ("x:Account/query", ids(json!(["a", "z"]))),
            ("x:Account/query", ids(json!([]))),
            (
                "x:Account/get",
                accounts(json!([person("a", "anna"), there.clone()])),
            ),
        ])
        .await;
        let result = engine(&server)
            .delete_account(&domain_of(owner), &bob)
            .await;
        assert!(
            matches!(result, Err(MailError::Conflict(_))),
            "{there}: {result:?}"
        );
        let requests = server.received_requests().await.unwrap();
        let query = requests[2].body_json::<Value>().unwrap()["methodCalls"][0][1].clone();
        assert_eq!(query["filter"], json!({"domainId": "c"}));
    }
}

/// Somebody else has the ID and the address by now. His mark says so, and nothing is deleted.
#[tokio::test]
async fn deleting_never_takes_the_mailbox_of_whoever_has_the_address_now() {
    let (owner, mailbox) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let bob = AccountRef {
        mailbox: Some(mailbox),
        ..bob()
    };
    let new = marked("b", "bob", uuid::Uuid::new_v4());
    let server_of_new = server(vec![
        ("x:Account/get", accounts(json!([new.clone()]))),
        ("x:Domain/get", found(owner)),
        ("x:Account/query", ids(json!(["b"]))),
        ("x:Account/query", ids(json!([]))),
        ("x:Account/get", accounts(json!([new]))),
    ])
    .await;
    let result = engine(&server_of_new)
        .delete_account(&domain_of(owner), &bob)
        .await;
    assert_eq!(result, Ok(()));
    assert!(changes(&server_of_new).await.is_empty());

    // Its own one, whatever it is called.
    let server = server(vec![
        (
            "x:Account/get",
            accounts(json!([marked("b", "anybody", mailbox)])),
        ),
        (
            "x:Account/set",
            reply("x:Account/set", json!({"destroyed": ["b"]})),
        ),
    ])
    .await;
    let result = engine(&server)
        .delete_account(&domain_of(owner), &bob)
        .await;
    assert_eq!(result, Ok(()));
}

fn plain(access: AccountAccess, aliases: &[&str]) -> AccountSettings {
    AccountSettings {
        display_name: None,
        quota_bytes: 7,
        aliases: aliases.iter().map(|&name| name.into()).collect(),
        mirrored: Vec::new(),
        access,
        allowed: AccountUses::ALL,
        locked: false,
        networks: Vec::new(),
        programs_only: false,
        active_sync: false,
        app_password_place: false,
    }
}

/// As this version leaves an account.
fn with_quota(mut account: Value) -> Value {
    account["quotas"] = json!({"maxDiskQuota": 7, "maxAppPasswords": 0, "maxApiKeys": 0});
    account["permissions"] = usual();
    account
}

/// What nobody can do with his own mailbox: our page does it, which knows the rules.
const OWNERS: [&str; 6] = [
    "sysAccountPasswordUpdate",
    "sysApiKeyCreate",
    "sysApiKeyUpdate",
    "sysAppPasswordUpdate",
    "sysPasskeyCreate",
    "sysPasskeyUpdate",
];

fn without(names: &[&str]) -> Value {
    let off: serde_json::Map<String, Value> = names
        .iter()
        .map(|name| ((*name).into(), true.into()))
        .collect();
    json!({"@type": "Merge", "enabledPermissions": {}, "disabledPermissions": off})
}

fn usual() -> Value {
    without(&OWNERS)
}

fn caches() -> (&'static str, ResponseTemplate) {
    let done = json!({"created": {"new": {"id": "a"}}});
    ("x:Action/set", reply("x:Action/set", done))
}

fn mark_of(mailbox: uuid::Uuid) -> Value {
    json!({"name": format!("resellermail-id-{mailbox}"), "domainId": "c", "enable": false})
}

/// An account from before gets its mark, and that is no sign that somebody has changed it.
#[tokio::test]
async fn an_account_gets_its_mark_with_the_settings() {
    let mailbox = uuid::Uuid::new_v4();
    let bob = AccountRef {
        mailbox: Some(mailbox),
        ..bob()
    };
    let there = with_quota(person("b", "bob"));
    let server_of_bob = server(vec![
        ("x:Account/get", accounts(json!([there]))),
        ("x:Account/set", updated(&["b"])),
    ])
    .await;
    let settings = plain(AccountAccess::Full, &[]);
    let state = engine(&server_of_bob)
        .configure_account(&bob, &settings)
        .await;
    assert!(!state.unwrap().changed);
    assert_eq!(
        changes(&server_of_bob).await,
        [json!({"update": {"b": {"aliases": {"0": mark_of(mailbox)}}}})]
    );

    // With it nothing is written, and nobody sees it.
    let there = with_quota(marked("b", "bob", mailbox));
    let owner = uuid::Uuid::new_v4();
    let server = server(vec![
        ("x:Account/get", accounts(json!([there.clone()]))),
        ("x:Domain/get", found(owner)),
        ("x:Account/query", ids(json!(["b"]))),
        ("x:Account/query", ids(json!([]))),
        ("x:Account/get", accounts(json!([there]))),
    ])
    .await;
    let engine = engine(&server);
    let state = engine.configure_account(&bob, &settings).await;
    assert!(!state.unwrap().changed);
    let described = engine.describe_accounts(&domain_of(owner)).await.unwrap();
    assert_eq!(described[0].settings, settings);
    assert_eq!(described[0].account.mailbox, Some(mailbox));
}

/// Name, further names and access in one step: an address that is free for others never opens
/// this mailbox. And the server forgets who signed in with the old name.
#[tokio::test]
async fn an_address_is_given_away_in_one_step() {
    let mailbox = uuid::Uuid::new_v4();
    let mut there = with_quota(marked("b", "bob", mailbox));
    there["aliases"]["1"] = json!({"name": "robert", "domainId": "c", "enable": true});
    let server = server(vec![
        ("x:Account/get", accounts(json!([there]))),
        ("x:Account/set", updated(&["b"])),
        caches(),
    ])
    .await;
    let closed = AccountRef {
        address: format!("{}@example.test", closed_name(mailbox)),
        mailbox: Some(mailbox),
        ..bob()
    };
    let settings = plain(AccountAccess::Refused, &[]);
    let state = engine(&server).configure_account(&closed, &settings).await;
    assert!(state.unwrap().changed);
    let changes = changes(&server).await;
    assert_eq!(changes.len(), 1);
    let patch = &changes[0]["update"]["b"];
    assert_eq!(patch["name"], closed_name(mailbox));
    assert_eq!(patch["aliases"], json!({"0": mark_of(mailbox)}));
    let off = &patch["permissions"]["disabledPermissions"];
    for name in ["authenticate", "emailSend", "emailReceive"] {
        assert_eq!(off[name], true, "{name}");
    }
}

/// Somebody else has the address: the mailbox stays closed under its closed name.
#[tokio::test]
async fn a_mailbox_does_not_open_without_its_address() {
    let mailbox = uuid::Uuid::new_v4();
    let taken = || {
        let error = json!({"type": "primaryKeyViolation", "properties": ["email"],
            "objectId": {"object": "Account", "id": "z"}});
        reply("x:Account/set", json!({"notUpdated": {"b": error}}))
    };
    let mut there = with_quota(marked("b", &closed_name(mailbox), mailbox));
    there["permissions"] = json!({"@type": "Merge", "disabledPermissions": {"authenticate": true}});
    let script = || {
        vec![
            ("x:Account/get", accounts(json!([there.clone()]))),
            ("x:Account/set", taken()),
        ]
    };
    let bob = AccountRef {
        mailbox: Some(mailbox),
        ..bob()
    };
    let server_of_open = server(script()).await;
    let result = engine(&server_of_open)
        .configure_account(&bob, &plain(AccountAccess::Full, &[]))
        .await;
    assert!(matches!(result, Err(MailError::Conflict(_))), "{result:?}");
    assert_eq!(changes(&server_of_open).await.len(), 1);

    // A suspension does not wait for the address.
    let mut script = script();
    script.push(("x:Account/set", updated(&["b"])));
    let server = server(script).await;
    let result = engine(&server)
        .configure_account(&bob, &plain(AccountAccess::Refused, &[]))
        .await;
    assert!(matches!(result, Err(MailError::Conflict(_))), "{result:?}");
    let last = changes(&server).await.pop().unwrap()["update"]["b"].clone();
    let last = last.as_object().unwrap();
    assert_eq!(last.keys().collect::<Vec<_>>(), ["permissions"]);
}

#[tokio::test]
async fn mail_to_an_address_is_found_with_its_extensions() {
    let queue = |ids: Value| reply("x:QueuedMessage/query", json!({"ids": ids}));
    let call = "x:QueuedMessage/query";
    let server = server(vec![
        (call, queue(json!(["b"]))),
        (call, queue(json!([]))),
        (call, queue(json!(["c", "d"]))),
        (call, queue(json!([]))),
        (call, queue(json!(["b", "d"]))),
        (call, queue(json!([]))),
    ])
    .await;
    let found = engine(&server)
        .waiting_to("bob@example.test")
        .await
        .unwrap();
    let found: Vec<&str> = found.iter().map(QueuedMessageId::as_str).collect();
    assert_eq!(found, ["b", "d"]);
    let requests = server.received_requests().await.unwrap();
    let filters: Vec<Value> = requests
        .iter()
        .step_by(2)
        .map(|r| r.body_json::<Value>().unwrap()["methodCalls"][0][1]["filter"].clone())
        .collect();
    let asked = ["bob@example.test", "bob+", "@example.test"];
    assert_eq!(filters, asked.map(|to| json!({"to": to})));
}

fn accounts(list: Value) -> ResponseTemplate {
    reply("x:Account/get", json!({"list": list}))
}

fn person(id: &str, name: &str) -> Value {
    json!({"id": id, "@type": "User", "emailAddress": format!("{name}@example.test"),
        "domainId": "c", "description": null, "permissions": {"@type": "Inherit"}})
}

fn group() -> Value {
    json!({"id": "g", "@type": "Group", "emailAddress": "support@example.test",
        "domainId": "c", "description": null, "permissions": {"@type": "Inherit"}})
}

fn ids(ids: Value) -> ResponseTemplate {
    reply(
        "x:Account/query",
        json!({"ids": ids, "total": ids.as_array().unwrap().len()}),
    )
}

fn updated(ids: &[&str]) -> ResponseTemplate {
    let ids: serde_json::Map<_, _> = ids.iter().map(|id| ((*id).into(), Value::Null)).collect();
    reply("x:Account/set", json!({"updated": ids}))
}

fn named(id: &str, name: &str) -> AccountRef {
    AccountRef {
        id: id.into(),
        address: format!("{name}@example.test"),
        ..Default::default()
    }
}

/// Bodies of the calls that change something.
async fn changes(server: &MockServer) -> Vec<Value> {
    let requests = server.received_requests().await.unwrap();
    let bodies = requests.iter().map(|r| r.body_json::<Value>().unwrap());
    bodies
        .filter(|body| body["methodCalls"][0][0] == "x:Account/set")
        .map(|body| body["methodCalls"][0][1].clone())
        .collect()
}

#[tokio::test]
async fn members_leave_before_others_come() {
    let server = server(vec![
        ("x:Account/get", accounts(json!([group()]))),
        ("x:Account/query", ids(json!(["a", "b"]))),
        ("x:Account/query", ids(json!([]))),
        ("x:Account/set", updated(&["b"])),
        (
            "x:Account/get",
            accounts(json!([person("a", "anna"), person("d", "dora")])),
        ),
        ("x:Account/set", updated(&["d"])),
        ("x:Account/query", ids(json!(["a", "d"]))),
        ("x:Account/query", ids(json!([]))),
    ])
    .await;
    let members = [named("a", "anna"), named("d", "dora")];
    let support = named("g", "support");
    assert_eq!(
        engine(&server).set_members(&support, &members).await,
        Ok(true)
    );
    assert_eq!(
        changes(&server).await,
        [
            json!({"update": {"b": {"memberGroupIds/g": null}}}),
            json!({"update": {"d": {"memberGroupIds/g": true}}}),
        ]
    );
}

/// The number of a deleted mailbox goes to a new one: that person must not get in, and
/// has to leave if already there. The others still get what they should.
#[tokio::test]
async fn a_wrong_number_lets_nobody_in() {
    let server = server(vec![
        ("x:Account/get", accounts(json!([group()]))),
        ("x:Account/query", ids(json!(["a"]))),
        ("x:Account/query", ids(json!([]))),
        (
            "x:Account/get",
            accounts(json!([person("a", "mallory"), person("d", "dora")])),
        ),
        ("x:Account/set", updated(&["a"])),
        ("x:Account/set", updated(&["d"])),
        ("x:Account/query", ids(json!(["d"]))),
        ("x:Account/query", ids(json!([]))),
    ])
    .await;
    let members = [named("a", "anna"), named("d", "dora")];
    let result = engine(&server)
        .set_members(&named("g", "support"), &members)
        .await;
    assert!(matches!(result, Err(MailError::Conflict(_))), "{result:?}");
    assert_eq!(
        changes(&server).await,
        [
            json!({"update": {"a": {"memberGroupIds/g": null}}}),
            json!({"update": {"d": {"memberGroupIds/g": true}}}),
        ]
    );
}

/// Neither the mailbox of a person nor a member who is a shared mailbox is touched.
#[tokio::test]
async fn only_people_open_only_shared_mailboxes() {
    let server_of_person = server(vec![(
        "x:Account/get",
        accounts(json!([person("a", "anna")])),
    )])
    .await;
    let result = engine(&server_of_person)
        .set_members(&named("a", "anna"), &[])
        .await;
    assert!(matches!(result, Err(MailError::Conflict(_))), "{result:?}");

    let server_of_group = server(vec![
        ("x:Account/get", accounts(json!([group()]))),
        ("x:Account/query", ids(json!([]))),
        ("x:Account/get", accounts(json!([group()]))),
    ])
    .await;
    let support = named("g", "support");
    let result = engine(&server_of_group)
        .set_members(&support, std::slice::from_ref(&support))
        .await;
    assert!(matches!(result, Err(MailError::Conflict(_))), "{result:?}");
}

/// The server refuses to destroy what somebody can still open.
#[tokio::test]
async fn members_leave_before_a_shared_mailbox_is_destroyed() {
    let server = server(vec![
        ("x:Account/get", accounts(json!([group()]))),
        ("x:Account/get", accounts(json!([group()]))),
        ("x:Account/query", ids(json!(["a"]))),
        ("x:Account/query", ids(json!([]))),
        // Gone in the meantime.
        (
            "x:Account/set",
            reply(
                "x:Account/set",
                json!({"notUpdated": {"a": {"type": "notFound"}}}),
            ),
        ),
        ("x:Account/query", ids(json!([]))),
        (
            "x:Account/set",
            reply("x:Account/set", json!({"destroyed": ["g"]})),
        ),
    ])
    .await;
    let owner = uuid::Uuid::new_v4();
    engine(&server)
        .delete_account(&domain_of(owner), &named("g", "support"))
        .await
        .unwrap();
}

#[tokio::test]
async fn the_mailbox_of_a_person_never_becomes_a_shared_one() {
    let owner = uuid::Uuid::new_v4();
    let mut existing = person("a", "support");
    existing["description"] = format!("resellermail:{owner}").into();
    let server = server(vec![
        ("x:Domain/get", found(owner)),
        ("x:Account/query", ids(json!(["a"]))),
        ("x:Account/get", accounts(json!([existing]))),
    ])
    .await;
    let request = CreateGroupRequest {
        domain: domain_of(owner),
        local_part: "support".into(),
        owner_ref: owner,
        quota_bytes: 1,
    };
    let result = engine(&server).create_group(request).await;
    assert!(matches!(result, Err(MailError::Conflict(_))), "{result:?}");
}

/// The server has no further answers: any change would fail the test.
#[tokio::test]
async fn nothing_happens_in_the_domain_of_someone_else() {
    let owner = uuid::Uuid::new_v4();
    let wrong = || domain_of(owner);
    for call in 0..5 {
        let server = server(vec![("x:Domain/get", found(uuid::Uuid::new_v4()))]).await;
        let engine = engine(&server);
        let result = match call {
            0 => engine.set_domain_enabled(&wrong(), false).await,
            1 => engine.list_accounts(&wrong()).await.map(drop),
            2 => engine
                .find_new_account(&wrong(), "bob", owner)
                .await
                .map(drop),
            3 => engine
                .create_account(CreateAccountRequest {
                    domain: wrong(),
                    local_part: "bob".into(),
                    owner_ref: owner,
                    password: "x".into(),
                    quota_bytes: 1,
                })
                .await
                .map(drop),
            _ => engine
                .provide_forwarder(ForwarderRequest {
                    domain: wrong(),
                    ..forwarder(owner)
                })
                .await
                .map(drop),
        };
        assert!(
            matches!(result, Err(MailError::Conflict(_))),
            "{call}: {result:?}"
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn accounts_are_listed_across_pages() {
    let page = |ids: &[&str]| reply("x:Account/query", json!({"ids": ids}));
    let owner = uuid::Uuid::new_v4();
    let server = server(vec![
        ("x:Domain/get", found(owner)),
        ("x:Account/query", page(&["a", "b"])),
        ("x:Account/query", page(&["c"])),
        ("x:Account/query", page(&[])),
        (
            "x:Account/get",
            reply(
                "x:Account/get",
                json!({"list": [{"emailAddress": "a@x.test"}, {"emailAddress": "b@x.test"},
                    {"emailAddress": "c@x.test"}]}),
            ),
        ),
    ])
    .await;
    let found = engine(&server).list_accounts(&domain_of(owner)).await;
    let found = found.unwrap();
    assert_eq!(found, ["a@x.test", "b@x.test", "c@x.test"]);
    let requests = server.received_requests().await.unwrap();
    let positions: Vec<Value> = requests[1..4]
        .iter()
        .map(|r| r.body_json::<Value>().unwrap()["methodCalls"][0][1]["position"].clone())
        .collect();
    assert_eq!(positions, [0, 2, 3]);
}

fn linked(objects: &[(&str, &str)]) -> ResponseTemplate {
    let linked: Vec<_> = objects
        .iter()
        .map(|(object, id)| json!({"object": object, "id": id}))
        .collect();
    reply(
        "x:Domain/set",
        json!({"notDestroyed": {"c": {"type": "objectIsLinked",
            "objectId": {"object": "Domain", "id": "c"}, "linkedObjects": linked}}}),
    )
}

#[tokio::test]
async fn domain_in_use_keeps_its_dkim_keys() {
    for user in [("Account", "b"), ("MailingList", "l")] {
        // The script has no further steps: any key deletion would fail the test.
        let server = server(vec![(
            "x:Domain/set",
            linked(&[("DkimSignature", "k"), user]),
        )])
        .await;
        let error = engine(&server)
            .delete_domain(&EngineDomainId("c".into()))
            .await
            .unwrap_err();
        assert_eq!(error, MailError::InUse, "{user:?}");
    }
}

/// The server makes the keys of a new domain while it does other work, so one may
/// turn up after the others were removed.
#[tokio::test]
async fn deleting_a_new_domain_waits_for_keys_that_are_being_made() {
    let keys = |ids: Value| reply("x:DkimSignature/query", json!({"ids": ids}));
    let gone = |id: &str| reply("x:DkimSignature/set", json!({"destroyed": [id]}));
    let server = server(vec![
        ("x:Domain/set", linked(&[("DkimSignature", "k")])),
        (
            "x:Domain/set",
            reply("x:Domain/set", json!({"updated": {"c": null}})),
        ),
        ("x:DkimSignature/query", keys(json!(["k"]))),
        ("x:DkimSignature/set", gone("k")),
        ("x:Domain/set", linked(&[("DkimSignature", "late")])),
        ("x:DkimSignature/query", keys(json!(["late"]))),
        ("x:DkimSignature/set", gone("late")),
        (
            "x:Domain/set",
            reply("x:Domain/set", json!({"destroyed": ["c"]})),
        ),
    ])
    .await;
    engine(&server)
        .delete_domain(&EngineDomainId("c".into()))
        .await
        .unwrap();
}

#[tokio::test]
async fn deleting_a_domain_removes_its_dkim_keys() {
    let server = server(vec![
        ("x:Domain/set", linked(&[("DkimSignature", "k")])),
        (
            "x:Domain/set",
            reply("x:Domain/set", json!({"updated": {"c": null}})),
        ),
        (
            "x:DkimSignature/query",
            reply("x:DkimSignature/query", json!({"ids": ["k"]})),
        ),
        (
            "x:DkimSignature/set",
            reply("x:DkimSignature/set", json!({"destroyed": ["k"]})),
        ),
        (
            "x:Domain/set",
            reply("x:Domain/set", json!({"destroyed": ["c"]})),
        ),
    ])
    .await;
    engine(&server)
        .delete_domain(&EngineDomainId("c".into()))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_domain_is_switched_and_names_its_owner() {
    let owner = uuid::Uuid::new_v4();
    let id = domain_of(owner);
    let done = || reply("x:Domain/set", json!({"updated": {"c": null}}));
    let gone = json!({"notUpdated": {"c": {"type": "notFound"}}});
    let server = server(vec![
        ("x:Domain/get", found(owner)),
        ("x:Domain/set", done()),
        (
            "x:Action/set",
            reply("x:Action/set", json!({"created": {"new": {"id": "a"}}})),
        ),
        ("x:Domain/get", found(owner)),
        ("x:Domain/set", done()),
        ("x:Domain/get", found(owner)),
        ("x:Domain/set", reply("x:Domain/set", gone)),
        (
            "x:Domain/query",
            reply("x:Domain/query", json!({"ids": ["c"]})),
        ),
        ("x:Domain/get", found(owner)),
    ])
    .await;
    let engine = engine(&server);
    engine.set_domain_enabled(&id, false).await.unwrap();
    engine.set_domain_enabled(&id, true).await.unwrap();
    assert_eq!(
        engine.set_domain_enabled(&id, true).await,
        Err(MailError::NotFound)
    );
    let found = engine.find_domain("example.test").await.unwrap().unwrap();
    assert_eq!(found.owner_ref, Some(owner));

    let sent: Vec<Value> = server.received_requests().await.unwrap()[..5]
        .iter()
        .map(|request| {
            let body: Value = request.body_json().unwrap();
            body["methodCalls"][0][1]["update"].clone()
        })
        .filter(|update| !update.is_null())
        .collect();
    assert_eq!(
        sent,
        [
            json!({"c": {"enable": false}}),
            json!({"c": {"enable": true}})
        ]
    );
}

fn forwarder(owner_ref: uuid::Uuid) -> ForwarderRequest {
    ForwarderRequest {
        domain: domain_of(uuid::Uuid::nil()),
        local_part: "Sales".into(),
        owner_ref,
        list: None,
        destinations: vec!["Anna@example.test".into(), "anna@example.test".into()],
        mirrored: Vec::new(),
    }
}

fn taken_by(object: &str) -> ResponseTemplate {
    reply(
        "x:MailingList/set",
        json!({"notCreated": {"new": {"type": "primaryKeyViolation", "properties": ["email"],
            "objectId": {"object": object, "id": "l"}}}}),
    )
}

fn list_of(owner: uuid::Uuid) -> ResponseTemplate {
    reply(
        "x:MailingList/get",
        json!({"list": [{"id": "l", "emailAddress": "sales@example.test", "domainId": "c",
            "description": format!("resellermail:{owner}"),
            "recipients": {"anna@example.test": true}}], "notFound": []}),
    )
}

#[tokio::test]
async fn repeated_forwarder_is_recognised_and_a_foreign_one_refused() {
    let owner = uuid::Uuid::new_v4();
    for (actual, adopted) in [(owner, true), (uuid::Uuid::new_v4(), false)] {
        let server = server(vec![
            ("x:Domain/get", found(uuid::Uuid::nil())),
            ("x:MailingList/set", taken_by("MailingList")),
            ("x:MailingList/get", list_of(actual)),
        ])
        .await;
        let result = engine(&server).provide_forwarder(forwarder(owner)).await;
        if adopted {
            assert_eq!(result, Ok(EngineForwarderId("l".into())));
        } else {
            assert!(matches!(result, Err(MailError::Conflict(_))), "{result:?}");
        }
    }
}

/// The server passes mail on by itself for a forwarding address of somebody else, and asks no
/// rule then. So it must not know a list by the name that people know.
#[tokio::test]
async fn a_list_is_hidden_behind_its_names() {
    let (owner, secret) = (uuid::Uuid::from_u128(9), uuid::Uuid::from_u128(7));
    let hidden = "resellermail-list-00000000000000000000000000000007";
    let there = json!({"list": [{"id": "l", "emailAddress": format!("{hidden}@example.test"),
        "domainId": "c", "description": format!("resellermail:{owner}"),
        "recipients": {"anna@example.test": true},
        "aliases": {"0": {"name": "sales", "domainId": "c", "enable": false}}}], "notFound": []});
    let rules = json!({"list": [
        {"id": "r", "name": "resellermail-sender", "contents": "# ResellerMail rules 4\n"},
        {"id": "s", "name": "resellermail-recipient", "contents": "# ResellerMail rules 4\n"},
    ], "notFound": []});
    let doors = json!({"list": [
        {"id": "o", "namespace": "doors", "key": "old@example.test",
            "value": format!("{hidden}@example.test")},
        {"id": "f", "namespace": "doors", "key": "info@example.test",
            "value": "resellermail-list-00000000000000000000000000000008@example.test"},
    ], "notFound": []});
    let object = "x:MemoryLookupKeyValue";
    let all = || {
        [
            (
                "x:MemoryLookupKeyValue/query",
                reply(&format!("{object}/query"), json!({"ids": ["o", "f"]})),
            ),
            (
                "x:MemoryLookupKeyValue/query",
                reply(&format!("{object}/query"), json!({"ids": []})),
            ),
            (
                "x:MemoryLookupKeyValue/get",
                reply(&format!("{object}/get"), doors.clone()),
            ),
        ]
    };
    let reload = || {
        let made = json!({"created": {"new": {"id": "a"}}});
        ("x:Action/set", reply("x:Action/set", made))
    };
    let mut script = vec![
        ("x:Domain/get", found(uuid::Uuid::nil())),
        (
            "x:SieveSystemScript/get",
            reply("x:SieveSystemScript/get", rules),
        ),
        (
            "x:MtaOutboundStrategy/get",
            reply(
                "x:MtaOutboundStrategy/get",
                json!({"list": [
            {"id": "singleton", "route": "key_exists('elsewhere', rcpt_domain)"}], "notFound": []}),
            ),
        ),
        (
            "x:MailingList/set",
            reply(
                "x:MailingList/set",
                json!({"created": {"new": {"id": "l"}}}),
            ),
        ),
        ("x:MailingList/get", reply("x:MailingList/get", there)),
        ("x:Domain/get", found(uuid::Uuid::nil())),
    ];
    // A name that the list had before must not lead to it any more.
    script.extend(all());
    script.extend(all());
    let gone = json!({"destroyed": ["o"]});
    script.push((
        "x:MemoryLookupKeyValue/set",
        reply("x:MemoryLookupKeyValue/set", gone),
    ));
    script.push(reload());
    let made = json!({"created": {"new": {"id": "e"}}});
    script.push((
        "x:MemoryLookupKeyValue/set",
        reply("x:MemoryLookupKeyValue/set", made),
    ));
    script.push(reload());
    let server = server(script).await;
    let list = ForwarderRequest {
        list: Some(HiddenName::new(secret)),
        ..forwarder(owner)
    };
    engine(&server).provide_forwarder(list).await.unwrap();
    let sent: Vec<Value> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| request.body_json().unwrap())
        .collect();
    let made = |object: &str| {
        let calls = sent
            .iter()
            .filter_map(|body| body["methodCalls"][0].as_array());
        let mut made = calls.filter(|call| {
            call[0] == format!("x:{object}/set") && !call[1]["create"]["new"].is_null()
        });
        made.next().unwrap()[1]["create"]["new"].clone()
    };
    let list = made("MailingList");
    assert_eq!(list["name"], hidden);
    assert_eq!(
        list["aliases"],
        json!({"0": {"name": "sales", "domainId": "c", "enable": false}})
    );
    let door = made("MemoryLookupKeyValue");
    assert_eq!(
        [&door["namespace"], &door["key"], &door["value"]],
        [
            &json!("doors"),
            &json!("sales@example.test"),
            &json!(format!("{hidden}@example.test"))
        ]
    );
    let destroyed: Vec<&Value> = sent
        .iter()
        .map(|body| &body["methodCalls"][0][1]["destroy"])
        .filter(|ids| !ids.is_null())
        .collect();
    assert_eq!(destroyed, [&json!(["o"])]);
}

/// Whoever learns it gets past the rules of the list, so it must not come into a log by chance.
#[test]
fn a_hidden_name_does_not_show_itself() {
    let secret = uuid::Uuid::new_v4();
    let name = HiddenName::new(secret);
    let request = ForwarderRequest {
        list: Some(name),
        ..forwarder(uuid::Uuid::new_v4())
    };
    let shown = format!("{request:?} {name:?}");
    assert!(!shown.contains(&secret.to_string()) && !shown.contains(&name.local_part()));
    assert_eq!(
        HiddenName::of(&format!("{}@a.test", name.local_part())),
        Some(name)
    );
    assert_eq!(HiddenName::of("resellermail-list@a.test"), None);
    let error = format!(
        "550 <{0}@a.test> ä {0}, RESELLERMAIL-LIST-{secret}",
        name.local_part()
    );
    assert_eq!(
        without_hidden_names(&error),
        "550 <resellermail-list@a.test> ä resellermail-list, RESELLERMAIL-LIST"
    );
    assert_eq!(without_hidden_names("550 no such user"), "550 no such user");
}

#[tokio::test]
async fn the_queue_does_not_show_the_hidden_name_of_a_list() {
    let name = HiddenName::new(uuid::Uuid::new_v4()).local_part();
    let address = format!("{name}@a.test");
    let failed = json!({"@type": "PermanentFailure", "errorType": "unexpectedResponse",
        "responseCode": 550, "responseMessage": format!("<{address}> does not exist")});
    let message = json!({"id": "m1", "createdAt": "2026-12-23T06:34:33Z", "returnPath": "a@a.test",
        "size": 84, "recipients": {&address: {"retryCount": 1, "status": failed}}});
    let ids = json!({"ids": ["m1"], "total": 1});
    let query = ("x:QueuedMessage/query", reply("x:QueuedMessage/query", ids));
    let read = reply("x:QueuedMessage/get", json!({"list": [message]}));
    let read = ("x:QueuedMessage/get", read);
    let server = server(vec![query.clone(), read.clone(), query, read]).await;
    let page = queue(&server).queued_messages(None, 50).await.unwrap();
    assert!(!format!("{page:?}").contains(&name), "{page:?}");
    let recipient = &page.messages[0].recipients[0];
    assert_eq!(recipient.address, "resellermail-list@a.test");
    let shown = "550 <resellermail-list@a.test> does not exist";
    assert_eq!(recipient.last_error.as_deref(), Some(shown));
    // Nor can anybody try names out.
    let page = queue(&server)
        .queued_messages(Some(&address), 50)
        .await
        .unwrap();
    assert_eq!(page.total, 0);
}

#[tokio::test]
async fn a_foreign_forwarder_is_never_deleted() {
    let list = list_of(uuid::Uuid::new_v4());
    let server = server(vec![("x:MailingList/get", list)]).await;
    engine(&server)
        .delete_forwarder(&EngineForwarderId("l".into()), uuid::Uuid::new_v4())
        .await
        .unwrap();
}

#[tokio::test]
async fn address_of_a_mailbox_cannot_become_a_forwarder() {
    let server = server(vec![
        ("x:Domain/get", found(uuid::Uuid::nil())),
        ("x:MailingList/set", taken_by("Account")),
    ])
    .await;
    let result = engine(&server)
        .provide_forwarder(forwarder(uuid::Uuid::new_v4()))
        .await;
    assert!(matches!(result, Err(MailError::Conflict(_))), "{result:?}");
}

#[tokio::test]
async fn forwarder_needs_valid_destinations() {
    // No call may reach the server.
    let server = server(vec![]).await;
    for destinations in [vec![], vec!["nobody".to_owned()], vec!["a b@x.test".into()]] {
        let created = engine(&server)
            .provide_forwarder(ForwarderRequest {
                destinations,
                mirrored: Vec::new(),
                ..forwarder(uuid::Uuid::new_v4())
            })
            .await;
        assert!(matches!(created, Err(MailError::InvalidInput { .. })));
    }
}

fn queue(server: &MockServer) -> StalwartQueue {
    StalwartQueue::new(&server.uri(), "API_test-key".into(), None).unwrap()
}

#[tokio::test]
async fn queued_messages_are_read_in_order_without_content() {
    let message = |id: &str, status: Value| {
        json!({"id": id, "createdAt": "2026-12-23T06:34:33Z",
            "nextRetry": "2026-12-23T06:36:33Z", "returnPath": "a@example.test", "size": 84,
            "recipients": {"out@outside.example": {"retryCount": 1, "status": status}}})
    };
    let server = server(vec![
        (
            "x:QueuedMessage/query",
            reply(
                "x:QueuedMessage/query",
                json!({"ids": ["m1", "m2", "gone"], "total": 7}),
            ),
        ),
        (
            "x:QueuedMessage/get",
            reply(
                "x:QueuedMessage/get",
                json!({"list": [
                    message("m2", json!({"@type": "Scheduled"})),
                    message("m1", json!({"@type": "TemporaryFailure", "errorType":
                        "unexpectedResponse", "responseCode": 451, "responseMessage": "busy"})),
                ], "notFound": ["gone"]}),
            ),
        ),
    ])
    .await;
    let page = queue(&server).queued_messages(None, 50).await.unwrap();
    assert_eq!(page.total, 7);
    let ids: Vec<_> = page.messages.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["m1", "m2"]);
    let recipient = &page.messages[0].recipients[0];
    assert_eq!(recipient.address, "out@outside.example");
    assert_eq!(recipient.attempts, 1);
    assert_eq!(recipient.status, DeliveryStatus::Delayed);
    assert_eq!(recipient.last_error.as_deref(), Some("451 busy"));
    assert_eq!(
        page.messages[1].recipients[0].status,
        DeliveryStatus::Waiting
    );

    // By itself the server returns the latest attempt first.
    let requests = server.received_requests().await.unwrap();
    let query: Value = requests[0].body_json().unwrap();
    assert_eq!(
        query["methodCalls"][0][1]["sort"],
        json!([{"property": "due", "isAscending": true}])
    );
    // The blob ID would give access to the content.
    let get: Value = requests[1].body_json().unwrap();
    let properties = get["methodCalls"][0][1]["properties"].to_string();
    assert!(!properties.contains("blob"), "{properties}");
}

#[tokio::test]
async fn retrying_or_cancelling_a_message_that_is_gone_is_not_a_success() {
    let id = QueuedMessageId::parse("m1").unwrap();
    let gone = json!({"type": "notFound"});
    let answer = |key: &str| reply("x:QueuedMessage/set", json!({key: {"m1": gone}}));
    let server = server(vec![
        ("x:QueuedMessage/set", answer("notDestroyed")),
        ("x:QueuedMessage/set", answer("notUpdated")),
    ])
    .await;
    assert_eq!(
        queue(&server).cancel_message(&id).await,
        Err(MailError::NotFound)
    );
    assert_eq!(
        queue(&server).retry_message(&id).await,
        Err(MailError::NotFound)
    );
}

/// Stalwart compares the case, and keeps it in the part before the `@`.
#[tokio::test]
async fn queue_is_searched_whatever_the_case() {
    let message = |id: &str, sender: &str, recipient: &str| {
        json!({"id": id, "createdAt": "2026-12-23T06:34:33Z", "nextRetry": null,
            "returnPath": sender, "size": 84,
            "recipients": {recipient: {"retryCount": 0, "status": {"@type": "Scheduled"}}}})
    };
    for (text, server_filter, expected) in [
        (
            "john.doe@EXAMPLE.org",
            json!({"text": "@example.org"}),
            vec!["m1"],
        ),
        ("BOB", json!({}), vec!["m2", "m3"]),
    ] {
        let server = server(vec![
            (
                "x:QueuedMessage/query",
                reply(
                    "x:QueuedMessage/query",
                    json!({"ids": ["m1", "m2", "m3"], "total": 3}),
                ),
            ),
            (
                "x:QueuedMessage/get",
                reply(
                    "x:QueuedMessage/get",
                    json!({"list": [
                        message("m1", "a@cust.test", "John.Doe@example.org"),
                        message("m2", "Bob@cust.test", "jane@example.org"),
                        message("m3", "a@cust.test", "bob@example.org"),
                    ], "notFound": []}),
                ),
            ),
        ])
        .await;
        let page = queue(&server).queued_messages(Some(text), 1).await.unwrap();
        // One is shown, all are counted.
        assert_eq!(page.total, expected.len() as u64, "{text}");
        assert_eq!(page.messages.len(), 1);
        assert_eq!(page.messages[0].id.as_str(), expected[0]);
        assert!(page.complete);
        let requests = server.received_requests().await.unwrap();
        let query: Value = requests[0].body_json().unwrap();
        assert_eq!(query["methodCalls"][0][1]["filter"], server_filter);
    }
}

#[tokio::test]
async fn a_search_that_did_not_reach_the_end_of_the_queue_says_so() {
    let server = server(vec![
        (
            "x:QueuedMessage/query",
            reply(
                "x:QueuedMessage/query",
                json!({"ids": ["m1"], "total": 5000}),
            ),
        ),
        (
            "x:QueuedMessage/get",
            reply(
                "x:QueuedMessage/get",
                json!({"list": [], "notFound": ["m1"]}),
            ),
        ),
    ])
    .await;
    let page = queue(&server)
        .queued_messages(Some("bob"), 50)
        .await
        .unwrap();
    assert_eq!((page.total, page.complete), (0, false));
}

#[tokio::test]
async fn message_in_delivery_is_reported_as_busy() {
    let id = QueuedMessageId::parse("m1").unwrap();
    let server = server(vec![(
        "x:QueuedMessage/set",
        reply(
            "x:QueuedMessage/set",
            json!({"notDestroyed": {"m1": {"type": "forbidden",
                "description": "The message is being delivered or modified, retry later."}}}),
        ),
    )])
    .await;
    assert_eq!(
        queue(&server).cancel_message(&id).await,
        Err(MailError::Busy)
    );
}

#[tokio::test]
async fn message_ids_are_checked() {
    for bad in ["", "a/b", "M1", "m-1", &"m".repeat(33)] {
        assert_eq!(QueuedMessageId::parse(bad), None, "{bad}");
    }
}

#[tokio::test]
async fn queue_length_counts_without_reading() {
    let server = server(vec![(
        "x:QueuedMessage/query",
        reply("x:QueuedMessage/query", json!({"ids": ["m1"], "total": 3})),
    )])
    .await;
    assert_eq!(queue(&server).queue_length().await, Ok(3));
}

#[tokio::test]
async fn a_server_that_shows_the_hash_of_our_own_password_is_noticed() {
    let forbidden = json!({"type": "forbidden"});
    for (name, answer, expected) in [
        (
            "x:AccountPassword/get",
            json!({"list": [{"id": "singleton", "secret": "****"}]}),
            Some(false),
        ),
        (
            "x:AccountPassword/get",
            json!({"list": [{"id": "singleton", "secret": "$argon2id$x"}]}),
            Some(true),
        ),
        // Proves nothing.
        (
            "x:AccountPassword/get",
            json!({"list": [{"id": "singleton", "secret": ""}]}),
            None,
        ),
        (
            "x:AccountPassword/get",
            json!({"list": [{"id": "singleton"}]}),
            None,
        ),
        ("x:AccountPassword/get", json!({"list": []}), None),
        ("error", forbidden, None),
    ] {
        let server = server(vec![("x:AccountPassword/get", reply(name, answer))]).await;
        let shows = queue(&server).shows_secrets().await;
        assert!(!format!("{shows:?}").contains("argon2"));
        assert_eq!(shows.ok(), expected);
    }
}

#[tokio::test]
async fn waiting_mail_is_found_by_its_sender_and_cancelled() {
    let refused = |kind: &str, text: &str| json!({"type": kind, "description": text});
    let server = server(vec![
        (
            "x:QueuedMessage/query",
            reply("x:QueuedMessage/query", json!({"ids": ["b", "c", "d"]})),
        ),
        (
            "x:QueuedMessage/query",
            reply("x:QueuedMessage/query", json!({"ids": []})),
        ),
        // One was delivered meanwhile.
        (
            "x:QueuedMessage/set",
            reply(
                "x:QueuedMessage/set",
                json!({"destroyed": ["b", "d"], "notDestroyed": {"c": {"type": "notFound"}}}),
            ),
        ),
        // One is just being delivered.
        (
            "x:QueuedMessage/set",
            reply(
                "x:QueuedMessage/set",
                json!({"destroyed": ["b"], "notDestroyed": {
                    "c": refused("forbidden", "Message is locked, retry later."),
                    "d": {"type": "notFound"}}}),
            ),
        ),
    ])
    .await;
    let engine = engine(&server);
    let found = engine.waiting_from("bob@example.test").await.unwrap();
    assert_eq!(
        found
            .iter()
            .map(QueuedMessageId::as_str)
            .collect::<Vec<_>>(),
        ["b", "c", "d"]
    );
    let taken = engine.cancel_waiting(&found).await.unwrap();
    // One was delivered meanwhile.
    assert_eq!(taken.gone, found[1..2]);
    assert!(taken.problem.is_none(), "{taken:?}");
    let taken = engine.cancel_waiting(&found).await.unwrap();
    assert_eq!(taken.gone, found[2..]);
    assert!(matches!(taken.problem, Some(MailError::Busy)), "{taken:?}");
    let requests = server.received_requests().await.unwrap();
    let arguments = |request: &Request| {
        let body: Value = request.body_json().unwrap();
        body["methodCalls"][0][1].clone()
    };
    assert_eq!(
        arguments(&requests[0])["filter"],
        json!({"returnPath": "bob@example.test"})
    );
    assert_eq!(arguments(&requests[2]), json!({"destroy": ["b", "c", "d"]}));
    // Would find the mail of everybody.
    engine.waiting_from("").await.unwrap_err();
    assert_eq!(server.received_requests().await.unwrap().len(), 4);
}

/// Taken from a real server.
#[tokio::test]
async fn reports_of_others_are_read_and_deleted() {
    let complaint = |id: &str, kind: &str| {
        json!({"id": id, "report": {"feedbackType": kind, "originalMailFrom": "<bob@example.test>",
            "reportedDomains": {"example.test": true}, "sourceIp": "192.0.2.7", "incidents": 1,
            "message": "..."}})
    };
    let dmarc = json!({"id": "d", "report": {"orgName": "Big Mail", "policyDomain": "example.test",
        "dateRangeStart": "2026-12-23T00:00:00Z", "dateRangeEnd": "2026-12-24T00:00:00Z",
        "records": {"0": {"sourceIp": "192.0.2.7", "count": 5, "evaluatedDkim": "fail",
            "evaluatedSpf": "pass"},
            "1": {"sourceIp": "198.51.100.1", "count": 3, "evaluatedDkim": "fail",
            "evaluatedSpf": "fail"}}}});
    let server = server(vec![
        (
            "x:ArfExternalReport/query",
            reply("x:ArfExternalReport/query", json!({"ids": ["b", "c", "x"]})),
        ),
        (
            "x:ArfExternalReport/get",
            reply(
                "x:ArfExternalReport/get",
                json!({"list": [complaint("b", "abuse"), complaint("c", "notSpam"),
                    {"id": "x", "report": {"feedbackType": 7}}]}),
            ),
        ),
        (
            "x:DmarcExternalReport/query",
            reply("x:DmarcExternalReport/query", json!({"ids": ["d"]})),
        ),
        (
            "x:DmarcExternalReport/get",
            reply("x:DmarcExternalReport/get", json!({"list": [dmarc]})),
        ),
        (
            "x:ArfExternalReport/set",
            reply(
                "x:ArfExternalReport/set",
                json!({"notDestroyed": {"b": {"type": "notFound"}}}),
            ),
        ),
    ])
    .await;
    let reports = StalwartReports::new(&server.uri(), "API_test-key".into(), None).unwrap();
    let found = reports.waiting().await.unwrap();
    let ours = "192.0.2.7".parse().unwrap();
    assert_eq!(
        found[0],
        ExternalReport {
            id: ReportId::Complaint("b".into()),
            about: ReportAbout::Complaint {
                sender: Some("bob@example.test".into()),
                domains: vec!["example.test".into()],
                source: Some(ours),
            },
        }
    );
    assert_eq!(found[1].about, ReportAbout::Other);
    assert_eq!(found[2].about, ReportAbout::Other);
    let ReportAbout::Dmarc {
        domain, sources, ..
    } = &found[3].about
    else {
        panic!("{found:?}");
    };
    assert_eq!(domain, "example.test");
    assert_eq!(sources[0].address, Some(ours));
    assert_eq!(
        sources
            .iter()
            .map(|s| (s.messages, s.passed))
            .collect::<Vec<_>>(),
        [(5, true), (3, false)]
    );
    // Gone already.
    reports.delete(&found[0].id).await.unwrap();
}

/// With Exchange on, the key for automatic replies would open every mailbox. Then it is never sent.
/// One open address is enough: its parts are closed one by one.
#[tokio::test]
async fn the_key_for_replies_stays_unused_unless_exchange_is_off() {
    let nothing = AbsenceNow {
        state: "n".into(),
        on: false,
        reply: AbsenceReply {
            subject: String::new(),
            text: String::new(),
            starts_at: None,
            ends_at: None,
        },
        filters: None,
    };
    let addresses = [
        "/ews/exchange.asmx",
        "/mapi/emsmdb",
        "/oab/oab.xml",
        "/autodiscover/autodiscover.xml",
        "/Microsoft-Server-ActiveSync",
    ];
    let answers = [200, 302, 400, 401, 403, 405, 500, 503];
    for (status, open) in answers
        .into_iter()
        .flat_map(|status| addresses.map(|open| (status, open)))
    {
        let server = MockServer::start().await;
        let answer = ResponseTemplate::new(status).insert_header("location", "/elsewhere");
        Mock::given(path(open))
            .respond_with(answer)
            .mount(&server)
            .await;
        let replies = StalwartAbsences::new(&server.uri(), "API_test-key".into(), None).unwrap();
        let results = [
            replies.closed().await.err(),
            replies.look("e").await.err(),
            replies.put("e", &nothing, &nothing.reply).await.err(),
            replies.end("e", Some("mine")).await.err(),
        ];
        for error in results {
            match error {
                Some(AbsenceError::Exchange(found)) => assert_eq!(found, status),
                // Something between us and the server has answered.
                Some(AbsenceError::Mail(MailError::Unreached(_))) => assert_eq!(status, 503),
                other => panic!("{status}: {other:?}"),
            }
        }
        for request in server.received_requests().await.unwrap() {
            assert!(addresses.contains(&request.url.path()));
            assert!(!request.headers.contains_key("authorization"));
        }
    }
}

#[tokio::test]
async fn a_filter_that_the_server_did_not_switch_on_is_an_error() {
    let scripts = |active: bool| {
        json!({"state": "n", "notFound": [], "list": [
            {"id": "a", "name": "managed", "isActive": true, "blobId": "x"},
            {"id": "b", "name": "mine", "isActive": active, "blobId": "y"}]})
    };
    let server = server(vec![
        ("SieveScript/get", reply("SieveScript/get", scripts(false))),
        // It says nothing about a number that it does not know.
        (
            "SieveScript/set",
            reply(
                "SieveScript/set",
                json!({"accountId": "e", "newState": "o"}),
            ),
        ),
    ])
    .await;
    Mock::given(path("/ews/exchange.asmx"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    let replies = StalwartAbsences::new(&server.uri(), "API_test-key".into(), None).unwrap();
    let end = replies.end("e", Some("mine")).await;
    assert!(
        matches!(end, Err(AbsenceError::Mail(MailError::Busy))),
        "{end:?}"
    );
}

/// As the server of version 1.3.2 answers.
#[tokio::test]
async fn phones_are_read_and_removed_by_their_place() {
    let whose = || ("x:Account/get", account("bob@example.test"));
    let server = server((0..5).map(|_| whose()).collect()).await;
    let devices = "/Microsoft-Server-ActiveSync/devices";
    let list = json!([
        {"createdAt": "2026-12-29T09:34:16Z", "deviceId": "APPL1", "deviceType": "iPhone", "id": "0",
         "lastSeenAt": "2026-12-29T10:00:00Z", "wipe": "none"},
        {"createdAt": "2026-12-29T09:34:16Z", "deviceId": "SEC2", "deviceType": "SAMSUNG", "id": "3",
         "wipe": "none"}]);
    let answers = [
        ResponseTemplate::new(200).set_body_json(list),
        ResponseTemplate::new(404),
        ResponseTemplate::new(503),
    ];
    for answer in answers {
        let get = Mock::given(method("GET")).and(path(devices));
        let once = get.respond_with(answer).up_to_n_times(1);
        once.mount(&server).await;
    }
    let remove = Mock::given(method("DELETE")).and(path(format!("{devices}/3")));
    let gone = remove.respond_with(ResponseTemplate::new(204)).expect(1);
    gone.mount(&server).await;
    let (engine, bob) = (engine(&server), bob());
    let phones = engine.phones(&bob).await.unwrap().unwrap();
    let seen = phones.iter().map(|one| (one.slot, one.device_id.as_str()));
    assert_eq!(seen.collect::<Vec<_>>(), [(0, "APPL1"), (3, "SEC2")]);
    assert!(phones[0].last_seen_at.is_some() && phones[1].last_seen_at.is_none());
    engine.remove_phone(&bob, 3).await.unwrap();
    assert!(engine.phones(&bob).await.unwrap().is_none(), "it is off");
    let failed = engine.phones(&bob).await.unwrap_err();
    assert!(matches!(failed, MailError::Unavailable(_)), "{failed:?}");
    // Of somebody else: nothing is asked at all.
    let other = AccountRef {
        address: "carol@example.test".into(),
        ..bob
    };
    let refused = engine.phones(&other).await.unwrap_err();
    assert!(matches!(refused, MailError::NotFound), "{refused:?}");
}
