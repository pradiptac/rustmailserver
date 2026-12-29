//! 30 days of mail of 10,000 mailboxes: how long a search takes, and whether the reports of a
//! busy mail server are taken in as fast as they come. Needs the database of
//! `scripts/test-mail-log-load.sh`, which runs this.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)] // it prints its table

use std::time::Instant;

use resellermail_core::{Client, CustomerId, PageRequest, SessionId, UserId};
use resellermail_countries::Countries;
use resellermail_mail_engine::id_text;
use resellermail_mail_log::{MailLog, Period, Search, take};
use resellermail_rbac::{Access, Credential, Db, Identity, Permission, Role, Stage, Tenant};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgConnectOptions};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

/// One customer has 1,000 mailboxes, 450 have 20 each.
const PEOPLE: &str = "
INSERT INTO infrastructure.mail_nodes (id, name, hostname) VALUES (md5('node')::uuid, 'node01', 'mail.load.test');
INSERT INTO customer.customers (id, name) SELECT md5('c' || c)::uuid, 'Customer ' || c FROM generate_series(0, 450) c;
INSERT INTO mail.domains (id, customer_id, name, status, verified_at, mail_node_id, engine_id, engine_enabled, next_run_at)
SELECT md5('d' || c)::uuid, md5('c' || c)::uuid, 'company' || c || '.example', 'active', now(), md5('node')::uuid, 'd' || c, true, 'infinity'
FROM generate_series(0, 450) c;
INSERT INTO identity.users (id, tenant_kind, customer_id, email, display_name, status)
VALUES (md5('user')::uuid, 'customer', md5('c0')::uuid, 'load@company0.example', 'Load', 'invited');";
const MAILBOXES: [&str; 2] = ["
INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes, status, engine_id, applied_revision, next_run_at)
SELECT md5('m' || m)::uuid, md5('c' || c)::uuid, md5('d' || c)::uuid, 'person' || m, 1000000000, 'active', engine, 1, 'infinity'
FROM (SELECT n - 1 AS m, engine, CASE WHEN n <= 1000 THEN 0 ELSE 1 + (n - 1001) / 20 END AS c
      FROM unnest($1::text[]) WITH ORDINALITY u (engine, n)) new", "
INSERT INTO mail.addresses (domain_id, customer_id, local_part, mailbox_id)
SELECT domain_id, customer_id, local_part, id FROM mail.mailboxes WHERE engine_id = ANY ($1)"];
/// Of the messages of a day, two of three come in and one goes out.
const DAY: &str = "
INSERT INTO trace.deliveries (day, id, mail_node_id, customer_id, holder_id, direction, sender, recipient, state,
                              changed_at, size, other_server, reason, code, answer)
SELECT (at AT TIME ZONE 'UTC')::date, (lpad(to_hex((((extract(epoch FROM at) * 1000)::bigint - 1632280000000) << 21) + n), 16, '0')
           || substr(md5(n::text || $1::text), 1, 16))::uuid,
       md5('node')::uuid, md5('c' || c)::uuid, md5('m' || m)::uuid, CASE WHEN sent THEN 'sent' ELSE 'received' END,
       CASE WHEN sent THEN own ELSE other END, CASE WHEN sent THEN other ELSE own END,
       CASE WHEN n % 50 = 0 AND sent THEN 'refused' WHEN n % 20 = 1 AND NOT sent THEN 'junk' ELSE 'delivered' END,
       at + interval '2 seconds', (random() * 90000)::int, CASE WHEN sent THEN true END,
       CASE WHEN n % 50 = 0 AND sent THEN 'no_such_address' END, CASE WHEN sent THEN CASE WHEN n % 50 = 0 THEN 550 ELSE 250 END END,
       CASE WHEN sent THEN 'Queued mail for delivery as 4bXy7z2KQRz9sW1-' || n END
FROM (SELECT n, m, c, n % 3 = 0 AS sent, $1::timestamptz + n * interval '24 hours' / ($2 + 1) AS at,
             'person' || m || '@company' || c || '.example' AS own,
             'someone' || (random() * 50000)::int || '@supplier' || (random() * 9000)::int || '.example.com' AS other
      FROM (SELECT n, m, CASE WHEN m < 1000 THEN 0 ELSE 1 + (m - 1000) / 20 END AS c
            FROM (SELECT n, (random() * 9999)::int AS m FROM generate_series(1, $2::int) n) a) b) d";

