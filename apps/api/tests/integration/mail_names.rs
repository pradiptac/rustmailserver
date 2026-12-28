//! The permanent names of domains, and our own DNS entries behind them.

use std::time::Duration;

use axum::http::StatusCode;
use resellermail_provisioning_worker::{Workers, work, work_on_names};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    domains::{active, id_of, platform, read, world},
    internet::{Fails, OWN_TOKEN, OWN_ZONE, TOKEN, ZONE},
    matrix::mail_in,
    world::World,
};

const SPF: &str = "v=spf1 include:_spf.mailzone.example ~all";
const OLD_SPF: &str = "v=spf1 mx ~all";
const OLD_MX: &str = "10 mx.platform.test";

/// A world whose mail server has public addresses.
async fn with_addresses() -> (World, Uuid, String) {
    let (w, customer, token) = world().await;
    w.sql("UPDATE infrastructure.mail_nodes SET ipv4 = '192.0.2.1', ipv6 = '2001:db8::1'")
        .await;
    (w, customer, token)
}

async fn second_node(w: &World) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO infrastructure.mail_nodes (id, name, hostname, status, ipv4)
         VALUES (gen_random_uuid(), 'node02', 'mx2.host.example', 'active', '192.0.2.2') RETURNING id",
    )
    .fetch_one(&w.root)
    .await
    .unwrap()
}

async fn name_of(w: &World, id: &str) -> String {
    let code: String = sqlx::query_scalar("SELECT mail_code FROM mail.domains WHERE id = $1")
        .bind(id.parse::<Uuid>().unwrap())
        .fetch_one(&w.root)
        .await
        .unwrap();
    format!("{code}.{OWN_ZONE}")
}

async fn code_of(w: &World, id: &str) -> String {
    name_of(w, id).await[..10].to_owned()
}

/// MX and SPF that the owner has to publish, and their states.
async fn asked(w: &World, token: &str, id: &str) -> [(String, Value); 2] {
    let domain = read(w, token, id).await;
    [0, 1].map(|n| {
        let record = &domain["records"][n];
        assert_eq!(record["purpose"], ["mx", "spf"][n]);
        (
            record["value"].as_str().unwrap().to_owned(),
            record["state"].clone(),
        )
    })
}

async fn values(w: &World, token: &str, id: &str) -> [String; 2] {
    asked(w, token, id).await.map(|(value, _)| value)
}

async fn names(w: &World, token: &str, query: &str) -> Value {
    let path = format!("/api/v1/mail-names{query}");
    let reply = w.get(&path).token(token).send().await.expect(200);
    reply.data().clone()
}

async fn uses_permanent_name(w: &World, id: &str) -> bool {
    sqlx::query_scalar("SELECT mail.uses_permanent_name($1, $2)")
        .bind(id.parse::<Uuid>().unwrap())
        .bind(OWN_ZONE)
        .fetch_one(&w.root)
        .await
        .unwrap()
}

fn entry(name: &str, kind: &str, content: &str) -> (String, String, String) {
    let name = format!("{name}.{OWN_ZONE}");
    (name, kind.into(), content.into())
}

