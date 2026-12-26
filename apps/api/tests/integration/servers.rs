//! Several mail servers: their administration, choosing one for a domain, and
//! results that arrive after a domain has moved.

use std::{sync::Arc, time::Duration};

use resellermail_mail_engine::{EngineDomain, EngineDomainId, MailError};
use resellermail_mailboxes::Lane;
use resellermail_nodes::{Node, check};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    domains::{act, active, id_of, platform, read, world},
    internet::FakeEngine,
    matrix::{active_domain, mail_in},
    world::{Home, NODE, Reply, World},
};

const WAIT: Duration = Duration::from_millis(200);

/// Registers a mail server as the monitoring worker does. A further one is `new`.
async fn register(w: &World, name: &str) -> Uuid {
    let node = Node {
        name: name.into(),
        hostname: format!("{name}.test"),
    };
    check(w.auth.db(), &*w.queue, &node, WAIT).await.unwrap();
    sqlx::query_scalar("SELECT id FROM infrastructure.mail_nodes WHERE name = $1")
        .bind(name)
        .fetch_one(&w.root)
        .await
        .unwrap()
}

/// A server in use.
async fn server(w: &World, name: &str) -> Uuid {
    let id = register(w, name).await;
    set(w, id, "status = 'active'").await;
    id
}

async fn set(w: &World, node: Uuid, change: &str) {
    let sql = format!("UPDATE infrastructure.mail_nodes SET {change} WHERE id = $1");
    let query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(node);
    query.execute(&w.root).await.unwrap();
}

async fn change(w: &World, token: &str, node: Uuid, body: Value) -> Reply {
    let path = format!("/api/v1/mail-nodes/{node}");
    let call = w.call("PATCH", &path).token(token).json(body);
    call.send().await
}

async fn remove(w: &World, token: &str, node: Uuid) -> Reply {
    let path = format!("/api/v1/mail-nodes/{node}");
    w.call("DELETE", &path).token(token).send().await
}

async fn show(w: &World, token: &str, node: Uuid) -> Value {
    let path = format!("/api/v1/mail-nodes/{node}");
    let reply = w.get(&path).token(token).send().await.expect(200);
    reply.data().clone()
}

async fn wish(w: &World, token: &str, domain: &str, node: Value) -> Reply {
    let path = format!("/api/v1/domains/{domain}/mail-node");
    let body = json!({"mail_node": node});
    w.call("PUT", &path).token(token).json(body).send().await
}

/// Names of the domains in a list, in alphabetical order.
async fn names(w: &World, token: &str, filter: &str) -> Vec<String> {
    let path = format!("/api/v1/domains?{filter}");
    let reply = w.get(&path).token(token).send().await.expect(200);
    let rows = reply.data().as_array().unwrap().iter();
    let mut names: Vec<_> = rows
        .map(|row| row["name"].as_str().unwrap().to_owned())
        .collect();
    names.sort();
    names
}

/// A claim whose proof is published.
async fn proven(w: &World, token: &str, name: &str) -> String {
    let body = json!({"name": name});
    let added = w.post("/api/v1/domains", body).token(token).send().await;
    let added = added.expect(201);
    w.internet.publish(&added.data()["records"][0]);
    id_of(added.data())
}

/// Status, server, last error and seconds until the next step.
async fn place(w: &World, id: &str) -> (String, Option<Uuid>, Option<String>, f64) {
    sqlx::query_as(
        "SELECT status, mail_node_id, last_error,
                extract(epoch FROM next_run_at - now())::float8
         FROM mail.domains WHERE id = $1",
    )
    .bind(id.parse::<Uuid>().unwrap())
    .fetch_one(&w.root)
    .await
    .unwrap()
}

/// Lets the worker of the first server look at a domain and choose a server.
async fn placed(w: &World, token: &str, name: &str) -> Option<Uuid> {
    // Those from before are not in the way.
    w.sql("UPDATE mail.domains SET next_run_at = now() + interval '1 day'")
        .await;
    let id = proven(w, token, name).await;
    assert!(w.worker().run_once().await.unwrap());
    let (status, node, ..) = place(w, &id).await;
    assert_eq!(status == "verified", node.is_some());
    node
}

async fn audited(w: &World, action: &str) -> Vec<(bool, Value)> {
    let rows: Vec<(bool, sqlx::types::Json<Value>)> = sqlx::query_as(
        "SELECT reseller_id IS NULL AND customer_id IS NULL, detail
         FROM audit.audit_logs WHERE action = $1 ORDER BY id",
    )
    .bind(action)
    .fetch_all(&w.root)
    .await
    .unwrap();
    rows.into_iter().map(|(p, detail)| (p, detail.0)).collect()
}