fn person(user: Uuid, customer: Uuid) -> Identity {
    Identity {
        user_id: UserId::from_uuid(user),
        credential: Credential::Session(SessionId::from_uuid(Uuid::nil())),
        stage: Stage::Active,
        sign_in_complete: true,
        email: String::new(),
        display_name: String::new(),
        role: Role::CustomerAdmin,
        permissions: vec![Permission::MailLogRead],
        personal_permissions: false,
        tenant: Tenant::Customer(CustomerId::from_uuid(customer)),
        tenant_name: None,
        direct: Some(true),
        mfa_enabled: false,
        company_two_step_from: None,
        company_requires_mfa: false,
        access: Access::Full,
    }
}

async fn id_of(root: &PgPool, text: &str) -> Uuid {
    sqlx::query_scalar("SELECT md5($1)::uuid")
        .bind(text)
        .fetch_one(root)
        .await
        .unwrap()
}

/// About 800 events of one second: 133 messages that come in, 67 that go out.
fn second(call: u64) -> Vec<u8> {
    let now = OffsetDateTime::now_utc();
    let at = now.format(&Rfc3339).unwrap();
    let ms = u64::try_from(now.unix_timestamp_nanos() / 1_000_000 - 1_632_280_000_000).unwrap();
    let mut events: Vec<Value> = Vec::new();
    for n in 0..200 {
        let m = (call * 7919 + n * 613) % 10_000;
        let c = if m < 1000 { 0 } else { 1 + (m - 1000) / 20 };
        let own = format!("person{m}@company{c}.example");
        let other = format!("someone{n}@supplier{call}.example.com");
        let (queue, span) = ((ms << 21) + n, call * 1000 + n);
        let mut add = |kind: &str, data: Value| {
            events.push(json!({"id": "1", "type": kind, "createdAt": at, "data": data}));
        };
        if n % 3 == 0 {
            add(
                "auth.success",
                json!({"accountId": m + 1000, "listenerId": "submissions",
                "remoteIp": format!("203.0.{}.{}", m / 250, m % 250)}),
            );
            add(
                "smtp.rcpt-to",
                json!({"to": other, "spanId": span, "listenerId": "submissions"}),
            );
            add(
                "queue.authenticated-message-queued",
                json!({"queueId": queue, "from": own, "to": [other],
                "size": 5000, "spanId": span}),
            );
            add(
                "delivery.dsn-success",
                json!({"queueId": queue, "from": own, "to": other, "code": 250,
                "details": "2.0.0 Ok: queued", "queueName": "remote"}),
            );
        } else {
            add(
                "smtp.rcpt-to",
                json!({"to": own, "spanId": span, "listenerId": "smtp"}),
            );
            add(
                "queue.message-queued",
                json!({"queueId": queue, "from": other, "to": [own], "size": 5000,
                "spanId": span}),
            );
            add(
                "message-ingest.ham",
                json!({"accountId": m + 1000, "queueId": queue, "to": [own],
                "mailboxId": [0]}),
            );
            add(
                "delivery.dsn-success",
                json!({"queueId": queue, "from": other, "to": own, "code": 250,
                "details": "OK", "queueName": "local"}),
            );
        }
    }
    json!({ "events": events }).to_string().into_bytes()
}

