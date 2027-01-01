//! "Where is my email?": from the reports of a real mail server to what each side sees.

use std::collections::{BTreeMap, HashSet};

use aws_lc_rs::hmac::{self, HMAC_SHA256, Key};
use axum::{Router, body::Body, http::Request};
use base64::{Engine, engine::general_purpose::STANDARD};
use resellermail_mail_engine::{MailEngine, MailError, id_text};
use resellermail_mail_log::{IngestError, Taken, take, turn_days};
use resellermail_mailboxes::{CancelError, cancel_mail_of};
use resellermail_monitoring_worker::hooks::{mail_events, mail_log};
use resellermail_rbac::Db;
use resellermail_tenants::export_customer;
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};
use tower::ServiceExt;
use uuid::Uuid;

use crate::{
    database::scoped,
    world::{Home, NODE, Reply, World, countries},
};

const RECORDED: &str = include_str!("../../../../crates/mail-log/tests/recorded.jsonl");
const SECRET: &str = "a secret of the mail server with enough letters";
/// When the mail server of the recording took its first message.
const RECORDED_AT: i64 = 1_798_194_609;

/// One row for each mailbox.
const COUNTRIES: &str = "INSERT INTO trace.sign_in_countries
         (mailbox_id, customer_id, country, first_at, last_at, new_at, way)
     SELECT id, customer_id, 'IN', now(), now(), now(), 'imap' FROM mail.mailboxes
     ON CONFLICT DO NOTHING";
const REFUSED: &str = "INSERT INTO trace.wrong_networks
         (mailbox_id, customer_id, since, last_at, count, way)
     SELECT id, customer_id, now(), now(), 3, 'imap' FROM mail.mailboxes";
const ADDRESSES: &str = "INSERT INTO trace.refused_addresses
         (hour, address, customer_id, count, networks, last_at)
     SELECT date_trunc('hour', now()), '198.51.100.9', id, 3, 1, now() FROM customer.customers
     ON CONFLICT DO NOTHING";

/// The customers of one.test and two.test, each of a reseller of its own.
struct Scene {
    w: World,
    db: Db,
    node: Uuid,
    one: Uuid,
    two: Uuid,
    anna: Uuid,
    one_test: Uuid,
    platform: String,
    /// Of one.test.
    seller: String,
    owner: String,
    other_seller: String,
    other_owner: String,
    /// The recording as if it had happened an hour ago.
    batches: Vec<Vec<u8>>,
    later: Duration,
}

fn moved(line: &str, later: Duration) -> Vec<u8> {
    let mut batch: Value = serde_json::from_str(line).unwrap();
    let shift = |value: &mut Value| {
        if let Some(text) = value.as_str() {
            let time = OffsetDateTime::parse(text, &Rfc3339).unwrap() + later;
            *value = json!(time.format(&Rfc3339).unwrap());
        }
    };
    for event in batch["events"].as_array_mut().unwrap() {
        shift(&mut event["createdAt"]);
        if let Some(next) = event["data"].get_mut("nextRetry") {
            shift(next);
        }
        if let Some(id) = event["data"]["queueId"].as_i64() {
            let ms = i64::try_from(later.whole_milliseconds()).unwrap();
            event["data"]["queueId"] = json!(id + (ms << 21));
        }
    }
    batch.to_string().into_bytes()
}

fn text(time: OffsetDateTime) -> String {
    time.format(&Rfc3339).unwrap().replace('+', "%2B")
}