// Administration --------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn an_administrator_describes_a_server_and_its_limits() {
    let (w, customer, _) = world().await;
    let token = platform(&w).await;
    let id = w.check_node().await;
    let node = show(&w, &token, id).await;
    assert_eq!(node["status"], "active");
    for empty in [
        "region",
        "ipv4",
        "ipv6",
        "max_domains",
        "max_mailboxes",
        "storage_bytes",
    ] {
        assert_eq!(node[empty], Value::Null, "{empty}");
    }
    assert_eq!(node["queue_available"], true);
    assert_eq!(node["has_room"], true);

    let body = json!({"region": " Mumbai ", "ipv4": "203.0.113.7", "ipv6": "2001:DB8::7",
                      "max_domains": 1, "max_mailboxes": 500, "storage_bytes": 1_000_000_000_000_i64});
    let changed = change(&w, &token, id, body).await.expect(200);
    assert_eq!(changed.data(), &show(&w, &token, id).await);
    let node = changed.data();
    assert_eq!(node["region"], "Mumbai");
    assert_eq!(node["ipv4"], "203.0.113.7");
    assert_eq!(node["ipv6"], "2001:db8::7");
    assert_eq!(node["max_domains"], 1);
    assert_eq!(node["max_mailboxes"], 500);
    assert_eq!(node["storage_bytes"], 1_000_000_000_000_i64);

    // What it holds. What is deleted does not count.
    let domain = active_domain(&w, customer, id).await;
    mail_in(&w, customer, domain).await;
    w.sql("UPDATE mail.mailboxes SET used_bytes = 1234").await;
    let node = show(&w, &token, id).await;
    assert_eq!(
        (&node["domains"], &node["mailboxes"], &node["used_bytes"]),
        (&json!(1), &json!(1), &json!(1234))
    );
    assert_eq!(node["has_room"], false);
    w.sql("DELETE FROM mail.addresses; UPDATE mail.mailboxes SET status = 'deleted', deleted_at = now(), purge_at = now();
           UPDATE mail.domains SET status = 'deleted', deleted_at = now()").await;
    let node = show(&w, &token, id).await;
    assert_eq!(
        (&node["domains"], &node["mailboxes"], &node["used_bytes"]),
        (&json!(0), &json!(0), &json!(0))
    );

    // Absent fields stay, null empties.
    let node = change(&w, &token, id, json!({"region": null, "max_domains": null}));
    let node = node.await.expect(200);
    assert_eq!(node.data()["region"], Value::Null);
    assert_eq!(node.data()["max_domains"], Value::Null);
    assert_eq!(node.data()["ipv4"], "203.0.113.7");

    let entries = audited(&w, "mail_node.changed").await;
    assert_eq!(entries.len(), 2);
    assert!(entries[0].0);
    assert_eq!(
        entries[1].1,
        json!({"name": NODE, "region": null, "max_domains": null})
    );
    // Nothing changed, nothing to record.
    change(&w, &token, id, json!({})).await.expect(200);
    change(&w, &token, id, json!({"max_mailboxes": 500}))
        .await
        .expect(200);
    assert_eq!(audited(&w, "mail_node.changed").await.len(), 2);

    // A server whose queue the API has no key for.
    let other = register(&w, "node02").await;
    assert_eq!(show(&w, &token, other).await["queue_available"], false);
}

