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
    ])
    .await;
    let result = engine(&server).create_domain(domain(owner)).await.unwrap();
    assert_eq!(result.value.id.0, "c");
    assert!(!result.created);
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
    let server = server(vec![(
        "x:Account/set",
        reply(
            "x:Account/set",
            json!({"notUpdated": {"b": {"type": "forbidden", "description": "no"}}}),
        ),
    )])
    .await;
    let error = engine(&server)
        .update_account(
            &EngineAccountId("b".into()),
            UpdateAccountRequest {
                quota_bytes: Some(1),
                ..Default::default()
            },
        )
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

#[tokio::test]
async fn deleting_a_missing_account_succeeds() {
    let server = server(vec![(
        "x:Account/set",
        reply(
            "x:Account/set",
            json!({"notDestroyed": {"b": {"type": "notFound"}}}),
        ),
    )])
    .await;
    engine(&server)
        .delete_account(&EngineAccountId("b".into()))
        .await
        .unwrap();
}

#[tokio::test]
async fn domain_with_accounts_keeps_its_dkim_keys() {
    // The script has no further steps: any key deletion would fail the test.
    let server = server(vec![(
        "x:Account/query",
        reply("x:Account/query", json!({"ids": ["b"]})),
    )])
    .await;
    let error = engine(&server)
        .delete_domain(&EngineDomainId("c".into()))
        .await
        .unwrap_err();
    assert_eq!(error, MailError::InUse);
}
