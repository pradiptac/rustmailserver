//! Previews and writes against a small imitation of Cloudflare's API. Its
//! answers have the documented form.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use resellermail_dns::*;
use secrecy::SecretString;
use serde_json::{Value, json};
use wiremock::{
    Mock, MockServer, Request, Respond, ResponseTemplate,
    matchers::{any, method, path},
};

const TOKEN: &str = "cf-Secret_Token-0123456789";

#[derive(Default)]
struct State {
    zones: Vec<Value>,
    records: Vec<Value>,
    next: u32,
    page_size: usize,
    /// Applies the batch and then answers 502.
    lose_batch_answer: bool,
    refuse_batch: bool,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<State>>);

fn envelope(result: Value) -> Value {
    json!({"success": true, "errors": [], "messages": [], "result": result})
}

fn failure(status: u16, code: u32, message: &str) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(json!({"success": false,
        "errors": [{"code": code, "message": message}], "messages": [], "result": null}))
}

fn page(request: &Request, all: Vec<Value>, limit: usize) -> ResponseTemplate {
    let number = |key: &str| -> usize {
        let pairs = request.url.query_pairs();
        let found = pairs.into_iter().find(|(k, _)| k == key);
        found.map_or(1, |(_, v)| v.parse().unwrap())
    };
    let (page, per_page) = (number("page"), number("per_page").min(limit));
    let total = all.len();
    let result: Vec<Value> = all
        .into_iter()
        .skip((page - 1) * per_page)
        .take(per_page)
        .collect();
    let mut body = envelope(json!(result));
    body["result_info"] = json!({"count": result.len(), "page": page, "per_page": per_page,
        "total_count": total, "total_pages": total.div_ceil(per_page)});
    ResponseTemplate::new(200).set_body_json(body)
}

impl Respond for Fake {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let mut state = self.0.lock().unwrap();
        assert_eq!(request.headers["authorization"], format!("Bearer {TOKEN}"));
        assert!(!request.url.as_str().contains(TOKEN));
        assert!(!String::from_utf8_lossy(&request.body).contains(TOKEN));
        let filter = |all: &[Value], key: &str| -> Vec<Value> {
            let pair = |key: &str| request.url.query_pairs().find(|(k, _)| k == key);
            if let Some((_, end)) = pair("name.endswith") {
                let below = |item: &&Value| item["name"].as_str().unwrap().ends_with(&*end);
                return all.iter().filter(below).cloned().collect();
            }
            let wanted = pair(key);
            let wanted = wanted.expect("filtered by name").1.into_owned();
            all.iter()
                .filter(|item| item["name"] == wanted)
                .cloned()
                .collect()
        };
        match (request.method.as_str(), request.url.path()) {
            ("GET", "/zones") => page(request, filter(&state.zones, "name"), 50),
            ("GET", "/zones/z1/dns_records") => {
                let found = filter(&state.records, "name.exact");
                page(request, found, state.page_size)
            }
            ("POST", "/zones/z1/dns_records/batch") => {
                if state.refuse_batch {
                    return failure(400, 81057, &format!("Locked\n{TOKEN} {}", "x".repeat(900)));
                }
                let body: Value = request.body_json().unwrap();
                let deletes = body["deletes"].as_array().cloned().unwrap_or_default();
                let known = |id: &Value| state.records.iter().any(|r| r["id"] == *id);
                if !deletes.iter().all(|item| known(&item["id"])) {
                    return failure(404, 81044, "Record does not exist.");
                }
                state
                    .records
                    .retain(|r| !deletes.iter().any(|item| item["id"] == r["id"]));
                let mut all_posts = body["posts"].as_array().into_iter().flatten();
                let poison = |post: &Value| post["content"] == "192.0.2.66";
                if all_posts.any(poison) {
                    return failure(400, 9005, "Content for A record is invalid.");
                }
                for patch in body["patches"].as_array().into_iter().flatten() {
                    let found = state.records.iter_mut().find(|r| r["id"] == patch["id"]);
                    let found = found.unwrap().as_object_mut().unwrap();
                    found.extend(patch.as_object().unwrap().clone());
                }
                let mut posts = body["posts"].as_array().cloned().unwrap_or_default();
                for post in &mut posts {
                    state.next += 1;
                    post["id"] = json!(format!("new{}", state.next));
                    state.records.push(post.clone());
                }
                if state.lose_batch_answer {
                    return ResponseTemplate::new(502);
                }
                ResponseTemplate::new(200)
                    .set_body_json(envelope(json!({"deletes": deletes, "posts": posts})))
            }
            other => panic!("unexpected call {other:?}"),
        }
    }
}

struct Setup {
    former: Vec<ExpectedRecord>,
    fake: Fake,
    server: MockServer,
    cloudflare: Cloudflare,
}