/// Publishes all that the owner is asked for.
async fn publish_all(w: &World, token: &str, id: &str) {
    for record in read(w, token, id).await["records"].as_array().unwrap() {
        w.internet.publish(record);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_new_domain_gets_its_permanent_name_from_the_start() {
    let (w, _, token) = with_addresses().await;
    let own = w.names(Some(OWN_ZONE), true);
    // The list of the servers is there before the first domain.
    w.work_on_names(&own).await;
    assert_eq!(
        w.internet.own_entries(),
        [entry(
            "_spf",
            "TXT",
            "\"v=spf1 ip4:192.0.2.1 ip6:2001:db8::1 -all\""
        )]
    );

    let running = {
        let nodes = vec![Workers {
            domains: w.patient_worker(Duration::from_secs(5)),
            mailboxes: w.mailbox_worker(),
            absences: w.absence_worker(),
            name: "node01".into(),
        }];
        let own = own.clone();
        let idle = Duration::from_millis(20);
        tokio::spawn(async move { tokio::join!(work(nodes, idle), work_on_names(&own, idle)) })
    };
    let body = json!({"name": "example.com"});
    let added = w.post("/api/v1/domains", body).token(&token).send().await;
    let added = added.expect(201).data().clone();
    let id = id_of(&added);
    w.internet.publish(&added["records"][0]);
    w.sql("UPDATE mail.domains SET next_run_at = now()").await;
    let mut seen = read(&w, &token, &id).await;
    for _ in 0..200 {
        if seen["status"] == "active" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        seen = read(&w, &token, &id).await;
    }
    running.abort();
    assert_eq!(seen["status"], "active");
    let name = name_of(&w, &id).await;
    // Never anything else in between.
    let former = "SELECT count(*) FROM mail.domain_dns_records
                  WHERE domain_id = $1 AND former_value IS NOT NULL";
    assert_eq!(w.count(former, id.parse().unwrap()).await, 0);
    assert_eq!(
        values(&w, &token, &id).await,
        [format!("10 {name}"), SPF.into()]
    );
    let code = &name[..10];
    let entries = w.internet.own_entries();
    assert!(entries.contains(&entry(code, "A", "192.0.2.1")));
    assert!(entries.contains(&entry(code, "AAAA", "2001:db8::1")));
    for record in &w.internet.zones.lock().unwrap().cloudflare {
        assert_eq!(
            (&record["ttl"], &record["proxied"]),
            (&json!(60), &json!(false))
        );
    }

    assert!(!uses_permanent_name(&w, &id).await);
    publish_all(&w, &token, &id).await;
    w.provision_later().await;
    let seen = read(&w, &token, &id).await;
    assert_eq!(seen["dns_ok"], true);
    assert!(seen["sending_since"].is_string());
    assert!(uses_permanent_name(&w, &id).await);
}

#[tokio::test]
#[ignore = "needs services"]
async fn earlier_domains_are_asked_for_the_new_records_and_keep_working() {
    let (w, _, token) = with_addresses().await;
    let id = active(&w, &token, ZONE).await;
    assert_eq!(values(&w, &token, &id).await, [OLD_MX, OLD_SPF]);
    let old = read(&w, &token, &id).await["records"].clone();
    // As the one-time set-up at Cloudflare has left it, with a foreign record.
    {
        let mut zones = w.internet.zones.lock().unwrap();
        let content = |r: &Value| match r["type"].as_str() {
            Some("MX") => json!("mx.platform.test"),
            _ => r["value"].clone(),
        };
        let mut records: Vec<Value> = old
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(n, r)| {
                json!({"id": format!("o{n}"), "type": r["type"], "name": r["name"],
                                 "content": content(r), "priority": 10})
            })
            .collect();
        records.push(json!({"id": "site", "type": "TXT", "name": ZONE, "content": "site-check=1"}));
        zones.cloudflare = records;
    }
    publish_all(&w, &token, &id).await;
    w.provision_later().await;
    let before = read(&w, &token, &id).await;
    assert_eq!(before["dns_ok"], true);

    // As long as nobody can find our entries, nobody is asked to rely on them.
    let own = w.names(Some(OWN_ZONE), true);
    own.publish_once().await.unwrap();
    own.follow_once().await.unwrap();
    assert_eq!(values(&w, &token, &id).await, [OLD_MX, OLD_SPF]);

    w.work_on_names(&own).await;
    w.provision().await;
    let name = name_of(&w, &id).await;
    let [mx, spf] = asked(&w, &token, &id).await;
    assert_eq!(mx, (format!("10 {name}"), json!("incorrect")));
    assert_eq!(spf, (SPF.into(), json!("incorrect")));
    let seen = read(&w, &token, &id).await;
    assert_eq!(seen["dns_ok"], false);
    assert_eq!(seen["status"], "active");
    assert_eq!(seen["sending_since"], before["sending_since"]);
    assert_eq!(seen["records"][2]["state"], "verified");
    assert_eq!(w.engine.has(ZONE), Some(true));
    assert!(!uses_permanent_name(&w, &id).await);

    // One click, without a question about our own old values.
    let cloudflare = async |step: &str, body: Value| {
        let path = format!("/api/v1/domains/{id}/cloudflare/{step}");
        let reply = w.post(&path, body).token(&token).send().await;
        reply.expect(200).data().clone()
    };
    let plan = cloudflare("preview", json!({"token": TOKEN})).await;
    let actions = |plan: &Value| -> Vec<Value> {
        let changes = plan["changes"].as_array().unwrap();
        changes
            .iter()
            .map(|change| change["action"].clone())
            .collect()
    };
    assert_eq!(actions(&plan), ["add", "add", "keep", "keep", "keep"]);
    assert_eq!(plan["changes"][0]["existing"], json!([OLD_MX]));
    let body = json!({"token": TOKEN, "fingerprint": plan["fingerprint"]});
    assert_eq!(actions(&cloudflare("apply", body).await), ["keep"; 5]);
    let left: Vec<Value> = w
        .internet
        .zones
        .lock()
        .unwrap()
        .cloudflare
        .iter()
        .map(|r| r["id"].clone())
        .collect();
    assert!(
        left.contains(&json!("site"))
            && !left.contains(&json!("o0"))
            && !left.contains(&json!("o1"))
    );
    w.provision().await;
    let seen = read(&w, &token, &id).await;
    assert_eq!(seen["dns_ok"], true, "{seen}");
    assert_eq!(seen["sending_since"], before["sending_since"]);
    assert!(uses_permanent_name(&w, &id).await);

    // Without the zone all is as before.
    w.work_on_names(&w.names(None, false)).await;
    assert_eq!(values(&w, &token, &id).await, ["10 mail.test", OLD_SPF]);
    assert!(
        !w.internet.own_entries().is_empty(),
        "customers may still use them"
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_spf_record_with_more_senders_and_our_list_is_right() {
    let (w, _, token) = with_addresses().await;
    let id = active(&w, &token, "example.com").await;
    w.work_on_names(&w.names(Some(OWN_ZONE), true)).await;
    let spf = "v=spf1 include:other.example include:_spf.mailzone.example -all";
    w.internet
        .publish(&json!({"type": "TXT", "name": "example.com", "value": spf}));
    w.provision_later().await;
    assert_eq!(asked(&w, &token, &id).await[1].1, "verified");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_name_leads_to_the_server_of_its_domain() {
    let (w, _, token) = with_addresses().await;
    let id = active(&w, &token, "example.com").await;
    let other = active(&w, &token, "example.org").await;
    let own = w.names(Some(OWN_ZONE), true);
    let node = second_node(&w).await;
    w.work_on_names(&own).await;
    let code = code_of(&w, &id).await;
    let still = code_of(&w, &other).await;
    let spf = "\"v=spf1 ip4:192.0.2.1 ip6:2001:db8::1 ip4:192.0.2.2 -all\"";
    let stays = [
        entry("_spf", "TXT", spf),
        entry(&still, "A", "192.0.2.1"),
        entry(&still, "AAAA", "2001:db8::1"),
    ];
    let expect = |more: &[(String, String, String)]| {
        let mut all = [&stays[..], more].concat();
        all.sort();
        assert_eq!(w.internet.own_entries(), all);
    };
    expect(&[
        entry(&code, "A", "192.0.2.1"),
        entry(&code, "AAAA", "2001:db8::1"),
    ]);

    // The domain moves to a server without IPv6. One pass is enough.
    let asked_before = values(&w, &token, &id).await;
    let calls = w.internet.zones.lock().unwrap().calls.len();
    sqlx::query("UPDATE mail.domains SET mail_node_id = $1 WHERE name = 'example.com'")
        .bind(node)
        .execute(&w.root)
        .await
        .unwrap();
    own.publish_once().await.unwrap();
    expect(&[entry(&code, "A", "192.0.2.2")]);
    let made = w.internet.zones.lock().unwrap().calls[calls..].to_vec();
    let name = format!("{code}.{OWN_ZONE}");
    assert_eq!(
        made,
        [
            format!("zone {OWN_ZONE}"),
            format!("list {name}"),
            "change".into()
        ]
    );
    // Nothing to do, so nobody is asked.
    own.publish_once().await.unwrap();
    assert_eq!(w.internet.zones.lock().unwrap().calls.len(), calls + 3);
    w.work_on_names(&own).await;
    assert_eq!(values(&w, &token, &id).await, asked_before);

    // Back again: the entry for IPv6 is a new one.
    w.sql("UPDATE mail.domains SET mail_node_id = (SELECT id FROM infrastructure.mail_nodes WHERE name = 'node01')").await;
    own.publish_once().await.unwrap();
    expect(&[
        entry(&code, "A", "192.0.2.1"),
        entry(&code, "AAAA", "2001:db8::1"),
    ]);

    // A removed server no longer sends.
    w.sql("UPDATE infrastructure.mail_nodes SET status = 'removed', removed_at = now() WHERE name = 'node02'").await;
    own.publish_once().await.unwrap();
    let list = "\"v=spf1 ip4:192.0.2.1 ip6:2001:db8::1 -all\"";
    assert!(
        w.internet
            .own_entries()
            .contains(&entry("_spf", "TXT", list))
    );
}

/// Waits for the change. Its answer still takes `slow_change`.
async fn published_at_cloudflare(w: &World) {
    while w.internet.own_entries().is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_move_during_the_request_to_cloudflare_is_not_lost() {
    let (w, _, token) = with_addresses().await;
    let id = active(&w, &token, "example.com").await;
    let node = second_node(&w).await;
    let own = w.names(Some(OWN_ZONE), true);
    // Cloudflare confirms the old server after the domain has moved.
    w.internet.zones.lock().unwrap().slow_change = Duration::from_secs(2);
    let moved = async {
        published_at_cloudflare(&w).await;
        sqlx::query("UPDATE mail.domains SET mail_node_id = $1")
            .bind(node)
            .execute(&w.root)
            .await
            .unwrap();
        // Another worker cannot get in between.
        let calls = w.internet.zones.lock().unwrap().calls.len();
        assert!(!own.publish_once().await.unwrap());
        assert_eq!(w.internet.zones.lock().unwrap().calls.len(), calls);
    };
    let (first, ()) = tokio::join!(own.publish_once(), moved);
    first.unwrap();
    own.publish_once().await.unwrap();
    let code = name_of(&w, &id).await;
    let a: Vec<_> = w
        .internet
        .own_entries()
        .into_iter()
        .filter(|e| e.0 == code)
        .collect();
    assert_eq!(a, [(code, "A".into(), "192.0.2.2".into())]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_worker_that_dies_is_replaced() {
    let (w, _, token) = with_addresses().await;
    active(&w, &token, "example.com").await;
    let own = w.names(Some(OWN_ZONE), true);
    w.internet.zones.lock().unwrap().slow_change = Duration::from_secs(30);
    // Cloudflare has the entries, but nobody has heard it.
    tokio::select! {
        () = published_at_cloudflare(&w) => {}
        done = own.publish_once() => panic!("nobody was killed: {done:?}"),
    }
    w.internet.zones.lock().unwrap().slow_change = Duration::ZERO;
    assert_eq!(w.internet.own_entries().len(), 3);
    own.publish_once().await.unwrap();
    let published = "SELECT count(*) FROM infrastructure.mail_names
                     WHERE published_value = value AND $1 IS NOT NULL";
    assert_eq!(w.count(published, Uuid::nil()).await, 0);
    w.sql("UPDATE infrastructure.mail_zone SET leased_until = now()")
        .await;
    own.publish_once().await.unwrap();
    assert_eq!(w.count(published, Uuid::nil()).await, 3);
    assert_eq!(w.internet.own_entries().len(), 3, "none twice");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_change_without_an_answer_is_made_again() {
    let (w, _, token) = with_addresses().await;
    let id = active(&w, &token, "example.com").await;
    let own = w.names(Some(OWN_ZONE), true);
    w.work_on_names(&own).await;
    second_node(&w).await;
    let to = async |node: &str| {
        sqlx::query(
            "UPDATE mail.domains SET mail_node_id =
                 (SELECT id FROM infrastructure.mail_nodes WHERE name = $1)",
        )
        .bind(node)
        .execute(&w.root)
        .await
        .unwrap();
    };
    to("node02").await;
    w.internet.zones.lock().unwrap().slow_change = Duration::from_secs(30);
    let name = name_of(&w, &id).await;
    let there = |ip: &str| (name.clone(), "A".to_owned(), ip.to_owned());
    // Cloudflare has made the change, but nobody has heard it.
    let made = async {
        while !w.internet.own_entries().contains(&there("192.0.2.2")) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::select! {
        () = made => {}
        done = own.publish_once() => panic!("nobody was killed: {done:?}"),
    }
    w.internet.zones.lock().unwrap().slow_change = Duration::ZERO;

    // The move is taken back. The zone does not lead to the first server any more.
    to("node01").await;
    w.sql("UPDATE infrastructure.mail_zone SET leased_until = now()")
        .await;
    own.publish_once().await.unwrap();
    assert!(w.internet.own_entries().contains(&there("192.0.2.1")));
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_name_of_a_deleted_domain_stays_for_thirty_days() {
    let (w, _, token) = with_addresses().await;
    let id = active(&w, &token, "example.com").await;
    let own = w.names(Some(OWN_ZONE), true);
    w.work_on_names(&own).await;
    let path = format!("/api/v1/domains/{id}");
    w.call("DELETE", &path)
        .token(&token)
        .send()
        .await
        .expect(204);
    w.provision().await;
    w.sql("UPDATE mail.domains SET deleted_at = now() - interval '29 days 23 hours'")
        .await;
    w.work_on_names(&own).await;
    assert_eq!(w.internet.own_entries().len(), 3);
    w.sql("UPDATE mail.domains SET deleted_at = now() - interval '30 days 1 minute'")
        .await;
    own.publish_once().await.unwrap();
    assert_eq!(w.internet.own_entries().len(), 1);
    own.publish_once().await.unwrap();
    assert_eq!(names(&w, &platform(&w).await, "").await["total"], 1);
}

#[tokio::test]
#[ignore = "needs services"]
async fn while_cloudflare_is_down_domains_get_records_that_work() {
    let (w, _, token) = with_addresses().await;
    let own = w.names(Some(OWN_ZONE), true);
    w.work_on_names(&own).await;
    let boss = platform(&w).await;
    let fails = |answer| w.internet.zones.lock().unwrap().fails = answer;
    fails(Some((StatusCode::BAD_GATEWAY, Fails::Always)));
    // Its set-up waits a moment for the name, and then goes on without.
    let id = active(&w, &token, "example.com").await;
    own.publish_once().await.unwrap();
    assert_eq!(values(&w, &token, &id).await, [OLD_MX, OLD_SPF]);
    let seen = names(&w, &boss, "").await;
    assert_eq!(seen["last_error"], "unavailable");
    assert!(seen["last_success_at"].is_string());
    assert_eq!((&seen["total"], &seen["problems"]), (&json!(3), &json!(2)));
    // Not again at once, and the pauses stay short.
    let calls = || w.internet.zones.lock().unwrap().calls.len();
    let before = calls();
    own.publish_once().await.unwrap();
    assert_eq!(calls(), before);
    for _ in 0..6 {
        w.sql("UPDATE infrastructure.mail_zone SET next_run_at = now()")
            .await;
        own.publish_once().await.unwrap();
    }
    let long = "SELECT count(*) FROM infrastructure.mail_zone
                WHERE next_run_at > now() + interval '61 seconds' AND $1 IS NOT NULL";
    assert_eq!(w.count(long, Uuid::nil()).await, 0);

    fails(None);
    w.work_on_names(&own).await;
    let name = name_of(&w, &id).await;
    assert_eq!(
        values(&w, &token, &id).await,
        [format!("10 {name}"), SPF.into()]
    );
    let seen = names(&w, &boss, "").await;
    assert_eq!(
        (&seen["last_error"], &seen["problems"]),
        (&Value::Null, &json!(0))
    );

    // A token that is not for this zone.
    fails(Some((StatusCode::FORBIDDEN, Fails::OnlyChanges)));
    second_node(&w).await;
    own.publish_once().await.unwrap();
    let seen = names(&w, &boss, "?problems=true").await;
    assert_eq!(seen["last_error"], "forbidden");
    assert_eq!(seen["entries"][0]["name"], format!("_spf.{OWN_ZONE}"));
    assert!(!seen.to_string().contains(OWN_TOKEN));
}

#[tokio::test]
#[ignore = "needs services"]
async fn without_a_key_people_make_the_entries_from_a_list() {
    let (w, _, token) = with_addresses().await;
    let id = active(&w, &token, "example.com").await;
    let own = w.names(Some(OWN_ZONE), false);
    w.work_on_names(&own).await;
    let boss = platform(&w).await;
    let seen = names(&w, &boss, "").await;
    assert_eq!(
        (&seen["zone"], &seen["automatic"]),
        (&json!(OWN_ZONE), &json!(false))
    );
    assert_eq!((&seen["total"], &seen["problems"]), (&json!(3), &json!(3)));
    let entries = seen["entries"].as_array().unwrap().clone();
    assert!(
        entries
            .iter()
            .all(|e| e["state"] == "missing" && e["checked_at"].is_string())
    );
    assert_eq!(values(&w, &token, &id).await, [OLD_MX, OLD_SPF]);

    // They make what the list says.
    for entry in &entries {
        w.internet.publish(entry);
    }
    w.work_on_names(&own).await;
    let seen = names(&w, &boss, "").await;
    assert_eq!(seen["problems"], 0);
    let name = name_of(&w, &id).await;
    assert_eq!(
        values(&w, &token, &id).await,
        [format!("10 {name}"), SPF.into()]
    );

    // After a move the list says what to change.
    let node = second_node(&w).await;
    sqlx::query("UPDATE mail.domains SET mail_node_id = $1")
        .bind(node)
        .execute(&w.root)
        .await
        .unwrap();
    w.work_on_names(&own).await;
    let seen = names(&w, &boss, &format!("?problems=true&search={}", &name[..10])).await;
    let entries = seen["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "{seen}");
    let wrong = &entries[0];
    assert_eq!(wrong["value"], "192.0.2.2");
    assert_eq!(wrong["found"], json!(["192.0.2.1"]));
    assert_eq!(wrong["state"], "incorrect");
    assert_eq!(
        (&wrong["domain_name"], &wrong["mail_node"]),
        (&json!("example.com"), &json!(node))
    );
    assert!(
        w.internet.zones.lock().unwrap().calls.is_empty(),
        "nobody asked Cloudflare"
    );

    // With a key from now on, the right ones are taken over.
    w.internet.zones.lock().unwrap().cloudflare = vec![
        json!({"id": "hand", "type": "TXT",
        "name": format!("_spf.{OWN_ZONE}"), "ttl": 300,
        "content": "\"v=spf1 ip4:192.0.2.1 ip6:2001:db8::1 ip4:192.0.2.2 -all\""}),
        json!({"id": "way", "type": "A", "name": name, "content": "192.0.2.1", "ttl": 300}),
    ];
    w.work_on_names(&w.names(Some(OWN_ZONE), true)).await;
    let zones = w.internet.zones.lock().unwrap().cloudflare.clone();
    assert_eq!(zones.len(), 2);
    assert_eq!(
        (&zones[0]["id"], &zones[0]["ttl"]),
        (&json!("hand"), &json!(60))
    );
    let seen = names(&w, &boss, "?problems=true").await;
    assert_eq!(seen["automatic"], true);
    assert_eq!(seen["entries"][0]["error"], "in_the_way");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_server_without_address_gets_no_names_and_loses_none() {
    let (w, _, token) = world().await;
    let own = w.names(Some(OWN_ZONE), true);
    let id = active(&w, &token, "example.com").await;
    w.work_on_names(&own).await;
    assert!(w.internet.own_entries().is_empty());
    assert_eq!(values(&w, &token, &id).await, [OLD_MX, OLD_SPF]);
    let boss = platform(&w).await;
    let seen = names(&w, &boss, "").await;
    assert_eq!(seen["nodes_without_address"], json!(["node01"]));

    w.sql("UPDATE infrastructure.mail_nodes SET ipv4 = '192.0.2.1'")
        .await;
    w.work_on_names(&own).await;
    assert_eq!(w.internet.own_entries().len(), 2);
    // Somebody empties the field by mistake: mail must not stop.
    w.sql("UPDATE infrastructure.mail_nodes SET ipv4 = NULL")
        .await;
    w.work_on_names(&own).await;
    assert_eq!(w.internet.own_entries().len(), 2);
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_comparison_repairs_the_zone_and_leaves_the_unknown() {
    let (w, _, token) = with_addresses().await;
    let id = active(&w, &token, "example.com").await;
    let own = w.names(Some(OWN_ZONE), true);
    w.work_on_names(&own).await;
    let before = w.internet.own_entries();
    {
        let mut zones = w.internet.zones.lock().unwrap();
        let mark = zones.cloudflare[0]["comment"].clone();
        zones.cloudflare.retain(|record| record["type"] != "A");
        let name = format!("lost.{OWN_ZONE}");
        zones
            .cloudflare
            .push(json!({"id": "x", "type": "A", "name": name,
            "content": "192.0.2.7", "comment": mark}));
    }
    // Not looked at until the next comparison.
    own.publish_once().await.unwrap();
    assert_eq!(w.internet.own_entries().len(), 3);
    w.sql("UPDATE infrastructure.mail_zone SET compared_at = now() - interval '61 minutes'")
        .await;
    own.publish_once().await.unwrap();
    let after = w.internet.own_entries();
    assert_eq!(after.len(), 4);
    assert!(before.iter().all(|entry| after.contains(entry)));
    let seen = names(&w, &platform(&w).await, "").await;
    assert_eq!(seen["unknown_entries"], 1);
    assert!(name_of(&w, &id).await.ends_with(OWN_ZONE));
}

#[tokio::test]
#[ignore = "needs services"]
async fn mail_programs_get_the_name_of_their_domain() {
    let (w, customer, token) = with_addresses().await;
    let ids = [
        active(&w, &token, "example.com").await,
        active(&w, &token, "example.org").await,
    ];
    let node = second_node(&w).await;
    sqlx::query("UPDATE mail.domains SET mail_node_id = $1 WHERE name = 'example.org'")
        .bind(node)
        .execute(&w.root)
        .await
        .unwrap();
    let mut boxes = Vec::new();
    for id in &ids {
        boxes.push(mail_in(&w, customer, id.parse().unwrap()).await.mailbox);
    }
    let hosts = async |mailbox: Uuid| -> Vec<Value> {
        let path = format!("/api/v1/mailboxes/{mailbox}/connection");
        let reply = w.get(&path).token(&token).send().await.expect(200);
        let servers = reply.data()["servers"].as_array().unwrap().clone();
        servers
            .iter()
            .map(|server| server["host"].clone())
            .collect()
    };
    assert_eq!(hosts(boxes[0]).await, ["mail.test"; 4]);
    assert_eq!(hosts(boxes[1]).await, ["mx2.host.example"; 4]);
    w.work_on_names(&w.names(Some(OWN_ZONE), true)).await;
    for (id, mailbox) in ids.iter().zip(boxes) {
        let name = name_of(&w, id).await;
        assert_eq!(hosts(mailbox).await, [&*name; 4]);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn names_of_all_servers_and_of_the_zone_are_reserved() {
    let (w, _, token) = world().await;
    second_node(&w).await;
    for name in [
        "mx2.host.example",
        "a.mx2.host.example",
        OWN_ZONE,
        "abcdefghjk.mailzone.example",
    ] {
        let body = json!({"name": name});
        let reply = w.post("/api/v1/domains", body).token(&token).send().await;
        let reply = reply.expect(422);
        assert_eq!(
            reply.body["error"]["fields"]["name"],
            "This name belongs to the platform."
        );
    }
    for name in ["host.example", "xmx2.host.example"] {
        let body = json!({"name": name});
        w.post("/api/v1/domains", body)
            .token(&token)
            .send()
            .await
            .expect(201);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_list_is_paged_and_only_for_the_platform() {
    let (w, customer, token) = with_addresses().await;
    sqlx::query(
        "INSERT INTO mail.domains (id, customer_id, name, status, verified_at, mail_node_id)
         SELECT gen_random_uuid(), $1, 'd' || n || '.example', 'verified', now(), m.id
         FROM generate_series(1, 30) n, infrastructure.mail_nodes m",
    )
    .bind(customer)
    .execute(&w.root)
    .await
    .unwrap();
    let own = w.names(Some(OWN_ZONE), true);
    w.work_on_names(&own).await;
    assert_eq!(w.internet.own_entries().len(), 61);
    let boss = platform(&w).await;
    let (mut seen, mut cursor) = (std::collections::BTreeSet::new(), String::new());
    loop {
        let path = format!("/api/v1/mail-names?limit=25{cursor}");
        let reply = w.get(&path).token(&boss).send().await.expect(200);
        for entry in reply.data()["entries"].as_array().unwrap() {
            assert!(seen.insert(entry["id"].to_string()));
        }
        match reply.body["page"]["next_cursor"].as_str() {
            Some(next) => cursor = format!("&cursor={next}"),
            None => break,
        }
    }
    assert_eq!(seen.len(), 61);
    assert_eq!(
        names(&w, &boss, "?search=D30.").await["entries"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let path = "/api/v1/mail-names";
    w.get(path)
        .token(&token)
        .send()
        .await
        .expect_error(403, "FORBIDDEN");
    // The policies alone, as if a query had forgotten its filter.
    for scope in [format!("customer:{customer}"), String::new()] {
        let mut tx = w.app.begin().await.unwrap();
        sqlx::query("SELECT set_config('app.scope', $1, true)")
            .bind(scope)
            .execute(&mut *tx)
            .await
            .unwrap();
        let seen: i64 = sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM infrastructure.mail_names)
                  + (SELECT count(*) FROM infrastructure.mail_zone)",
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(seen, 0);
    }
}
