//! One action for many mailboxes: each stands alone, and none of them holds up a block.

use std::time::Duration;

use resellermail_mail_engine::AccountAccess;
use resellermail_mailboxes::Lane;
use resellermail_provisioning_worker::{Workers, work};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    domains::{active, admin_of, id_of, platform},
    mailboxes::{call, create, ready},
    world::{Home, PASSWORD, World},
};

const GIB: i64 = 1024 * 1024 * 1024;

async fn bulk(w: &World, token: &str, body: Value) -> Vec<Value> {
    let reply = call(w, token, "POST", "/mailboxes/bulk", body).await;
    let results = reply.expect(200).data()["results"].clone();
    results.as_array().unwrap().clone()
}

/// `ok`, or the code of the error.
fn outcomes(results: &[Value]) -> Vec<&str> {
    let outcome = |row: &'_ Value| row["ok"] == json!(true) && row.get("error").is_none();
    results
        .iter()
        .map(|row| {
            if outcome(row) {
                "ok"
            } else {
                assert_eq!(row["ok"], false, "{row}");
                assert!(row["error"]["message"].as_str().unwrap().len() > 5, "{row}");
                row["error"]["code"].as_str().unwrap()
            }
        })
        .collect()
}

async fn made(w: &World, token: &str, names: &[&str]) -> Vec<String> {
    let mut ids = Vec::new();
    for name in names {
        let reply = create(w, token, &format!("{name}@example.com")).await;
        ids.push(id_of(reply.expect(202).data()));
    }
    w.provision().await;
    ids
}

async fn entries(w: &World, action: &'static str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM audit.audit_logs WHERE action = $1")
        .bind(action)
        .fetch_one(&w.root)
        .await
        .unwrap()
}

/// So many mailboxes `n0@example.com`, ... on the server, by a file. Without its passwords.
async fn many(w: &World, token: &str, count: usize) -> Vec<String> {
    let rows: String = (0..count).map(|n| format!("n{n}@example.com\n")).collect();
    let csv = json!({"csv": format!("address\n{rows}")});
    let reply = call(w, token, "POST", "/mailboxes/import", csv)
        .await
        .expect(202);
    w.sql("UPDATE mail.mailboxes SET next_run_at = now()").await;
    w.provision().await;
    let made = reply.data()["mailboxes"].as_array().unwrap().clone();
    made.iter().map(id_of).collect()
}

