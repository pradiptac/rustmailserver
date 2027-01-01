//! Who gets into a mailbox: the lock of one that waits for two-step sign-in, networks, app
//! passwords, and what owners do on our page. Against a scripted server; the same against a real
//! one is in `live.rs`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use resellermail_mail_engine::*;
use serde_json::{Map, Value, json};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{method, path},
};

const LOCKED: &str = "2001-01-01T00:00:00Z";
const OWNERS: [&str; 6] = [
    "sysAccountPasswordUpdate",
    "sysApiKeyCreate",
    "sysApiKeyUpdate",
    "sysAppPasswordUpdate",
    "sysPasskeyCreate",
    "sysPasskeyUpdate",
];

fn off(names: &[&str]) -> Value {
    let off: Map<String, Value> = names.iter().map(|n| ((*n).into(), true.into())).collect();
    json!({"@type": "Merge", "enabledPermissions": {}, "disabledPermissions": off})
}

/// As this version leaves it.
fn person() -> Value {
    json!({
        "@type": "User", "id": "b", "emailAddress": "bob@example.test", "domainId": "c",
        "permissions": off(&OWNERS),
        "quotas": {"maxDiskQuota": 7, "maxAppPasswords": 0, "maxApiKeys": 0},
        "credentials": {"0": {"@type": "Password", "credentialId": "a", "secret": "****",
                              "expiresAt": null, "allowedIps": {}}},
    })
}

fn app_password(id: &str) -> Value {
    json!({"@type": "AppPassword", "credentialId": id, "description": "Phone", "secret": "****",
           "expiresAt": null, "allowedIps": {}, "permissions": {"@type": "Inherit"}})
}

fn locked(mut account: Value) -> Value {
    account["credentials"]["0"]["otpUrl"] = "****".into();
    account["credentials"]["0"]["expiresAt"] = LOCKED.into();
    let mut names = OWNERS.to_vec();
    names.push("sysPasskeyDestroy");
    account["permissions"] = off(&names);
    account
}

fn with_code(mut account: Value) -> Value {
    account["credentials"]["0"]["otpUrl"] = "****".into();
    account
}

fn bob() -> AccountRef {
    AccountRef {
        id: "b".into(),
        address: "bob@example.test".into(),
        ..Default::default()
    }
}

fn settings() -> AccountSettings {
    AccountSettings {
        display_name: None,
        quota_bytes: 7,
        aliases: Vec::new(),
        mirrored: Vec::new(),
        access: AccountAccess::Full,
        allowed: AccountUses::ALL,
        locked: false,
        networks: Vec::new(),
        programs_only: false,
        active_sync: false,
        app_password_place: false,
    }
}

/// A server with this account, which takes every change. Returns the patches.
async fn with(
    account: Value,
) -> (
    StalwartEngine,
    Arc<Mutex<Vec<Map<String, Value>>>>,
    MockServer,
) {
    let server = MockServer::start().await;
    let patches = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&patches);
    Mock::given(method("POST"))
        .and(path("/jmap/"))
        .respond_with(move |request: &Request| {
            let body: Value = request.body_json().unwrap();
            let call = body["methodCalls"][0][0].as_str().unwrap().to_owned();
            let answer = if call == "x:Account/get" {
                json!({"list": [account], "notFound": []})
            } else {
                let patch = &body["methodCalls"][0][1]["update"]["b"];
                seen.lock()
                    .unwrap()
                    .push(patch.as_object().unwrap().clone());
                json!({"updated": {"b": null}})
            };
            ResponseTemplate::new(200)
                .set_body_json(json!({"methodResponses": [[call, answer, "0"]]}))
        })
        .mount(&server)
        .await;
    let engine = StalwartEngine::new(&server.uri(), "API_test-key".into(), None).unwrap();
    (engine, patches, server)
}

fn one(patches: &Mutex<Vec<Map<String, Value>>>) -> Map<String, Value> {
    let mut patches = patches.lock().unwrap();
    assert_eq!(patches.len(), 1, "{patches:?}");
    patches.pop().unwrap()
}