#[tokio::test]
#[ignore = "needs services"]
async fn wrong_values_of_a_server_are_refused() {
    let w = World::new().await;
    let token = platform(&w).await;
    let id = w.check_node().await;
    let long = "x".repeat(101);
    for (field, value) in [
        ("region", json!(long)),
        ("region", json!("  ")),
        ("region", json!("a\u{0}b")),
        ("ipv4", json!("2001:db8::7")),
        ("ipv4", json!("203.0.113.0/24")),
        ("ipv6", json!("203.0.113.7")),
        ("max_domains", json!(-1)),
        ("max_mailboxes", json!(-1)),
        ("storage_bytes", json!(0)),
    ] {
        let reply = change(&w, &token, id, json!({field: value})).await;
        let reply = reply.expect(422);
        assert!(reply.body.to_string().contains(field), "{field}");
    }
    let missing = change(&w, &token, Uuid::new_v4(), json!({"region": "x"})).await;
    missing.expect(404);
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_status_of_a_server_changes_step_by_step() {
    let w = World::new().await;
    let token = platform(&w).await;
    w.check_node().await;
    let id = register(&w, "node02").await;
    let all = ["new", "active", "maintenance", "draining"];
    let allowed = [
        ("new", "active"),
        ("active", "maintenance"),
        ("maintenance", "active"),
        ("maintenance", "draining"),
        ("draining", "maintenance"),
    ];
    for from in all {
        for to in all {
            let sql = format!("status = '{from}'");
            set(&w, id, &sql).await;
            let reply = change(&w, &token, id, json!({"status": to})).await;
            if from == to || allowed.contains(&(from, to)) {
                assert_eq!(reply.expect(200).data()["status"], to);
            } else {
                reply.expect_error(409, "CONFLICT");
                assert_eq!(show(&w, &token, id).await["status"], from);
            }
        }
    }
    // Only a deletion removes a server.
    change(&w, &token, id, json!({"status": "removed"}))
        .await
        .expect(422);
}

/// The DNS entries of its domains would keep the old address.
#[tokio::test]
#[ignore = "needs services"]
async fn a_server_with_domains_keeps_an_address() {
    let (w, customer, _) = world().await;
    let token = platform(&w).await;
    let id = w.check_node().await;
    let both = json!({"ipv4": "203.0.113.7", "ipv6": "2001:db8::7"});
    let none = json!({"ipv4": null, "ipv6": null});
    change(&w, &token, id, both.clone()).await.expect(200);
    change(&w, &token, id, none.clone()).await.expect(200);

    active_domain(&w, customer, id).await;
    // One that never had an address can still be described.
    change(&w, &token, id, json!({"region": "Mumbai"}))
        .await
        .expect(200);
    change(&w, &token, id, both).await.expect(200);
    change(&w, &token, id, none)
        .await
        .expect_error(409, "CONFLICT");
    change(&w, &token, id, json!({"ipv4": null}))
        .await
        .expect(200);
    change(&w, &token, id, json!({"ipv6": null}))
        .await
        .expect_error(409, "CONFLICT");
    // Another one in its place is fine.
    let other = json!({"ipv4": "203.0.113.8", "ipv6": null});
    let node = change(&w, &token, id, other).await.expect(200);
    assert_eq!(node.data()["ipv4"], "203.0.113.8");
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_overview_counts_moves_and_wrong_entries_for_the_platform() {
    let (w, customer, token) = world().await;
    let boss = platform(&w).await;
    let support = w.user(Home::Platform, "SUPPORT_AGENT").await;
    let support = w.sign_in(&support).await;
    let first = w.check_node().await;
    let second = server(&w, "node02").await;
    let blocks = async |token: &str| {
        let reply = w.get("/api/v1/summary").token(token).send().await;
        let data = reply.expect(200).data().clone();
        (data["mail_moves"].clone(), data["mail_names"].clone())
    };
    let none = json!({"planned": 0, "running": 0, "waiting_for_worker": 0});
    assert_eq!(blocks(&boss).await, (none, json!({"problems": 0})));

    for status in ["planned", "copying", "closing", "redirecting", "opened"] {
        let domain = active_domain(&w, customer, first).await;
        move_of(&w, domain, first, second, status).await;
    }
    // Only two of them have something to do now.
    w.sql(
        "UPDATE infrastructure.mail_moves SET next_run_at = now() + interval '1 hour'
         WHERE status NOT IN ('planned', 'closing')",
    )
    .await;
    w.sql(
        "INSERT INTO infrastructure.mail_names (name, type, domain_id, value, state, publish_error)
         SELECT v.name, 'A', d.id, v.value, v.state, v.error
         FROM (SELECT id FROM mail.domains LIMIT 1) d, (VALUES
             ('right', '192.0.2.1', 'verified', NULL), ('wrong', '192.0.2.1', 'incorrect', NULL),
             ('new', '192.0.2.1', NULL, NULL), ('leaving', NULL, 'verified', NULL),
             ('refused', '192.0.2.1', 'verified', 'refused')) v (name, value, state, error)",
    )
    .await;
    let counted = json!({"planned": 1, "running": 3, "waiting_for_worker": 2});
    for token in [&boss, &support] {
        assert_eq!(
            blocks(token).await,
            (counted.clone(), json!({"problems": 4}))
        );
    }
    // The figure leads to a list of exactly these entries, and of these moves.
    let list = async |path: &str| {
        let reply = w.get(path).token(&boss).send().await.expect(200);
        reply.data().clone()
    };
    let entries = list("/api/v1/mail-names?problems=true").await;
    assert_eq!(entries["entries"].as_array().unwrap().len(), 4);
    let moves = list("/api/v1/mail-moves").await;
    let waiting = moves.as_array().unwrap().iter();
    assert_eq!(waiting.filter(|m| m["waits_for_worker"] == true).count(), 2);

    w.sql(
        "INSERT INTO infrastructure.move_worker (instance, seen_at, nodes)
         VALUES (uuidv7(), now(), '{node01,node02}')",
    )
    .await;
    assert_eq!(blocks(&boss).await.0["waiting_for_worker"], 0);
    assert_eq!(blocks(&token).await, (Value::Null, Value::Null));
}

/// A move of a domain, as the move worker leaves it.
async fn move_of(w: &World, domain: Uuid, from: Uuid, to: Uuid, status: &str) {
    sqlx::query(
        "INSERT INTO infrastructure.mail_moves (id, domain_id, customer_id, source_node_id,
             target_node_id, status, close_at, opened_at, clean_at)
         SELECT $1, d.id, d.customer_id, $3, $4, $5, now(), now(), now() FROM mail.domains d
         WHERE d.id = $2",
    )
    .bind(Uuid::new_v4())
    .bind(domain)
    .bind(from)
    .bind(to)
    .bind(status)
    .execute(&w.root)
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "needs services"]
async fn only_an_empty_server_can_be_removed_and_it_stays_removed() {
    let (w, customer, _) = world().await;
    let token = platform(&w).await;
    let first = w.check_node().await;
    let id = server(&w, "node02").await;
    let refused = async |part: &str| {
        let reply = remove(&w, &token, id).await.expect_error(409, "CONFLICT");
        let text = reply.body.to_string();
        assert!(text.contains(part), "{part}: {text}");
    };
    refused("draining").await;
    set(&w, id, "status = 'maintenance'").await;
    refused("draining").await;
    set(&w, id, "status = 'draining'").await;

    let domain = active_domain(&w, customer, id).await;
    refused("domains").await;
    let place = async |node: Uuid| {
        sqlx::query("UPDATE mail.domains SET mail_node_id = $2 WHERE id = $1")
            .bind(domain)
            .bind(node)
            .execute(&w.root)
            .await
            .unwrap();
    };
    place(first).await;
    // Its old copy waits here for the clean-up.
    move_of(&w, domain, id, first, "opened").await;
    refused("move").await;
    w.sql("UPDATE infrastructure.mail_moves SET status = 'finished', ended_at = now()")
        .await;
    move_of(&w, domain, first, id, "planned").await;
    refused("move").await;
    w.sql(
        "UPDATE infrastructure.mail_moves SET status = 'cancelled', ended_at = now(),
             cancel_reason = 'x', clean_at = now() WHERE status = 'planned'",
    )
    .await;
    // What was copied before is still here.
    refused("cancelled move").await;
    w.sql("UPDATE infrastructure.mail_moves SET clean_at = NULL WHERE status = 'cancelled'")
        .await;

    // Mail that waits for delivery is lost with the server.
    w.sql("UPDATE monitoring.mail_node_checks SET queue_length = 2")
        .await;
    refused("queue").await;
    w.sql("UPDATE monitoring.mail_node_checks SET queue_length = 0, checked_at = checked_at - interval '3 minutes'")
        .await;
    refused("check").await;
    *w.queue.fails.lock().unwrap() = Some(MailError::Unauthorized);
    register(&w, "node02").await;
    refused("check").await;
    *w.queue.fails.lock().unwrap() = None;
    register(&w, "node02").await;
    remove(&w, &token, id).await.expect(204);
    remove(&w, &token, id).await.expect(404);
    change(&w, &token, id, json!({"status": "active"}))
        .await
        .expect(404);
    assert_eq!(
        audited(&w, "mail_node.removed").await,
        [(true, json!({"name": "node02"}))]
    );

    // Still in the settings: neither usable nor visible again.
    let checks = w
        .count(
            "SELECT count(*) FROM monitoring.mail_node_checks WHERE mail_node_id = $1",
            id,
        )
        .await;
    register(&w, "node02").await;
    let all = w.get("/api/v1/mail-nodes").token(&token).send().await;
    let names: Vec<Value> = all.expect(200).data().as_array().unwrap().clone();
    assert_eq!(names.len(), 1);
    assert_eq!(names[0]["name"], NODE);
    let (status, after): (String, i64) = sqlx::query_as(
        "SELECT status, (SELECT count(*) FROM monitoring.mail_node_checks c WHERE c.mail_node_id = n.id)
         FROM infrastructure.mail_nodes n WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert_eq!((status.as_str(), after), ("removed", checks));
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_new_server_that_nobody_wants_can_be_removed() {
    let w = World::new().await;
    let token = platform(&w).await;
    w.check_node().await;
    let id = register(&w, "node02").await;
    // Never answered, for example because of a wrong address in the settings.
    w.sql("DELETE FROM monitoring.mail_node_checks").await;
    remove(&w, &token, id).await.expect(204);
}

#[tokio::test]
#[ignore = "needs services"]
async fn with_a_zone_domains_go_to_servers_with_an_address_first() {
    let (w, _, token) = world().await;
    let first = w.check_node().await;
    let second = server(&w, "node02").await;
    // Fuller, but only there domains get a permanent name.
    set(&w, second, "ipv4 = '198.51.100.7'").await;
    assert_eq!(placed(&w, &token, "example.com").await, Some(first));
    w.sql("UPDATE infrastructure.mail_zone SET zone = 'zone.example'")
        .await;
    assert_eq!(placed(&w, &token, "example.org").await, Some(second));
    // Better there than nowhere.
    set(&w, second, "status = 'maintenance'").await;
    assert_eq!(placed(&w, &token, "example.net").await, Some(first));
}

#[tokio::test]
#[ignore = "needs services"]
async fn only_servers_with_mail_alarm_the_overview() {
    let w = World::new().await;
    let token = platform(&w).await;
    *w.queue.fails.lock().unwrap() = Some(MailError::Unauthorized);
    for _ in 0..3 {
        w.check_node().await;
    }
    let id = w.check_node().await;
    for (status, down, maintenance, new) in [
        ("active", 1, 0, 0),
        ("maintenance", 0, 1, 0),
        ("draining", 1, 0, 0),
        ("new", 0, 0, 1),
    ] {
        set(&w, id, &format!("status = '{status}'")).await;
        let reply = w.get("/api/v1/summary").token(&token).send().await;
        assert_eq!(
            reply.expect(200).data()["mail_nodes"],
            json!({"up": 0, "down": down, "unknown": 0, "maintenance": maintenance, "new": new,
                "shows_secrets": 0}),
            "{status}"
        );
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn only_a_super_administrator_manages_servers() {
    let (w, _, customer) = world().await;
    let id = w.check_node().await;
    let support = w.user(Home::Platform, "SUPPORT_AGENT").await;
    let support = w.sign_in(&support).await;
    let domain = proven(&w, &customer, "example.com").await;
    for token in [&support, &customer] {
        change(&w, token, id, json!({"region": "x"}))
            .await
            .expect(403);
        remove(&w, token, id).await.expect(403);
        wish(&w, token, &domain, json!(id)).await.expect(403);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_domains_of_a_server_are_listed_only_for_the_platform() {
    let (w, customer, token) = world().await;
    let boss = platform(&w).await;
    let support = w.user(Home::Platform, "SUPPORT_AGENT").await;
    let support = w.sign_in(&support).await;
    let first = w.check_node().await;
    let second = server(&w, "node02").await;
    let there = active_domain(&w, customer, second).await;
    let elsewhere = active_domain(&w, customer, first).await;
    proven(&w, &token, "nowhere.example").await;
    let ids = async |token: &str, filter: &str| {
        let path = format!("/api/v1/domains?mail_node={second}{filter}");
        let reply = w.get(&path).token(token).send().await.expect(200);
        let rows = reply.data().as_array().unwrap().iter();
        rows.map(id_of).collect::<Vec<_>>()
    };
    // Also through the other query, which reads the domains of one tenant.
    for filter in ["", &format!("&customer={customer}"), "&status=active"] {
        assert_eq!(ids(&boss, filter).await, [there.to_string()], "{filter}");
    }
    // Support looks at a customer as the customer does, which knows no servers.
    let opened = w.opened(&support, customer).await;
    assert!(ids(&boss, "&status=pending").await.is_empty());
    let all = names(&w, &boss, "").await;
    assert_eq!(all.len(), 3, "{elsewhere} is still in the whole list");

    // The same answer for a server that exists and for one that does not.
    let master = w.reseller(None).await;
    let reseller = w.user(Home::Master(master), "MASTER_RESELLER").await;
    let reseller = w.sign_in(&reseller).await;
    for token in [&token, &reseller, &opened] {
        let mut answers = Vec::new();
        for node in [second, Uuid::new_v4()] {
            let path = format!("/api/v1/domains?mail_node={node}");
            let reply = w.get(&path).token(token).send().await.expect(403);
            answers.push(reply.body["error"]["message"].clone());
        }
        assert_eq!(answers[0], answers[1]);
    }
}

// Placement -------------------------------------------------------------------

#[tokio::test]
#[ignore = "needs services"]
async fn a_domain_goes_where_it_fits_best() {
    let (w, customer, token) = world().await;
    let first = w.check_node().await;
    let second = server(&w, "node02").await;
    let third = register(&w, "node03").await;
    set(&w, first, "max_domains = 10").await;
    set(&w, second, "max_domains = 4").await;

    // The smaller part of its limit is used, although it holds more.
    let other = w.customer(None).await;
    active_domain(&w, other, first).await;
    active_domain(&w, other, first).await;
    active_domain(&w, other, second).await;
    assert_eq!(placed(&w, &token, "one.example").await, Some(first));
    // Where the customer has most, although another has less load.
    set(&w, first, "max_domains = 4").await;
    assert_eq!(placed(&w, &token, "two.example").await, Some(first));
    // Full, by each of the limits.
    assert_eq!(placed(&w, &token, "three.example").await, Some(second));
    set(&w, first, "max_domains = NULL, max_mailboxes = 0").await;
    assert_eq!(placed(&w, &token, "four.example").await, Some(second));
    set(&w, first, "max_mailboxes = NULL, storage_bytes = 1").await;
    let domain = active_domain(&w, customer, first).await;
    mail_in(&w, customer, domain).await;
    w.sql("UPDATE mail.mailboxes SET used_bytes = 1").await;
    assert_eq!(placed(&w, &token, "five.example").await, Some(second));
    // Nobody has looked at the third one yet.
    set(&w, first, "storage_bytes = NULL").await;
    set(&w, second, "status = 'draining'").await;
    set(&w, first, "status = 'maintenance'").await;
    assert_eq!(placed(&w, &token, "six.example").await, None);
    set(&w, third, "status = 'active'").await;
    w.provision_later().await;
    assert_eq!(placed(&w, &token, "seven.example").await, Some(third));
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_server_that_does_not_answer_gets_no_domain() {
    let (w, _, token) = world().await;
    let first = w.check_node().await;
    let second = server(&w, "node02").await;
    set(&w, second, "max_domains = 1000").await;
    active_domain(&w, w.customer(None).await, second).await;
    *w.queue.fails.lock().unwrap() = Some(MailError::Unauthorized);
    w.check_node().await;
    w.check_node().await;
    // Two failures are not `down` yet.
    assert_eq!(placed(&w, &token, "one.example").await, Some(first));
    w.check_node().await;
    assert_eq!(placed(&w, &token, "two.example").await, Some(second));
    // Also when nobody has checked since: silence is no recovery.
    w.sql("UPDATE monitoring.mail_node_checks SET checked_at = checked_at - interval '1 hour'")
        .await;
    assert_eq!(placed(&w, &token, "three.example").await, Some(second));
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_place_is_kept_for_a_domain_on_its_way() {
    let (w, customer, token) = world().await;
    let first = w.check_node().await;
    let second = server(&w, "node02").await;
    set(&w, first, "max_domains = 0").await;
    set(&w, second, "max_domains = 1").await;
    let domain = active_domain(&w, customer, first).await;
    move_of(&w, domain, first, second, "copying").await;
    assert_eq!(placed(&w, &token, "one.example").await, None);
    // Arrived: it counts once.
    sqlx::query("UPDATE mail.domains SET mail_node_id = $2 WHERE id = $1")
        .bind(domain)
        .bind(second)
        .execute(&w.root)
        .await
        .unwrap();
    w.sql("UPDATE infrastructure.mail_moves SET status = 'opened'")
        .await;
    set(&w, second, "max_domains = 2").await;
    assert_eq!(placed(&w, &token, "two.example").await, Some(second));
}

#[tokio::test]
#[ignore = "needs services"]
async fn without_room_a_proven_domain_waits_and_is_visible() {
    let (w, _, token) = world().await;
    let boss = platform(&w).await;
    let node = w.check_node().await;
    set(&w, node, "max_domains = 0").await;
    let id = proven(&w, &token, "example.com").await;
    w.provision().await;
    let (status, _, error, wait) = place(&w, &id).await;
    assert_eq!(
        (status.as_str(), error.as_deref()),
        ("pending", Some("no_server"))
    );
    assert!(wait <= 300.0);

    // Its owner has done everything, and learns nothing about servers.
    let shown = read(&w, &token, &id).await;
    assert_eq!(shown["being_prepared"], true);
    assert_eq!(shown["expires_at"], Value::Null);
    assert_eq!(shown["last_error"], Value::Null);
    assert_eq!(shown["records"][0]["state"], "verified");
    assert_eq!(read(&w, &boss, &id).await["last_error"], "no_server");
    let summary = w.get("/api/v1/summary").token(&boss).send().await;
    assert_eq!(summary.expect(200).data()["domains"]["being_prepared"], 1);
    // The figure leads to a list of exactly these domains, for everyone.
    proven(&w, &token, "unproven.example").await;
    for token in [&boss, &token] {
        assert_eq!(
            names(&w, token, "being_prepared=true").await,
            ["example.com"]
        );
        assert_eq!(names(&w, token, "being_prepared=false").await.len(), 2);
    }

    // It never waits longer than some minutes, and does not end as a claim.
    w.sql("UPDATE mail.domains SET created_at = now() - interval '40 days', failures = 50")
        .await;
    w.provision_later().await;
    let (status, _, error, wait) = place(&w, &id).await;
    assert_eq!(
        (status.as_str(), error.as_deref()),
        ("pending", Some("no_server"))
    );
    assert!(wait <= 300.0, "{wait}");

    set(&w, node, "max_domains = 1").await;
    w.provision_later().await;
    let shown = read(&w, &boss, &id).await;
    assert_eq!(shown["status"], "active");
    assert_eq!(shown["mail_node"], json!(node));
    assert_eq!(shown["being_prepared"], false);
    assert_eq!(shown["last_error"], Value::Null);
}

/// Neither says that the proof is gone.
#[tokio::test]
#[ignore = "needs services"]
async fn a_waiting_domain_survives_an_outage_and_a_suspension() {
    let (w, _, token) = world().await;
    let node = w.check_node().await;
    set(&w, node, "max_domains = 0").await;
    let id = proven(&w, &token, "example.com").await;
    w.provision().await;
    w.sql("UPDATE mail.domains SET created_at = now() - interval '40 days'")
        .await;
    let waits = async || {
        for _ in 0..2 {
            w.provision_later().await;
            let (status, _, error, _) = place(&w, &id).await;
            assert_eq!(
                (status.as_str(), error.as_deref()),
                ("pending", Some("no_server"))
            );
        }
    };
    w.internet.down([true, true]);
    waits().await;
    w.internet.down([false, false]);
    w.sql("UPDATE customer.customers SET status = 'suspended', status_rank = 100")
        .await;
    set(&w, node, "max_domains = NULL").await;
    waits().await;
    w.sql("UPDATE customer.customers SET status = 'active', status_rank = NULL")
        .await;
    w.provision_later().await;
    assert_eq!(place(&w, &id).await.0, "active");
}

/// Without its proof it is a claim like any other.
#[tokio::test]
#[ignore = "needs services"]
async fn a_waiting_domain_that_loses_its_proof_ends() {
    let (w, _, token) = world().await;
    let node = w.check_node().await;
    set(&w, node, "max_domains = 0").await;
    let id = proven(&w, &token, "example.com").await;
    w.provision().await;
    w.internet.zones.lock().unwrap().seen = Default::default();
    w.sql("UPDATE mail.domains SET created_at = now() - interval '40 days'")
        .await;
    w.provision_later().await;
    assert_eq!(place(&w, &id).await.2, None);
    w.provision_later().await;
    assert_eq!(place(&w, &id).await.0, "deleted");
}

#[tokio::test]
#[ignore = "needs services"]
async fn limits_of_servers_hold_with_several_workers() {
    let (w, _, token) = world().await;
    let first = w.check_node().await;
    let second = server(&w, "node02").await;
    set(&w, first, "max_domains = 3").await;
    set(&w, second, "max_domains = 2").await;
    for n in 0..8 {
        proven(&w, &token, &format!("d{n}.example")).await;
    }
    let workers: Vec<_> = (0..8)
        .map(|n| {
            let name = if n % 2 == 0 { NODE } else { "node02" };
            w.worker_on(name, &w.engine)
        })
        .map(|worker| tokio::spawn(async move { worker.run_once().await.unwrap() }))
        .collect();
    for worker in workers {
        worker.await.unwrap();
    }
    let on = async |node| {
        w.count(
            "SELECT count(*) FROM mail.domains WHERE mail_node_id = $1",
            node,
        )
        .await
    };
    assert_eq!((on(first).await, on(second).await), (3, 2));
    // A worker may have met a domain that was placed already.
    w.provision().await;
    let waiting = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM mail.domains WHERE last_error = 'no_server'",
    );
    assert_eq!(waiting.fetch_one(&w.root).await.unwrap(), 3);
}

#[tokio::test]
#[ignore = "needs services"]
async fn each_server_gets_its_own_domains() {
    let (w, _, token) = world().await;
    let first = w.check_node().await;
    server(&w, "node02").await;
    set(&w, first, "max_domains = 0").await;
    let engine = Arc::new(FakeEngine::default());
    let id = proven(&w, &token, "example.com").await;
    w.provision().await;
    assert_eq!(place(&w, &id).await.0, "verified");
    let worker = w.worker_on("node02", &engine);
    while worker.run_once().await.unwrap() {}
    assert_eq!(place(&w, &id).await.0, "active");
    assert_eq!(engine.has("example.com"), Some(true));
    assert_eq!(w.engine.has("example.com"), None);
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_administrator_chooses_the_server_of_a_domain() {
    let (w, _, token) = world().await;
    let boss = platform(&w).await;
    let first = w.check_node().await;
    let second = server(&w, "node02").await;
    let id = proven(&w, &token, "example.com").await;
    wish(&w, &boss, &id, json!(Uuid::new_v4()))
        .await
        .expect(422);
    wish(&w, &boss, &Uuid::new_v4().to_string(), json!(second))
        .await
        .expect(404);
    let path = format!("/api/v1/domains/{id}/mail-node");
    let forgotten = w.call("PUT", &path).token(&boss).json(json!({}));
    forgotten.send().await.expect(422);

    let shown = wish(&w, &boss, &id, json!(second)).await.expect(200);
    assert_eq!(shown.data()["wanted_mail_node"], json!(second));
    assert!(read(&w, &token, &id).await["wanted_mail_node"].is_null());
    let shown = wish(&w, &boss, &id, Value::Null).await.expect(200);
    assert!(shown.data()["wanted_mail_node"].is_null());
    wish(&w, &boss, &id, json!(second)).await.expect(200);
    w.provision().await;
    assert_eq!(place(&w, &id).await.1, Some(second));
    let entries = audited(&w, "domain.mail_node_chosen").await;
    // The customer sees the entries of its domains, and must not see these.
    assert_eq!(entries.len(), 3);
    assert!(entries.iter().all(|(platform, _)| *platform));
    assert_eq!(
        entries[2].1,
        json!({"name": "example.com", "mail_node": "node02"})
    );

    let late = wish(&w, &boss, &id, json!(first)).await;
    let late = late.expect_error(409, "CONFLICT");
    assert!(late.body.to_string().contains("move"));

    // A wish that cannot be fulfilled does not keep a domain waiting.
    let id = proven(&w, &token, "example.org").await;
    wish(&w, &boss, &id, json!(second)).await.expect(200);
    set(&w, second, "max_domains = 1").await;
    w.provision().await;
    assert_eq!(place(&w, &id).await.1, Some(first));

    set(&w, second, "status = 'removed', removed_at = now()").await;
    let id = proven(&w, &token, "example.net").await;
    wish(&w, &boss, &id, json!(second)).await.expect(422);
}

// Mix-ups ---------------------------------------------------------------------

/// Everything the platform knows about the mail of a world.
async fn known(w: &World) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT 'domain ' || t::text FROM mail.domains t
         UNION ALL SELECT 'record ' || t::text FROM mail.domain_dns_records t
         UNION ALL SELECT 'mailbox ' || t::text FROM mail.mailboxes t
         UNION ALL SELECT 'forwarder ' || t::text FROM mail.mail_forwarders t
         UNION ALL SELECT 'address ' || t::text FROM mail.addresses t
         UNION ALL SELECT 'usage ' || t::text FROM mail.mailbox_usage_snapshots t ORDER BY 1",
    )
    .fetch_all(&w.root)
    .await
    .unwrap()
}

/// The domain moves in the middle of the work. The other server uses the same
/// numbers, so only the server tells that the result is an old one.
async fn moves_during(w: &World, work: impl Future<Output = bool> + Send + 'static) {
    let second = server(w, "node02").await;
    let work = tokio::spawn(work);
    tokio::time::sleep(Duration::from_millis(250)).await;
    sqlx::query(
        "UPDATE mail.domains SET mail_node_id = $1, engine_enabled = true, unknown_mailboxes = 7",
    )
    .bind(second)
    .execute(&w.root)
    .await
    .unwrap();
    let before = known(w).await;
    assert!(work.await.unwrap());
    assert_eq!(known(w).await, before);
}

const SLOW: Duration = Duration::from_millis(600);

fn slow(w: &World) {
    *w.engine.slow.lock().unwrap() = Some(SLOW);
}

/// A customer with example.com and anna@ and team@ in it.
async fn with_mail() -> (World, String, String) {
    let (w, _, token) = world().await;
    let domain = active(&w, &token, "example.com").await;
    let body = json!({"address": "anna@example.com", "password": "orbit-lantern-violet-42"});
    let anna = w.post("/api/v1/mailboxes", body).token(&token).send().await;
    let anna = id_of(anna.expect(202).data());
    let body = json!({"address": "team@example.com", "destinations": ["out@example.org"]});
    let team = w.post("/api/v1/forwarders", body).token(&token);
    team.send().await.expect(202);
    w.provision().await;
    // Nothing else is due.
    w.sql(
        "UPDATE mail.domains SET next_run_at = now() + interval '1 day';
         UPDATE mail.mailboxes SET next_run_at = now() + interval '1 day';
         UPDATE mail.mail_forwarders SET next_run_at = now() + interval '1 day'",
    )
    .await;
    (w, domain, anna)
}

fn domain_work(w: &World) -> impl Future<Output = bool> + Send + 'static {
    let worker = w.worker();
    async move { worker.run_once().await.unwrap() }
}

fn mail_work(w: &World, lane: Lane) -> impl Future<Output = bool> + Send + 'static {
    let worker = w.mailbox_worker();
    async move { worker.run_once(lane).await.unwrap() }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_late_suspension_does_not_reach_a_moved_domain() {
    let (w, domain, _) = with_mail().await;
    let boss = platform(&w).await;
    act(&w, &boss, &domain, "suspend").await.expect(200);
    slow(&w);
    moves_during(&w, domain_work(&w)).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn late_lookups_do_not_reach_a_moved_domain() {
    let (w, ..) = with_mail().await;
    w.sql("UPDATE mail.domains SET next_run_at = now()").await;
    w.internet.zones.lock().unwrap().slow = SLOW;
    moves_during(&w, domain_work(&w)).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_late_deletion_does_not_end_a_moved_domain() {
    let (w, ..) = with_mail().await;
    w.sql(
        "DELETE FROM mail.addresses;
         UPDATE mail.domains SET status = 'deleting', next_run_at = now()",
    )
    .await;
    slow(&w);
    moves_during(&w, domain_work(&w)).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn late_settings_do_not_reach_a_moved_mailbox() {
    let (w, ..) = with_mail().await;
    w.sql("UPDATE mail.mailboxes SET display_name = 'Anna', next_run_at = now()")
        .await;
    slow(&w);
    moves_during(&w, mail_work(&w, Lane::Mailboxes)).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_late_error_does_not_reach_a_moved_mailbox() {
    let (w, ..) = with_mail().await;
    w.engine.accounts.lock().unwrap().clear();
    w.sql("UPDATE mail.mailboxes SET next_run_at = now()").await;
    slow(&w);
    moves_during(&w, mail_work(&w, Lane::Mailboxes)).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_late_deletion_does_not_end_a_moved_mailbox() {
    let (w, ..) = with_mail().await;
    w.sql(
        "UPDATE mail.mailboxes SET status = 'purging', 
             purge_at = now(), next_run_at = now()",
    )
    .await;
    slow(&w);
    moves_during(&w, mail_work(&w, Lane::Mailboxes)).await;
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_late_answer_does_not_reach_a_moved_forwarding_address() {
    for change in [
        "UPDATE mail.mail_forwarders SET destinations = '{new@example.org}', next_run_at = now()",
        "UPDATE mail.mail_forwarders SET status = 'deleting', next_run_at = now()",
    ] {
        let (w, ..) = with_mail().await;
        w.sql(change).await;
        slow(&w);
        moves_during(&w, mail_work(&w, Lane::Rest)).await;
    }
}

/// The number of the domain belongs to somebody else on this server.
#[tokio::test]
#[ignore = "needs services"]
async fn a_wrong_number_touches_nobody_elses_mail() {
    let (w, domain, _) = with_mail().await;
    let boss = platform(&w).await;
    {
        let mut domains = w.engine.domains.lock().unwrap();
        let mine = domains.remove("example.com").unwrap();
        let foreign = EngineDomain {
            id: EngineDomainId(mine.id.0),
            name: "foreign.example".into(),
            enabled: true,
            owner_ref: Some(Uuid::new_v4()),
            catch_all: None,
        };
        domains.insert("foreign.example".into(), foreign);
    }
    act(&w, &boss, &domain, "suspend").await.expect(200);
    w.sql(
        "UPDATE mail.mailboxes SET engine_id = NULL, password_hash = '$argon2id$x', status = 'provisioning';
         UPDATE mail.mail_forwarders SET engine_id = NULL, on_server = NULL",
    )
    .await;
    let accounts = w.engine.accounts.lock().unwrap().len();
    w.provision_later().await;
    assert_eq!(w.engine.has("foreign.example"), Some(true));
    assert_eq!(w.engine.accounts.lock().unwrap().len(), accounts);
    assert_eq!(place(&w, &domain).await.2.as_deref(), Some("conflict"));
    let errors: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT last_error FROM mail.mailboxes
         UNION ALL SELECT last_error FROM mail.mail_forwarders",
    )
    .fetch_all(&w.root)
    .await
    .unwrap();
    assert_eq!(errors, [Some("conflict".into()), Some("conflict".into())]);
}

/// Neither can happen through the API. Both could after a repair by hand.
#[tokio::test]
#[ignore = "needs services"]
async fn missing_numbers_stop_nobody_else_and_are_named() {
    let (w, ..) = with_mail().await;
    w.sql(
        "UPDATE mail.mailboxes SET engine_id = NULL, password_hash = NULL, status = 'provisioning', next_run_at = now()",
    )
    .await;
    assert!(mail_work(&w, Lane::Mailboxes).await);
    let error = sqlx::query_scalar::<_, Option<String>>("SELECT last_error FROM mail.mailboxes");
    assert_eq!(
        error.fetch_one(&w.root).await.unwrap().as_deref(),
        Some("password_missing")
    );

    // The domain has no number, which its status allows while it is deleted.
    w.sql(
        "UPDATE mail.domains SET status = 'deleting', engine_id = NULL;
         UPDATE mail.mailboxes SET next_run_at = now(), password_hash = '$argon2id$x',
             leased_until = NULL;
         UPDATE mail.mail_forwarders SET next_run_at = now()",
    )
    .await;
    assert!(mail_work(&w, Lane::Mailboxes).await);
    assert!(mail_work(&w, Lane::Rest).await);
    let errors: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT last_error FROM mail.mailboxes
         UNION ALL SELECT last_error FROM mail.mail_forwarders",
    )
    .fetch_all(&w.root)
    .await
    .unwrap();
    assert_eq!(errors, [Some("internal".into()), Some("internal".into())]);
}
