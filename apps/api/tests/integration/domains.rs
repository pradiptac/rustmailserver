//! Domains: claims, proof of ownership, the provisioning worker, suspension.

use std::time::Duration;

use axum::http::StatusCode;
use resellermail_mail_engine::MailError;
use resellermail_provisioning_worker::{Workers, work};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    internet::{Fails, TOKEN, ZONE},
    world::{Home, NODE, Reply, World},
};

pub async fn admin_of(w: &World, customer: Uuid) -> String {
    let user = w.user(Home::Customer(customer), "CUSTOMER_ADMIN").await;
    w.sign_in(&user).await
}

pub async fn platform(w: &World) -> String {
    w.sign_in(&w.user(Home::Platform, "SUPER_ADMIN").await)
        .await
}

pub async fn add(w: &World, token: &str, name: &str) -> Reply {
    let body = json!({"name": name});
    w.post("/api/v1/domains", body).token(token).send().await
}

pub async fn act(w: &World, token: &str, id: &str, action: &str) -> Reply {
    let body = match action {
        "suspend" => json!({"reason": "abuse"}),
        _ => json!({}),
    };
    w.post(&format!("/api/v1/domains/{id}/{action}"), body)
        .token(token)
        .send()
        .await
}

async fn delete(w: &World, token: &str, id: &str) -> Reply {
    w.call("DELETE", &format!("/api/v1/domains/{id}"))
        .token(token)
        .send()
        .await
}

async fn show(w: &World, token: &str, id: &str) -> Reply {
    let path = format!("/api/v1/domains/{id}");
    w.get(&path).token(token).send().await
}

pub async fn read(w: &World, token: &str, id: &str) -> Value {
    show(w, token, id).await.expect(200).data().clone()
}

pub fn id_of(domain: &Value) -> String {
    domain["id"].as_str().unwrap().to_owned()
}

/// Adds a domain, publishes the proof and lets the worker set it up.
pub async fn active(w: &World, token: &str, name: &str) -> String {
    let domain = add(w, token, name).await.expect(201).data().clone();
    w.internet.publish(&domain["records"][0]);
    w.provision().await;
    let id = id_of(&domain);
    assert_eq!(read(w, token, &id).await["status"], "active");
    id
}

/// A world with a mail node and a signed-in customer administrator.
pub async fn world() -> (World, Uuid, String) {
    let w = World::new().await;
    w.check_node().await;
    let customer = w.customer(None).await;
    let token = admin_of(&w, customer).await;
    (w, customer, token)
}

/// Status, last error and seconds until the next step.
async fn row(w: &World, id: &str) -> (String, Option<String>, f64) {
    sqlx::query_as(
        "SELECT status, last_error, extract(epoch FROM next_run_at - now())::float8
         FROM mail.domains WHERE id = $1",
    )
    .bind(id.parse::<Uuid>().unwrap())
    .fetch_one(&w.root)
    .await
    .unwrap()
}