impl Setup {
    /// Bodies of all writes.
    async fn batches(&self) -> Vec<Value> {
        let requests = self.server.received_requests().await.unwrap();
        let writes = requests.iter().filter(|r| r.method.as_str() != "GET");
        writes.map(|r| r.body_json().unwrap()).collect()
    }

    fn known(&self) -> Known<'_> {
        Known {
            former: &self.former,
            ..Known::default()
        }
    }

    async fn preview(&self, records: &[ExpectedRecord]) -> Plan {
        self.cloudflare
            .preview(&token(), "example.test", records, self.known())
            .await
            .unwrap()
    }

    async fn apply(
        &self,
        records: &[ExpectedRecord],
        fingerprint: &str,
        replace: &[RecordPurpose],
    ) -> Result<Plan, CloudflareError> {
        self.cloudflare
            .apply(
                &token(),
                "example.test",
                records,
                self.known(),
                fingerprint,
                replace,
            )
            .await
    }

    fn ids(&self) -> Vec<String> {
        let state = self.fake.0.lock().unwrap();
        let ids = state.records.iter().map(|r| r["id"].as_str().unwrap());
        ids.map(str::to_owned).collect()
    }
}

fn token() -> SecretString {
    TOKEN.into()
}

fn zone(id: &str, name: &str, status: &str) -> Value {
    json!({"id": id, "name": name, "status": status, "type": "full"})
}

fn txt(id: &str, name: &str, content: &str) -> Value {
    json!({"id": id, "type": "TXT", "name": name, "content": content, "ttl": 1,
        "proxied": false, "settings": {}, "meta": {}, "comment": null, "tags": []})
}

fn mx(id: &str, name: &str, host: &str, priority: u16) -> Value {
    json!({"id": id, "type": "MX", "name": name, "content": host, "priority": priority, "ttl": 1})
}

fn cname(id: &str, name: &str, target: &str) -> Value {
    json!({"id": id, "type": "CNAME", "name": name, "content": target, "ttl": 1, "proxied": true})
}

async fn setup_with(zones: Vec<Value>, records: Vec<Value>) -> Setup {
    let fake = Fake::default();
    {
        let mut state = fake.0.lock().unwrap();
        state.zones = zones;
        state.records = records;
        state.page_size = 100;
    }
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(fake.clone())
        .with_priority(9)
        .mount(&server)
        .await;
    let cloudflare = Cloudflare::without_proxy(&server.uri()).unwrap();
    Setup {
        former: Vec::new(),
        fake,
        server,
        cloudflare,
    }
}

async fn setup(records: Vec<Value>) -> Setup {
    setup_with(vec![zone("z1", "example.test", "active")], records).await
}

fn record(purpose: RecordPurpose, name: &str, value: &str) -> ExpectedRecord {
    ExpectedRecord {
        purpose,
        name: name.into(),
        value: value.into(),
    }
}

fn key() -> String {
    format!("v=DKIM1; k=rsa; h=sha256; p={}", "A".repeat(392))
}

fn wanted() -> Vec<ExpectedRecord> {
    vec![
        record(RecordPurpose::Ownership, "example.test", "rm-verify=abc"),
        record(RecordPurpose::Mx, "example.test", "10 mail.example.net"),
        record(RecordPurpose::Spf, "example.test", "v=spf1 mx -all"),
        record(RecordPurpose::Dkim, "rm._domainkey.example.test", &key()),
        record(
            RecordPurpose::Dmarc,
            "_dmarc.example.test",
            "v=DMARC1; p=none",
        ),
    ]
}

fn only(purpose: RecordPurpose) -> Vec<ExpectedRecord> {
    let mut records = wanted();
    records.retain(|record| record.purpose == purpose);
    records
}

fn actions(plan: &Plan) -> Vec<ChangeAction> {
    plan.changes.iter().map(|change| change.action).collect()
}

use ChangeAction::{Add, Conflict, Keep, Manual};

#[tokio::test]
async fn an_empty_zone_gets_all_records_in_one_transaction() {
    let setup = setup(vec![]).await;
    let plan = setup.preview(&wanted()).await;
    assert_eq!(plan.zone, "example.test");
    assert_eq!(actions(&plan), [Add; 5]);
    assert_eq!(plan.changes[1].record_type, RecordType::Mx);
    assert!(setup.batches().await.is_empty(), "a preview never writes");

    let after = setup
        .apply(&wanted(), &plan.fingerprint, &[])
        .await
        .unwrap();
    assert_eq!(actions(&after), [Keep; 5]);
    assert_ne!(after.fingerprint, plan.fingerprint);

    let (first, second) = (key()[..255].to_owned(), key()[255..].to_owned());
    let post = |kind: &str, name: &str, content: &str, comment: &str| {
        json!({"type": kind, "name": name, "content": content, "ttl": 1, "proxied": false,
            "comment": comment})
    };
    let mut mail = post("MX", "example.test", "mail.example.net", "Mail hosting: mx");
    mail["priority"] = json!(10);
    assert_eq!(
        setup.batches().await,
        [json!({"posts": [
            post("TXT", "example.test", "\"rm-verify=abc\"", "Mail hosting: ownership"),
            mail,
            post("TXT", "example.test", "\"v=spf1 mx -all\"", "Mail hosting: spf"),
            post("TXT", "rm._domainkey.example.test",
                &format!("\"{first}\" \"{second}\""), "Mail hosting: dkim"),
            post("TXT", "_dmarc.example.test", "\"v=DMARC1; p=none\"", "Mail hosting: dmarc"),
        ]})]
    );

    // The new state needs no further write.
    let preview = setup.preview(&wanted()).await;
    assert_eq!(preview, after);
    setup
        .apply(&wanted(), &after.fingerprint, &RecordPurpose::ALL)
        .await
        .unwrap();
    assert_eq!(setup.batches().await.len(), 1);
}

