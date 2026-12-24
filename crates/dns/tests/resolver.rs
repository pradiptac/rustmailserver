//! The answers of both providers, as they came from the real ones, and what can
//! go wrong with them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::{Duration, Instant};

use resellermail_dns::*;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header, method, path, query_param},
};

fn settings(cloudflare: String, google: String) -> DnsSettings {
    DnsSettings {
        endpoints: [cloudflare, google],
        timeout: Duration::from_millis(700),
        system_proxy: false,
        ..DnsSettings::default()
    }
}

fn expected(purpose: RecordPurpose, value: &str) -> ExpectedRecord {
    ExpectedRecord {
        purpose,
        name: "example.test".into(),
        value: value.into(),
    }
}

fn answer(status: u32, records: &[(u16, &str)]) -> ResponseTemplate {
    let records: Vec<Value> = records
        .iter()
        .map(|(kind, data)| json!({"name": "example.test", "type": kind, "TTL": 60, "data": data}))
        .collect();
    let mut body = json!({"Status": status, "TC": false, "RD": true, "RA": true, "AD": false,
        "CD": false, "Question": [{"name": "example.test", "type": 16}]});
    if !records.is_empty() {
        body["Answer"] = json!(records);
    }
    // Text from one provider, a list from the other.
    body["Comment"] = json!(["EDE(9)"]);
    ResponseTemplate::new(200).set_body_json(body)
}

async fn check(
    record: &ExpectedRecord,
    cloudflare: ResponseTemplate,
    google: ResponseTemplate,
) -> Finding {
    let server = MockServer::start().await;
    for (at, response) in [("/dns-query", cloudflare), ("/resolve", google)] {
        Mock::given(method("GET"))
            .and(path(at))
            .and(query_param("name", &record.name))
            .and(query_param("type", record.record_type().as_str()))
            .and(header("accept", "application/dns-json"))
            .respond_with(response)
            .expect(1)
            .mount(&server)
            .await;
    }
    let uri = server.uri();
    let settings = settings(format!("{uri}/dns-query"), format!("{uri}/resolve"));
    Resolver::new(&settings).unwrap().check(record).await
}

#[tokio::test]
async fn both_formats_of_a_split_key_behind_a_cname() {
    let key = format!("k=rsa; p={}", "A".repeat(392));
    let (first, second) = key.split_at(255);
    let found = check(
        &expected(RecordPurpose::Dkim, &format!("v=DKIM1; {key}")),
        answer(
            0,
            &[
                (5, "key.other.test."),
                (16, &format!("\"{first}\" \"{second}\"")),
            ],
        ),
        answer(0, &[(5, "key.other.test."), (16, &key)]),
    )
    .await;
    assert_eq!(found.state, RecordState::Verified);
    assert_eq!(found.found, [key]);
}

#[tokio::test]
async fn both_formats_of_mx() {
    let mx = expected(RecordPurpose::Mx, "10 mail.example.net");
    let right = || answer(0, &[(15, "10 mail.example.net.")]);
    assert_eq!(
        check(&mx, right(), right()).await.state,
        RecordState::Verified
    );
}

#[tokio::test]
async fn states_of_two_answers() {
    let spf = expected(RecordPurpose::Spf, "v=spf1 mx -all");
    let right = || answer(0, &[(16, "\"v=spf1 mx -all\"")]);
    let wrong = || answer(0, &[(16, "v=spf1 a -all")]);
    let nothing = || answer(0, &[]);
    let no_name = || answer(3, &[(5, "gone.other.test.")]);
    let failed = || answer(2, &[]);
    use RecordState::*;
    for (cloudflare, google, state) in [
        (right(), right(), Verified),
        (right(), nothing(), Propagating),
        (wrong(), right(), Propagating),
        (no_name(), right(), Propagating),
        (nothing(), nothing(), Missing),
        (no_name(), nothing(), Missing),
        (wrong(), wrong(), Incorrect),
        (wrong(), nothing(), Incorrect),
        (right(), failed(), ProviderFailure),
        (failed(), wrong(), ProviderFailure),
        (nothing(), failed(), ProviderFailure),
        (failed(), failed(), ProviderFailure),
    ] {
        assert_eq!(check(&spf, cloudflare, google).await.state, state);
    }

    let finding = check(&spf, wrong(), wrong()).await;
    assert_eq!(finding.found, ["v=spf1 a -all"]);
    assert_eq!(finding.suggestion.as_deref(), Some("v=spf1 a mx -all"));
    // Once ours is there, nothing has to be changed any more.
    assert_eq!(check(&spf, wrong(), right()).await.suggestion, None);
}