fn states(domain: &Value) -> Vec<(String, Value)> {
    let records = domain["records"].as_array().unwrap();
    records
        .iter()
        .map(|r| (r["purpose"].as_str().unwrap().into(), r["state"].clone()))
        .collect()
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_domain_goes_from_claim_to_correct_records() {
    let (w, customer, token) = world().await;
    let domain = add(&w, &token, " Example.COM. ").await.expect(201);
    let domain = domain.data();
    let id = id_of(domain);
    assert_eq!(domain["name"], "example.com");
    assert_eq!(domain["customer"], json!(customer));
    assert_eq!(domain["status"], "pending");
    assert_eq!(domain["dns_ok"], Value::Null);
    let proof = &domain["records"][0];
    assert_eq!(domain["records"].as_array().unwrap().len(), 1);
    assert_eq!(proof["purpose"], "ownership");
    assert_eq!(proof["type"], "TXT");
    assert_eq!(proof["name"], "_mail-verify.example.com");
    let value = proof["value"].as_str().unwrap();
    assert!(value.starts_with("mail-verify=") && value.len() > 50);
    let since_added = |field: &str| {
        let parse = |name: &str| {
            let text = domain[name].as_str().unwrap();
            time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339)
                .unwrap()
        };
        parse(field) - parse("created_at")
    };
    assert_eq!(since_added("expires_at"), time::Duration::days(30));

    // Without the proof nothing reaches the mail server.
    w.provision().await;
    let shown = read(&w, &token, &id).await;
    assert_eq!(states(&shown), [("ownership".into(), json!("missing"))]);
    // One resolver is not enough.
    w.internet.publish_at(&[0], proof);
    w.provision_later().await;
    let shown = read(&w, &token, &id).await;
    assert_eq!(shown["status"], "pending");
    assert_eq!(states(&shown), [("ownership".into(), json!("propagating"))]);
    assert!(w.engine.calls.lock().unwrap().is_empty());

    w.internet.publish_at(&[1], proof);
    w.provision_later().await;
    let shown = read(&w, &token, &id).await;
    assert_eq!(shown["status"], "active");
    assert_eq!(shown["dns_ok"], false);
    assert_eq!(shown["sending_since"], Value::Null);
    assert_eq!(shown["expires_at"], Value::Null);
    assert!(shown["verified_at"].is_string());
    assert_eq!(w.engine.has("example.com"), Some(true));
    let missing = |purpose: &str| (purpose.to_owned(), json!("missing"));
    assert_eq!(
        states(&shown),
        ["mx", "spf", "dkim", "dkim", "dmarc"].map(missing)
    );
    let record = |n: usize, field: &str| shown["records"][n][field].clone();
    assert_eq!(record(0, "type"), "MX");
    assert_eq!(record(0, "value"), "10 mx.platform.test");
    assert_eq!(record(1, "value"), "v=spf1 mx ~all");
    assert_eq!(record(4, "name"), "_dmarc.example.com");
    assert_eq!(record(4, "value"), "v=DMARC1; p=none");

    for record in shown["records"].as_array().unwrap() {
        w.internet.publish(record);
    }
    act(&w, &token, &id, "check").await.expect(202);
    w.provision().await;
    let shown = read(&w, &token, &id).await;
    assert_eq!(shown["dns_ok"], true);
    assert!(shown["sending_since"].is_string());
    assert!(states(&shown).iter().all(|(_, state)| state == "verified"));
    // From now on once a day.
    assert!(row(&w, &id).await.2 > 80_000.0);
    let uuid = id.parse().unwrap();
    for action in ["domain.added", "domain.verified"] {
        assert!(w.audited(action, uuid).await, "{action}");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_failed_lookup_changes_no_result() {
    let (w, _, token) = world().await;
    let id = active(&w, &token, "example.com").await;
    for record in read(&w, &token, &id).await["records"].as_array().unwrap() {
        w.internet.publish(record);
    }
    w.provision_later().await;
    let before = read(&w, &token, &id).await;
    assert_eq!(before["dns_ok"], true);

    w.internet.down([true, true]);
    w.provision_later().await;
    let during = read(&w, &token, &id).await;
    assert_eq!(during["dns_ok"], true);
    assert_eq!(states(&during), states(&before));
    let since = during["records"][0]["failing_since"].clone();
    assert!(since.is_string());
    assert_eq!(
        during["records"][0]["checked_at"],
        before["records"][0]["checked_at"]
    );
    w.provision_later().await;
    let later = read(&w, &token, &id).await;
    assert_eq!(later["records"][0]["failing_since"], since);

    w.internet.down([false, false]);
    w.provision_later().await;
    let after = read(&w, &token, &id).await;
    assert_eq!(after["records"][0]["failing_since"], Value::Null);

    // Never looked up successfully: then the failure is all there is to say.
    w.internet.down([false, true]);
    let new = add(&w, &token, "example.org").await.expect(201);
    w.internet.publish(&new.data()["records"][0]);
    w.provision().await;
    let new = read(&w, &token, &id_of(new.data())).await;
    assert_eq!(new["status"], "pending");
    assert_eq!(
        states(&new),
        [("ownership".into(), json!("provider_failure"))]
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn invalid_and_reserved_names_are_refused() {
    let (w, _, token) = world().await;
    for name in [
        "",
        "example",
        "192.0.2.1",
        "a_b.example",
        "platform.test",
        "x.PLATFORM.test.",
    ] {
        let reply = add(&w, &token, name).await.expect(422);
        assert!(reply.body["error"]["fields"]["name"].is_string(), "{name}");
    }
    add(&w, &token, "example.com").await.expect(201);
    add(&w, &token, "EXAMPLE.com.").await.expect(409);
    // The platform has to say for whom.
    let reply = add(&w, &platform(&w).await, "example.net")
        .await
        .expect(422);
    assert!(reply.body["error"]["fields"]["customer"].is_string());
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_customer_has_a_limited_number_of_open_claims() {
    let (w, customer, token) = world().await;
    sqlx::query(
        "INSERT INTO mail.domains (id, customer_id, name)
         SELECT gen_random_uuid(), $1, 'd' || n || '.example' FROM generate_series(1, 49) n",
    )
    .bind(customer)
    .execute(&w.root)
    .await
    .unwrap();
    // Two at the same moment: only one fits.
    let replies = tokio::join!(
        add(&w, &token, "one.example"),
        add(&w, &token, "two.example")
    );
    let mut codes = [replies.0.status.as_u16(), replies.1.status.as_u16()];
    codes.sort_unstable();
    assert_eq!(codes, [201, 409]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_first_proof_wins_and_an_unproven_claim_blocks_nobody() {
    let (w, _, squatter) = world().await;
    let owner = admin_of(&w, w.customer(None).await).await;
    let claim = add(&w, &squatter, "example.com").await.expect(201);
    let claim = claim.data();
    let owned = add(&w, &owner, "example.com").await.expect(201);
    let owned = owned.data();
    assert_ne!(claim["records"][0]["value"], owned["records"][0]["value"]);
    assert_eq!(owned["name_taken"], false);

    // The value of one customer proves nothing for another.
    w.internet.publish(&owned["records"][0]);
    w.provision().await;
    let (claim, owned) = (id_of(claim), id_of(owned));
    assert_eq!(read(&w, &owner, &owned).await["status"], "active");
    let shown = read(&w, &squatter, &claim).await;
    assert_eq!(shown["status"], "pending");
    assert_eq!(shown["name_taken"], false);
    assert_eq!(states(&shown), [("ownership".into(), json!("incorrect"))]);

    // Who proves it later is told, and nothing else changes.
    w.internet.publish(&shown["records"][0]);
    w.provision_later().await;
    let shown = read(&w, &squatter, &claim).await;
    assert_eq!(shown["status"], "pending");
    assert_eq!(shown["name_taken"], true);
    assert_eq!(read(&w, &owner, &owned).await["status"], "active");

    // Once the first one is gone, the second gets it.
    delete(&w, &owner, &owned).await.expect(204);
    w.provision_later().await;
    w.provision_later().await;
    show(&w, &owner, &owned).await.expect(404);
    let shown = read(&w, &squatter, &claim).await;
    assert_eq!(shown["status"], "active");
    assert_eq!(shown["name_taken"], false);
}

#[tokio::test]
#[ignore = "needs services"]
async fn of_two_proofs_at_the_same_moment_one_counts() {
    let (w, _, first) = world().await;
    let second = admin_of(&w, w.customer(None).await).await;
    let mut ids = Vec::new();
    for token in [&first, &second] {
        let domain = add(&w, token, "example.com").await.expect(201);
        w.internet.publish(&domain.data()["records"][0]);
        ids.push(id_of(domain.data()));
    }
    let (a, b) = (w.worker(), w.worker());
    let (a, b) = tokio::join!(a.run_once(), b.run_once());
    assert!(a.unwrap() && b.unwrap());
    w.provision().await;
    let mut shown = [
        read(&w, &first, &ids[0]).await,
        read(&w, &second, &ids[1]).await,
    ];
    shown.sort_by_key(|domain| domain["status"].to_string());
    assert_eq!(shown[0]["status"], "active");
    assert_eq!(shown[1]["status"], "pending");
    assert_eq!(shown[1]["name_taken"], true);
    let created = |call: &&String| call.starts_with("create");
    assert_eq!(
        w.engine
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(created)
            .count(),
        1
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_claim_ends_after_thirty_days_and_can_be_made_again() {
    let (w, _, token) = world().await;
    let domain = add(&w, &token, "example.com").await.expect(201);
    let (id, first) = (id_of(domain.data()), domain.data()["records"][0].clone());
    w.sql("UPDATE mail.domains SET created_at = now() - interval '29 days 23 hours'")
        .await;
    w.provision_later().await;
    show(&w, &token, &id).await.expect(200);
    w.sql("UPDATE mail.domains SET created_at = now() - interval '30 days 1 minute'")
        .await;
    // Unless the clock may be wrong.
    w.clock_jumps().await;
    w.provision_later().await;
    show(&w, &token, &id).await.expect(200);
    w.look_at_clock().await;
    w.waiting_is_over().await;
    // Too late, even with the proof.
    w.internet.publish(&first);
    w.provision_later().await;
    show(&w, &token, &id).await.expect(404);
    assert!(w.audited("domain.claim_expired", id.parse().unwrap()).await);
    let again = add(&w, &token, "example.com").await.expect(201);
    assert_ne!(again.data()["records"][0]["value"], first["value"]);
    // The published value is that of the old claim.
    w.provision().await;
    let shown = read(&w, &token, &id_of(again.data())).await;
    assert_eq!(shown["status"], "pending");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_claim_is_deleted_at_once_and_an_active_domain_by_the_worker() {
    let (w, _, token) = world().await;
    let claim = add(&w, &token, "example.org").await.expect(201);
    delete(&w, &token, &id_of(claim.data())).await.expect(204);
    show(&w, &token, &id_of(claim.data())).await.expect(404);
    delete(&w, &token, &id_of(claim.data())).await.expect(404);

    let id = active(&w, &token, "example.com").await;
    *w.engine.in_use.lock().unwrap() = true;
    delete(&w, &token, &id).await.expect(204);
    w.provision().await;
    // Still there while it has mailboxes, and it says why to the platform only.
    assert_eq!(row(&w, &id).await.0, "deleting");
    let boss = platform(&w).await;
    let error = read(&w, &boss, &id).await["last_error"].clone();
    assert!(error.is_string());
    assert_eq!(read(&w, &token, &id).await["last_error"], Value::Null);
    assert_eq!(read(&w, &token, &id).await["status"], "deleting");
    add(&w, &token, "example.com").await.expect(409);
    let key = json!({"token": TOKEN});
    cloudflare(&w, &boss, &id, "preview", key).await.expect(409);

    *w.engine.in_use.lock().unwrap() = false;
    w.provision_later().await;
    show(&w, &token, &id).await.expect(404);
    assert_eq!(w.engine.has("example.com"), None);
    let uuid = id.parse().unwrap();
    for action in ["domain.deletion_requested", "domain.deleted"] {
        assert!(w.audited(action, uuid).await, "{action}");
    }
    let left = "SELECT count(*) FROM mail.domain_dns_records WHERE domain_id = $1";
    assert_eq!(w.count(left, uuid).await, 0);
    add(&w, &token, "example.com").await.expect(201);
}

#[tokio::test]
#[ignore = "needs services"]
async fn deletion_leaves_the_domain_of_someone_else_alone() {
    let (w, _, token) = world().await;
    let id = active(&w, &token, "example.com").await;
    let stranger = Some(Uuid::now_v7());
    w.engine
        .domains
        .lock()
        .unwrap()
        .get_mut("example.com")
        .unwrap()
        .owner_ref = stranger;
    delete(&w, &token, &id).await.expect(204);
    w.provision().await;
    show(&w, &token, &id).await.expect(404);
    assert_eq!(w.engine.has("example.com"), Some(true));
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_worker_that_dies_is_replaced_at_every_step() {
    let (w, _, token) = world().await;
    let domain = add(&w, &token, "example.com").await.expect(201);
    let id = id_of(domain.data());
    w.internet.publish(&domain.data()["records"][0]);
    assert!(w.worker().run_once().await.unwrap());
    assert_eq!(row(&w, &id).await.0, "verified");

    // The mail server creates the domain, but the worker dies before the answer.
    let die = async || {
        *w.engine.hangs.lock().unwrap() = true;
        let worker = w.worker();
        let step = tokio::time::timeout(Duration::from_millis(500), worker.run_once());
        assert!(step.await.is_err());
        *w.engine.hangs.lock().unwrap() = false;
        // Until its lease ends nobody else touches the domain.
        assert!(!w.worker().run_once().await.unwrap());
        w.sql("UPDATE mail.domains SET leased_until = now() - interval '1 second'")
            .await;
        w.provision().await;
    };
    die().await;
    assert_eq!(w.engine.has("example.com"), Some(true));
    assert_eq!(row(&w, &id).await.0, "active");
    assert_eq!(
        read(&w, &token, &id).await["records"]
            .as_array()
            .unwrap()
            .len(),
        5
    );

    delete(&w, &token, &id).await.expect(204);
    die().await;
    assert_eq!(row(&w, &id).await.0, "deleted");
    assert_eq!(w.engine.has("example.com"), None);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_lost_answer_does_not_leave_a_suspension_undone() {
    let (w, _, token) = world().await;
    let boss = platform(&w).await;
    let id = active(&w, &token, "example.com").await;
    // The server switches, but the worker never hears of it. Before the next
    // attempt the decision is reversed.
    for (first, then, enabled) in [("suspend", "restore", true), ("restore", "suspend", false)] {
        act(&w, &boss, &id, "suspend").await.expect(200);
        if first == "restore" {
            w.provision().await;
        }
        act(&w, &boss, &id, first).await.expect(200);
        *w.engine.hangs.lock().unwrap() = true;
        let worker = w.worker();
        let step = tokio::time::timeout(Duration::from_millis(500), worker.run_once());
        assert!(step.await.is_err());
        *w.engine.hangs.lock().unwrap() = false;
        assert_eq!(w.engine.has("example.com"), Some(!enabled));
        act(&w, &boss, &id, then).await.expect(200);
        w.provision_later().await;
        assert_eq!(
            w.engine.has("example.com"),
            Some(enabled),
            "{first}, {then}"
        );
    }
}

/// The mail server may act on the old state after a call without an answer. Until it
/// was made to read everything again, nothing counts as done.
#[tokio::test]
#[ignore = "needs services"]
async fn nothing_counts_before_the_server_forgets_the_old_state() {
    let (w, _, token) = world().await;
    let boss = platform(&w).await;
    let id = active(&w, &token, "example.com").await;
    let refreshes = || {
        let calls = w.engine.calls.lock().unwrap();
        calls.iter().filter(|call| *call == "refresh").count()
    };
    let state = async || -> (String, Option<bool>, bool) {
        sqlx::query_as("SELECT status, engine_enabled, unconfirmed FROM mail.domains")
            .fetch_one(&w.root)
            .await
            .unwrap()
    };
    let again = async || {
        w.sql("UPDATE mail.domains SET next_run_at = now(), leased_until = NULL")
            .await;
        assert!(w.worker().run_once().await.unwrap());
    };
    let cut_off = async || {
        *w.engine.hangs.lock().unwrap() = true;
        let worker = w.worker();
        let step = tokio::time::timeout(Duration::from_millis(500), worker.run_once());
        assert!(step.await.is_err());
        *w.engine.hangs.lock().unwrap() = false;
    };
    assert_eq!(refreshes(), 0);
    assert_eq!(state().await, ("active".into(), Some(true), false));

    act(&w, &boss, &id, "suspend").await.expect(200);
    cut_off().await;
    assert_eq!(w.engine.has("example.com"), Some(false));
    // Whatever the reason: the mark stays.
    for error in [
        MailError::Unavailable("lost".into()),
        MailError::Forbidden("sysActionCreate".into()),
        MailError::Unauthorized,
    ] {
        *w.engine.cannot_refresh.lock().unwrap() = Some(error.clone());
        again().await;
        assert_eq!(state().await, ("active".into(), None, true), "{error}");
    }
    *w.engine.cannot_refresh.lock().unwrap() = None;
    again().await;
    assert_eq!(state().await, ("active".into(), Some(false), false));
    assert!(!*w.engine.stale.lock().unwrap());
    let before = refreshes();

    // Without a lost answer never.
    act(&w, &boss, &id, "restore").await.expect(200);
    w.provision().await;
    assert_eq!(state().await, ("active".into(), Some(true), false));
    // Nor if the server could not be reached at all.
    act(&w, &boss, &id, "suspend").await.expect(200);
    *w.engine.fails.lock().unwrap() = Some(MailError::Unreached("refused".into()));
    again().await;
    assert_eq!(state().await, ("active".into(), None, false));
    assert_eq!(row(&w, &id).await.1.as_deref(), Some("unavailable"));
    *w.engine.fails.lock().unwrap() = None;
    again().await;
    assert_eq!(refreshes(), before);
    act(&w, &boss, &id, "restore").await.expect(200);
    again().await;

    delete(&w, &token, &id).await.expect(204);
    cut_off().await;
    assert_eq!(w.engine.has("example.com"), None);
    *w.engine.cannot_refresh.lock().unwrap() = Some(MailError::Unauthorized);
    again().await;
    let (status, _, unconfirmed) = state().await;
    assert_eq!((status.as_str(), unconfirmed), ("deleting", true));
    *w.engine.cannot_refresh.lock().unwrap() = None;
    again().await;
    let (status, _, unconfirmed) = state().await;
    assert_eq!((status.as_str(), unconfirmed), ("deleted", false));
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_domain_being_deleted_can_be_suspended() {
    let (w, _, token) = world().await;
    let boss = platform(&w).await;
    let id = active(&w, &token, "example.com").await;
    *w.engine.in_use.lock().unwrap() = true;
    delete(&w, &token, &id).await.expect(204);
    w.provision().await;
    assert_eq!(w.engine.has("example.com"), Some(true));
    let shown = act(&w, &boss, &id, "suspend").await.expect(200);
    assert_eq!(shown.data()["status"], "deleting");
    assert_eq!(shown.data()["suspension_reason"], "abuse");
    w.provision().await;
    assert_eq!(w.engine.has("example.com"), Some(false));
    act(&w, &token, &id, "restore").await.expect(403);
    act(&w, &boss, &id, "restore").await.expect(200);
    w.provision().await;
    assert_eq!(w.engine.has("example.com"), Some(true));

    // Suspended and deleted before the worker came to it.
    act(&w, &boss, &id, "suspend").await.expect(200);
    delete(&w, &boss, &id).await.expect(204);
    w.provision().await;
    assert_eq!(w.engine.has("example.com"), Some(false));
}

#[tokio::test]
#[ignore = "needs services"]
async fn suspensions_do_not_wait_behind_slow_claims() {
    let (w, customer, token) = world().await;
    let boss = platform(&w).await;
    let id = active(&w, &token, "example.com").await;
    let other = active(&w, &token, "example.org").await;
    sqlx::query(
        "INSERT INTO mail.domains (id, customer_id, name, next_run_at)
         SELECT gen_random_uuid(), $1, 'd' || n || '.example', now() - interval '1 hour'
         FROM generate_series(1, 200) n",
    )
    .bind(customer)
    .execute(&w.root)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO mail.domain_dns_records (domain_id, customer_id, purpose, name, value)
         SELECT id, customer_id, 'ownership', '_mail-verify.' || name, 'x=y'
         FROM mail.domains WHERE status = 'pending'",
    )
    .execute(&w.root)
    .await
    .unwrap();
    w.internet.zones.lock().unwrap().slow = Duration::from_secs(2);
    let running = tokio::spawn(work(
        vec![Workers {
            domains: w.worker(),
            mailboxes: w.mailbox_worker(),
            absences: w.absence_worker(),
            name: "node01".into(),
        }],
        Duration::from_millis(50),
    ));
    tokio::time::sleep(Duration::from_millis(300)).await;
    act(&w, &boss, &id, "suspend").await.expect(200);
    delete(&w, &token, &other).await.expect(204);
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(w.engine.has("example.com"), Some(false));
    assert_eq!(w.engine.has("example.org"), None);
    running.abort();
}

#[tokio::test]
#[ignore = "needs services"]
async fn changes_on_the_mail_server_go_before_lookups() {
    let (w, _, token) = world().await;
    let boss = platform(&w).await;
    let id = active(&w, &token, "example.com").await;
    active(&w, &token, "example.org").await;
    act(&w, &boss, &id, "suspend").await.expect(200);
    w.sql("UPDATE mail.domains SET next_run_at = now() - interval '1 hour' WHERE name = 'example.org'")
        .await;
    assert!(w.worker().run_once().await.unwrap());
    assert_eq!(w.engine.has("example.com"), Some(false));
}

#[tokio::test]
#[ignore = "needs services"]
async fn cloudflare_keeps_an_alias_to_a_right_record() {
    let (w, _, token) = world().await;
    let id = active(&w, &token, ZONE).await;
    let alias = json!({"id": "a1", "type": "CNAME", "name": format!("_dmarc.{ZONE}"),
                       "content": "dmarc.other.example"});
    w.internet.zones.lock().unwrap().cloudflare = vec![alias];
    let key = json!({"token": TOKEN});
    let dmarc = async || {
        let plan = cloudflare(&w, &token, &id, "preview", key.clone())
            .await
            .expect(200);
        planned(plan.data())
            .last()
            .map(|(_, action)| action.to_string())
    };
    assert_eq!(dmarc().await.as_deref(), Some("conflict"));
    // Public DNS follows the alias.
    let mut record = read(&w, &token, &id).await["records"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    record["value"] = json!("v=DMARC1; p=reject");
    w.internet.publish(&record);
    w.provision_later().await;
    assert_eq!(dmarc().await.as_deref(), Some("keep"));
}

#[tokio::test]
#[ignore = "needs services"]
async fn dns_that_stays_broken_is_no_longer_ok() {
    let (w, _, token) = world().await;
    let id = active(&w, &token, "example.com").await;
    for record in read(&w, &token, &id).await["records"].as_array().unwrap() {
        w.internet.publish(record);
    }
    w.provision_later().await;
    w.internet.down([true, true]);
    w.provision_later().await;
    for (since, ok) in [("23 hours", true), ("25 hours", false)] {
        sqlx::query(
            "UPDATE mail.domain_dns_records SET failing_since = now() - $1::text::interval",
        )
        .bind(since)
        .execute(&w.root)
        .await
        .unwrap();
        assert_eq!(read(&w, &token, &id).await["dns_ok"], ok, "{since}");
        let list = w.get("/api/v1/domains").token(&token).send().await;
        assert_eq!(list.expect(200).data()[0]["dns_ok"], ok, "{since}");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_proof_of_a_taken_name_counts_as_long_as_it_is_there() {
    let (w, _, first) = world().await;
    active(&w, &first, "example.com").await;
    let second = admin_of(&w, w.customer(None).await).await;
    let claim = add(&w, &second, "example.com").await.expect(201);
    let id = id_of(claim.data());
    w.internet.publish(&claim.data()["records"][0]);
    w.provision().await;
    w.sql("UPDATE mail.domains SET created_at = now() - interval '40 days' WHERE name_taken")
        .await;
    w.provision_later().await;
    let shown = read(&w, &second, &id).await;
    assert_eq!(shown["name_taken"], true);
    assert_eq!(shown["expires_at"], Value::Null);
    // A failed lookup says nothing.
    w.internet.down([true, true]);
    w.provision_later().await;
    assert_eq!(read(&w, &second, &id).await["name_taken"], true);
    w.internet.down([false, false]);
    w.sql("UPDATE mail.domains SET created_at = now() WHERE name_taken")
        .await;
    w.internet.zones.lock().unwrap().seen = Default::default();
    w.provision_later().await;
    assert_eq!(read(&w, &second, &id).await["name_taken"], false);
}

#[tokio::test]
#[ignore = "needs services"]
async fn queries_alone_separate_tenants() {
    let w = World::new().await;
    let t = w.tree().await;
    w.check_node().await;
    let owner = w.sign_in(&t.customer_admin).await;
    let id = active(&w, &owner, "example.com").await;
    w.sql(
        "DO $$ DECLARE t regclass; BEGIN
           FOREACH t IN ARRAY ARRAY['mail.domains', 'mail.domain_dns_records',
               'customer.customers', 'reseller.resellers']::regclass[] LOOP
             EXECUTE format('ALTER TABLE %s DISABLE ROW LEVEL SECURITY', t);
           END LOOP; END $$",
    )
    .await;
    for user in [
        &t.sibling_admin,
        &t.sibling_customer_admin,
        &t.master_customer_admin,
    ] {
        let token = w.sign_in(user).await;
        show(&w, &token, &id).await.expect(404);
        delete(&w, &token, &id).await.expect(404);
        for action in ["check", "suspend", "restore"] {
            act(&w, &token, &id, action).await.expect(404);
        }
        let key = json!({"token": TOKEN, "fingerprint": "x"});
        for step in ["preview", "apply"] {
            cloudflare(&w, &token, &id, step, key.clone())
                .await
                .expect(404);
        }
        let list = w.get("/api/v1/domains").token(&token).send().await;
        assert_eq!(list.expect(200).data(), &json!([]));
        let path = format!("/api/v1/domains?customer={}", t.customer);
        w.get(&path).token(&token).send().await.expect(404);
        let body = json!({"customer": t.customer, "name": "example.org"});
        w.post("/api/v1/domains", body)
            .token(&token)
            .send()
            .await
            .expect(404);
    }
    assert_eq!(read(&w, &owner, &id).await["status"], "active");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_failing_mail_server_is_tried_again_ever_less_often() {
    let (w, _, token) = world().await;
    let domain = add(&w, &token, "example.com").await.expect(201);
    let id = id_of(domain.data());
    w.internet.publish(&domain.data()["records"][0]);
    *w.engine.fails.lock().unwrap() = Some(MailError::Unavailable("10.9.8.7".into()));
    w.provision().await;
    let boss = platform(&w).await;
    for wait in [10.0, 20.0, 40.0] {
        let (status, error, next) = row(&w, &id).await;
        assert_eq!(status, "verified");
        assert_eq!(error.as_deref(), Some("unavailable"));
        assert!((wait - 5.0..=wait).contains(&next), "{next} for {wait}");
        w.provision_later().await;
    }
    let shown = read(&w, &boss, &id).await;
    assert_eq!(shown["last_error"], "unavailable");
    assert!(shown["mail_node"].is_string());
    let shown = read(&w, &token, &id).await;
    assert_eq!(shown["last_error"], Value::Null);
    assert_eq!(shown["mail_node"], Value::Null);

    // Back, but its keys take a while.
    *w.engine.fails.lock().unwrap() = None;
    *w.engine.keys.lock().unwrap() = Some(1);
    w.provision_later().await;
    let (status, error, _) = row(&w, &id).await;
    assert_eq!(
        (status.as_str(), error.as_deref()),
        ("verified", Some("keys_missing"))
    );
    *w.engine.keys.lock().unwrap() = None;
    w.provision_later().await;
    let (status, error, _) = row(&w, &id).await;
    assert_eq!((status.as_str(), error), ("active", None));
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_request_during_the_work_is_not_lost() {
    let (w, _, token) = world().await;
    let id = active(&w, &token, "example.com").await;
    w.sql("UPDATE mail.domains SET next_run_at = now()").await;
    w.internet.zones.lock().unwrap().slow = Duration::from_millis(400);
    let worker = w.worker();
    let step = tokio::spawn(async move { worker.run_once().await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    act(&w, &token, &id, "check").await.expect(202);
    assert!(!step.is_finished());
    step.await.unwrap().unwrap();
    assert!(row(&w, &id).await.2 <= 0.0, "the request was overwritten");
    w.internet.zones.lock().unwrap().slow = Duration::ZERO;
    w.provision().await;
    assert!(row(&w, &id).await.2 > 0.0);

    // Nobody else works on a domain while a worker holds it.
    w.sql("UPDATE mail.domains SET leased_until = now() + interval '1 minute'")
        .await;
    act(&w, &token, &id, "suspend").await.expect(403);
    act(&w, &platform(&w).await, &id, "suspend")
        .await
        .expect(200);
    w.provision().await;
    assert_eq!(w.engine.has("example.com"), Some(true));
    w.sql("UPDATE mail.domains SET leased_until = NULL").await;
    w.provision().await;
    assert_eq!(w.engine.has("example.com"), Some(false));
}

#[tokio::test]
#[ignore = "needs services"]
async fn suspension_follows_who_stands_higher() {
    let w = World::new().await;
    w.check_node().await;
    let t = w.tree().await;
    let customer = w.sign_in(&t.customer_admin).await;
    let reseller = w.sign_in(&t.reseller_admin).await;
    let master = w.sign_in(&t.master_admin).await;
    let boss = platform(&w).await;

    let claim = add(&w, &customer, "example.org").await.expect(201);
    act(&w, &reseller, &id_of(claim.data()), "suspend")
        .await
        .expect(409);

    let id = active(&w, &customer, "example.com").await;
    act(&w, &customer, &id, "suspend").await.expect(403);
    let shown = act(&w, &reseller, &id, "suspend").await.expect(200);
    assert_eq!(shown.data()["status"], "suspended");
    assert_eq!(shown.data()["suspension_reason"], "abuse");
    w.provision().await;
    assert_eq!(w.engine.has("example.com"), Some(false));
    // Deleting and adding it again would be a way around.
    act(&w, &customer, &id, "restore").await.expect(403);
    delete(&w, &customer, &id).await.expect(403);

    act(&w, &boss, &id, "suspend").await.expect(200);
    for token in [&reseller, &master] {
        for action in ["suspend", "restore"] {
            act(&w, token, &id, action).await.expect(403);
        }
        delete(&w, token, &id).await.expect(403);
    }
    let shown = act(&w, &boss, &id, "restore").await.expect(200);
    assert_eq!(shown.data()["status"], "active");
    assert_eq!(shown.data()["suspension_reason"], Value::Null);
    w.provision().await;
    assert_eq!(w.engine.has("example.com"), Some(true));

    act(&w, &reseller, &id, "suspend").await.expect(200);
    act(&w, &master, &id, "restore").await.expect(200);
    act(&w, &reseller, &id, "suspend").await.expect(200);
    delete(&w, &reseller, &id).await.expect(204);
    w.provision().await;
    assert_eq!(w.engine.has("example.com"), None);
    for action in ["domain.suspended", "domain.restored"] {
        assert!(w.audited(action, id.parse().unwrap()).await, "{action}");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_suspension_before_the_setup_takes_effect_after_it() {
    let (w, _, token) = world().await;
    let domain = add(&w, &token, "example.com").await.expect(201);
    let id = id_of(domain.data());
    w.internet.publish(&domain.data()["records"][0]);
    w.worker().run_once().await.unwrap();
    assert_eq!(read(&w, &token, &id).await["status"], "verified");
    act(&w, &platform(&w).await, &id, "suspend")
        .await
        .expect(200);
    w.provision().await;
    assert_eq!(read(&w, &token, &id).await["status"], "suspended");
    assert_eq!(w.engine.has("example.com"), Some(false));
}

#[tokio::test]
#[ignore = "needs services"]
async fn nothing_new_is_set_up_for_a_suspended_customer() {
    let (w, customer, token) = world().await;
    let boss = platform(&w).await;
    let domain = add(&w, &token, "example.com").await.expect(201);
    w.internet.publish(&domain.data()["records"][0]);
    let path = format!("/api/v1/customers/{customer}/suspend");
    let body = json!({"reason": "abuse"});
    w.post(&path, body).token(&boss).send().await.expect(200);
    w.provision_later().await;
    let id = id_of(domain.data());
    assert_eq!(read(&w, &boss, &id).await["status"], "pending");
    assert!(w.engine.calls.lock().unwrap().is_empty());
    let body = json!({"customer": customer, "name": "example.org"});
    w.post("/api/v1/domains", body)
        .token(&boss)
        .send()
        .await
        .expect(409);
}

#[tokio::test]
#[ignore = "needs services"]
async fn domains_move_with_their_customer() {
    let w = World::new().await;
    w.check_node().await;
    let t = w.tree().await;
    let customer = w.sign_in(&t.customer_admin).await;
    let old = w.sign_in(&t.reseller_admin).await;
    let new = w.sign_in(&t.sibling_admin).await;
    let id = active(&w, &customer, "example.com").await;
    let listed = async |token: &str| {
        let reply = w.get("/api/v1/domains").token(token).send().await;
        reply.expect(200).data().as_array().unwrap().len()
    };
    assert_eq!((listed(&old).await, listed(&new).await), (1, 0));
    let path = format!("/api/v1/customers/{}/move", t.customer);
    let body = json!({"reseller": t.sibling});
    let boss = platform(&w).await;
    w.post(&path, body).token(&boss).send().await.expect(200);
    assert_eq!((listed(&old).await, listed(&new).await), (0, 1));
    show(&w, &old, &id).await.expect(404);
    act(&w, &old, &id, "suspend").await.expect(404);
    act(&w, &new, &id, "suspend").await.expect(200);
}

#[tokio::test]
#[ignore = "needs services"]
async fn lists_are_filtered_and_paged() {
    let (w, customer, token) = world().await;
    for n in 0..5 {
        add(&w, &token, &format!("d{n}.example")).await.expect(201);
    }
    active(&w, &token, "shop.example").await;
    let boss = platform(&w).await;
    let names = async |token: &str, query: &str| {
        let path = format!("/api/v1/domains?{query}");
        let reply = w.get(&path).token(token).send().await.expect(200);
        let names: Vec<String> = reply
            .data()
            .as_array()
            .unwrap()
            .iter()
            .map(|domain| domain["name"].as_str().unwrap().into())
            .collect();
        (names, reply.body["page"]["next_cursor"].clone())
    };
    let by_customer = format!("customer={customer}");
    for (token, extra) in [(&token, ""), (&boss, ""), (&boss, by_customer.as_str())] {
        let mut all = Vec::new();
        let mut query = format!("limit=4&{extra}");
        loop {
            let (page, next) = names(token, &query).await;
            all.extend(page);
            let Some(next) = next.as_str() else { break };
            query = format!("limit=4&cursor={next}&{extra}");
        }
        let expected = ["shop", "d4", "d3", "d2", "d1", "d0"].map(|d| format!("{d}.example"));
        assert_eq!(all, expected);
        assert_eq!(
            names(token, &format!("status=active&{extra}")).await.0,
            ["shop.example"]
        );
        assert_eq!(
            names(token, &format!("search=SHO&{extra}")).await.0,
            ["shop.example"]
        );
        assert_eq!(
            names(token, &format!("status=pending&{extra}"))
                .await
                .0
                .len(),
            5
        );
        // Not a pattern.
        assert!(
            names(token, &format!("search=%25&{extra}"))
                .await
                .0
                .is_empty()
        );
    }
    // Domains of a customer that is closed stay, but can get no new addresses.
    let mine = format!("customer_active=true&{by_customer}");
    for query in ["customer_active=true", &mine] {
        assert_eq!(names(&boss, query).await.0.len(), 6);
    }
    w.post(&format!("/api/v1/customers/{customer}/close"), json!({}))
        .token(&boss)
        .send()
        .await
        .expect(200);
    for query in ["customer_active=true", &mine] {
        assert!(names(&boss, query).await.0.is_empty(), "{query}");
    }
    assert_eq!(names(&boss, "customer_active=false").await.0.len(), 6);
}

async fn cloudflare(w: &World, token: &str, id: &str, step: &str, body: Value) -> Reply {
    let path = format!("/api/v1/domains/{id}/cloudflare/{step}");
    w.post(&path, body).token(token).send().await
}

fn planned(plan: &Value) -> Vec<(&str, &str)> {
    let changes = plan["changes"].as_array().unwrap();
    changes
        .iter()
        .map(|c| {
            (
                c["purpose"].as_str().unwrap(),
                c["action"].as_str().unwrap(),
            )
        })
        .collect()
}

#[tokio::test]
#[ignore = "needs services"]
async fn cloudflare_gets_the_records_and_keeps_what_is_there() {
    let (w, _, token) = world().await;
    let old_mx = json!({"id": "m1", "type": "MX", "name": ZONE, "content": "mx.old.example",
                        "priority": 5});
    let old_spf = json!({"id": "s1", "type": "TXT", "name": ZONE,
                         "content": "\"v=spf1 include:other.example -all\""});
    let site = json!({"id": "t1", "type": "TXT", "name": ZONE, "content": "\"site-check=1\""});
    w.internet.zones.lock().unwrap().cloudflare = vec![old_mx.clone(), old_spf, site.clone()];
    let domain = add(&w, &token, ZONE).await.expect(201);
    let id = id_of(domain.data());

    let key = json!({"token": TOKEN});
    let plan = cloudflare(&w, &token, &id, "preview", key.clone())
        .await
        .expect(200);
    assert_eq!(plan.data()["zone"], ZONE);
    assert_eq!(planned(plan.data()), [("ownership", "add")]);
    assert_eq!(w.internet.zones.lock().unwrap().cloudflare.len(), 3);
    let apply = async |plan: &Value, replace: Value| {
        let body = json!({"token": TOKEN, "fingerprint": plan["fingerprint"], "replace": replace});
        cloudflare(&w, &token, &id, "apply", body).await
    };
    let done = apply(plan.data(), json!([])).await.expect(200);
    assert_eq!(planned(done.data()), [("ownership", "keep")]);
    // The worker looks at once.
    w.provision().await;
    assert_eq!(read(&w, &token, &id).await["status"], "active");

    let plan = cloudflare(&w, &token, &id, "preview", key.clone())
        .await
        .expect(200);
    assert_eq!(
        planned(plan.data()),
        [
            ("mx", "conflict"),
            ("spf", "conflict"),
            ("dkim", "add"),
            ("dkim", "add"),
            ("dmarc", "add")
        ]
    );
    assert_eq!(
        plan.data()["changes"][0]["existing"],
        json!(["5 mx.old.example"])
    );
    // Only the confirmed conflict is resolved.
    let done = apply(plan.data(), json!(["spf"])).await.expect(200);
    assert_eq!(
        planned(done.data()),
        [
            ("mx", "conflict"),
            ("spf", "keep"),
            ("dkim", "keep"),
            ("dkim", "keep"),
            ("dmarc", "keep")
        ]
    );
    let records = w.internet.zones.lock().unwrap().cloudflare.clone();
    assert!(records.contains(&old_mx) && records.contains(&site));
    let merged = json!("\"v=spf1 include:other.example mx -all\"");
    assert!(records.iter().any(|record| record["content"] == merged));
    // The old preview no longer counts.
    apply(plan.data(), json!(["mx"]))
        .await
        .expect_error(409, "CONFLICT");
    assert_eq!(w.internet.zones.lock().unwrap().cloudflare, records);
    let done = apply(done.data(), json!(["mx"])).await.expect(200);
    assert!(
        planned(done.data())
            .iter()
            .all(|(_, action)| *action == "keep")
    );
    w.provision().await;
    let shown = read(&w, &token, &id).await;
    assert_eq!(shown["dns_ok"], true, "{shown}");

    let uuid: Uuid = id.parse().unwrap();
    let requested = "SELECT count(*) FROM audit.audit_logs
                     WHERE action = 'domain.cloudflare_requested' AND resource_id = $1";
    assert_eq!(w.count(requested, uuid).await, 4);
    let failed = "SELECT count(*) FROM audit.audit_logs
                  WHERE action = 'domain.cloudflare_failed' AND resource_id = $1";
    assert_eq!(w.count(failed, uuid).await, 1);
    let kept: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM audit.audit_logs t WHERE strpos(t::text, $1) > 0)
             OR EXISTS (SELECT 1 FROM mail.domains t WHERE strpos(t::text, $1) > 0)
             OR EXISTS (SELECT 1 FROM mail.domain_dns_records t WHERE strpos(t::text, $1) > 0)",
    )
    .bind(TOKEN)
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert!(!kept, "the token was stored");
}

#[tokio::test]
#[ignore = "needs services"]
async fn failures_at_cloudflare_are_told_apart() {
    let (w, _, token) = world().await;
    let id = id_of(add(&w, &token, ZONE).await.expect(201).data());
    let other = id_of(
        add(&w, &token, "elsewhere.example")
            .await
            .expect(201)
            .data(),
    );
    let good = json!({"token": TOKEN, "fingerprint": "x"});
    let field = |reply: Reply| {
        let reply = reply.expect(422);
        assert!(reply.body["error"]["fields"]["token"].is_string());
        assert!(!reply.body.to_string().contains(TOKEN));
    };
    for bad in ["", "with space", "line\nbreak", "wrong", &"x".repeat(201)] {
        let body = json!({"token": bad, "fingerprint": "x"});
        for step in ["preview", "apply"] {
            field(cloudflare(&w, &token, &id, step, body.clone()).await);
        }
    }
    field(cloudflare(&w, &token, &other, "preview", good.clone()).await);

    let plan = cloudflare(&w, &token, &id, "preview", good.clone())
        .await
        .expect(200);
    let body = json!({"token": TOKEN, "fingerprint": plan.data()["fingerprint"]});
    let fails = |answer| w.internet.zones.lock().unwrap().fails = answer;
    fails(Some((StatusCode::BAD_GATEWAY, Fails::OnlyChanges)));
    cloudflare(&w, &token, &id, "apply", body.clone())
        .await
        .expect_error(503, "SERVICE_UNAVAILABLE");
    let uuid = id.parse().unwrap();
    assert!(w.audited("domain.cloudflare_requested", uuid).await);
    assert!(w.audited("domain.cloudflare_failed", uuid).await);
    fails(Some((StatusCode::TOO_MANY_REQUESTS, Fails::Always)));
    cloudflare(&w, &token, &id, "preview", good.clone())
        .await
        .expect_error(429, "RATE_LIMITED");
    fails(Some((StatusCode::FORBIDDEN, Fails::OnlyChanges)));
    field(cloudflare(&w, &token, &id, "apply", body.clone()).await);
    fails(None);
    cloudflare(&w, &token, &id, "apply", body).await.expect(200);

    // Between proof and setup there is nothing to publish.
    w.worker().run_once().await.unwrap();
    w.sql("UPDATE mail.domains SET next_run_at = now()").await;
    w.worker().run_once().await.unwrap();
    assert_eq!(row(&w, &id).await.0, "verified");
    let calls = w.internet.zones.lock().unwrap().calls.len();
    cloudflare(&w, &token, &id, "preview", good)
        .await
        .expect_error(409, "CONFLICT");
    assert_eq!(w.internet.zones.lock().unwrap().calls.len(), calls);
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_webmail_learns_the_server_of_each_domain() {
    let (w, _, token) = world().await;
    let known = async || {
        resellermail_nodes::routes(w.auth.db(), true)
            .await
            .unwrap()
            .domains
    };
    add(&w, &token, "example.org").await.expect(201);
    assert_eq!(known().await, []);
    let id = active(&w, &token, "example.com").await;
    assert_eq!(known().await, [("example.com".into(), NODE.into())]);
    // It moved.
    sqlx::query(
        "INSERT INTO infrastructure.mail_nodes (id, name, hostname)
         VALUES (gen_random_uuid(), 'nodeb', 'b.test')",
    )
    .execute(&w.root)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE mail.domains SET mail_node_id =
             (SELECT id FROM infrastructure.mail_nodes WHERE name = 'nodeb')
         WHERE name = 'example.com'",
    )
    .execute(&w.root)
    .await
    .unwrap();
    assert_eq!(known().await, [("example.com".into(), "nodeb".into())]);
    delete(&w, &token, &id).await.expect(204);
    assert_eq!(known().await, []);
}

/// Records for mail programs are only recommended: with or without them the domain is as
/// good as before.
#[tokio::test]
#[ignore = "needs services"]
async fn mail_programs_find_their_servers_by_dns() {
    let (w, _, token) = world().await;
    let id = active(&w, &token, "example.com").await;
    let recommended = async || -> Vec<(String, String, Value)> {
        let domain = read(&w, &token, &id).await;
        let records = domain["recommended"].as_array().unwrap().iter();
        records
            .map(|r| {
                assert_eq!(r["type"], "SRV");
                let text = |field: &str| r[field].as_str().unwrap().to_owned();
                (text("name"), text("value"), r["state"].clone())
            })
            .collect()
    };
    let first = recommended().await;
    let expected = [
        ("_imaps._tcp.example.com", "0 1 993 mx.platform.test"),
        ("_pop3s._tcp.example.com", "0 1 995 mx.platform.test"),
        ("_submissions._tcp.example.com", "0 1 465 mx.platform.test"),
        ("_submission._tcp.example.com", "0 1 587 mx.platform.test"),
    ];
    let shown: Vec<_> = first.iter().map(|(n, v, _)| (&**n, &**v)).collect();
    assert_eq!(shown, expected);

    let domain = read(&w, &token, &id).await;
    for record in domain["records"].as_array().unwrap() {
        w.internet.publish(record);
    }
    w.internet.publish(&domain["recommended"][0]);
    w.internet.publish(
        &json!({"name": "_submission._tcp.example.com", "type": "SRV",
        "value": "0 1 587 elsewhere.test."}),
    );
    w.provision_later().await;
    let states: Vec<Value> = recommended().await.into_iter().map(|(.., s)| s).collect();
    assert_eq!(states, ["verified", "missing", "missing", "incorrect"]);
    let domain = read(&w, &token, &id).await;
    assert_eq!(domain["dns_ok"], true);
    assert_ne!(domain["sending_since"], Value::Null);
    let path = "/api/v1/domains?problems=true";
    let problems = w.get(path).token(&token).send().await.expect(200);
    assert_eq!(problems.data(), &json!([]));

    // After a move the new server is recommended at once, not after the next check.
    w.sql("UPDATE mail.domain_dns_records SET value = '10 new.test' WHERE purpose = 'mx'")
        .await;
    let (_, value, state) = recommended().await.remove(0);
    assert_eq!((&*value, state), ("0 1 993 new.test", Value::Null));

    delete(&w, &token, &id).await.expect(204);
    w.provision_later().await;
    let left = "SELECT count(*) FROM mail.program_dns_records WHERE domain_id = $1";
    assert_eq!(w.count(left, id.parse::<Uuid>().unwrap()).await, 0);
}