#[tokio::test]
async fn an_account_from_before_loses_what_owners_do_on_our_page() {
    let mut before = person();
    before["permissions"] = json!({"@type": "Inherit"});
    before["quotas"] = json!({"maxDiskQuota": 7});
    let (engine, patches, _server) = with(before).await;
    let state = engine.configure_account(&bob(), &settings()).await.unwrap();
    // Nobody has changed anything there.
    assert!(!state.changed);
    let patch = one(&patches);
    assert_eq!(patch["permissions"], off(&OWNERS));
    assert_eq!(patch["quotas/maxAppPasswords"], 0);
    assert_eq!(patch["quotas/maxApiKeys"], 0);
    assert_eq!(patch.len(), 3);
}

#[tokio::test]
async fn an_account_as_it_should_be_is_left_alone() {
    let (engine, patches, _server) = with(person()).await;
    let state = engine.configure_account(&bob(), &settings()).await.unwrap();
    assert!(!state.changed && !state.two_step && !state.locked);
    assert!(patches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_lock_is_one_change_with_a_secret_that_nobody_has() {
    let wanted = AccountSettings {
        locked: true,
        ..settings()
    };
    let mut secrets = Vec::new();
    for _ in 0..2 {
        let (engine, patches, _server) = with(person()).await;
        let state = engine.configure_account(&bob(), &wanted).await.unwrap();
        assert!(state.locked && !state.two_step && !state.changed);
        let patch = one(&patches);
        assert_eq!(patch["credentials/0/expiresAt"], LOCKED);
        // Without a change of the permissions open connections would go on.
        assert!(patch["permissions"]["disabledPermissions"]["sysPasskeyDestroy"] == true);
        let code = patch["credentials/0/otpUrl"].as_str().unwrap().to_owned();
        let (_, secret) = code.split_once("secret=").unwrap();
        let secret = secret.split('&').next().unwrap().to_owned();
        assert_eq!(secret.len(), 32);
        secrets.push(secret);
    }
    assert_ne!(secrets[0], secrets[1]);

    // Once. A new secret at each visit would be a change at each visit.
    let (engine, patches, _server) = with(locked(person())).await;
    let state = engine.configure_account(&bob(), &wanted).await.unwrap();
    assert!(state.locked && !state.two_step);
    assert!(patches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn whoever_has_set_up_a_code_is_never_locked() {
    let wanted = AccountSettings {
        locked: true,
        ..settings()
    };
    let (engine, patches, _server) = with(with_code(person())).await;
    let state = engine.configure_account(&bob(), &wanted).await.unwrap();
    assert!(state.two_step && !state.locked);
    assert!(patches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn when_the_reason_has_gone_the_password_opens_it_again() {
    let (engine, patches, _server) = with(locked(person())).await;
    let state = engine.configure_account(&bob(), &settings()).await.unwrap();
    assert!(!state.two_step && !state.locked);
    let patch = one(&patches);
    assert_eq!(patch["credentials/0/otpUrl"], Value::Null);
    assert_eq!(patch["credentials/0/expiresAt"], Value::Null);
    assert_eq!(patch["permissions"], off(&OWNERS));
}

/// Somebody else has the address, and the account waits for it under its closed name.
#[tokio::test]
async fn the_lock_does_not_wait_for_a_name() {
    let mut account = person();
    account["emailAddress"] = "robert@example.test".into();
    let server = MockServer::start().await;
    let patches = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&patches);
    Mock::given(method("POST"))
        .respond_with(move |request: &Request| {
            let body: Value = request.body_json().unwrap();
            let call = body["methodCalls"][0][0].as_str().unwrap().to_owned();
            let patch = &body["methodCalls"][0][1]["update"]["b"];
            let answer = if call == "x:Account/get" {
                json!({"list": [account], "notFound": []})
            } else {
                seen.lock()
                    .unwrap()
                    .push(patch.as_object().unwrap().clone());
                if patch.get("name").is_some() {
                    json!({"notUpdated": {"b": {"type": "primaryKeyViolation"}}})
                } else {
                    json!({"updated": {"b": null}})
                }
            };
            ResponseTemplate::new(200)
                .set_body_json(json!({"methodResponses": [[call, answer, "0"]]}))
        })
        .mount(&server)
        .await;
    let engine = StalwartEngine::new(&server.uri(), "API_test-key".into(), None).unwrap();
    let bob = AccountRef {
        former: vec!["robert@example.test".into()],
        ..bob()
    };
    let wanted = AccountSettings {
        locked: true,
        ..settings()
    };
    let result = engine.configure_account(&bob, &wanted).await;
    assert!(matches!(result, Err(MailError::Conflict(_))), "{result:?}");
    let last = patches.lock().unwrap().pop().unwrap();
    assert_eq!(last["credentials/0/expiresAt"], LOCKED);
    assert!(last.get("name").is_none());
}

#[tokio::test]
async fn a_new_password_never_opens_a_locked_account() {
    let new = "$argon2id$new".into();
    let mut account = locked(person());
    account["credentials"]["1"] = app_password("d");
    for two_step in [TwoStep::Keep, TwoStep::Remove] {
        let (engine, patches, _server) = with(account.clone()).await;
        engine.set_password(&bob(), &new, two_step).await.unwrap();
        let patch = one(&patches);
        assert_eq!(patch["credentials/0/secret"], "$argon2id$new");
        assert_eq!(patch["credentials/1"], Value::Null);
        assert_eq!(patch.len(), 2, "{patch:?}");
    }
    // Nor does removing two-step sign-in, which it does not have.
    let (engine, patches, _server) = with(account).await;
    engine.set_two_step(&bob(), &new, None).await.unwrap();
    assert_eq!(one(&patches).len(), 1);
}

#[tokio::test]
async fn a_new_password_keeps_removes_locks_or_sets_the_code() {
    let new = "$argon2id$new".into();
    let secret = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP";
    let of = async |two_step| {
        let (engine, patches, _server) = with(with_code(person())).await;
        engine.set_password(&bob(), &new, two_step).await.unwrap();
        one(&patches)
    };
    assert_eq!(of(TwoStep::Keep).await.len(), 1);
    let removed = of(TwoStep::Remove).await;
    assert_eq!(removed["credentials/0/otpUrl"], Value::Null);
    let closed = of(TwoStep::Lock).await;
    assert_eq!(closed["credentials/0/expiresAt"], LOCKED);
    assert!(closed["credentials/0/otpUrl"].is_string());
    let set = of(TwoStep::Set(secret.into())).await;
    assert_eq!(set["credentials/0/expiresAt"], Value::Null);
    let url = set["credentials/0/otpUrl"].as_str().unwrap();
    assert!(
        url.starts_with("otpauth://totp/") && url.contains(secret),
        "{url}"
    );
}

#[tokio::test]
async fn setting_up_a_code_opens_a_locked_account_and_keeps_app_passwords() {
    let mut account = locked(person());
    account["credentials"]["1"] = app_password("d");
    let (engine, patches, _server) = with(account.clone()).await;
    let secret = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP".into();
    let password = "$argon2id$same".into();
    engine
        .set_two_step(&bob(), &password, Some(&secret))
        .await
        .unwrap();
    let patch = one(&patches);
    assert_eq!(patch["credentials/0/expiresAt"], Value::Null);
    assert_eq!(patch["credentials/0/secret"], "$argon2id$same");
    assert!(patch["credentials/0/otpUrl"].is_string());
    assert_eq!(patch.len(), 3);

    // The server would take anything, and then nobody could sign in.
    for wrong in ["", "****", "short", "not base32 at all, but long enough"] {
        let result = engine
            .set_two_step(&bob(), &password, Some(&wrong.into()))
            .await;
        assert!(
            matches!(result, Err(MailError::InvalidInput { .. })),
            "{wrong}"
        );
        assert!(!format!("{result:?}").contains("base32 at all"));
    }
    assert!(patches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn networks_hold_for_the_password_and_each_app_password() {
    let networks = |list: &[&str]| list.iter().map(|&one| one.into()).collect::<Vec<String>>();
    let wanted = AccountSettings {
        networks: networks(&["192.0.2.0/24", "198.51.100.7/32", "2001:db8::/32"]),
        ..settings()
    };
    // The server writes a single address without its length.
    let there = json!({"192.0.2.0/24": true, "198.51.100.7": true, "2001:db8::/32": true});
    let mut account = person();
    account["credentials"]["0"]["allowedIps"] = there.clone();
    account["credentials"]["1"] = app_password("d");
    let (engine, patches, _server) = with(account.clone()).await;
    engine.configure_account(&bob(), &wanted).await.unwrap();
    let patch = one(&patches);
    assert_eq!(patch["credentials/1/allowedIps"], there);
    assert_eq!(patch.len(), 1, "{patch:?}");

    // And from everywhere again.
    let (engine, patches, _server) = with(account).await;
    engine.configure_account(&bob(), &settings()).await.unwrap();
    assert_eq!(one(&patches)["credentials/0/allowedIps"], json!({}));
}

#[tokio::test]
async fn a_shared_mailbox_has_no_sign_in_to_lock() {
    let mut group = person();
    group["@type"] = "Group".into();
    group["permissions"] = json!({"@type": "Inherit"});
    group["quotas"] = json!({"maxDiskQuota": 7});
    group.as_object_mut().unwrap().remove("credentials");
    let (engine, patches, _server) = with(group).await;
    let wanted = AccountSettings {
        locked: true,
        networks: vec!["192.0.2.0/24".into()],
        ..settings()
    };
    let state = engine.configure_account(&bob(), &wanted).await.unwrap();
    assert!(!state.locked);
    assert!(patches.lock().unwrap().is_empty());
}

/// One that the owner made himself opens everything, also the webmail without the code.
#[tokio::test]
async fn app_passwords_do_not_go_round_the_code() {
    let mut account = person();
    account["credentials"]["1"] = app_password("d");
    // Who does not need a code keeps what he has.
    let (engine, patches, _server) = with(account.clone()).await;
    engine.configure_account(&bob(), &settings()).await.unwrap();
    assert!(patches.lock().unwrap().is_empty());

    let asked = AccountSettings {
        programs_only: true,
        ..settings()
    };
    for (account, wanted) in [(account.clone(), asked), (with_code(account), settings())] {
        let (engine, patches, _server) = with(account.clone()).await;
        engine.configure_account(&bob(), &wanted).await.unwrap();
        let patch = one(&patches);
        let rights = &patch["credentials/1/permissions"];
        assert_eq!(rights["@type"], "Replace");
        let names = rights["permissions"].as_object().unwrap();
        assert!(names.contains_key("imapAuthenticate") && names.contains_key("davCalGet"));
        assert!(
            !names
                .keys()
                .any(|name| name.starts_with("jmap") || name.starts_with("sys"))
        );

        // It stays so, whoever asks for what.
        let mut narrowed = account;
        narrowed["credentials"]["1"]["permissions"] = rights.clone();
        let (engine, patches, _server) = with(narrowed).await;
        engine.configure_account(&bob(), &settings()).await.unwrap();
        assert!(patches.lock().unwrap().is_empty());
    }
}

/// The server shows a phone with ActiveSync only what its password may read by JMAP.
#[tokio::test]
async fn an_app_password_for_a_phone_has_little_more_and_only_while_phones_may() {
    let phones = AccountSettings {
        active_sync: true,
        ..settings()
    };
    let rights = async |has: Value, wanted: &AccountSettings| {
        let mut account = person();
        account["credentials"]["1"] = app_password("d");
        account["credentials"]["1"]["permissions"] =
            json!({"@type": "Replace", "permissions": has});
        let (engine, patches, _server) = with(account).await;
        let state = engine.configure_account(&bob(), wanted).await.unwrap();
        let patch = patches.lock().unwrap().pop();
        let given = patch.map(|mut patch| patch["credentials/1/permissions"]["permissions"].take());
        (given, state.credentials[0].active_sync)
    };
    let begun = json!({"authenticate": true, "emailReceive": true});
    let (on, for_a_phone) = rights(begun.clone(), &phones).await;
    let on = on.unwrap();
    assert!(for_a_phone);
    let (off, for_a_phone) = rights(begun, &settings()).await;
    let off = off.unwrap();
    assert!(for_a_phone);
    let more: Vec<&String> = on
        .as_object()
        .unwrap()
        .keys()
        .filter(|name| off.get(name.as_str()).is_none())
        .collect();
    // Never without a look at docs/11: what else the server would open with one more.
    assert_eq!(
        more,
        [
            "jmapCalendarEventCreate",
            "jmapCalendarEventDestroy",
            "jmapCalendarEventGet",
            "jmapCalendarEventUpdate",
            "jmapContactCardCreate",
            "jmapContactCardDestroy",
            "jmapContactCardGet",
            "jmapContactCardUpdate",
            "jmapEmailDestroy",
            "jmapEmailGet",
            "jmapEmailUpdate",
            "jmapMailboxGet",
        ]
    );
    for names in [&on, &off] {
        let names = names.as_object().unwrap();
        assert!(names.contains_key("imapAuthenticate") && names.contains_key("emailSend"));
        let closed = |name: &String| name.starts_with("sieve") || name.starts_with("sys");
        assert!(!names.keys().any(closed), "{names:?}");
    }
    assert!(
        !off.as_object()
            .unwrap()
            .keys()
            .any(|name| name.starts_with("jmap"))
    );
    // Given, taken and given again, and nothing to do in between.
    assert_eq!(rights(on.clone(), &phones).await, (None, true));
    assert_eq!(
        rights(on.clone(), &settings()).await,
        (Some(off.clone()), true)
    );
    assert_eq!(rights(off.clone(), &settings()).await, (None, true));
    assert_eq!(rights(off, &phones).await, (Some(on), true));
    // One without that choice stays as it is, and one of the owner himself too.
    let (usual, for_a_phone) = rights(json!({"authenticate": true}), &phones).await;
    let usual = usual.unwrap();
    assert!(!for_a_phone && usual["sieveAuthenticate"] == true);
    assert!(
        !usual
            .as_object()
            .unwrap()
            .keys()
            .any(|name| name.starts_with("jmap"))
    );
    assert_eq!(rights(usual, &phones).await, (None, false));
}

/// One of our page begins without rights.
#[tokio::test]
async fn a_new_app_password_gets_its_rights_and_its_place_goes() {
    let mut account = person();
    account["credentials"]["1"] = app_password("d");
    let place = AccountSettings {
        app_password_place: true,
        ..settings()
    };
    let (engine, patches, _server) = with(account.clone()).await;
    engine.configure_account(&bob(), &place).await.unwrap();
    let patch = one(&patches);
    assert_eq!(patch["quotas/maxAppPasswords"], 2);
    assert_eq!(patch.len(), 1);

    account["quotas"]["maxAppPasswords"] = 2.into();
    account["credentials"]["2"] = app_password("e");
    account["credentials"]["2"]["permissions"] =
        json!({"@type": "Replace", "permissions": {"authenticate": true}});
    let (engine, patches, _server) = with(account.clone()).await;
    let state = engine.configure_account(&bob(), &settings()).await.unwrap();
    let ids: Vec<&str> = state
        .credentials
        .iter()
        .map(|one| one.id.as_str())
        .collect();
    assert_eq!(ids, ["d", "e"]);
    let patch = one(&patches);
    assert_eq!(patch["quotas/maxAppPasswords"], 0);
    assert!(patch.contains_key("credentials/2/permissions"));
    assert_eq!(patch.len(), 2);

    // By its ID, not by its place, which changes when another goes.
    let (engine, patches, _server) = with(account).await;
    engine
        .remove_app_passwords(&bob(), &["e".into(), "gone".into(), "a".into()])
        .await
        .unwrap();
    assert_eq!(Value::Object(one(&patches)), json!({"credentials/2": null}));
}

// The page for owners ---------------------------------------------------------------------

fn anna(code: Option<&str>) -> OwnerSignIn {
    OwnerSignIn {
        address: "anna@example.test".into(),
        password: "correct horse".into(),
        code: code.map(Into::into),
        from: "::ffff:192.0.2.9".parse().unwrap(),
    }
}

async fn page(auth: Value, made: Value) -> (StalwartOwners, MockServer) {
    let server = MockServer::start().await;
    let answers = [
        ("/api/auth", auth),
        (
            "/auth/token",
            json!({"access_token": "the-token", "token_type": "bearer"}),
        ),
        (
            "/jmap/",
            json!({"methodResponses": [["x:AppPassword/set", made, "0"]]}),
        ),
        ("/auth/revoke", json!({})),
    ];
    for (at, answer) in answers {
        Mock::given(method("POST"))
            .and(path(at))
            .respond_with(ResponseTemplate::new(200).set_body_json(answer))
            .mount(&server)
            .await;
    }
    (StalwartOwners::new(&server.uri(), None).unwrap(), server)
}

fn right() -> Value {
    json!({"type": "authenticated",
           "location": "http://127.0.0.1/resellermail/app-password?code=the-grant&state=-"})
}

fn phone() -> NewAppPassword {
    NewAppPassword {
        description: "Phone".into(),
        networks: vec!["192.0.2.0/24".into()],
        active_sync: false,
        expires_at: None,
    }
}

/// Our own address would be shut out after wrong passwords of others.
async fn all_from_the_visitor(server: &MockServer) -> Vec<String> {
    let requests = server.received_requests().await.unwrap();
    for request in &requests {
        assert_eq!(
            request.headers["x-forwarded-for"], "192.0.2.9",
            "{}",
            request.url
        );
    }
    requests
        .iter()
        .map(|one| one.url.path().to_owned())
        .collect()
}

#[tokio::test]
async fn the_server_says_whether_a_password_is_right() {
    for (answer, expected) in [
        (right(), OwnerCheck::Right),
        (json!({"type": "mfaRequired"}), OwnerCheck::CodeNeeded),
        (json!({"type": "failure"}), OwnerCheck::Wrong),
    ] {
        let (owners, server) = page(answer, json!({})).await;
        assert_eq!(owners.check(&anna(Some("123456"))).await, Ok(expected));
        assert_eq!(all_from_the_visitor(&server).await, ["/api/auth"]);
        let request = server.received_requests().await.unwrap().pop().unwrap();
        let body: Value = request.body_json().unwrap();
        assert_eq!(body["mfaToken"], "123456");
        assert_eq!(body["accountName"], "anna@example.test");
    }
    let invalid = json!({"type": "invalid", "error": "invalid_client"});
    let (owners, _server) = page(invalid, json!({})).await;
    let result = owners.check(&anna(None)).await;
    assert!(matches!(result, Err(MailError::Protocol(_))), "{result:?}");
}

#[tokio::test]
async fn an_app_password_is_made_and_the_token_ends() {
    let made = json!({"created": {"new": {"id": "d", "secret": "app_secret"}}});
    let (owners, server) = page(right(), made).await;
    let made = owners
        .make_app_password(&anna(None), "b", &phone())
        .await
        .unwrap();
    assert_eq!(made.id, "d");
    assert!(!format!("{made:?}").contains("app_secret"));
    let all = ["/api/auth", "/auth/token", "/jmap/", "/auth/revoke"];
    assert_eq!(all_from_the_visitor(&server).await, all);
    let requests = server.received_requests().await.unwrap();
    let body: Value = requests[2].body_json().unwrap();
    let new = &body["methodCalls"][0][1]["create"]["new"];
    // It opens nothing before the worker has seen it.
    assert_eq!(
        new["permissions"]["permissions"],
        json!({"authenticate": true})
    );
    assert_eq!(new["allowedIps"], json!({"192.0.2.0/24": true}));
}

#[tokio::test]
async fn the_token_ends_also_after_an_error() {
    for (answer, expected) in [
        (
            json!({"notCreated": {"new": {"type": "overQuota"}}}),
            MailError::Busy,
        ),
        (
            json!({"notCreated": {"new": {"type": "forbidden", "description": "no"}}}),
            MailError::Forbidden("no".into()),
        ),
        (
            json!({}),
            MailError::Protocol("no app password and no reason".into()),
        ),
    ] {
        let (owners, server) = page(right(), answer).await;
        let result = owners.make_app_password(&anna(None), "b", &phone()).await;
        assert_eq!(result.unwrap_err(), expected);
        let last = all_from_the_visitor(&server).await.pop().unwrap();
        assert_eq!(last, "/auth/revoke");
    }
    // Without the right code nothing is made at all.
    let (owners, server) = page(json!({"type": "mfaRequired"}), json!({})).await;
    let result = owners.make_app_password(&anna(None), "b", &phone()).await;
    assert_eq!(result.unwrap_err(), MailError::Unauthorized);
    assert_eq!(all_from_the_visitor(&server).await, ["/api/auth"]);
}