#[tokio::test]
async fn right_records_are_kept_whatever_their_form() {
    let setup = setup(vec![
        txt("a", "example.test", "rm-verify=abc"),
        mx("b", "example.test", "Mail.Example.net", 50),
        txt(
            "c",
            "example.test",
            "\"v=spf1 include:other.test mx \" \"~all\"",
        ),
        txt("d", "rm._domainkey.example.test", &key().replace("; ", ";")),
        txt("e", "_dmarc.example.test", "\"v=DMARC1; p=reject\""),
        txt("f", "example.test", "\"google-site-verification=x\""),
    ])
    .await;
    let plan = setup.preview(&wanted()).await;
    assert_eq!(actions(&plan), [Keep; 5]);
    assert_eq!(plan.changes[1].existing, ["50 Mail.Example.net"]);
    assert_eq!(plan.changes[4].existing, ["v=DMARC1; p=reject"]);
}

fn conflicting() -> Vec<Value> {
    vec![
        txt("token", "example.test", "\"google-site-verification=x\""),
        mx("mx-ours", "example.test", "mail.example.net", 10),
        mx("mx-theirs", "example.test", "mx.other.test", 20),
        txt("spf", "example.test", "\"v=spf1 include:other.test ~all\""),
        txt("dkim", "rm._domainkey.example.test", "\"v=DKIM1; p=old\""),
        txt("dmarc", "_dmarc.example.test", "\"v=DMARC1; p=block\""),
        json!({"id": "web", "type": "A", "name": "example.test", "content": "192.0.2.1"}),
    ]
}

#[tokio::test]
async fn conflicts_are_shown_and_stay_unless_named() {
    let setup = setup(conflicting()).await;
    let plan = setup.preview(&wanted()).await;
    assert_eq!(
        actions(&plan),
        [Add, Conflict, Conflict, Conflict, Conflict]
    );
    let [_, mx, spf, _, dmarc] = &plan.changes[..] else {
        panic!()
    };
    assert_eq!(mx.existing, ["10 mail.example.net", "20 mx.other.test"]);
    assert_eq!(spf.value, "v=spf1 include:other.test mx ~all");
    assert_eq!(spf.existing, ["v=spf1 include:other.test ~all"]);
    assert_eq!(dmarc.value, "v=DMARC1; p=none");

    let after = setup
        .apply(&wanted(), &plan.fingerprint, &[RecordPurpose::Spf])
        .await
        .unwrap();
    assert_eq!(actions(&after), [Keep, Conflict, Keep, Conflict, Conflict]);
    let batches = setup.batches().await;
    assert_eq!(batches[0]["deletes"], json!([{"id": "spf"}]));
    assert_eq!(batches[0]["posts"].as_array().unwrap().len(), 2);
    assert_eq!(
        batches[0]["posts"][1]["content"],
        "\"v=spf1 include:other.test mx ~all\""
    );
}

#[tokio::test]
async fn replacing_touches_only_the_conflicting_records() {
    let setup = setup(conflicting()).await;
    let plan = setup.preview(&wanted()).await;
    let after = setup
        .apply(&wanted(), &plan.fingerprint, &RecordPurpose::ALL)
        .await
        .unwrap();
    assert_eq!(actions(&after), [Keep; 5]);
    let batches = setup.batches().await;
    assert_eq!(batches.len(), 1);
    assert_eq!(
        batches[0]["deletes"],
        json!([{"id": "mx-theirs"}, {"id": "spf"}, {"id": "dkim"}, {"id": "dmarc"}])
    );
    let ids = setup.ids();
    for kept in ["token", "mx-ours", "web"] {
        assert!(ids.iter().any(|id| id == kept), "{kept}");
    }
}