impl Scene {
    async fn new() -> Self {
        let w = World::new().await;
        let node = w.check_node().await;
        let master = w.reseller(None).await;
        let (reseller, other) = (
            w.reseller(Some(master)).await,
            w.reseller(Some(master)).await,
        );
        let (one, two) = (
            w.customer(Some(reseller)).await,
            w.customer(Some(other)).await,
        );
        let ids: Vec<Uuid> = (0..9).map(|_| Uuid::now_v7()).collect();
        let [
            one_test,
            two_test,
            anna,
            bob,
            full,
            carla,
            dev,
            team,
            forward,
        ] = ids[..]
        else {
            unreachable!()
        };
        for (id, customer, name) in [(one_test, one, "one.test"), (two_test, two, "two.test")] {
            sqlx::query(
                "INSERT INTO mail.domains (id, customer_id, name, status, verified_at, mail_node_id,
                     engine_id, engine_enabled, next_run_at)
                 VALUES ($1, $2, $3, 'active', now(), $4, $3, true, now() + interval '1 day')",
            )
            .bind(id)
            .bind(customer)
            .bind(name)
            .bind(node)
            .execute(&w.root)
            .await
            .unwrap();
        }
        for (id, customer, domain, name, account) in [
            (anna, one, one_test, "anna", "c"),
            (bob, one, one_test, "bob", "d"),
            (full, one, one_test, "full", "e"),
            (carla, two, two_test, "carla", "f"),
            (dev, two, two_test, "dev", "g"),
        ] {
            for sql in [
                "INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes,
                     status, engine_id, applied_revision, next_run_at, created_at)
                 VALUES ($1, $2, $3, $4, 1000, 'active', $5, 1, now() + interval '1 day',
                         now() - interval '1 year')",
                "INSERT INTO mail.addresses (domain_id, customer_id, local_part, mailbox_id)
                 SELECT $3, $2, $4, $1 WHERE $5 <> ''",
            ] {
                sqlx::query(sql)
                    .bind(id)
                    .bind(customer)
                    .bind(domain)
                    .bind(name)
                    .bind(account)
                    .execute(&w.root)
                    .await
                    .unwrap();
            }
        }
        for (id, name, to) in [
            (team, "team", "ext@foreign.example,carla@two.test"),
            (forward, "fwd", "gone@foreign.example"),
        ] {
            sqlx::query(
                "INSERT INTO mail.mail_forwarders (id, customer_id, domain_id, local_part,
                     destinations, engine_id, on_server, applied_revision, next_run_at, kind)
                 VALUES ($1, $2, $3, $4, string_to_array($5, ','), $4, true, 1, now() + interval '1 day', 'list')",
            )
            .bind(id)
            .bind(one)
            .bind(one_test)
            .bind(name)
            .bind(to)
            .execute(&w.root)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO mail.addresses (domain_id, customer_id, local_part, forwarder_id)
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(one_test)
            .bind(one)
            .bind(name)
            .bind(id)
            .execute(&w.root)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO mail.addresses (domain_id, customer_id, local_part, mailbox_id, alias)
             VALUES ($1, $2, 'info', $3, true)",
        )
        .bind(one_test)
        .bind(one)
        .bind(anna)
        .execute(&w.root)
        .await
        .unwrap();
        for (list, member) in [(team, bob), (forward, bob)] {
            sqlx::query(
                "INSERT INTO mail.list_members (forwarder_id, mailbox_id, customer_id, domain_id)
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(list)
            .bind(member)
            .bind(one)
            .bind(one_test)
            .execute(&w.root)
            .await
            .unwrap();
        }
        let platform = w.user(Home::Platform, "SUPER_ADMIN").await;
        let seller = w.user(Home::Reseller(reseller), "RESELLER_ADMIN").await;
        let owner = w.user(Home::Customer(one), "CUSTOMER_ADMIN").await;
        let other_seller = w.user(Home::Reseller(other), "RESELLER_ADMIN").await;
        let other_owner = w.user(Home::Customer(two), "CUSTOMER_ADMIN").await;
        let hour_ago = OffsetDateTime::now_utc().unix_timestamp() - 3600;
        let later = Duration::seconds(hour_ago - RECORDED_AT);
        Self {
            platform: w.sign_in(&platform).await,
            seller: w.sign_in(&seller).await,
            owner: w.sign_in(&owner).await,
            other_seller: w.sign_in(&other_seller).await,
            other_owner: w.sign_in(&other_owner).await,
            db: Db::new(w.app.clone()),
            batches: RECORDED.lines().map(|line| moved(line, later)).collect(),
            w,
            node,
            one,
            two,
            anna,
            one_test,
            later,
        }
    }

    async fn take(&self, body: &[u8]) -> Taken {
        take(&self.db, &countries(), NODE, body).await.unwrap()
    }

    async fn take_all(&self) {
        for batch in &self.batches {
            self.take(batch).await;
        }
    }

    async fn get(&self, token: &str, path: &str) -> Reply {
        let reply = self
            .w
            .get(&format!("/api/v1/{path}"))
            .token(token)
            .send()
            .await;
        assert_ne!(reply.status, 500, "{path}");
        reply
    }

    async fn messages(&self, token: &str, query: &str) -> Vec<Value> {
        let reply = self.get(token, &format!("mail-log?limit=200{query}")).await;
        reply.expect(200).data()["entries"]
            .as_array()
            .unwrap()
            .clone()
    }

    /// Everything that is stored, without what depends on the time of a run.
    async fn stored(&self) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT concat_ws(' ', id, customer_id, holder_id, direction, sender, recipient, list,
                              automatic, state, size, other_server, reason, code, answer)
             FROM trace.deliveries ORDER BY id",
        )
        .fetch_all(&self.w.root)
        .await
        .unwrap()
    }

    async fn number(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&self.w.root)
            .await
            .unwrap()
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn everybody_sees_their_own_side_of_a_message() {
    let s = Scene::new().await;
    s.take_all().await;
    let of = |rows: &[Value], from: &str, to: &str| -> Vec<Value> {
        let is = |row: &&Value| row["from"] == from && row["to"] == to;
        rows.iter().filter(is).cloned().collect()
    };
    let own = s.messages(&s.owner, "").await;
    let gone = &of(&own, "anna@one.test", "gone@foreign.example");
    assert!(gone.iter().all(|row| row["state"] == "refused"));
    // One message was refused by its content as well, which the mail server says of everybody
    // it was for. The sender got the same answer.
    let mut answers: Vec<(&str, i64)> = gone
        .iter()
        .map(|row| {
            let code = row["answer"]["code"].as_i64().unwrap();
            (row["reason"].as_str().unwrap(), code)
        })
        .collect();
    answers.sort_unstable();
    answers.dedup();
    assert_eq!(answers, [("no_such_address", 550), ("not_wanted", 554)]);
    assert_eq!(gone[0]["mailbox"], json!(s.anna));
    // Newest first, in pages that fit together.
    let mut paged = Vec::new();
    let mut cursor = String::new();
    loop {
        let reply = s
            .get(&s.owner, &format!("mail-log?limit=7{cursor}"))
            .await
            .expect(200);
        paged.extend(reply.data()["entries"].as_array().unwrap().clone());
        match reply.body["page"]["next_cursor"].as_str() {
            Some(next) => cursor = format!("&cursor={next}"),
            None => break,
        }
    }
    assert_eq!(paged, own);
    let times: Vec<&str> = own.iter().map(|row| row["at"].as_str().unwrap()).collect();
    assert!(times.windows(2).all(|two| two[0][..19] >= two[1][..19]));

    // The other customer has only what carla got and sent, and nothing about anybody else.
    let other = s.messages(&s.other_owner, "").await;
    assert!(!other.is_empty());
    for row in &other {
        let sides = [&row["from"], &row["to"]];
        assert!(
            sides.contains(&&json!("carla@two.test")) || row["to"] == "team@one.test",
            "{row}"
        );
        if row["direction"] == "received" {
            assert_eq!(
                (&row["answer"], &row["other_server"]),
                (&Value::Null, &Value::Null)
            );
        }
    }
    // Filters.
    let sent = s.messages(&s.owner, "&direction=sent&problems=true").await;
    assert!(!sent.is_empty());
    assert!(sent.iter().all(|row| {
        row["direction"] == "sent"
            && ["delayed", "refused", "expired"].contains(&row["state"].as_str().unwrap())
    }));
    let found = s
        .messages(&s.owner, "&other=Carla@TWO&direction=sent")
        .await;
    assert!(!found.is_empty() && found.iter().all(|row| row["to"] == "carla@two.test"));
    assert!(s.messages(&s.owner, "&other=%25%25%25").await.is_empty());
    // By a list, an alias and an address with capitals.
    for (address, direction) in [
        ("team@one.test", "passed_on"),
        ("fwd@one.test", "passed_on"),
        ("INFO@one.test", "sent"),
    ] {
        let found = s.messages(&s.owner, &format!("&address={address}")).await;
        assert!(
            found.iter().any(|row| row["direction"] == direction),
            "{address}"
        );
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn whoever_is_not_the_customer_names_one_address() {
    let s = Scene::new().await;
    s.take_all().await;
    let agent = s.w.user(Home::Platform, "SUPPORT_AGENT").await;
    let agent = s.w.sign_in(&agent).await;
    let opened = s.w.opened(&agent, s.one).await;
    for token in [&s.platform, &s.seller, &opened] {
        let reply = s.get(token, "mail-log").await;
        let reply = reply.expect_error(422, "VALIDATION_FAILED");
        assert!(reply.body["error"]["fields"]["address"].is_string());
        assert!(!s.messages(token, "&address=anna@one.test").await.is_empty());
    }
    // Neither a part nor an address of somebody else, and all of them look the same.
    let mut answers = Vec::new();
    for (token, address) in [
        (&s.seller, "anna"),
        (&s.seller, "anna@one"),
        (&s.seller, "nobody@one.test"),
        (&s.seller, "carla@two.test"),
        (&s.owner, "carla@two.test"),
        (&s.other_seller, "anna@one.test"),
        (&s.other_owner, "team@one.test"),
        (&opened, "carla@two.test"),
    ] {
        let reply = s.get(token, &format!("mail-log?address={address}")).await;
        let reply = reply.expect_error(422, "VALIDATION_FAILED");
        answers.push(reply.body["error"]["fields"].clone());
    }
    answers.dedup();
    assert_eq!(answers.len(), 1, "{answers:?}");
    for token in [&s.other_seller, &s.other_owner] {
        for path in [
            format!("mailboxes/{}/sign-ins", s.anna),
            format!("domains/{}/unknown-recipients", s.one_test),
        ] {
            s.get(token, &path).await.expect_error(404, "NOT_FOUND");
        }
    }
    // A key of the reseller reaches nothing of it.
    let sql = "SELECT u.id FROM identity.users u JOIN customer.customers c USING (reseller_id)
               WHERE c.id = $1";
    let seller: Uuid = sqlx::query_scalar(sql)
        .bind(s.one)
        .fetch_one(&s.w.root)
        .await
        .unwrap();
    let key = s.w.api_key(seller, &["mailboxes:read"]).await;
    s.get(&key, "mail-log").await.expect_error(403, "FORBIDDEN");
    // The database itself refuses as well.
    s.w.sql(COUNTRIES).await;
    s.w.sql(REFUSED).await;
    s.w.sql(ADDRESSES).await;
    let mut tx = scoped(&s.w, &format!("customer:{}", s.two)).await;
    for table in [
        "deliveries",
        "sign_ins",
        "unknown_recipients",
        "last_sign_ins",
        "sign_in_countries",
        "wrong_networks",
        "refused_addresses",
    ] {
        let sql = format!("SELECT count(*) FROM trace.{table} WHERE customer_id <> $1");
        let foreign: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(s.two)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(foreign, 0, "{table}");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_customer_reads_who_has_looked() {
    let s = Scene::new().await;
    s.take_all().await;
    let agent = s.w.user(Home::Platform, "SUPPORT_AGENT").await;
    let agent = s.w.sign_in(&agent).await;
    let opened = s.w.opened(&agent, s.one).await;
    s.messages(
        &s.seller,
        "&address=anna@one.test&other=gone@foreign.example",
    )
    .await;
    s.messages(&opened, "&address=team@one.test").await;
    let path = format!("mailboxes/{}/sign-ins", s.anna);
    s.get(&s.seller, &path).await.expect(200);
    let path = format!("domains/{}/unknown-recipients", s.one_test);
    s.get(&opened, &path).await.expect(200);
    let log = s.get(&s.owner, "audit-logs?limit=200").await.expect(200);
    let seen: Vec<(&str, &str, &Value)> = log
        .data()
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["action"].as_str().unwrap().starts_with("mail_log."))
        .map(|entry| {
            let text = |name: &str| entry[name].as_str().unwrap();
            (text("action"), text("resource_type"), &entry["detail"])
        })
        .collect();
    let kinds: Vec<(&str, &str)> = seen
        .iter()
        .map(|(action, kind, _)| (*action, *kind))
        .collect();
    assert_eq!(
        kinds,
        [
            ("mail_log.unknown_viewed", "domain"),
            ("mail_log.sign_ins_viewed", "mailbox"),
            ("mail_log.searched", "forwarder"),
            ("mail_log.searched", "mailbox"),
        ]
    );
    let search = seen[3].2;
    assert_eq!(search["address"], "anna@one.test");
    assert_eq!(search["with_other_address"], true);
    assert!(search["from"].is_string() && search["to"].is_string());
    // This log stays for years, so it does not say whom the mail was with.
    assert!(!log.body.to_string().contains("foreign.example"));
    // A search that is refused reads nothing and is not noted.
    assert_eq!(
        s.number("SELECT count(*) FROM audit.audit_logs WHERE action LIKE 'mail_log.%'")
            .await,
        4
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn any_order_and_repetition_end_the_same() {
    let s = Scene::new().await;
    s.take_all().await;
    let expected = s.stored().await;
    let sign_ins = "SELECT sum(count)::bigint FROM trace.sign_ins";
    let unknown = "SELECT sum(count)::bigint FROM trace.unknown_recipients";
    let (signed_in, not_there) = (s.number(sign_ins).await, s.number(unknown).await);
    assert!(expected.len() > 40 && signed_in > 20 && not_there >= 4);
    // The server repeats a batch when our answer was lost.
    for batch in &s.batches {
        assert!(s.take(batch).await.repeated);
    }
    assert_eq!(s.stored().await, expected);
    assert_eq!(s.number(sign_ins).await, signed_in);
    // Backwards, and as four that arrive at once.
    for turn in 0..2 {
        s.w.sql(
            "DELETE FROM trace.deliveries; DELETE FROM trace.sign_ins; DELETE FROM trace.batches;
             DELETE FROM trace.unproven; DELETE FROM trace.lists_written_to;
             DELETE FROM trace.unknown_recipients",
        )
        .await;
        if turn == 0 {
            for batch in s.batches.iter().rev() {
                s.take(batch).await;
            }
        } else {
            for four in s.batches.chunks(4) {
                let (s, four) = (&s, &four);
                let take = |n: usize| async move {
                    if let Some(batch) = four.get(n) {
                        s.take(batch).await;
                    }
                };
                tokio::join!(take(0), take(1), take(2), take(3));
            }
        }
        assert_eq!(s.stored().await, expected);
        assert_eq!(s.number(sign_ins).await, signed_in);
        assert_eq!(s.number(unknown).await, not_there);
    }
    let waiting = "SELECT count(*) FROM trace.unproven WHERE recipient NOT LIKE '%.test'";
    assert_eq!(s.number(waiting).await, 0);
}

fn event(kind: &str, at: OffsetDateTime, data: &Value) -> Value {
    json!({"id": "1", "type": kind, "createdAt": at.format(&Rfc3339).unwrap(), "data": data})
}

fn batch(events: &[Value]) -> Vec<u8> {
    json!({"events": events}).to_string().into_bytes()
}

#[tokio::test]
#[ignore = "needs services"]
async fn sign_ins_say_how_and_from_where() {
    let s = Scene::new().await;
    let at = OffsetDateTime::now_utc() - Duration::minutes(1);
    let from =
        |listener: &str, ip: &str| json!({"accountId": 2, "listenerId": listener, "remoteIp": ip});
    let mut app = from("imaptls", "203.0.113.7");
    app["id"] = json!(1);
    let mut gone = from("webmail", "2001:db8::7");
    let ok = event("auth.success", at, &gone);
    gone["reason"] = json!("authenticate");
    let mut events = vec![
        event("auth.success", at, &from("webmail", "203.0.113.9")),
        // One connection of the gateway has several people.
        event("auth.success", at, &from("http", "10.0.0.1")),
        // The webmail itself, by the address of our gateway.
        event("auth.success", at, &from("webmail", "10.213.6.253")),
        event("auth.success", at, &app),
        event("auth.mfa-required", at, &from("submissions", "203.0.113.7")),
        ok,
        event("security.unauthorized", at, &gone),
        // Nobody's, and one of a text that is no address.
        event(
            "auth.failed",
            at,
            &json!({"remoteIp": "203.0.113.1", "listenerId": "imaptls"}),
        ),
        event("auth.failed", at, &json!({"accountId": 2, "remoteIp": "x"})),
    ];
    for n in 0..80 {
        let ip = format!("198.51.100.{n}");
        events.push(event("auth.failed", at, &from("pop3s", &ip)));
    }
    s.take(&batch(&events)).await;
    let path = format!("mailboxes/{}/sign-ins", s.anna);
    let reply = s.get(&s.owner, &path).await.expect(200);
    let rows = reply.data()["sign_ins"].as_array().unwrap();
    let find = |way: &str, result: &str| -> Vec<&Value> {
        rows.iter()
            .filter(|row| row["way"] == way && row["result"] == result)
            .collect()
    };
    let webmail: Vec<&Value> = find("webmail", "ok")
        .iter()
        .map(|row| &row["address"])
        .collect();
    assert_eq!(webmail.len(), 2);
    assert!(webmail.contains(&&json!("203.0.113.9")) && webmail.contains(&&Value::Null));
    assert_eq!(find("imap", "ok")[0]["app_password"], "b");
    assert_eq!(find("sending", "code_missing").len(), 1);
    assert_eq!(find("webmail", "suspended")[0]["address"], "2001:db8::7");
    let wrong = find("pop3", "wrong_password");
    let known: HashSet<&str> = rows
        .iter()
        .filter(|row| row["result"] != "ok")
        .filter_map(|row| row["address"].as_str())
        .collect();
    assert_eq!(known.len(), 50, "and the others together");
    assert!(wrong.iter().any(|row| row["address"].is_null()));
    let tries: i64 = wrong.iter().map(|row| row["count"].as_i64().unwrap()).sum();
    assert_eq!(tries, 80);
    let last = reply.data()["last"].as_array().unwrap();
    let mut ways: Vec<&str> = last
        .iter()
        .map(|one| one["way"].as_str().unwrap())
        .collect();
    ways.sort_unstable();
    assert_eq!(ways, ["imap", "webmail"]);
    // An old report, which somebody could have recorded, adds nothing.
    let old = event(
        "auth.success",
        at - Duration::days(1),
        &from("imaptls", "203.0.113.7"),
    );
    assert_eq!(s.take(&batch(&[old])).await.sign_ins, 0);
}

#[tokio::test]
#[ignore = "needs services"]
async fn mail_to_addresses_that_nobody_has() {
    let s = Scene::new().await;
    s.take_all().await;
    let path = format!("domains/{}/unknown-recipients", s.one_test);
    let reply = s.get(&s.owner, &path).await.expect(200);
    let found = reply.data()["addresses"].as_array().unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["address"], "nobody@one.test");
    assert_eq!(
        (&found[0]["tries"], &found[0]["servers"]),
        (&json!(4), &json!(1))
    );
    // Mail for the domain goes to another provider: a rule asks for a name on the domain of the
    // platform that has the real one inside.
    let at = OffsetDateTime::now_utc();
    let refusal = |to: &str| {
        let data = json!({"to": to, "listenerId": "smtp", "remoteIp": "192.0.2.8"});
        event("smtp.mailbox-does-not-exist", at, &data)
    };
    s.take(&batch(&[
        refusal("resellermail-unknown-jhon=one.test@platform.test"),
        refusal("resellermail-unknown-a=b+c=one.test@platform.test"),
        // The name that is there in any case, and a domain that is not here.
        refusal("resellermail-unknown-@platform.test"),
        refusal("resellermail-unknown-x=foreign.example@platform.test"),
        // Written like that by a stranger, to the domain of a customer.
        refusal("resellermail-unknown-faked=one.test@two.test"),
    ]))
    .await;
    let reply = s.get(&s.owner, &path).await.expect(200);
    let names = reply.data()["addresses"].as_array().unwrap().iter();
    let mut names: Vec<&str> = names.map(|one| one["address"].as_str().unwrap()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["a=b+c@one.test", "jhon@one.test", "nobody@one.test"]
    );
    // Whoever guesses names does not fill the table.
    let at = OffsetDateTime::now_utc();
    let guess = |n: i32| {
        let data =
            json!({"to": format!("x{n}@one.test"), "listenerId": "smtp", "remoteIp": "192.0.2.1"});
        event("smtp.mailbox-does-not-exist", at, &data)
    };
    s.take(&batch(&(0..500).map(guess).collect::<Vec<_>>()))
        .await;
    s.take(&batch(&(500..900).map(guess).collect::<Vec<_>>()))
        .await;
    let rows =
        "SELECT max(n) FROM (SELECT count(*) AS n FROM trace.unknown_recipients GROUP BY day) x";
    assert!(s.number(rows).await <= 201);
}

/// Another domain of the customer has the same names, and people come and go.
#[tokio::test]
#[ignore = "needs services"]
async fn every_address_of_a_mailbox_leads_to_it() {
    let s = Scene::new().await;
    let second = Uuid::now_v7();
    for sql in [
        "UPDATE mail.domains SET catch_all_mailbox_id = (SELECT id FROM mail.mailboxes
             WHERE local_part = 'bob' AND $1 IS NOT NULL) WHERE name = 'one.test'",
        // The second domain follows it.
        "INSERT INTO mail.domains (id, customer_id, name, status, verified_at, mail_node_id, engine_id,
             engine_enabled, next_run_at, main_domain_id)
         SELECT $1, customer_id, 'second.test', 'active', now(), mail_node_id, 'x', true,
                now() + interval '1 day', id FROM mail.domains WHERE name = 'one.test'",
        "INSERT INTO mail.addresses (domain_id, customer_id, local_part, mailbox_id, mirrored)
         SELECT $1, customer_id, local_part, id, true FROM mail.mailboxes
         WHERE local_part IN ('anna', 'bob')",
    ] {
        sqlx::query(sql).bind(second).execute(&s.w.root).await.unwrap();
    }
    let bob: Uuid = sqlx::query_scalar("SELECT id FROM mail.mailboxes WHERE local_part = 'bob'")
        .fetch_one(&s.w.root)
        .await
        .unwrap();
    let at = OffsetDateTime::now_utc() - Duration::minutes(1);
    let ms = at.unix_timestamp() * 1000 - 1_632_280_000_000;
    let to = ["Anna+shop@second.test", "whatever@second.test"];
    let data =
        json!({"queueId": ms << 21, "spanId": 5, "from": "a@b.example", "to": to, "size": 9});
    s.take(&batch(&[event("queue.message-queued", at, &data)]))
        .await;
    for (address, holder, written) in [
        ("anna@one.test", s.anna, "anna+shop@second.test"),
        ("anna@second.test", s.anna, "anna+shop@second.test"),
        ("bob@one.test", bob, "whatever@second.test"),
        ("bob@second.test", bob, "whatever@second.test"),
    ] {
        let found = s.messages(&s.seller, &format!("&address={address}")).await;
        assert_eq!(found.len(), 1, "{address}");
        assert_eq!(
            (&found[0]["mailbox"], &found[0]["to"]),
            (&json!(holder), &json!(written))
        );
    }
}

/// A report can come after the address went to somebody else. He never sees what was before.
#[tokio::test]
#[ignore = "needs services"]
async fn late_reports_stay_with_the_holder_of_that_time() {
    let s = Scene::new().await;
    let new = Uuid::now_v7();
    for sql in [
        "UPDATE mail.mailboxes SET release_requested_at = now() - interval '10 minutes',
             address_free_at = now() - interval '10 minutes' WHERE local_part = 'anna' AND $1 IS NOT NULL",
        "INSERT INTO mail.former_names (mailbox_id, domain_id, customer_id, local_part, alias, reason, until)
         SELECT mailbox_id, domain_id, customer_id, local_part, alias, 'released', now() - interval '10 minutes'
         FROM mail.addresses WHERE local_part IN ('anna', 'info') AND $1 IS NOT NULL",
        "DELETE FROM mail.addresses WHERE local_part IN ('anna', 'info') AND $1 IS NOT NULL",
        "INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes, status,
             engine_id, applied_revision, next_run_at)
         SELECT $1, customer_id, id, 'anna', 1000, 'active', 'z', 1, now() + interval '1 day'
         FROM mail.domains WHERE name = 'one.test'",
        "INSERT INTO mail.addresses (domain_id, customer_id, local_part, mailbox_id)
         SELECT domain_id, customer_id, local_part, id FROM mail.mailboxes WHERE id = $1",
    ] {
        sqlx::query(sql).bind(new).execute(&s.w.root).await.unwrap();
    }
    for (minutes, queue, holder) in [(20, 1, s.anna), (1, 2, new)] {
        let at = OffsetDateTime::now_utc() - Duration::minutes(minutes);
        let ms = at.unix_timestamp() * 1000 - 1_632_280_000_000;
        let data = json!({"queueId": (ms << 21) + queue, "spanId": queue, "from": "a@b.example",
                          "to": ["anna@one.test"], "size": 9});
        s.take(&batch(&[event("queue.message-queued", at, &data)]))
            .await;
        let holders: Vec<Uuid> =
            sqlx::query_scalar("SELECT holder_id FROM trace.deliveries ORDER BY id DESC LIMIT 1")
                .fetch_all(&s.w.root)
                .await
                .unwrap();
        assert_eq!(holders, [holder], "{minutes} minutes ago");
    }
    // Whoever copies the mail of the one before signs in as the platform. That is nobody.
    let at = OffsetDateTime::now_utc() - Duration::minutes(1);
    let from = |listener: &str| {
        let data = json!({"accountId": 2, "listenerId": listener, "remoteIp": "203.0.113.7"});
        event("auth.success", at, &data)
    };
    assert_eq!(s.take(&batch(&[from("http")])).await.sign_ins, 0);
    assert_eq!(s.take(&batch(&[from("imaptls")])).await.sign_ins, 1);
}

/// The log of a domain goes on at its new mail server, and mail that the old one passes on is there
/// once.
#[tokio::test]
#[ignore = "needs services"]
async fn the_log_goes_on_when_a_domain_moves() {
    let s = Scene::new().await;
    let (other, moved) = (Uuid::now_v7(), Uuid::now_v7());
    for sql in [
        "INSERT INTO infrastructure.mail_nodes (id, name, hostname)
         SELECT $1, 'node02', 'mail2.platform.test' WHERE $2 IS NOT NULL",
        "INSERT INTO infrastructure.mail_moves (id, domain_id, customer_id, source_node_id,
             target_node_id, status, close_at, target_engine_id)
         SELECT $2, id, customer_id, mail_node_id, $1, 'redirecting', now(), 'x'
         FROM mail.domains WHERE name = 'one.test'",
        // Anna gets the number there that somebody of another customer has here.
        "INSERT INTO infrastructure.mail_move_items (move_id, kind, item_id, source_engine_id,
             target_engine_id)
         SELECT $2, 'mailbox', id, engine_id, CASE local_part WHEN 'anna' THEN 'f' ELSE 'w' END
         FROM mail.mailboxes WHERE local_part IN ('anna', 'bob') AND $1 IS NOT NULL",
    ] {
        sqlx::query(sql)
            .bind(other)
            .bind(moved)
            .execute(&s.w.root)
            .await
            .unwrap();
    }
    let now = OffsetDateTime::now_utc();
    let queue_id = |at: OffsetDateTime| (at.unix_timestamp() * 1000 - 1_632_280_000_000) << 21;
    let data = |id: i64, more: Value| {
        let mut data = json!({"queueId": id, "spanId": 5, "from": "a@b.example",
                              "to": "anna@one.test", "size": 9});
        let more = more.as_object().unwrap().clone();
        data.as_object_mut().unwrap().extend(more);
        data
    };
    let node02 = async |events: &[Value]| {
        take(&s.db, &countries(), "node02", &batch(events))
            .await
            .unwrap()
    };
    let passed_on = json!({"hostname": "mail2.platform.test", "queueName": "remote", "code": 250,
                           "details": "ok"});
    let sign_in = json!({"accountId": 5, "listenerId": "imaps", "remoteIp": "192.0.2.7"});
    let anna = async || s.messages(&s.owner, "&address=anna@one.test").await;

    // First while our tables still name the old server, and then when they name the new one.
    for (round, minutes) in [(1, 20), (2, 10)] {
        let at = now - Duration::minutes(minutes);
        let (old, new) = (queue_id(at), queue_id(at + Duration::seconds(3)));
        s.take(&batch(&[event(
            "queue.message-queued",
            at,
            &data(old, json!({})),
        )]))
        .await;
        s.take(&batch(&[event(
            "delivery.dsn-success",
            at,
            &data(old, passed_on.clone()),
        )]))
        .await;
        // Passed on, and the new server has not said anything yet.
        assert_eq!(anna().await.len(), round - 1);
        node02(&[
            event("queue.message-queued", at, &data(new, json!({}))),
            event(
                "message-ingest.ham",
                at,
                &data(new, json!({"accountId": 5, "mailboxId": [0]})),
            ),
            event("auth.success", at, &sign_in),
        ])
        .await;
        let found = anna().await;
        assert_eq!(found.len(), round);
        assert_eq!(found[0]["state"], "delivered");
        assert_eq!(found[0]["mailbox"], json!(s.anna));
        assert!(found[0]["other_server"].is_null());
        // The number of Anna there is nobody else's.
        assert_eq!(s.messages(&s.other_owner, "").await.len(), 0);
        if round == 1 {
            for sql in [
                "UPDATE mail.domains SET mail_node_id = $1 WHERE name = 'one.test' AND $2 IS NOT NULL",
                "UPDATE mail.mailboxes m SET engine_id = i.target_engine_id
                 FROM infrastructure.mail_move_items i
                 WHERE i.item_id = m.id AND i.move_id = $2 AND $1 IS NOT NULL",
                "UPDATE infrastructure.mail_moves SET status = 'opened', opened_at = now() - interval '15 minutes',
                     clean_at = now() + interval '7 days' WHERE id = $2 AND $1 IS NOT NULL",
            ] {
                sqlx::query(sql).bind(other).bind(moved).execute(&s.w.root).await.unwrap();
            }
        }
    }
    let count =
        "SELECT sum(count) FROM trace.sign_ins WHERE result = 'ok' AND address = '192.0.2.7'
                 AND mailbox_id = (SELECT id FROM mail.mailboxes WHERE local_part = 'anna')";
    assert_eq!(s.number(count).await, 2);

    // What the old server says late about the time before counts, for an hour.
    let late = json!({"accountId": 2, "listenerId": "imaps", "remoteIp": "192.0.2.8"});
    let report = |at| batch(&[event("auth.success", at, &late)]);
    let seen = "SELECT count(*) FROM trace.sign_ins WHERE address = '192.0.2.8'";
    s.take(&report(now - Duration::minutes(21))).await;
    assert_eq!(s.number(seen).await, 1);
    s.w.sql("DELETE FROM trace.sign_ins; UPDATE infrastructure.mail_moves SET opened_at = now() - interval '2 hours'")
        .await;
    s.take(&report(now - Duration::minutes(22))).await;
    assert_eq!(s.number(seen).await, 0);

    // The log begins with that of the old server. Its gaps count until the move and those of the
    // new server from then on.
    s.w.sql(
        "UPDATE trace.servers SET since = now() - interval '5 days', last_at = now();
         DELETE FROM trace.gaps;
         INSERT INTO trace.gaps SELECT id, now() - days * interval '1 day', now() - days * interval '1 day'
             + interval '1 hour' FROM infrastructure.mail_nodes, unnest(ARRAY[2, 4]) days;
         UPDATE infrastructure.mail_moves SET opened_at = now() - interval '3 days'",
    )
    .await;
    s.w.sql(
        "UPDATE trace.servers SET since = now() - interval '4 days 12 hours'
             WHERE mail_node_id = (SELECT id FROM infrastructure.mail_nodes WHERE name = 'node02')",
    )
    .await;
    let log = s.get(&s.owner, "mail-log").await.expect(200).data().clone();
    let begin = |value: &Value| {
        let at = OffsetDateTime::parse(value.as_str().unwrap(), &Rfc3339).unwrap();
        (OffsetDateTime::now_utc() - at).whole_hours()
    };
    let gaps: Vec<i64> = log["gaps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|gap| begin(&gap["from"]))
        .collect();
    assert_eq!((begin(&log["since"]), gaps), (120, vec![48, 96]));
}