#[tokio::test]
async fn unusable_answers_are_failures_and_not_missing_records() {
    let token = expected(RecordPurpose::Ownership, "rm=1");
    let truncated = ResponseTemplate::new(200)
        .set_body_json(json!({"Status": 0, "TC": true, "Answer": [{"type": 16, "data": "rm=1"}]}));
    let huge = answer(0, &[(16, "rm=1"), (16, &"x".repeat(70_000))]);
    for broken in [
        ResponseTemplate::new(500),
        ResponseTemplate::new(429),
        ResponseTemplate::new(400).set_body_json(json!({"error": "Invalid"})),
        ResponseTemplate::new(302).insert_header("location", "/dns-query"),
        ResponseTemplate::new(200).set_body_string("<html>"),
        ResponseTemplate::new(200).set_body_json(json!({"Answer": []})),
        answer(5, &[]),
        answer(0, &[(16, "rm=1")]).set_delay(Duration::from_secs(3)),
        truncated,
        huge,
    ] {
        let finding = check(&token, answer(0, &[(16, "\"rm=1\"")]), broken).await;
        assert_eq!(finding.state, RecordState::ProviderFailure);
        assert_eq!(finding.found, ["rm=1"]);
    }
}

#[tokio::test]
async fn a_body_without_end_is_cut_off() {
    for pause in [Duration::ZERO, Duration::from_millis(50)] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let _ = socket.read(&mut [0; 4096]).await;
                    let _ = socket.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await;
                    while socket.write_all(&[b' '; 512]).await.is_ok() {
                        tokio::time::sleep(pause).await;
                    }
                });
            }
        });
        let settings = settings(format!("http://{address}/a"), format!("http://{address}/b"));
        let start = Instant::now();
        let finding = Resolver::new(&settings)
            .unwrap()
            .check(&expected(RecordPurpose::Mx, "10 mail.example.net"))
            .await;
        assert_eq!(finding.state, RecordState::ProviderFailure);
        // Both are asked at the same time, so the limits do not add up.
        assert!(start.elapsed() < Duration::from_millis(1300));
        task.abort();
    }
}

#[tokio::test]
async fn shown_values_are_bounded_and_harmless() {
    let spf = expected(RecordPurpose::Spf, "v=spf1 mx -all");
    let records: Vec<String> = (0..40)
        .map(|n| format!("v=spf1 \u{1b}[31m a:{n}.{}", "x".repeat(700)))
        .collect();
    let records: Vec<_> = records.iter().map(|r| (16, r.as_str())).collect();
    let finding = check(&spf, answer(0, &records), answer(0, &records)).await;
    assert_eq!(finding.state, RecordState::Incorrect);
    assert_eq!(finding.found.len(), 10);
    for value in &finding.found {
        assert!(value.chars().count() <= 512);
        assert!(!value.contains(char::is_control));
    }
}

#[tokio::test]
async fn settings_need_two_different_providers() {
    let same = settings("https://a.test/x".into(), "https://a.test/x".into());
    assert!(Resolver::new(&same).is_err());
    let invalid = settings("a.test".into(), "https://a.test/x".into());
    assert!(Resolver::new(&invalid).is_err());
    let unencrypted = settings("http://b.test/x".into(), "https://a.test/x".into());
    assert!(Resolver::new(&unencrypted).is_err());
}

#[test]
fn names_are_stable() {
    for purpose in RecordPurpose::ALL {
        assert_eq!(RecordPurpose::parse(purpose.as_str()), Some(purpose));
        assert_eq!(json!(purpose), json!(purpose.as_str()));
    }
    for state in RecordState::ALL {
        assert_eq!(RecordState::parse(state.as_str()), Some(state));
        assert_eq!(json!(state), json!(state.as_str()));
    }
    assert_eq!(json!(RecordType::Txt), "TXT");
}