#[tokio::test]
async fn of_several_policies_the_strictest_stays() {
    let setup = setup(vec![
        txt("a", "_dmarc.example.test", "\"v=DMARC1; p=none\""),
        txt("b", "_dmarc.example.test", "\"v=DMARC1; p=reject\""),
        txt("c", "_dmarc.example.test", "\"unrelated\""),
    ])
    .await;
    let records = only(RecordPurpose::Dmarc);
    let plan = setup.preview(&records).await;
    assert_eq!(actions(&plan), [Conflict]);
    assert_eq!(plan.changes[0].value, "v=DMARC1; p=reject");
    setup
        .apply(&records, &plan.fingerprint, &[RecordPurpose::Dmarc])
        .await
        .unwrap();
    assert_eq!(setup.ids(), ["b", "c"]);
}

#[tokio::test]
async fn an_alias_is_in_the_way_except_at_the_apex() {
    let setup = setup(vec![
        cname("web", "example.test", "shop.other.test"),
        cname("d", "_dmarc.example.test", "dmarc.other.test"),
    ])
    .await;
    let plan = setup.preview(&wanted()).await;
    assert_eq!(actions(&plan), [Add, Add, Add, Add, Conflict]);
    assert_eq!(plan.changes[4].existing, ["CNAME dmarc.other.test"]);
    let after = setup
        .apply(&wanted(), &plan.fingerprint, &RecordPurpose::ALL)
        .await
        .unwrap();
    assert_eq!(actions(&after), [Keep; 5]);
    assert_eq!(
        setup.batches().await[0]["deletes"],
        json!([{"id": "d"}]),
        "the website stays"
    );
}

#[tokio::test]
async fn changes_after_the_preview_are_noticed() {
    let setup = setup(conflicting()).await;
    let plan = setup.preview(&wanted()).await;
    let records = |change: &dyn Fn(&mut Vec<Value>)| {
        let mut records = conflicting();
        change(&mut records);
        setup.fake.0.lock().unwrap().records = records;
    };
    // Unrelated records may change.
    records(&|all| all.push(txt("n", "example.test", "\"other=1\"")));
    assert_eq!(setup.preview(&wanted()).await.fingerprint, plan.fingerprint);
    for change in [
        &(|all: &mut Vec<Value>| all.push(mx("n", "example.test", "mx2.other.test", 5)))
            as &dyn Fn(&mut Vec<Value>),
        &|all| all[3]["content"] = json!("\"v=spf1 a -all\""),
        &|all| all[3]["id"] = json!("other"),
        &|all| drop(all.remove(5)),
    ] {
        records(change);
        let result = setup
            .apply(&wanted(), &plan.fingerprint, &RecordPurpose::ALL)
            .await;
        assert_eq!(result, Err(CloudflareError::Changed));
    }
    // Nor does a confirmation hold for other values than those shown.
    records(&|_| {});
    let mut other = wanted();
    other[1].value = "10 mail2.example.net".into();
    let result = setup.apply(&other, &plan.fingerprint, &[]).await;
    assert_eq!(result, Err(CloudflareError::Changed));
    assert!(setup.batches().await.is_empty());
}

#[tokio::test]
async fn repeating_after_a_lost_answer_is_harmless() {
    let setup = setup(vec![]).await;
    let plan = setup.preview(&wanted()).await;
    setup.fake.0.lock().unwrap().lose_batch_answer = true;
    let lost = setup.apply(&wanted(), &plan.fingerprint, &[]).await;
    assert!(matches!(lost, Err(CloudflareError::Unavailable(_))));
    let again = setup.apply(&wanted(), &plan.fingerprint, &[]).await;
    assert_eq!(again, Err(CloudflareError::Changed));
    assert_eq!(setup.batches().await.len(), 1);
    assert_eq!(actions(&setup.preview(&wanted()).await), [Keep; 5]);
}

#[tokio::test]
async fn all_pages_are_read() {
    let mut records: Vec<Value> = (0..7)
        .map(|n| txt(&format!("t{n}"), "example.test", "\"other=1\""))
        .collect();
    records.push(txt("spf", "example.test", "\"v=spf1 a -all\""));
    let setup = setup(records).await;
    setup.fake.0.lock().unwrap().page_size = 3;
    let plan = setup.preview(&only(RecordPurpose::Spf)).await;
    assert_eq!(actions(&plan), [Conflict]);
}

#[tokio::test]
async fn the_longest_visible_zone_is_used() {
    let zones = vec![
        zone("z0", "example.test", "active"),
        zone("z2", "shop.example.test", "pending"),
        zone("z1", "shop.example.test", "active"),
        zone("z3", "test", "active"),
    ];
    let setup = setup_with(zones, vec![]).await;
    let records = [record(
        RecordPurpose::Mx,
        "mail.shop.example.test",
        "10 mail.example.net",
    )];
    let plan = setup
        .cloudflare
        .preview(
            &token(),
            "Mail.Shop.example.test.",
            &records,
            Known::default(),
        )
        .await
        .unwrap();
    assert_eq!(plan.zone, "shop.example.test");

    let records = [record(
        RecordPurpose::Mx,
        "other.test",
        "10 mail.example.net",
    )];
    let error = setup
        .cloudflare
        .preview(&token(), "other.test", &records, Known::default())
        .await;
    assert_eq!(error, Err(CloudflareError::ZoneNotFound));
}