#[tokio::test]
#[ignore = "needs the database of scripts/test-mail-log-load.sh"]
async fn thirty_days_of_ten_thousand_mailboxes() {
    let url = |name: &str| std::env::var(name).expect("scripts/test-mail-log-load.sh sets it");
    let root = PgPool::connect(&url("LOAD_ADMIN_URL")).await.unwrap();
    let a_day: i32 = url("LOAD_MESSAGES").parse().unwrap();
    let begun = Instant::now();
    sqlx::raw_sql(PEOPLE).execute(&root).await.unwrap();
    let accounts: Vec<String> = (1000..11_000).map(id_text).collect();
    for sql in MAILBOXES {
        sqlx::query(sql)
            .bind(&accounts)
            .execute(&root)
            .await
            .unwrap();
    }
    let today = OffsetDateTime::now_utc().replace_time(time::Time::MIDNIGHT);
    for ago in (0..30).rev() {
        let day = today - Duration::days(ago);
        let table = format!("deliveries_{}", day.date().to_string().replace('-', ""));
        let make = format!(
            "CREATE TABLE IF NOT EXISTS trace.{table} PARTITION OF trace.deliveries
             FOR VALUES FROM ('{}') TO ('{}')",
            day.date(),
            (day + Duration::DAY).date()
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(make))
            .execute(&root)
            .await
            .unwrap();
        // The messages of today end now.
        let start = if ago == 0 {
            OffsetDateTime::now_utc() - Duration::DAY
        } else {
            day
        };
        sqlx::query(DAY)
            .bind(start)
            .bind(a_day)
            .execute(&root)
            .await
            .unwrap();
    }
    for sql in ["VACUUM ANALYZE", "CHECKPOINT"] {
        sqlx::raw_sql(sql).execute(&root).await.unwrap();
    }
    let (rows, size): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM trace.deliveries),
                (SELECT sum(pg_total_relation_size(oid))::bigint FROM pg_class
                 WHERE relkind = 'r' AND relname LIKE 'deliveries_%')",
    )
    .fetch_one(&root)
    .await
    .unwrap();
    println!(
        "{rows} rows, {} MB, filled in {} s",
        size / 1_000_000,
        begun.elapsed().as_secs()
    );

    // As crates/database connects.
    let options: PgConnectOptions = url("LOAD_DATABASE_URL").parse().unwrap();
    let options = options.options([("statement_timeout", "5s"), ("jit", "off")]);
    let pool = PgPool::connect_with(options).await.unwrap();
    let db = Db::new(pool);
    let log = MailLog::new(db.clone(), 30, Countries::none());
    let user = id_of(&root, "user").await;
    let big = person(user, id_of(&root, "c0").await);
    let small = person(user, id_of(&root, "c100").await);
    let ago = |days: i64| Period {
        from: Some(OffsetDateTime::now_utc() - Duration::days(days)),
        to: None,
    };
    let one = Some("person5@company0.example".to_owned());
    let nobody = Some("nobody-has-this".to_owned());
    let page = PageRequest {
        before: None,
        limit: 50,
    };
    let client = Client {
        ip: [203, 0, 113, 1].into(),
        user_agent: String::new(),
        request_id: None,
    };
    let mut late = Vec::new();
    println!("| search | rows | longest of 5, ms | at most, ms |\n| --- | ---: | ---: | ---: |");
    for (what, who, search, at_most) in [
        (
            "one mailbox, 30 days",
            &big,
            Search {
                address: one.clone(),
                period: ago(30),
                ..Search::default()
            },
            1000,
        ),
        (
            "one mailbox, 30 days, text that does not occur",
            &big,
            Search {
                address: one.clone(),
                period: ago(30),
                other: nobody.clone(),
                ..Search::default()
            },
            1000,
        ),
        (
            "one mailbox, 30 days, only problems",
            &big,
            Search {
                address: one,
                period: ago(30),
                problems: true,
                ..Search::default()
            },
            1000,
        ),
        (
            "1,000 mailboxes, 7 days",
            &big,
            Search {
                period: ago(7),
                ..Search::default()
            },
            5000,
        ),
        (
            "1,000 mailboxes, 7 days, text that does not occur",
            &big,
            Search {
                period: ago(7),
                other: nobody.clone(),
                ..Search::default()
            },
            5000,
        ),
        (
            "20 mailboxes, 7 days, text that does not occur",
            &small,
            Search {
                period: ago(7),
                other: nobody,
                ..Search::default()
            },
            1000,
        ),
    ] {
        let (mut longest, mut found) = (0, 0);
        for _ in 0..5 {
            let start = Instant::now();
            let got = log.search(who, &search, page, &client).await.unwrap();
            longest = longest.max(start.elapsed().as_millis());
            found = got.data.entries.len();
        }
        println!("| {what} | {found} | {longest} | {at_most} |");
        if longest > at_most {
            late.push(what);
        }
    }

    let (mut longest, mut all) = (0, 0);
    for call in 0..60 {
        let body = second(call);
        let start = Instant::now();
        let taken = take(&db, &Countries::none(), "node01", &body)
            .await
            .unwrap();
        let ms = start.elapsed().as_millis();
        assert_eq!((taken.events, taken.rows), (800, 200), "{call}");
        (longest, all) = (longest.max(ms), all + ms);
    }
    println!(
        "| 800 events at once | 60 times | {longest}, on average {} | 1000 |",
        all / 60
    );
    if longest > 1000 {
        late.push("800 events a second");
    }
    assert!(late.is_empty(), "too slow: {late:?}");
}