/// Needs the internet: `cargo test -p resellermail-dns -- --ignored`.
#[tokio::test]
#[ignore = "asks the real providers"]
async fn real_domains_at_the_real_providers() {
    let resolver = Resolver::new(&DnsSettings::default()).unwrap();
    // The key of SendGrid behind github.com: two strings behind a CNAME.
    let key = "k=rsa; t=s; p=MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAyn3fMCVpb7ryIRKOGXhXVGYmsWUitNlSckqGHOwNFZgFadplOrD+Qzf1XQkP7MH/VB/97DsAAJGtEXW1Uq71Hjnfr/DuBN/YfjF/gU70qEFb7q1sdIiNtjFL2TkOpoW+X/bhhPNheW/fYwyFb6ZHFM6LTgXyuimWRHTOUP3VjZzhNVda79nt+2WZYbS4l8HdMgWpTNHjpVw5PtXESA9KBg/evSRk5fIaXIX5eRXW3baoV9yVzD8O29/IL/DiSk+yNvaO0EHL5c4yGuZJhGzvpiznb2IDVdemJK4Dqzdy5FTN/SGYZhAEr7MguG3Z314hMS2scgMsOMgB64uj/6+6UwIDAQAB";
    use RecordPurpose::*;
    use RecordState::*;
    for (purpose, name, value, state) in [
        (Mx, "google.com", "10 smtp.google.com", Verified),
        (Mx, "google.com", "10 mail.example.net", Incorrect),
        (Mx, "example.com", "10 mail.example.net", Incorrect),
        (
            Spf,
            "google.com",
            "v=spf1 include:_spf.google.com -all",
            Verified,
        ),
        (Spf, "google.com", "v=spf1 mx -all", Incorrect),
        (Dmarc, "_dmarc.google.com", "v=DMARC1; p=none", Verified),
        (Dkim, "s1._domainkey.github.com", key, Verified),
        // Revoked.
        (
            Dkim,
            "20230601._domainkey.gmail.com",
            "v=DKIM1; p=AA",
            Incorrect,
        ),
        (
            Ownership,
            "google.com",
            "docusign=05958488-4752-4ef2-95eb-aa7ba8a3bd0e",
            Verified,
        ),
        (Ownership, "nonexistent-zzq1.example.com", "rm=1", Missing),
        // NXDOMAIN behind a CNAME.
        (Dkim, "selector1._domainkey.microsoft.com", "p=AA", Missing),
        (Ownership, "dnssec-failed.org", "rm=1", ProviderFailure),
    ] {
        let finding = resolver
            .check(&ExpectedRecord {
                purpose,
                name: name.into(),
                value: value.into(),
            })
            .await;
        assert_eq!(finding.state, state, "{name} {value}: {finding:?}");
    }
}

#[tokio::test]
async fn own_entries_are_looked_up_by_their_type() {
    let server = MockServer::start().await;
    let entry = |kind, value: &str| OwnEntry {
        name: "a.names.test".into(),
        kind,
        value: Some(value.into()),
    };
    for (kind, code, right, seen, state) in [
        (
            OwnType::A,
            1,
            "192.0.2.1",
            vec!["192.0.2.1"],
            RecordState::Verified,
        ),
        (
            OwnType::A,
            1,
            "192.0.2.1",
            vec!["192.0.2.2"],
            RecordState::Incorrect,
        ),
        (
            OwnType::A,
            1,
            "192.0.2.1",
            vec!["192.0.2.1", "192.0.2.2"],
            RecordState::Incorrect,
        ),
        (
            OwnType::Aaaa,
            28,
            "2001:db8::1",
            vec!["2001:DB8:0:0::1"],
            RecordState::Verified,
        ),
        (
            OwnType::Aaaa,
            28,
            "2001:db8::1",
            vec![],
            RecordState::Missing,
        ),
        (
            OwnType::Txt,
            16,
            "v=spf1 ip4:192.0.2.1 -all",
            vec!["\"v=spf1 ip4:192.0.2.1 -all\""],
            RecordState::Verified,
        ),
        (
            OwnType::Txt,
            16,
            "v=spf1 ip4:192.0.2.1 -all",
            vec!["v=spf1 -all", "x"],
            RecordState::Incorrect,
        ),
    ] {
        server.reset().await;
        let records: Vec<_> = seen.iter().map(|data| (code, *data)).collect();
        Mock::given(query_param("type", kind.as_str()))
            .and(query_param("name", "a.names.test"))
            .respond_with(answer(0, &records))
            .expect(2)
            .mount(&server)
            .await;
        let url = |end| format!("{}/{end}", server.uri());
        let resolver = Resolver::new(&settings(url("a"), url("b"))).unwrap();
        let finding = resolver.check_own(&entry(kind, right)).await;
        assert_eq!(finding.state, state, "{kind:?} {seen:?}");
        assert_eq!(finding.suggestion, None);
    }
}