#[tokio::test]
async fn a_zone_of_another_name_is_never_used() {
    let server = MockServer::start().await;
    Mock::given(path("/zones"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(envelope(json!([zone(
                "z1",
                "notexample.test",
                "active"
            )]))),
        )
        .mount(&server)
        .await;
    let result = Cloudflare::without_proxy(&server.uri())
        .unwrap()
        .preview(&token(), "example.test", &wanted(), Known::default())
        .await;
    assert_eq!(result, Err(CloudflareError::ZoneNotFound));
}

#[tokio::test]
async fn senseless_input_is_refused_before_any_call() {
    let setup = setup(vec![]).await;
    let mx = |name: &str, value: &str| vec![record(RecordPurpose::Mx, name, value)];
    let mut twice = wanted();
    twice.push(twice[1].clone());
    for (domain, records) in [
        ("example.test", mx("other.test", "10 mail.example.net")),
        ("example.test", mx("notexample.test", "10 mail.example.net")),
        ("example.test", mx("example.test", "mail.example.net")),
        ("example.test", mx("example.test", "10 mail example")),
        ("example.test", mx("example.test", "70000 mail.example.net")),
        (
            "example.test",
            vec![record(RecordPurpose::Spf, "example.test", "mx -all")],
        ),
        (
            "example.test",
            vec![record(RecordPurpose::Ownership, "example.test", "a\nb")],
        ),
        ("example.test", twice),
        ("test", mx("test", "10 mail.example.net")),
        ("a&name=b.test", mx("a&name=b.test", "10 mail.example.net")),
        ("ex..test", mx("ex..test", "10 mail.example.net")),
        ("a.b.c.d.e.f.g.h.i.j.k", vec![]),
    ] {
        let result = setup
            .cloudflare
            .preview(&token(), domain, &records, Known::default())
            .await;
        assert!(
            matches!(result, Err(CloudflareError::Invalid(_))),
            "{domain} {records:?} {result:?}"
        );
    }
    for bad in ["", "with\nnewline", "with space", "ü"] {
        let result = setup
            .cloudflare
            .preview(&bad.into(), "example.test", &wanted(), Known::default())
            .await;
        assert_eq!(result, Err(CloudflareError::Unauthorized));
    }
    assert!(setup.server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn errors_are_classified() {
    let retry = ResponseTemplate::new(429).insert_header("retry-after", "77");
    let huge = ResponseTemplate::new(200).set_body_string(" ".repeat(5_000_000));
    let redirect = ResponseTemplate::new(302).insert_header("location", "/elsewhere");
    use CloudflareError as E;
    for (response, at_zones, at_records) in [
        // Seen at the real API for tokens that don't exist or are malformed.
        (
            failure(403, 9109, "Invalid access token"),
            E::Unauthorized,
            E::Unauthorized,
        ),
        (
            failure(400, 6003, "Invalid request headers"),
            E::Unauthorized,
            E::Unauthorized,
        ),
        // A token that has just listed the zone is not a bad one.
        (
            failure(401, 10000, "Authentication error"),
            E::Unauthorized,
            E::Forbidden,
        ),
        (
            failure(403, 9109, "Unauthorized to access requested resource"),
            E::Forbidden,
            E::Forbidden,
        ),
        (
            retry,
            E::RateLimited {
                retry_after: Some(77),
            },
            E::RateLimited {
                retry_after: Some(77),
            },
        ),
        (
            ResponseTemplate::new(503),
            E::Unavailable("server error"),
            E::Unavailable("server error"),
        ),
        (
            failure(400, 7003, "No route"),
            E::Refused("No route (7003)".into()),
            E::Refused("No route (7003)".into()),
        ),
        (
            failure(200, 1, "Odd"),
            E::Refused("Odd (1)".into()),
            E::Refused("Odd (1)".into()),
        ),
        (
            ResponseTemplate::new(200).set_body_string("<html>"),
            E::Protocol("not the documented JSON"),
            E::Protocol("not the documented JSON"),
        ),
        (
            huge,
            E::Protocol("response too large"),
            E::Protocol("response too large"),
        ),
        (
            redirect,
            E::Protocol("unexpected status"),
            E::Protocol("unexpected status"),
        ),
    ] {
        for (at, expected) in [("/zones", at_zones), ("/zones/z1/dns_records", at_records)] {
            let setup = setup(vec![]).await;
            Mock::given(method("GET"))
                .and(path(at))
                .respond_with(response.clone())
                .with_priority(1)
                .mount(&setup.server)
                .await;
            let error = setup
                .cloudflare
                .preview(&token(), "example.test", &wanted(), Known::default())
                .await
                .unwrap_err();
            assert_eq!(error, expected, "{at}");
        }
    }
}

#[tokio::test]
async fn a_refused_batch_changes_nothing_and_tells_no_secrets() {
    let setup = setup(conflicting()).await;
    let plan = setup.preview(&wanted()).await;
    setup.fake.0.lock().unwrap().refuse_batch = true;
    let error = setup
        .apply(&wanted(), &plan.fingerprint, &RecordPurpose::ALL)
        .await
        .unwrap_err();
    let CloudflareError::Refused(message) = &error else {
        panic!("{error:?}")
    };
    assert!(message.starts_with("Locked"), "{message}");
    assert!(message.chars().count() <= 300);
    assert!(!message.contains(char::is_control));
    for text in [
        format!("{error:?} {error}"),
        format!("{:?}", setup.cloudflare),
    ] {
        assert!(!text.contains(TOKEN));
    }
    assert_eq!(setup.ids().len(), conflicting().len());
    assert_eq!(setup.preview(&wanted()).await, plan);
}

#[tokio::test]
async fn an_unreachable_server_is_unavailable() {
    let closed = Cloudflare::without_proxy("http://127.0.0.1:1").unwrap();
    let error = closed
        .preview(&token(), "example.test", &wanted(), Known::default())
        .await;
    assert_eq!(
        error,
        Err(CloudflareError::Unavailable("connection failed"))
    );

    // Slower than any test may wait: the limit of the client ends it.
    let setup = setup(vec![]).await;
    Mock::given(path("/zones"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(60)))
        .with_priority(1)
        .mount(&setup.server)
        .await;
    let error = setup
        .cloudflare
        .preview(&token(), "example.test", &wanted(), Known::default())
        .await;
    assert_eq!(error, Err(CloudflareError::Unavailable("timed out")));
}

#[test]
fn tokens_only_travel_encrypted() {
    assert!(Cloudflare::new(CLOUDFLARE_API).is_ok());
    for bad in ["http://api.cloudflare.com/client/v4", "nonsense", "ftp://x"] {
        assert!(
            matches!(Cloudflare::new(bad), Err(CloudflareError::Invalid(_))),
            "{bad}"
        );
    }
}

#[test]
fn plans_have_the_agreed_json_form() {
    let plan = Plan {
        zone: "example.test".into(),
        changes: vec![Change {
            purpose: RecordPurpose::Mx,
            name: "example.test".into(),
            record_type: RecordType::Mx,
            value: "10 mail.example.net".into(),
            action: Conflict,
            existing: vec![],
        }],
        fingerprint: "f".into(),
    };
    assert_eq!(
        json!(plan),
        json!({"zone": "example.test", "fingerprint": "f", "changes": [{
            "purpose": "mx", "name": "example.test", "type": "MX",
            "value": "10 mail.example.net", "action": "conflict", "existing": []}]})
    );

    #[derive(utoipa::OpenApi)]
    #[openapi(components(schemas(Plan)))]
    struct Api;
    let api = json!(<Api as utoipa::OpenApi>::openapi());
    let schemas = &api["components"]["schemas"];
    assert_eq!(
        schemas["CloudflarePlan"]["properties"]["changes"]["items"]["$ref"],
        "#/components/schemas/CloudflareChange"
    );
    assert_eq!(
        schemas["CloudflareChange"]["properties"]["action"]["$ref"],
        "#/components/schemas/CloudflareChangeAction"
    );
    assert_eq!(
        schemas["CloudflareChange"]["properties"]["record_type"],
        Value::Null
    );
}

#[tokio::test]
async fn an_alias_to_a_right_record_stays() {
    let setup = setup(vec![
        cname("d", "_dmarc.example.test", "dmarc.other.test"),
        cname("k", "rm._domainkey.example.test", "key.other.test"),
    ])
    .await;
    let records = [only(RecordPurpose::Dkim), only(RecordPurpose::Dmarc)].concat();
    let names = ["_dmarc.example.test".to_owned()];
    let confirmed = Known {
        confirmed: &names,
        ..Known::default()
    };
    let preview = setup
        .cloudflare
        .preview(&token(), "example.test", &records, confirmed)
        .await
        .unwrap();
    assert_eq!(actions(&preview), [Conflict, Keep]);
    assert_eq!(preview.changes[1].existing, ["CNAME dmarc.other.test"]);
    let apply = |known| {
        let all = &RecordPurpose::ALL;
        let (cloudflare, print) = (&setup.cloudflare, &preview.fingerprint);
        let (token, records) = (token(), &records);
        async move {
            cloudflare
                .apply(&token, "example.test", records, known, print, all)
                .await
        }
    };
    // It counts what was shown, not what has become of it since.
    assert_eq!(apply(Known::default()).await, Err(CloudflareError::Changed));
    apply(confirmed).await.unwrap();
    assert_eq!(setup.ids(), ["d", "new1"]);
}

#[tokio::test]
async fn what_cannot_be_shown_or_kept_is_not_replaced() {
    let mut records: Vec<Value> = (0..11)
        .map(|n| {
            mx(
                &format!("m{n}"),
                "example.test",
                &format!("mx{n}.other.test"),
                10,
            )
        })
        .collect();
    let many = (0..10).map(|n| format!("include:s{n}.other.test "));
    let spf = format!("\"v=spf1 {}-all\"", many.collect::<String>());
    records.push(txt("spf", "example.test", &spf));
    let setup = setup(records).await;
    let wanted = [only(RecordPurpose::Mx), only(RecordPurpose::Spf)].concat();
    let plan = setup.preview(&wanted).await;
    assert_eq!(actions(&plan), [Manual, Manual]);
    let after = setup
        .apply(&wanted, &plan.fingerprint, &RecordPurpose::ALL)
        .await
        .unwrap();
    assert_eq!(after, plan);
    assert!(setup.batches().await.is_empty());
}

/// What we asked for before the platform had names of its own.
async fn setup_with_former(records: Vec<Value>) -> Setup {
    Setup {
        former: vec![
            record(RecordPurpose::Mx, "example.test", "10 mail.old.test"),
            record(RecordPurpose::Spf, "example.test", "v=spf1 mx ~all"),
        ],
        ..setup(records).await
    }
}

fn permanent() -> Vec<ExpectedRecord> {
    let spf = "v=spf1 include:_spf.names.test ~all";
    vec![
        record(RecordPurpose::Mx, "example.test", "10 abc.names.test"),
        record(RecordPurpose::Spf, "example.test", spf),
    ]
}

#[tokio::test]
async fn our_own_earlier_values_give_way_without_consent() {
    let site = txt("site", "example.test", "\"site-check=1\"");
    let setup = setup_with_former(vec![
        mx("m", "example.test", "mail.old.test", 10),
        txt("s", "example.test", "\"v=spf1 mx ~all\""),
        site,
    ])
    .await;
    let plan = setup.preview(&permanent()).await;
    assert_eq!(actions(&plan), [Add, Add]);
    assert_eq!(plan.changes[0].existing, ["10 mail.old.test"]);
    let done = setup.apply(&permanent(), &plan.fingerprint, &[]).await;
    assert_eq!(actions(&done.unwrap()), [Keep, Keep]);
    assert_eq!(setup.ids(), ["site", "new1", "new2"]);

    // The new one is there already, the old one only left behind.
    let left = setup_with_former(vec![
        mx("m", "example.test", "mail.old.test", 10),
        mx("n", "example.test", "abc.names.test", 10),
    ])
    .await;
    let records = [permanent()[0].clone()];
    let plan = left.preview(&records).await;
    left.apply(&records, &plan.fingerprint, &[]).await.unwrap();
    assert_eq!(left.ids(), ["n"]);
}

#[tokio::test]
async fn what_customers_made_themselves_still_needs_consent() {
    let setup = setup_with_former(vec![
        mx("m", "example.test", "mail.old.test", 10),
        mx("f", "example.test", "mail.other.test", 20),
        // With the other mail server, `mx` means more than ours.
        txt("s", "example.test", "\"v=spf1 mx ~all\""),
    ])
    .await;
    let plan = setup.preview(&permanent()).await;
    assert_eq!(actions(&plan), [Conflict, Conflict]);
    let merged = "v=spf1 mx include:_spf.names.test ~all";
    assert_eq!(plan.changes[1].value, merged);
    setup
        .apply(&permanent(), &plan.fingerprint, &[])
        .await
        .unwrap();
    assert_eq!(setup.ids(), ["m", "f", "s"]);

    // Senders were added to our value, so it is no longer ours.
    let spf = "\"v=spf1 mx include:other.test ~all\"";
    let more = setup_with_former(vec![txt("s", "example.test", spf)]).await;
    assert_eq!(actions(&more.preview(&permanent()).await), [Add, Conflict]);
}

const NAMES: &str = "names.test";
const MARK: &str = "Managed by the mail platform, do not change";

async fn names(records: Vec<Value>) -> Setup {
    setup_with(vec![zone("z1", NAMES, "active")], records).await
}

fn own(name: &str, kind: OwnType, value: Option<&str>) -> OwnEntry {
    OwnEntry {
        name: format!("{name}.{NAMES}"),
        kind,
        value: value.map(Into::into),
    }
}

fn entry(id: &str, name: &str, kind: &str, content: &str, comment: Option<&str>) -> Value {
    json!({"id": id, "type": kind, "name": format!("{name}.{NAMES}"), "content": content,
        "ttl": 60, "proxied": false, "comment": comment})
}

impl Setup {
    async fn place(&self, entries: &[OwnEntry], complete: bool) -> Placement {
        self.cloudflare
            .place(&token(), NAMES, entries, complete)
            .await
            .unwrap()
    }
    /// ID, name, content.
    fn there(&self) -> Vec<[String; 3]> {
        let state = self.fake.0.lock().unwrap();
        let text = |r: &Value, key: &str| r[key].as_str().unwrap().to_owned();
        let of = |r| ["id", "name", "content"].map(|key| text(r, key));
        state.records.iter().map(of).collect()
    }
}

#[tokio::test]
async fn own_entries_are_created_changed_and_deleted() {
    use OwnType::{A, Aaaa, Txt};
    let setup = names(vec![]).await;
    let spf = "v=spf1 ip4:192.0.2.1 -all";
    let mut wanted = vec![
        own("one", A, Some("192.0.2.1")),
        own("one", Aaaa, Some("2001:db8::1")),
        own("_spf", Txt, Some(spf)),
    ];
    let placed = setup.place(&wanted, true).await;
    assert_eq!(placed.results, [Placed::Done; 3]);
    let batches = setup.batches().await;
    let posted = &batches[0]["posts"][0];
    assert_eq!(
        *posted,
        json!({"type": "A", "name": "one.names.test", "content": "192.0.2.1", "ttl": 60,
            "proxied": false, "comment": MARK})
    );
    assert_eq!(batches[0]["posts"][2]["content"], format!("\"{spf}\""));
    // Nothing to do, neither for these entries nor for the zone.
    for complete in [false, true] {
        setup.place(&wanted, complete).await;
    }
    assert_eq!(setup.batches().await.len(), 1);

    // The domain moves to a server without IPv6.
    wanted[0].value = Some("192.0.2.2".into());
    wanted[1].value = None;
    setup.place(&wanted[..2], false).await;
    let batches = setup.batches().await;
    assert_eq!(batches.len(), 2, "both in one transaction");
    let there = setup.there();
    assert_eq!(there[0], ["new1", "one.names.test", "192.0.2.2"]);
    assert_eq!(there.len(), 2);
}

#[tokio::test]
async fn entries_of_others_stay_and_are_reported() {
    use OwnType::{A, Txt};
    let setup = names(vec![
        entry("a", "one", "A", "198.51.100.9", None),
        entry("b", "two", "CNAME", "www.other.test", None),
        entry("c", "_spf", "TXT", "\"site-check=1\"", None),
        // Made by hand, and right.
        entry("d", "four", "A", "192.0.2.1", None),
        // Ours, wrong, and twice.
        entry("e", "five", "A", "192.0.2.9", Some(MARK)),
        entry("f", "five", "A", "192.0.2.1", Some(MARK)),
        // Ours, but unknown: a database was lost.
        entry("g", "six", "A", "192.0.2.1", Some(MARK)),
        entry("h", "www", "A", "192.0.2.1", None),
    ])
    .await;
    let right = Some("192.0.2.1");
    let wanted = [
        own("one", A, right),
        own("two", A, right),
        own("_spf", Txt, Some("v=spf1 -all")),
        own("four", A, right),
        own("five", A, right),
        own("www", A, None),
    ];
    let placed = setup.place(&wanted, true).await;
    use Placed::{Done, InTheWay};
    assert_eq!(placed.results, [InTheWay, InTheWay, Done, Done, Done, Done]);
    assert_eq!(placed.unknown, 1);
    assert_eq!(setup.ids(), ["a", "b", "c", "d", "f", "g", "h", "new1"]);
    // From now on it is ours, and moves along.
    let moved = own("four", A, Some("192.0.2.2"));
    setup.place(&[moved], false).await;
    let four = ["d", "four.names.test", "192.0.2.2"];
    assert!(setup.there().contains(&four.map(Into::into)));
}

#[tokio::test]
async fn one_refused_entry_does_not_hold_up_the_others() {
    let setup = names(vec![]).await;
    let mut wanted: Vec<OwnEntry> = (0..450)
        .map(|n| own(&format!("n{n}"), OwnType::A, Some("192.0.2.1")))
        .collect();
    wanted[300].value = Some("192.0.2.66".into());
    let placed = setup.place(&wanted, false).await;
    let refused = |r: &Placed| *r == Placed::Refused;
    assert_eq!(placed.results.iter().position(refused), Some(300));
    assert_eq!(setup.there().len(), 449);
    let batches = setup.batches().await;
    assert!(batches.len() < 25, "{}", batches.len());
    assert!(
        batches
            .iter()
            .all(|b| b["posts"].as_array().unwrap().len() <= 200)
    );

    // Refused as a whole: no request for each of them.
    let setup = names(vec![]).await;
    setup.fake.0.lock().unwrap().refuse_batch = true;
    let placed = setup.place(&wanted, false).await;
    assert!(placed.results.iter().all(refused));
    assert!(setup.batches().await.len() < 40);
}