#[tokio::test]
#[ignore = "needs services"]
async fn gaps_are_told() {
    let s = Scene::new().await;
    let now = OffsetDateTime::now_utc();
    let alive = |ago: i64| {
        let at = now - Duration::minutes(ago);
        batch(&[event(
            "telemetry.metrics-collected",
            at,
            &json!({"elapsed": 5}),
        )])
    };
    let known = async || {
        let data = s.get(&s.owner, "mail-log").await.expect(200).data().clone();
        (
            data["since"].clone(),
            data["gaps"].as_array().unwrap().len(),
        )
    };
    assert_eq!(known().await, (Value::Null, 0));
    s.take(&alive(120)).await;
    s.take(&alive(115)).await;
    // Nothing for two hours, and it has not come back.
    let (since, gaps) = known().await;
    assert!(since.is_string());
    assert_eq!(gaps, 1);
    s.take(&alive(60)).await;
    s.take(&alive(55)).await;
    s.take(&alive(1)).await;
    assert_eq!(known().await.1, 2);
    // A clock that ran ahead does not hide the next gap for ever.
    s.take(&alive(-600)).await;
    s.w.sql("UPDATE trace.servers SET last_at = now() + interval '10 hours'")
        .await;
    s.take(&alive(0)).await;
    let ahead = "SELECT count(*) FROM trace.servers WHERE last_at > now() + interval '1 minute'";
    assert_eq!(s.number(ahead).await, 0);
    // The server says itself that it threw reports away.
    let lost = json!({"details": "Webhook queue full, discarded events"});
    let at = OffsetDateTime::now_utc() + Duration::seconds(1);
    s.take(&batch(&[event("telemetry.webhook-error", at, &lost)]))
        .await;
    assert!(s.number("SELECT count(*) FROM trace.gaps").await >= 3);
    // Nobody can have signed in before the mailbox was there.
    let of_anna = async || {
        let path = format!("mailboxes/{}/sign-ins", s.anna);
        let data = s.get(&s.owner, &path).await.expect(200).data().clone();
        data["gaps"].as_array().unwrap().clone()
    };
    let made = async |ago: i64| {
        let at = now - Duration::minutes(ago);
        sqlx::query("UPDATE mail.mailboxes SET created_at = $2 WHERE id = $1")
            .bind(s.anna)
            .bind(at)
            .execute(&s.w.root)
            .await
            .unwrap();
        at.unix_timestamp()
    };
    made(300).await;
    let all = of_anna().await.len();
    made(57).await;
    assert_eq!(of_anna().await.len(), all - 1, "the gap before is none");
    let begins = made(30).await;
    let gaps = of_anna().await;
    let from = gaps.last().unwrap()["from"].as_str().unwrap();
    let from = OffsetDateTime::parse(from, &Rfc3339).unwrap();
    assert_eq!(from.unix_timestamp(), begins, "and one is shorter");
    // Others see nothing of a server where they have no domain.
    let customer = s.w.customer(None).await;
    let mut tx = scoped(&s.w, &format!("customer:{customer}")).await;
    let seen: i64 = sqlx::query_scalar("SELECT count(*) FROM trace.gaps")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(seen, 0);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_broken_log_does_not_stop_the_protection() {
    let s = Scene::new().await;
    let secrets = BTreeMap::from([(NODE.to_owned(), SECRET.into())]);
    let hooks = mail_log::router(&s.db, &countries(), secrets.clone())
        .merge(mail_events::router(&s.db, secrets));
    let post = async |hooks: &Router, hook: &str, body: &[u8], secret: &str| {
        let key = Key::new(HMAC_SHA256, secret.as_bytes());
        let request = Request::post(format!("/hooks/{hook}/{NODE}"))
            .header("content-length", body.len())
            .header("x-signature", STANDARD.encode(hmac::sign(&key, body)))
            .body(Body::from(body.to_vec()))
            .unwrap();
        let answer = hooks.clone().oneshot(request).await.unwrap();
        answer.status().as_u16()
    };
    let body = &s.batches[1];
    assert_eq!(post(&hooks, "mail-log", body, "another secret").await, 401);
    assert!(s.stored().await.is_empty());
    assert_eq!(post(&hooks, "mail-log", body, SECRET).await, 204);
    assert!(!s.stored().await.is_empty());
    // Broken for ever, so the server need not send it again.
    assert_eq!(post(&hooks, "mail-log", b"{}", SECRET).await, 204);
    s.w.sql("ALTER TABLE trace.batches RENAME TO away").await;
    assert_eq!(post(&hooks, "mail-log", &s.batches[2], SECRET).await, 503);
    assert_eq!(
        post(&hooks, "mail-events", &s.batches[2], SECRET).await,
        204
    );
    s.w.sql("ALTER TABLE trace.away RENAME TO batches").await;
    // Somebody holds the log for a long time.
    let mut held = s.w.root.begin().await.unwrap();
    sqlx::query("LOCK TABLE trace.deliveries, trace.servers IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *held)
        .await
        .unwrap();
    let waiting: Vec<_> = (3..20)
        .map(|n| {
            let (hooks, body) = (hooks.clone(), s.batches[n].clone());
            tokio::spawn(async move { post(&hooks, "mail-log", &body, SECRET).await })
        })
        .collect();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let soon = std::time::Duration::from_secs(3);
    let abuse = post(&hooks, "mail-events", &s.batches[4], SECRET);
    assert_eq!(tokio::time::timeout(soon, abuse).await.unwrap(), 204);
    held.rollback().await.unwrap();
    for one in waiting {
        assert_eq!(one.await.unwrap(), 204);
    }
    let unknown = take(&s.db, &countries(), "node77", &s.batches[1]).await;
    assert!(matches!(unknown, Err(IngestError::UnknownNode)));
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_search_that_takes_too_long_is_ended() {
    let s = Scene::new().await;
    let mut held = s.w.root.begin().await.unwrap();
    sqlx::query("LOCK TABLE trace.deliveries IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *held)
        .await
        .unwrap();
    let reply = s.get(&s.owner, "mail-log").await;
    let reply = reply.expect_error(422, "VALIDATION_FAILED");
    let message = reply.body["error"]["fields"]["from"].as_str().unwrap();
    assert!(message.starts_with("This takes too long"), "{message}");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_period_is_never_longer_than_the_log() {
    let s = Scene::new().await;
    let now = OffsetDateTime::now_utc();
    let from = |days: i64| text(now - Duration::days(days));
    for (query, status) in [
        (format!("from={}", from(8)), 422),
        (format!("from={}", from(6)), 200),
        (format!("from={}&address=anna@one.test", from(30)), 200),
        (format!("from={}&address=anna@one.test", from(32)), 422),
        (
            "from=0001-01-01T00:00:00Z&address=anna@one.test".into(),
            422,
        ),
        (
            "from=9999-12-31T23:59:59Z&to=9999-12-31T23:59:59Z".into(),
            422,
        ),
        ("other=ab".into(), 422),
        ("direction=away".into(), 422),
        ("limit=0".into(), 422),
    ] {
        s.get(&s.owner, &format!("mail-log?{query}"))
            .await
            .expect(status);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn days_go_when_they_are_old_and_the_time_is_sure() {
    let s = Scene::new().await;
    s.w.sql(
        "DO $$ DECLARE place text; BEGIN
             FOREACH place IN ARRAY ARRAY['deliveries', 'sign_ins', 'unknown_recipients'] LOOP
                 FOR n IN 29..33 LOOP
                     EXECUTE format('CREATE TABLE trace.%I PARTITION OF trace.%I FOR VALUES FROM (%L) TO (%L)',
                         place || '_' || to_char(current_date - n, 'YYYYMMDD'), place, current_date - n,
                         current_date - n + 1);
                 END LOOP;
             END LOOP; END $$;
         ALTER TABLE trace.deliveries OWNER TO platform_owner;",
    )
    .await;
    let old = "SELECT count(*) FROM pg_class WHERE relkind = 'r' AND relname ~ '^(deliveries|sign_ins|unknown_recipients)_'
               AND right(relname, 8) < to_char((now() AT TIME ZONE 'UTC')::date - 30, 'YYYYMMDD')";
    let before = s.number(old).await;
    assert!(before >= 9 - 3, "{before}");
    s.w.clock_jumps().await;
    assert!(!turn_days(&s.db, 30).await.unwrap());
    assert!(!s.w.look_at_clock().await);
    assert!(!turn_days(&s.db, 30).await.unwrap());
    assert_eq!(s.number(old).await, before);
    s.w.waiting_is_over().await;
    let mut runs = 0;
    while turn_days(&s.db, 30).await.unwrap() {
        runs += 1;
        assert!(runs < 40);
    }
    assert_eq!(s.number(old).await, 0);
    assert_eq!(runs, before);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_customer_takes_its_log_along_and_can_have_it_erased() {
    let s = Scene::new().await;
    s.take_all().await;
    s.w.sql("DELETE FROM trace.sign_in_countries").await;
    s.w.sql(COUNTRIES).await;
    s.w.sql(REFUSED).await;
    s.w.sql(ADDRESSES).await;
    let mut out = Vec::new();
    export_customer(&s.db, s.two, &mut out).await.unwrap();
    let all: Value = serde_json::from_slice(&out).unwrap();
    for part in [
        "mail_log",
        "countries_of_sign_ins",
        "refused_because_of_their_network",
        "addresses_with_many_refusals",
    ] {
        assert!(!all[part].as_array().unwrap().is_empty(), "{part}");
    }
    for hidden in ["bob@one.test", "ext@foreign.example"] {
        assert!(!all.to_string().contains(hidden), "{hidden}");
    }
    let rows = async |customer: Uuid| {
        let mut count = 0;
        for table in [
            "deliveries",
            "sign_ins",
            "unknown_recipients",
            "last_sign_ins",
            "sign_in_countries",
            "wrong_networks",
            "refused_addresses",
        ] {
            let sql = format!("SELECT count(*) FROM trace.{table} WHERE customer_id = $1");
            count += sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql))
                .bind(customer)
                .fetch_one(&s.w.root)
                .await
                .unwrap();
        }
        count
    };
    let (one, two) = (rows(s.one).await, rows(s.two).await);
    assert!(one > 10 && two > 0);
    let mut owner = s.w.root.begin().await.unwrap();
    sqlx::query("SELECT set_config('role', 'platform_owner', true), set_config('app.scope', 'platform', true)")
        .execute(&mut *owner)
        .await
        .unwrap();
    let mut runs = 0;
    while sqlx::query_scalar::<_, bool>("SELECT trace.erase($1, 3)")
        .bind(s.one)
        .fetch_one(&mut *owner)
        .await
        .unwrap()
    {
        runs += 1;
        assert!(runs < 1000);
    }
    owner.commit().await.unwrap();
    assert!(runs > 3, "{runs}");
    assert_eq!((rows(s.one).await, rows(s.two).await), (0, two));
}

async fn file(s: &Scene, token: &str, path: &str) -> Vec<String> {
    let reply = s.get(token, path).await.expect(200);
    assert_eq!(reply.headers["content-type"], "text/csv; charset=utf-8");
    let disposition = reply.headers["content-disposition"].to_str().unwrap();
    assert!(disposition.starts_with("attachment; filename=\""));
    assert_eq!(reply.headers["cache-control"], "no-store");
    let text = String::from_utf8(reply.bytes).unwrap();
    let text = text.strip_prefix('\u{feff}').unwrap();
    text.lines().map(str::to_owned).collect()
}

#[tokio::test]
#[ignore = "needs services"]
async fn lists_as_files() {
    let s = Scene::new().await;
    s.take_all().await;
    s.w.sql("UPDATE mail.mailboxes SET display_name = '=1+1', used_bytes = 1572864, quota_bytes = 1073741824 WHERE local_part = 'anna'")
        .await;
    let mailboxes = file(&s, &s.seller, "mailboxes/export").await;
    assert_eq!(
        mailboxes[0],
        "Address,Name,Kind,Customer,State,Aliases,Used (MB),Allowed (MB),Used (%),Last sign-in (IST),Created (IST),Automatic reply,Two-step sign-in,Two-step sign-in until (IST),Allowed networks"
    );
    assert_eq!(mailboxes.len(), 4);
    let anna = mailboxes
        .iter()
        .find(|line| line.starts_with("anna@"))
        .unwrap();
    let cells: Vec<&str> = anna.split(',').collect();
    assert_eq!(
        [
            cells[1], cells[2], cells[4], cells[5], cells[6], cells[7], cells[8]
        ],
        [
            "'=1+1",
            "Person",
            "active",
            "info@one.test",
            "1.5",
            "1024",
            "0"
        ]
    );
    assert_eq!(cells[9].len(), "2027-01-31 14:05:00".len(), "{anna}");
    assert_eq!(file(&s, &s.other_seller, "mailboxes/export").await.len(), 3);
    s.w.sql("UPDATE mail.mailboxes SET kind = 'shared' WHERE local_part = 'bob'")
        .await;
    for token in [&s.platform, &s.seller, &s.owner] {
        let shared = file(&s, token, "mailboxes/export?kind=shared").await;
        assert_eq!(shared.len(), 2);
        assert!(shared[1].starts_with("bob@one.test,,Shared,"), "{shared:?}");
        let list = s.get(token, "mailboxes?kind=shared").await.expect(200);
        assert_eq!(list.data().as_array().unwrap().len(), 1);
    }
    let people = file(&s, &s.seller, "mailboxes/export?kind=person").await;
    assert_eq!(people.len(), 3);
    assert!(people.iter().all(|line| !line.starts_with("bob@")));
    for (query, name) in [
        ("", "mailboxes"),
        ("?kind=person", "mailboxes"),
        ("?kind=shared", "shared-mailboxes"),
        ("?nearly_full=true", "nearly-full-mailboxes"),
    ] {
        let reply = s
            .get(&s.other_seller, &format!("mailboxes/export{query}"))
            .await;
        let reply = reply.expect(200);
        assert_eq!(
            reply.headers["content-disposition"],
            format!("attachment; filename=\"{name}.csv\"")
        );
    }
    s.get(&s.seller, "mailboxes/export?kind=robot")
        .await
        .expect(422);
    assert_eq!(
        file(&s, &s.seller, "mailboxes/export?nearly_full=true")
            .await
            .len(),
        1
    );
    assert_eq!(file(&s, &s.platform, "mailboxes/export").await.len(), 6);

    let customers = file(&s, &s.seller, "customers/export").await;
    assert_eq!(
        customers[0],
        "Name,State,Reseller,Email,Phone,Domains,Mailboxes,Used (MB),Created (IST)"
    );
    assert_eq!(customers.len(), 2);
    assert!(customers[1].contains(",1,3,1.5,"), "{}", customers[1]);
    s.get(&s.owner, "customers/export")
        .await
        .expect_error(403, "FORBIDDEN");

    let log = file(&s, &s.owner, "audit-logs/export").await;
    assert_eq!(
        log[0],
        "Time (IST),Category,What,Person,Email,About,ID,IP address,Detail (times in IST)"
    );
    let own = log
        .iter()
        .find(|line| line.contains(",Downloaded the list of mailboxes,"))
        .unwrap();
    assert!(own.contains(",Safety of accounts,"), "{own}");
    assert!(
        own.contains(",Customer,") && own.contains("Lines: "),
        "{own}"
    );
    assert!(
        !log.iter()
            .any(|line| line.contains("list_exported") || line.contains("null"))
    );
    // Each file is noted for whoever took it.
    for (action, count) in [
        ("mailbox.list_exported", 12),
        ("customer.list_exported", 1),
        ("audit_log.exported", 1),
    ] {
        let noted: i64 =
            sqlx::query_scalar("SELECT count(*) FROM audit.audit_logs WHERE action = $1")
                .bind(action)
                .fetch_one(&s.w.root)
                .await
                .unwrap();
        assert_eq!(noted, count, "{action}");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn mailboxes_that_are_nearly_full_or_unused() {
    let s = Scene::new().await;
    let addresses = async |token: &str, query: &str| {
        let reply = s
            .get(token, &format!("mailboxes?{query}"))
            .await
            .expect(200);
        let list = reply.data().as_array().unwrap().clone();
        let mut found: Vec<String> = list
            .iter()
            .map(|one| one["address"].as_str().unwrap().to_owned())
            .collect();
        found.sort();
        found
    };
    s.w.sql(
        "UPDATE mail.mailboxes SET used_bytes = CASE local_part WHEN 'full' THEN 800 ELSE 799 END",
    )
    .await;
    for token in [&s.platform, &s.seller, &s.owner] {
        assert_eq!(
            addresses(token, "nearly_full=true").await,
            ["full@one.test"]
        );
    }
    let day = |days: i64| (OffsetDateTime::now_utc() - Duration::days(days)).date();
    let unused = |days: i64| format!("unused_since={}", day(days));
    // Nothing is known yet.
    let reply = s.get(&s.owner, &format!("mailboxes?{}", unused(3))).await;
    let reply = reply.expect_error(422, "VALIDATION_FAILED");
    let known = |reply: &Reply| reply.body["error"]["fields"]["unused_since"].clone();
    assert_eq!(known(&reply), "No sign-ins are known yet.");
    s.take_all().await;
    s.w.sql("UPDATE trace.servers SET since = now() - interval '10 days'")
        .await;
    let reply = s.get(&s.owner, &format!("mailboxes?{}", unused(20))).await;
    let reply = reply.expect_error(422, "VALIDATION_FAILED");
    // The first whole day in India.
    let first: String = sqlx::query_scalar(
        "SELECT to_char((min(since) AT TIME ZONE 'Asia/Kolkata')::date + 1, 'FMDD FMMonth YYYY') FROM trace.servers",
    )
    .fetch_one(&s.w.root)
    .await
    .unwrap();
    assert_eq!(
        known(&reply),
        format!("Sign-ins are known only since {first}.")
    );
    // One came before and stayed away, the others never did.
    s.w.sql(
        "INSERT INTO trace.last_sign_ins (mailbox_id, way, customer_id, at)
         SELECT id, 'imap', customer_id, now() - interval '9 days' FROM mail.mailboxes WHERE local_part = 'full'",
    )
    .await;
    let list = s
        .get(&s.owner, &format!("mailboxes?{}", unused(3)))
        .await
        .expect(200);
    for one in list.data().as_array().unwrap() {
        let came = one["address"] == "full@one.test";
        assert_eq!(one["last_sign_in_at"].is_string(), came, "{one}");
    }
    let plain = s.get(&s.owner, "mailboxes").await.expect(200);
    assert!(
        plain
            .data()
            .as_array()
            .unwrap()
            .iter()
            .all(|one| one["last_sign_in_at"].is_null())
    );
    s.w.sql("UPDATE mail.mailboxes SET kind = 'shared' WHERE local_part = 'dev'")
        .await;
    let own = addresses(&s.owner, &unused(3)).await;
    assert!(own.contains(&"full@one.test".to_owned()), "{own:?}");
    assert!(!own.contains(&"anna@one.test".to_owned()), "{own:?}");
    let all = addresses(&s.platform, &unused(3)).await;
    assert!(
        !all.contains(&"dev@two.test".to_owned()),
        "a shared one has no sign-in of its own"
    );
    s.w.sql("UPDATE mail.mailboxes SET created_at = now() WHERE local_part = 'full'")
        .await;
    let own = addresses(&s.owner, &unused(3)).await;
    assert!(
        !own.contains(&"full@one.test".to_owned()),
        "a new one: {own:?}"
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn sign_ins_in_lists_need_the_right_to_the_log() {
    let s = Scene::new().await;
    s.take_all().await;
    s.w.sql("UPDATE trace.servers SET since = now() - interval '10 days'")
        .await;
    let day = (OffsetDateTime::now_utc() - Duration::days(3)).date();
    let unused = format!("mailboxes?unused_since={day}");
    let unused_file = format!("mailboxes/export?unused_since={day}");
    let staff = s.w.user(Home::Customer(s.one), "CUSTOMER_STAFF").await;
    let grant = json!({"permissions": ["mailboxes:read"]});
    let path = format!("/api/v1/users/{}/permissions", staff.id);
    // Permissions need a second factor.
    let (staff, _) = s.w.enable_mfa(&s.w.sign_in(&staff).await).await;
    let granted = s.w.call("PUT", &path).token(&s.owner).json(grant);
    granted.send().await.expect(200);
    let seller: Uuid = sqlx::query_scalar(
        "SELECT u.id FROM identity.users u JOIN customer.customers c USING (reseller_id)
         WHERE c.id = $1",
    )
    .bind(s.one)
    .fetch_one(&s.w.root)
    .await
    .unwrap();
    let key = s.w.api_key(seller, &["mailboxes:read"]).await;
    for token in [&staff, &key] {
        for path in [&unused, &unused_file] {
            s.get(token, path).await.expect_error(403, "FORBIDDEN");
        }
        s.get(token, "mailboxes").await.expect(200);
        let lines = file(&s, token, "mailboxes/export").await;
        assert_eq!(
            lines[0],
            "Address,Name,Kind,Customer,State,Aliases,Used (MB),Allowed (MB),Used (%),Created (IST),Automatic reply,Two-step sign-in,Two-step sign-in until (IST),Allowed networks"
        );
        assert!(lines.iter().all(|line| line.split(',').count() == 14));
    }
    let looks = "SELECT count(*) FROM audit.audit_logs WHERE action LIKE 'mail_log.%'";
    assert_eq!(s.number(looks).await, 0);

    // Whoever may see them is noted in the log of each customer, support as well.
    let agent = s.w.user(Home::Platform, "SUPPORT_AGENT").await;
    let agent = s.w.sign_in(&agent).await;
    let opened = s.w.opened(&agent, s.one).await;
    for (token, path, more) in [
        (&s.owner, &unused, 1),
        (&s.seller, &unused, 1),
        (&opened, &unused, 1),
        (&s.seller, &unused_file, 1),
        // This is noted as the export that it is.
        (&s.owner, &unused_file, 0),
    ] {
        let before = s.number(looks).await;
        s.get(token, path).await.expect(200);
        assert_eq!(s.number(looks).await, before + more, "{path}");
    }
    let log = s.get(&s.owner, "audit-logs?limit=200").await.expect(200);
    let entries = log.data().as_array().unwrap();
    let of = |action: &str| {
        let found = entries.iter().filter(|entry| entry["action"] == action);
        found.cloned().collect::<Vec<Value>>()
    };
    let seen = of("mail_log.sign_ins_viewed");
    assert_eq!(seen.len(), 3);
    // The file that the reseller took says so to the customer, with a word of its own.
    let taken = of("mail_log.sign_ins_exported");
    assert_eq!(taken.len(), 1, "{taken:?}");
    assert_eq!(taken[0]["resource_type"], "customer");
    assert_eq!(taken[0]["detail"]["unused_since"], day.to_string());
    assert!(
        seen.iter()
            .all(|entry| entry["detail"]["unused_since"] == day.to_string()),
        "{seen:?}"
    );
    let exported = of("mailbox.list_exported");
    assert_eq!(exported.len(), 2, "{exported:?}");
    assert_eq!(exported[0]["detail"]["last_sign_ins"], true);
    assert_eq!(exported[1]["detail"]["last_sign_ins"], false);
    // The other customer was not looked at.
    let other = s.get(&s.other_owner, "audit-logs?limit=200").await;
    assert!(!other.expect(200).body.to_string().contains("mail_log."));
}

/// Of the recording, whose times are moved.
#[tokio::test]
#[ignore = "needs services"]
async fn the_times_are_those_of_the_mail_server() {
    let s = Scene::new().await;
    s.take_all().await;
    let rows = s
        .messages(&s.owner, "&address=anna@one.test&direction=sent")
        .await;
    let first = rows.last().unwrap();
    let at = OffsetDateTime::parse(first["at"].as_str().unwrap(), &Rfc3339).unwrap();
    assert_eq!((at - s.later).unix_timestamp(), RECORDED_AT);
    let node: Uuid = sqlx::query_scalar("SELECT DISTINCT mail_node_id FROM trace.deliveries")
        .fetch_one(&s.w.root)
        .await
        .unwrap();
    assert_eq!(node, s.node);
}

/// A message that the server took at this time, and its number.
fn queued(at: OffsetDateTime, number: i64, to: &[&str]) -> (u64, Value) {
    let ms = at.unix_timestamp() * 1000 - 1_632_280_000_000;
    let id = u64::try_from((ms << 21) + number).unwrap();
    let data = json!({"queueId": id, "spanId": 5, "from": "anna@one.test", "to": to, "size": 9,
                      "accountId": 2, "nextRetry": at.format(&Rfc3339).unwrap()});
    (id, event("queue.authenticated-message-queued", at, &data))
}

impl Scene {
    /// What the log of a customer says: recipient, state and reason.
    async fn says(&self, token: &str, query: &str) -> Vec<(String, String, Value)> {
        let word = |value: &Value| value.as_str().unwrap().to_owned();
        let found = self.messages(token, query).await;
        let mut found: Vec<_> = found
            .iter()
            .map(|one| (word(&one["to"]), word(&one["state"]), one["reason"].clone()))
            .collect();
        found.sort_by(|a, b| a.0.cmp(&b.0));
        found
    }

    async fn stop_anna(&self) -> Result<(), CancelError> {
        let engine = (&*self.w.engine as &dyn MailEngine, NODE);
        cancel_mail_of(&self.db, engine, self.anna, &["anna@one.test".into()]).await
    }
}

fn is(to: &str, state: &str, reason: Value) -> (String, String, Value) {
    (to.into(), state.into(), reason)
}

#[tokio::test]
#[ignore = "needs services"]
async fn mail_of_a_blocked_mailbox_is_cancelled_in_the_log() {
    let s = Scene::new().await;
    let at = OffsetDateTime::now_utc() - Duration::minutes(9);
    let (away, first) = queued(at, 1, &["x@foreign.example", "carla@two.test"]);
    let (late, second) = queued(at, 2, &["y@foreign.example"]);
    let (arrived, third) = queued(at, 3, &["z@foreign.example"]);
    s.take(&batch(&[first, third])).await;
    // The log could not write it down: the block does not wait for that.
    s.w.engine
        .waiting
        .lock()
        .unwrap()
        .insert(arrived, "anna@one.test".into());
    s.w.sql("ALTER TABLE trace.cancelled RENAME TO elsewhere")
        .await;
    s.stop_anna().await.unwrap();
    assert!(s.w.engine.waiting.lock().unwrap().is_empty());
    s.w.sql("ALTER TABLE trace.elsewhere RENAME TO cancelled")
        .await;
    // Whoever stops a mailbox may hold its row meanwhile, as a recovery does.
    let mut held = s.w.root.begin().await.unwrap();
    sqlx::query("SELECT FROM mail.mailboxes WHERE id = $1 FOR UPDATE")
        .bind(s.anna)
        .execute(&mut *held)
        .await
        .unwrap();

    for id in [away, late] {
        s.w.engine
            .waiting
            .lock()
            .unwrap()
            .insert(id, "anna@one.test".into());
    }
    // It breaks off in the middle: nothing is claimed yet.
    *s.w.engine.cannot_cancel.lock().unwrap() = Some(MailError::Busy);
    s.stop_anna().await.unwrap_err();
    let waits = |to| is(to, "waiting", Value::Null);
    let before = ["carla@two.test", "x@foreign.example", "z@foreign.example"].map(waits);
    assert_eq!(s.says(&s.owner, "").await, before);
    *s.w.engine.cannot_cancel.lock().unwrap() = None;
    // The server had done it, although nobody heard so.
    s.w.engine.waiting.lock().unwrap().remove(&away);
    s.stop_anna().await.unwrap();
    let left = "SELECT count(*) FROM trace.cancelled WHERE NOT done";
    assert_eq!(s.number(left).await, 0);
    held.rollback().await.unwrap();

    // One is reported only now.
    s.take(&batch(&[second])).await;
    let why = json!("sending_stopped");
    let cancelled = |to| is(to, "cancelled", why.clone());
    let all = [
        cancelled("carla@two.test"),
        cancelled("x@foreign.example"),
        cancelled("y@foreign.example"),
        waits("z@foreign.example"),
    ];
    assert_eq!(s.says(&s.owner, "").await, all);
    assert_eq!(s.says(&s.seller, "&address=anna@one.test").await, all);
    assert_eq!(s.says(&s.owner, "&problems=true").await, all[..3]);
    let one = &s.messages(&s.owner, "&problems=true").await[0];
    assert_eq!(
        (&one["next_try"], &one["answer"]),
        (&Value::Null, &Value::Null)
    );
    // Who should have got it does not learn that the mailbox is blocked.
    let neutral = [is("carla@two.test", "cancelled", Value::Null)];
    assert_eq!(s.says(&s.other_owner, "").await, neutral);
    let seen = s.get(&s.other_owner, "mail-log").await.body.to_string();
    assert!(
        !seen.contains("sending_stopped") && !seen.contains("foreign"),
        "{seen}"
    );
    let mut out = Vec::new();
    export_customer(&s.db, s.two, &mut out).await.unwrap();
    let file: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(file["mail_log"][0]["state"], "cancelled");

    // It had left the queue before we came. The word of the server counts.
    let done = json!({"queueId": away, "spanId": 6, "from": "anna@one.test",
                      "to": "x@foreign.example", "code": 250, "hostname": "mx.foreign.example"});
    let done = event("delivery.dsn-success", at + Duration::SECOND, &done);
    s.take(&batch(&[done])).await;
    assert_eq!(s.says(&s.owner, "").await[1].1, "delivered");
}

#[tokio::test]
#[ignore = "needs services"]
async fn what_the_platform_takes_out_is_cancelled_in_the_log() {
    let s = Scene::new().await;
    let at = OffsetDateTime::now_utc() - Duration::minutes(9);
    let (id, one) = queued(at, 1, &["x@foreign.example"]);
    let (other, two) = queued(at, 2, &["y@foreign.example"]);
    s.take(&batch(&[one, two])).await;
    let cancel = async |id: u64, status: u16| {
        let path = format!("/api/v1/mail-nodes/{}/queue/{}", s.node, id_text(id));
        let reply = s.w.call("DELETE", &path).token(&s.platform).send().await;
        reply.expect(status);
    };
    let waits = |to| is(to, "waiting", Value::Null);
    let cancelled = |to| is(to, "cancelled", Value::Null);
    let (x, y) = ("x@foreign.example", "y@foreign.example");
    for (error, status) in [(MailError::Busy, 409), (MailError::NotFound, 404)] {
        *s.w.queue.fails.lock().unwrap() = Some(error);
        cancel(id, status).await;
        assert_eq!(s.number("SELECT count(*) FROM trace.cancelled").await, 0);
    }
    // Nobody heard whether it was done, and the next attempt does not find the message.
    *s.w.queue.fails.lock().unwrap() = Some(MailError::Unavailable("gone".into()));
    cancel(id, 503).await;
    assert_eq!(s.says(&s.owner, "").await, [waits(x), waits(y)]);
    *s.w.queue.fails.lock().unwrap() = Some(MailError::NotFound);
    cancel(id, 404).await;
    assert_eq!(s.says(&s.owner, "").await, [cancelled(x), waits(y)]);
    *s.w.queue.fails.lock().unwrap() = None;
    cancel(other, 204).await;
    assert_eq!(s.says(&s.owner, "").await, [cancelled(x), cancelled(y)]);
    // Also when its domain has moved to another server since.
    s.w.sql(
        "INSERT INTO infrastructure.mail_nodes (id, name, hostname) VALUES (uuidv7(), 'other', 'other.test');
         UPDATE mail.domains SET mail_node_id = (SELECT id FROM infrastructure.mail_nodes WHERE name = 'other')",
    )
    .await;
    assert_eq!(s.says(&s.owner, "").await, [cancelled(x), cancelled(y)]);
    // Who has nothing to do with the message sees nothing of it.
    let mut tx = scoped(&s.w, &format!("customer:{}", s.two)).await;
    let seen: i64 = sqlx::query_scalar("SELECT count(*) FROM trace.cancelled")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(seen, 0);
}

#[tokio::test]
#[ignore = "needs services"]
async fn what_the_queue_cannot_have_any_more_is_not_known() {
    let s = Scene::new().await;
    let now = OffsetDateTime::now_utc();
    let old = now - Duration::days(5);
    s.w.sql(
        "DO $$ BEGIN FOR n IN 1..6 LOOP
             IF to_regclass('trace.deliveries_' || to_char(current_date - n, 'YYYYMMDD')) IS NULL THEN
                 EXECUTE format('CREATE TABLE trace.%I PARTITION OF trace.deliveries FOR VALUES FROM (%L) TO (%L)',
                     'deliveries_' || to_char(current_date - n, 'YYYYMMDD'), current_date - n, current_date - n + 1);
             END IF; END LOOP; END $$",
    )
    .await;
    let (_, young) = queued(now - Duration::days(2), 1, &["a@foreign.example"]);
    let (_, forgotten) = queued(old, 2, &["b@foreign.example"]);
    // Its sender chose a time for sending.
    let (_, mut planned) = queued(old, 3, &["c@foreign.example"]);
    planned["data"]["nextRetry"] = json!((now - Duration::days(2)).format(&Rfc3339).unwrap());
    let (_, mut far) = queued(old, 4, &["d@foreign.example"]);
    far["data"]["nextRetry"] = json!((now + Duration::days(9)).format(&Rfc3339).unwrap());
    let (delayed, first) = queued(old, 5, &["e@foreign.example"]);
    let tried = json!({"queueId": delayed, "spanId": 6, "from": "anna@one.test",
                       "to": "e@foreign.example", "reason": "Connection refused",
                       "nextRetry": (old + Duration::hours(1)).format(&Rfc3339).unwrap()});
    let tried = event("delivery.dsn-temp-fail", old + Duration::MINUTE, &tried);
    let events = [young, forgotten, planned, far, first, tried];
    for one in events {
        s.take(&batch(&[one])).await;
    }
    let found = s.says(&s.owner, "&address=anna@one.test").await;
    let states: Vec<&str> = found.iter().map(|one| one.1.as_str()).collect();
    assert_eq!(
        states,
        ["waiting", "unknown", "waiting", "waiting", "unknown"]
    );
    let query = "&address=anna@one.test&problems=true";
    let problems = s.says(&s.owner, query).await;
    let problems: Vec<&str> = problems.iter().map(|one| &one.0[..1]).collect();
    assert_eq!(problems, ["b", "e"]);
    for one in s.messages(&s.owner, query).await {
        assert_eq!(one["next_try"], Value::Null);
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_server_that_was_started_again_leaves_a_gap() {
    let s = Scene::new().await;
    // The mail server knows whole seconds.
    let now = OffsetDateTime::now_utc().replace_nanosecond(0).unwrap();
    let ago = |minutes: i64| now - Duration::minutes(minutes);
    let sign = |at| event("telemetry.metrics-collected", at, &json!({"elapsed": 5}));
    let started = |at| event("server.startup", at, &json!({}));
    let gaps = async || {
        let data = s.get(&s.owner, "mail-log").await.expect(200).data().clone();
        let gaps = data["gaps"].as_array().unwrap().clone();
        let time = |value: &Value| {
            OffsetDateTime::parse(value.as_str().unwrap(), &Rfc3339)
                .unwrap()
                .unix_timestamp()
        };
        let times = gaps
            .iter()
            .map(|gap| (time(&gap["from"]), time(&gap["to"])));
        times.collect::<Vec<_>>()
    };
    let whole =
        |from: OffsetDateTime, to: OffsetDateTime| (from.unix_timestamp(), to.unix_timestamp());
    // The first start of all is no gap: nothing was known before.
    s.take(&batch(&[started(ago(10)), sign(ago(9))])).await;
    assert_eq!(gaps().await, []);
    s.take(&batch(&[sign(ago(8))])).await;
    let again = batch(&[started(ago(5)), sign(ago(4))]);
    s.take(&again).await;
    assert_eq!(gaps().await, [whole(ago(8), ago(5))]);
    // The same report once more, and an ordinary one.
    s.take(&again).await;
    s.take(&batch(&[sign(ago(1))])).await;
    assert_eq!(gaps().await, [whole(ago(8), ago(5))]);
    // Two that overlap are one for the reader, for example those of two servers.
    let more = "INSERT INTO trace.gaps SELECT id, to_timestamp($1), to_timestamp($2)
                FROM infrastructure.mail_nodes WHERE name = 'node01'";
    for (from, to) in [(ago(7), ago(3)), (ago(2), ago(1))] {
        sqlx::query(more)
            .bind(from.unix_timestamp() as f64)
            .bind(to.unix_timestamp() as f64)
            .execute(&s.w.root)
            .await
            .unwrap();
    }
    assert_eq!(gaps().await, [whole(ago(2), ago(1)), whole(ago(8), ago(3))]);
}