#[tokio::test]
#[ignore = "needs services"]
async fn each_mailbox_stands_alone() {
    let (w, _, token, _) = ready().await;
    let ids = made(&w, &token, &["anna", "ben", "carla", "dora"]).await;
    let [anna, ben, carla, dora] = &ids[..] else {
        panic!("{ids:?}")
    };
    let other = admin_of(&w, w.customer(None).await).await;
    active(&w, &other, "example.org").await;
    let foreign = create(&w, &other, "eve@example.org").await.expect(202);
    let foreign = id_of(foreign.data());
    let boss = platform(&w).await;
    let path = format!("/mailboxes/{ben}/suspend");
    call(&w, &boss, "POST", &path, json!({"reason": "abuse"}))
        .await
        .expect(200);
    call(
        &w,
        &token,
        "DELETE",
        &format!("/mailboxes/{carla}"),
        Value::Null,
    )
    .await
    .expect(202);
    let nobody = Uuid::now_v7().to_string();

    let body = json!({"mailboxes": [dora, foreign, ben, nobody, carla, anna], "action": "suspend"});
    let results = bulk(&w, &token, body.clone()).await;
    let expected = [
        "ok",
        "NOT_FOUND",
        "FORBIDDEN",
        "NOT_FOUND",
        "CONFLICT",
        "ok",
    ];
    assert_eq!(outcomes(&results), expected);
    let rows: Vec<(&Value, &Value)> = results
        .iter()
        .map(|row| (&row["mailbox"], &row["address"]))
        .collect();
    let address = |name: &str| json!(format!("{name}@example.com"));
    assert_eq!(
        rows,
        [
            (&json!(dora), &address("dora")),
            (&json!(foreign), &Value::Null),
            (&json!(ben), &address("ben")),
            (&json!(nobody), &Value::Null),
            (&json!(carla), &address("carla")),
            (&json!(anna), &address("anna")),
        ]
    );
    // That of somebody else looks like one that does not exist.
    assert_eq!(results[1]["error"], results[3]["error"]);
    let path = format!("/mailboxes/{foreign}");
    let shown = call(&w, &other, "GET", &path, Value::Null).await;
    assert_eq!(shown.data()["suspension_reason"], Value::Null);

    // Each has its entry, and what was so already has none.
    assert_eq!(entries(&w, "mailbox.suspended").await, 3);
    for id in [anna, dora] {
        assert!(w.audited("mailbox.suspended", id.parse().unwrap()).await);
    }
    assert_eq!(
        outcomes(&bulk(&w, &token, body.clone()).await),
        expected,
        "a second time"
    );
    assert_eq!(entries(&w, "mailbox.suspended").await, 3);
    w.provision().await;
    let access = |name: &str| w.engine.access(&format!("{name}@example.com"));
    assert_eq!(access("anna"), Some(AccountAccess::Blocked));
    assert_eq!(access("dora"), Some(AccountAccess::Blocked));
    assert_eq!(access("ben"), Some(AccountAccess::Refused));

    let body = json!({"mailboxes": [anna, carla, dora, ben], "action": "restore"});
    let results = bulk(&w, &token, body).await;
    assert_eq!(outcomes(&results), ["ok", "ok", "ok", "FORBIDDEN"]);
    // One after the other, so that the changes of others are not behind all of them.
    let apart: bool = sqlx::query_scalar(
        "SELECT bool_and(bulk) AND max(next_run_at) - min(next_run_at) >= interval '0.4 seconds'
         FROM mail.mailboxes WHERE local_part IN ('anna', 'carla', 'dora')",
    )
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert!(apart);
    w.provision_later().await;
    for name in ["anna", "carla", "dora"] {
        assert_eq!(access(name), Some(AccountAccess::Full), "{name}");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_reseller_reaches_only_its_own_customers() {
    let (w, customer, token, _) = ready().await;
    let ids = made(&w, &token, &["anna"]).await;
    let master = w.reseller(None).await;
    let mut admins = Vec::new();
    for parent in [None, Some(master), Some(master)] {
        let (home, role) = match parent {
            None => (Home::Master(master), "MASTER_RESELLER"),
            Some(_) => {
                let reseller = w.reseller(parent).await;
                (Home::Reseller(reseller), "RESELLER_ADMIN")
            }
        };
        if let Home::Reseller(id) = home {
            // In the end it belongs to the last one.
            sqlx::query("UPDATE customer.customers SET reseller_id = $1 WHERE id = $2")
                .bind(id)
                .bind(customer)
                .execute(&w.root)
                .await
                .unwrap();
        }
        let user = w.user(home, role).await;
        admins.push(w.sign_in(&user).await);
    }
    let body = json!({"mailboxes": ids, "action": "delete"});
    let results = bulk(&w, &admins[1], body.clone()).await;
    assert_eq!(outcomes(&results), ["NOT_FOUND"], "the reseller beside it");
    assert_eq!(results[0]["address"], Value::Null);
    let suspend = json!({"mailboxes": ids, "action": "suspend"});
    assert_eq!(outcomes(&bulk(&w, &admins[2], suspend).await), ["ok"]);
    // What the reseller has closed, the customer cannot open or delete.
    let results = bulk(&w, &token, body).await;
    assert_eq!(outcomes(&results), ["FORBIDDEN"]);
    let restore = json!({"mailboxes": ids, "action": "restore"});
    assert_eq!(
        outcomes(&bulk(&w, &token, restore.clone()).await),
        ["FORBIDDEN"]
    );
    assert_eq!(outcomes(&bulk(&w, &admins[0], restore).await), ["ok"]);
}

/// Whose address was given away and is somebody else's now, needs another one, by itself.
#[tokio::test]
#[ignore = "needs services"]
async fn an_address_that_was_given_away_stops_only_its_own_row() {
    let (w, _, token, _) = ready().await;
    let ids = made(&w, &token, &["anna", "ben"]).await;
    let path = format!("/mailboxes/{}?release_address=true", ids[0]);
    call(&w, &token, "DELETE", &path, Value::Null)
        .await
        .expect(202);
    w.provision_and_rest().await;
    let body = json!({"mailboxes": ids, "action": "suspend"});
    assert_eq!(outcomes(&bulk(&w, &token, body).await), ["CONFLICT", "ok"]);
    let successor = made(&w, &token, &["anna"]).await;
    let body = json!({"mailboxes": ids, "action": "restore"});
    let results = bulk(&w, &token, body).await;
    assert_eq!(outcomes(&results), ["ADDRESS_TAKEN", "ok"]);
    let path = format!("/mailboxes/{}", successor[0]);
    let shown = call(&w, &token, "GET", &path, Value::Null).await;
    assert_eq!(shown.data()["status"], "active");
}

#[tokio::test]
#[ignore = "needs services"]
async fn size_and_programs_change_within_the_limits() {
    let (w, _, token, _) = ready().await;
    let ids = made(&w, &token, &["anna", "ben"]).await;
    let team = json!({"address": "team@example.com", "kind": "shared", "members": [ids[0]]});
    let team = call(&w, &token, "POST", "/mailboxes", team)
        .await
        .expect(202);
    let team = id_of(team.data());
    w.provision().await;
    w.sql("UPDATE mail.mailboxes SET used_bytes = 3::bigint << 30, quota_bytes = 5::bigint << 30 WHERE local_part = 'ben'")
        .await;
    let all = json!([ids[0], ids[1], team]);
    let change = |change: Value| json!({"mailboxes": all, "action": "change", "change": change});

    let results = bulk(&w, &token, change(json!({"quota_bytes": 2 * GIB}))).await;
    assert_eq!(outcomes(&results), ["ok", "VALIDATION_FAILED", "ok"]);
    assert_eq!(
        results[1]["error"]["message"],
        "The mailbox already holds more than that."
    );
    let results = bulk(&w, &token, change(json!({"quota_bytes": 11 * GIB}))).await;
    assert_eq!(outcomes(&results), ["VALIDATION_FAILED"; 3], "the plan");
    let results = bulk(&w, &token, change(json!({"allowed": {"imap": false}}))).await;
    assert_eq!(outcomes(&results), ["ok", "ok", "VALIDATION_FAILED"]);
    let results = bulk(&w, &token, change(json!({"allowed": {"sending": false}}))).await;
    assert_eq!(outcomes(&results), ["ok"; 3]);
    w.provision_later().await;
    let settings = w.engine.account("anna@example.com").unwrap().settings;
    assert_eq!(settings.quota_bytes, 2 * GIB as u64);
    assert!(!settings.allowed.imap && !settings.allowed.sending);
    let settings = w.engine.account("ben@example.com").unwrap().settings;
    assert_ne!(settings.quota_bytes, 2 * GIB as u64);

    // While the domain moves only suspending is possible, as for one.
    w.sql("UPDATE mail.domains SET moving_since = now()").await;
    let results = bulk(&w, &token, change(json!({"quota_bytes": GIB}))).await;
    assert_eq!(outcomes(&results), ["CONFLICT"; 3]);
    let body = json!({"mailboxes": all, "action": "delete"});
    assert_eq!(outcomes(&bulk(&w, &token, body).await), ["CONFLICT"; 3]);
    let body = json!({"mailboxes": all, "action": "suspend", "reason": "billing"});
    assert_eq!(outcomes(&bulk(&w, &token, body).await), ["ok"; 3]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_wrong_request_changes_nothing() {
    let (w, customer, token, _) = ready().await;
    let ids = made(&w, &token, &["anna"]).await;
    let too_many: Vec<Uuid> = (0..101).map(|_| Uuid::now_v7()).collect();
    for (body, field) in [
        (json!({"mailboxes": [], "action": "delete"}), "mailboxes"),
        (
            json!({"mailboxes": too_many, "action": "delete"}),
            "mailboxes",
        ),
        (
            json!({"mailboxes": [ids[0], ids[0]], "action": "delete"}),
            "mailboxes",
        ),
        (json!({"mailboxes": ids, "action": "change"}), "change"),
        (
            json!({"mailboxes": ids, "action": "change", "change": {}}),
            "change",
        ),
        (
            json!({"mailboxes": ids, "action": "change", "change": {"allowed": {}}}),
            "change",
        ),
        (
            json!({"mailboxes": ids, "action": "change", "change": {"quota_bytes": 5}}),
            "quota_bytes",
        ),
        (
            json!({"mailboxes": ids, "action": "delete", "change": {"quota_bytes": GIB}}),
            "change",
        ),
        (
            json!({"mailboxes": ids, "action": "delete", "reason": "admin"}),
            "reason",
        ),
    ] {
        let reply = call(&w, &token, "POST", "/mailboxes/bulk", body.clone()).await;
        let reply = reply.expect(422);
        assert!(
            reply.body["error"]["fields"][field].is_string(),
            "{body}: {}",
            reply.body
        );
    }
    // Never for good, and nothing else that one could take for possible.
    for body in [
        json!({"mailboxes": ids, "action": "delete", "permanent": true}),
        json!({"mailboxes": ids, "action": "password"}),
        json!({"mailboxes": ids, "action": "change", "change": {"display_name": "A"}}),
        json!({"mailboxes": ids, "action": "change", "change": {"allowed": {"jmap": false}}}),
    ] {
        call(&w, &token, "POST", "/mailboxes/bulk", body)
            .await
            .expect(422);
    }
    let staff = w.user(Home::Customer(customer), "CUSTOMER_STAFF").await;
    let staff = w.sign_in(&staff).await;
    let body = json!({"mailboxes": ids, "action": "delete"});
    call(&w, &staff, "POST", "/mailboxes/bulk", body)
        .await
        .expect(403);
    let changed = "SELECT count(*) FROM mail.mailboxes WHERE server_work AND $1 IS NOT NULL";
    assert_eq!(w.count(changed, Uuid::nil()).await, 0);
}

#[tokio::test]
#[ignore = "needs services"]
async fn each_mailbox_counts_in_the_limit_of_an_hour() {
    let (w, _, token, _) = ready().await;
    let ids = made(&w, &token, &["anna"]).await;
    let strangers = |count: usize| -> Vec<Uuid> { (0..count).map(|_| Uuid::now_v7()).collect() };
    // 600 in an hour.
    for count in [100, 100, 100, 100, 100, 97] {
        let body = json!({"mailboxes": strangers(count), "action": "restore"});
        let results = bulk(&w, &token, body).await;
        assert_eq!(outcomes(&results), vec!["NOT_FOUND"; count]);
    }
    let mut last = strangers(4);
    last.insert(2, ids[0].parse().unwrap());
    let body = json!({"mailboxes": last, "action": "suspend"});
    let results = bulk(&w, &token, body.clone()).await;
    let expected = [
        "NOT_FOUND",
        "NOT_FOUND",
        "ok",
        "RATE_LIMITED",
        "RATE_LIMITED",
    ];
    assert_eq!(outcomes(&results), expected);
    assert_eq!(results[4]["mailbox"], json!(last[4]));
    // Not even the first one: then it is the usual answer.
    call(&w, &token, "POST", "/mailboxes/bulk", body)
        .await
        .expect_error(429, "RATE_LIMITED");
    let path = format!("/mailboxes/{}/restore", ids[0]);
    call(&w, &token, "POST", &path, Value::Null)
        .await
        .expect_error(429, "RATE_LIMITED");
}

#[tokio::test]
#[ignore = "needs services"]
async fn administrators_hear_of_many_deletions_at_once() {
    let (w, customer, token, _) = ready().await;
    let ids = made(&w, &token, &["anna", "ben", "carla"]).await;
    let admin = w.user(Home::Customer(customer), "CUSTOMER_ADMIN").await;
    let other = w.customer(None).await;
    let of_other = admin_of(&w, other).await;
    active(&w, &of_other, "example.org").await;
    let eve = create(&w, &of_other, "eve@example.org").await.expect(202);
    let eve = id_of(eve.data());
    w.deliver().await;

    let one = json!({"mailboxes": [ids[0]], "action": "delete"});
    assert_eq!(outcomes(&bulk(&w, &token, one).await), ["ok"]);
    assert!(w.deliver().await.is_empty(), "a single one");

    // By the platform, for two customers.
    let boss = platform(&w).await;
    let body = json!({"mailboxes": [Uuid::now_v7(), ids[1], ids[2], eve], "action": "delete"});
    let results = bulk(&w, &boss, body.clone()).await;
    assert_eq!(outcomes(&results), ["NOT_FOUND", "ok", "ok", "ok"]);
    let mut sent = w.deliver().await;
    sent.retain(|message| message.subject == "Several mailboxes are being deleted");
    let to_admin: Vec<_> = sent.iter().filter(|m| m.to == admin.email).collect();
    assert_eq!(to_admin.len(), 1);
    let text = &to_admin[0].text;
    assert!(text.contains("Somebody at the operator"), "{text}");
    assert!(text.contains("ben@example.com") && !text.contains("example.org"));
    assert_eq!(sent.len(), 3, "both customers, two administrators here");
    // Nothing new, no email.
    bulk(&w, &boss, body).await;
    assert!(w.deliver().await.is_empty());
    let kept = "SELECT count(*) FROM mail.mailboxes
        WHERE purge_at > now() + interval '29 days' AND NOT destroy_at_once AND $1 IS NOT NULL";
    assert_eq!(w.count(kept, Uuid::nil()).await, 4);
}

/// The lane for what is urgent takes everything else before the rest of such an action.
#[tokio::test]
#[ignore = "needs services"]
async fn a_block_goes_before_a_hundred_suspensions() {
    let (w, _, token, _) = ready().await;
    let boss = platform(&w).await;
    let people = made(&w, &token, &["anna", "ben"]).await;
    let ids = many(&w, &token, 100).await;
    let suspend = json!({"mailboxes": ids, "action": "suspend"});
    assert_eq!(
        outcomes(&bulk(&w, &token, suspend).await),
        vec!["ok"; ids.len()]
    );
    // The last three things in line: a block for abuse, one of them stolen as well, and a new
    // password.
    let send = async |token: &str, id: &str, action: &str, body: Value| {
        let path = format!("/mailboxes/{id}/{action}");
        let reply = call(&w, token, "POST", &path, body).await;
        assert!(reply.status.is_success(), "{}", reply.body);
    };
    send(
        &boss,
        &people[0],
        "sending-block",
        json!({"reason": "Spam"}),
    )
    .await;
    send(&token, &ids[99], "suspend", json!({"reason": "abuse"})).await;
    send(&token, &ids[98], "password", json!({"password": PASSWORD})).await;
    // And it stays in front when somebody adds it to such an action.
    let again = json!({"mailboxes": [people[0], people[1]], "action": "suspend"});
    bulk(&w, &token, again).await;

    for _ in 0..3 {
        assert!(w.mailbox_worker().run_once(Lane::Urgent).await.unwrap());
    }
    let mut done: Vec<String> = sqlx::query_scalar(
        "SELECT id::text FROM mail.mailboxes
         WHERE state = 'suspended' AND NOT urgent AND NOT server_work ORDER BY 1",
    )
    .fetch_all(&w.root)
    .await
    .unwrap();
    let mut first = vec![people[0].clone(), ids[98].clone(), ids[99].clone()];
    first.sort();
    done.sort();
    assert_eq!(done, first);
    // Then those come, also without the other lanes.
    while w.mailbox_worker().run_once(Lane::Urgent).await.unwrap() {}
    let left = "SELECT count(*) FROM mail.mailboxes WHERE server_work AND $1 IS NOT NULL";
    assert_eq!(w.count(left, Uuid::nil()).await, 0);
}

/// The same with all lanes at work on a slow server.
#[tokio::test]
#[ignore = "needs services"]
async fn a_block_overtakes_a_running_action() {
    let (w, _, token, _) = ready().await;
    let boss = platform(&w).await;
    let anna = made(&w, &token, &["anna"]).await.remove(0);
    let ids = many(&w, &token, 100).await;
    let suspend = json!({"mailboxes": ids, "action": "suspend"});
    bulk(&w, &token, suspend).await;
    *w.engine.slow.lock().unwrap() = Some(Duration::from_millis(200));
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
    let path = format!("/mailboxes/{anna}/suspend");
    call(&w, &boss, "POST", &path, json!({"reason": "abuse"}))
        .await
        .expect(200);
    let blocked = |refused: AccountAccess| {
        let accounts = w.engine.accounts.lock().unwrap();
        let blocked = accounts.values().filter(|a| a.settings.access == refused);
        blocked.count()
    };
    let refused = async {
        while blocked(AccountAccess::Refused) == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let done = tokio::time::timeout(Duration::from_secs(60), refused).await;
    // The number, and not the time, which depends on how busy this machine is.
    let before = blocked(AccountAccess::Blocked);
    running.abort();
    done.expect("the mailbox was not blocked");
    assert!(before < 30, "blocked only after {before} others");
}
