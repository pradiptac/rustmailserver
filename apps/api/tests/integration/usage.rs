//! What every customer had on each day, and the reports from it.

use resellermail_tenants::record_usage;
use serde_json::{Value, json};
use time::{Date, Duration};
use uuid::Uuid;

use crate::{
    database::scoped,
    matrix::{active_domain, mail_in},
    world::{Home, Reply, Tree, World},
};

async fn read(w: &World, token: &str, path: &str) -> Reply {
    let path = format!("/api/v1/{path}");
    w.get(&path).token(token).send().await
}

async fn today(w: &World) -> Date {
    sqlx::query_scalar("SELECT billing.today()")
        .fetch_one(&w.root)
        .await
        .unwrap()
}

/// `figures`: domains, mailboxes, storage used and booked.
async fn day(w: &World, customer: Uuid, day: Date, figures: [i32; 4], sent: Option<i64>) {
    sqlx::query("INSERT INTO tenant.usage_daily VALUES ($1, $2, $3, $4, $5, $6, $7)")
        .bind(customer)
        .bind(day)
        .bind(figures[0])
        .bind(figures[1])
        .bind(i64::from(figures[2]))
        .bind(i64::from(figures[3]))
        .bind(sent)
        .execute(&w.root)
        .await
        .unwrap();
}

async fn rows(w: &World, customer: Uuid) -> Vec<(Date, i32, i32, i64, i64, Option<i64>)> {
    sqlx::query_as(
        "SELECT day, domains, mailboxes, storage_used_bytes, storage_booked_bytes, messages_sent
         FROM tenant.usage_daily WHERE customer_id = $1 ORDER BY day",
    )
    .bind(customer)
    .fetch_all(&w.root)
    .await
    .unwrap()
}

fn point(period: Date, day: Date, figures: [i32; 4], sent: Option<i64>) -> Value {
    json!({"period": period.to_string(), "day": day.to_string(), "domains": figures[0],
        "mailboxes": figures[1], "storage_used_bytes": figures[2],
        "storage_booked_bytes": figures[3], "messages_sent": sent})
}

async fn customer_of(w: &World, user: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT customer_id FROM identity.users WHERE id = $1")
        .bind(user)
        .fetch_one(&w.root)
        .await
        .unwrap()
}

/// Every figure of the customers is a different power of two, so that a sum tells whose
/// it is.
struct Figures {
    tree: Tree,
    sibling_customer: Uuid,
    master_customer: Uuid,
    direct: Uuid,
    day: Date,
}

async fn figures(w: &World) -> Figures {
    let tree = w.tree().await;
    let day_of_all = today(w).await - Duration::days(1);
    let sibling_customer = customer_of(w, tree.sibling_customer_admin.id).await;
    let master_customer = customer_of(w, tree.master_customer_admin.id).await;
    let direct = w.customer(None).await;
    let second = w.customer(Some(tree.reseller)).await;
    for (customer, n) in [
        (tree.customer, 1),
        (second, 2),
        (sibling_customer, 4),
        (master_customer, 8),
        (direct, 16),
    ] {
        day(
            w,
            customer,
            day_of_all,
            [n, n * 100, n * 1000, n * 10_000],
            None,
        )
        .await;
    }
    Figures {
        tree,
        sibling_customer,
        master_customer,
        direct,
        day: day_of_all,
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn todays_figures_are_written_again_and_finished_days_never() {
    let w = World::new().await;
    let (a, empty, closed, closing) = (
        w.customer(None).await,
        w.customer(None).await,
        w.customer(None).await,
        w.customer(None).await,
    );
    let node = w.check_node().await;
    for (customer, count) in [(a, 2), (closing, 1)] {
        for _ in 0..count {
            let domain = active_domain(&w, customer, node).await;
            mail_in(&w, customer, domain).await;
        }
    }
    w.sql("UPDATE mail.mailboxes SET used_bytes = 5").await;
    for customer in [closed, closing] {
        sqlx::query("UPDATE customer.customers SET status = 'closed' WHERE id = $1")
            .bind(customer)
            .execute(&w.root)
            .await
            .unwrap();
    }
    let now = today(&w).await;
    let old = now - Duration::days(1);
    day(&w, a, old, [9, 9, 9, 9], None).await;
    day(&w, closed, old, [7, 7, 7, 7], None).await;
    // Three years and older. The leap day does not matter.
    day(&w, a, now - Duration::days(1100), [9, 9, 9, 9], None).await;
    day(&w, a, now - Duration::days(1094), [9, 9, 9, 9], None).await;

    let db = w.auth.db();
    let (one, two) = tokio::join!(record_usage(db), record_usage(db));
    one.unwrap();
    two.unwrap();
    const GB: i64 = 1_073_741_824;
    let kept = now - Duration::days(1094);
    assert_eq!(
        rows(&w, a).await,
        [
            (kept, 9, 9, 9, 9, None),
            (old, 9, 9, 9, 9, None),
            (now, 2, 2, 10, 2 * GB, None)
        ]
    );
    assert_eq!(rows(&w, empty).await, [(now, 0, 0, 0, 0, None)]);
    // The history of a closed customer stays, and nothing new comes.
    assert_eq!(rows(&w, closed).await, [(old, 7, 7, 7, 7, None)]);
    assert_eq!(rows(&w, closing).await.len(), 1);

    // Later on the same day. What another part counted stays.
    w.sql("UPDATE tenant.usage_daily SET messages_sent = 3 WHERE day = billing.today()")
        .await;
    w.sql("UPDATE mail.mailboxes SET used_bytes = 6").await;
    record_usage(db).await.unwrap();
    assert_eq!(rows(&w, a).await[2], (now, 2, 2, 12, 2 * GB, Some(3)));
    assert_eq!(rows(&w, a).await[1], (old, 9, 9, 9, 9, None));

    // The database holds it as well.
    for (sql, message) in [
        (
            "UPDATE tenant.usage_daily SET mailboxes = 1 WHERE day < billing.today()",
            "never changes",
        ),
        (
            "UPDATE tenant.usage_daily SET day = billing.today() + 1 WHERE day < billing.today()",
            "never changes",
        ),
    ] {
        let mut tx = scoped(&w, "system").await;
        let error = sqlx::query(sql).execute(&mut *tx).await.unwrap_err();
        assert!(error.to_string().contains(message), "{sql}: {error}");
    }
    let fill = "UPDATE tenant.usage_daily SET messages_sent = 1 WHERE day < billing.today()";
    let mut tx = scoped(&w, "system").await;
    assert_eq!(
        sqlx::query(fill)
            .execute(&mut *tx)
            .await
            .unwrap()
            .rows_affected(),
        3
    );
    let error = sqlx::query(fill).execute(&mut *tx).await.unwrap_err();
    assert!(error.to_string().contains("never changes"), "{error}");
    let mut tx = scoped(&w, "system").await;
    let deleted = sqlx::query("DELETE FROM tenant.usage_daily")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(deleted.rows_affected(), 0);
}

/// Without the application's own filters.
#[tokio::test]
#[ignore = "needs services"]
async fn the_policies_show_only_the_usage_of_the_scope() {
    let w = World::new().await;
    let f = figures(&w).await;
    let t = &f.tree;
    let agent = w.user(Home::Platform, "SUPPORT_AGENT").await;
    for (scope, sum) in [
        ("platform".to_owned(), Some(31)),
        (format!("reseller:{}", t.master), Some(15)),
        (format!("reseller:{}", t.reseller), Some(3)),
        (format!("reseller:{}", t.sibling), Some(4)),
        (format!("customer:{}", t.customer), Some(1)),
        (format!("customer:{}", f.direct), Some(16)),
        (format!("support:{}", agent.id), None),
        (String::new(), None),
    ] {
        let mut tx = scoped(&w, &scope).await;
        let seen: Option<i64> = sqlx::query_scalar("SELECT sum(domains) FROM tenant.usage_daily")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(seen, sum, "{scope}");
        let changed = sqlx::query("UPDATE tenant.usage_daily SET messages_sent = 1")
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(changed.rows_affected(), 0, "{scope}");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn everybody_reads_the_sums_of_their_own_tenants() {
    let w = World::new().await;
    let f = figures(&w).await;
    let t = &f.tree;
    let admin = w.user(Home::Platform, "SUPER_ADMIN").await;
    let admin = w.sign_in(&admin).await;
    let master = w.sign_in(&t.master_admin).await;
    let reseller = w.sign_in(&t.reseller_admin).await;
    let sums = |reply: &Reply| -> Vec<(Option<Uuid>, i64)> {
        let items = reply.data().as_array().unwrap().iter();
        let mut sums: Vec<_> = items
            .map(|item| {
                let id = item["id"].as_str().map(|id| id.parse().unwrap());
                let days = item["usage"].as_array().unwrap();
                assert!(days.len() <= 1, "{item}");
                let domains = days.first().map_or(0, |day| {
                    assert_eq!(day["day"], f.day.to_string());
                    let domains = day["domains"].as_i64().unwrap();
                    assert_eq!(day["mailboxes"], domains * 100);
                    assert_eq!(day["storage_used_bytes"], domains * 1000);
                    assert_eq!(day["storage_booked_bytes"], domains * 10_000);
                    assert_eq!(day["messages_sent"], Value::Null);
                    domains
                });
                (id, domains)
            })
            .filter(|(_, sum)| *sum > 0)
            .collect();
        sums.sort_by_key(|(_, sum)| *sum);
        sums
    };
    // Without a word the platform gets resellers and those get customers.
    let all = vec![
        (Some(t.reseller), 3),
        (Some(t.sibling), 4),
        (Some(t.master), 8),
        (None, 16),
    ];
    assert_eq!(sums(&read(&w, &admin, "usage").await.expect(200)), all);
    let of_master = read(&w, &master, "usage").await.expect(200);
    let customers: Vec<i64> = sums(&of_master).iter().map(|(_, sum)| *sum).collect();
    assert_eq!(customers, [1, 2, 4, 8]);
    let of_reseller = read(&w, &reseller, "usage").await.expect(200);
    assert_eq!(sums(&of_reseller)[0], (Some(t.customer), 1));
    assert_eq!(sums(&of_reseller).len(), 2);
    let resellers = read(&w, &master, "usage?of=resellers").await.expect(200);
    assert_eq!(sums(&resellers), all[..3]);
    // Not who is above.
    let own = read(&w, &reseller, "usage?of=resellers").await.expect(200);
    assert_eq!(sums(&own), all[..1]);
    assert_eq!(own.data()[0]["reseller"], Value::Null);
    assert_eq!(own.data()[0]["reseller_name"], Value::Null);
    let all_customers = read(&w, &admin, "usage?of=customers").await.expect(200);
    assert_eq!(sums(&all_customers).len(), 5);
    let path = format!("usage?of=customers&reseller={}", t.master);
    let direct = read(&w, &master, &path).await.expect(200);
    assert_eq!(sums(&direct), [(Some(f.master_customer), 8)]);
    for hidden in [t.master, t.sibling, Uuid::now_v7()] {
        for path in ["usage", "usage/export"] {
            let path = format!("{path}?reseller={hidden}");
            read(&w, &reseller, &path)
                .await
                .expect_error(404, "NOT_FOUND");
        }
    }

    // Pages: the platform's own customers are an extra on the first one.
    let first = read(&w, &admin, "usage?limit=2").await.expect(200);
    assert_eq!(first.data().as_array().unwrap().len(), 3);
    assert_eq!(first.data()[0]["id"], Value::Null);
    let cursor = first.body["page"]["next_cursor"].as_str().unwrap();
    let second = read(&w, &admin, &format!("usage?limit=2&cursor={cursor}"))
        .await
        .expect(200);
    assert_eq!(second.data().as_array().unwrap().len(), 1);
    assert_eq!(second.body["page"]["next_cursor"], Value::Null);
    let mut seen = sums(&first);
    seen.extend(sums(&second));
    seen.sort_by_key(|(_, sum)| *sum);
    assert_eq!(seen, all);

    // One customer, also after it is closed.
    sqlx::query("UPDATE customer.customers SET status = 'closed' WHERE id = $1")
        .bind(t.customer)
        .execute(&w.root)
        .await
        .unwrap();
    let path = format!("customers/{}/usage", t.customer);
    for token in [&admin, &master, &reseller] {
        let reply = read(&w, token, &path).await.expect(200);
        assert_eq!(
            reply.data()["usage"],
            json!([point(f.day, f.day, [1, 100, 1000, 10_000], None)])
        );
    }
    let path = format!("customers/{}/usage", f.sibling_customer);
    read(&w, &reseller, &path)
        .await
        .expect_error(404, "NOT_FOUND");
    for customer in [&t.master_customer_admin, &t.sibling_customer_admin] {
        let token = w.sign_in(customer).await;
        for path in ["usage", "usage/export", &path] {
            read(&w, &token, path).await.expect_error(403, "FORBIDDEN");
        }
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn the_total_is_the_sum_of_the_scope() {
    let w = World::new().await;
    let f = figures(&w).await;
    let t = &f.tree;
    let before = f.day - Duration::days(1);
    day(&w, t.customer, before, [1, 10, 100, 1000], Some(5)).await;
    day(&w, f.direct, before, [2, 20, 200, 2000], Some(7)).await;
    let admin = w.user(Home::Platform, "SUPER_ADMIN").await;
    let sum = |day: Date, n: i32| point(day, day, [n, n * 100, n * 1000, n * 10_000], None);
    let own = point(before, before, [1, 10, 100, 1000], Some(5));
    let all = point(before, before, [3, 30, 300, 3000], Some(12));
    for (user, points) in [
        (&admin, vec![all, sum(f.day, 31)]),
        (&t.master_admin, vec![own.clone(), sum(f.day, 15)]),
        (&t.reseller_admin, vec![own, sum(f.day, 3)]),
        (&t.sibling_admin, vec![sum(f.day, 4)]),
    ] {
        let token = w.sign_in(user).await;
        let reply = read(&w, &token, "usage/total").await.expect(200);
        assert_eq!(*reply.data(), Value::Array(points));
        // Nothing of the scope of others comes in with a parameter that does not exist here.
        let from = format!("usage/total?from={}", f.day);
        let reply = read(&w, &token, &from).await.expect(200);
        assert_eq!(reply.data().as_array().unwrap().len(), 1);
        let long = format!("usage/total?from={}", f.day - Duration::days(400));
        read(&w, &token, &long)
            .await
            .expect_error(422, "VALIDATION_FAILED");
    }
    let customer = w.sign_in(&t.customer_admin).await;
    read(&w, &customer, "usage/total")
        .await
        .expect_error(403, "FORBIDDEN");
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_month_shows_its_last_day_and_all_messages() {
    let w = World::new().await;
    let reseller = w.reseller(None).await;
    let (one, two) = (
        w.customer(Some(reseller)).await,
        w.customer(Some(reseller)).await,
    );
    let date = |month: u8, day: u8| {
        Date::from_calendar_date(2026, month.try_into().unwrap(), day).unwrap()
    };
    day(&w, one, date(1, 30), [1, 1, 1, 1], Some(5)).await;
    day(&w, one, date(1, 31), [2, 2, 2, 2], None).await;
    day(&w, two, date(1, 31), [10, 10, 10, 10], Some(6)).await;
    // Closed during February.
    day(&w, two, date(2, 1), [20, 20, 20, 20], Some(7)).await;
    day(&w, one, date(2, 2), [3, 3, 3, 3], None).await;
    let admin = w.user(Home::Platform, "SUPER_ADMIN").await;
    let admin = w.sign_in(&admin).await;
    let usage = async |query: &str| {
        let path = format!("usage?reseller={reseller}&{query}");
        read(&w, &admin, &path).await.expect(200).data()[0]["usage"].clone()
    };
    assert_eq!(
        usage("by=month&from=2026-01-01&to=2026-02-28").await,
        json!([
            point(date(1, 1), date(1, 31), [12, 12, 12, 12], Some(11)),
            point(date(2, 1), date(2, 2), [3, 3, 3, 3], Some(7)),
        ])
    );
    assert_eq!(
        usage("by=day&from=2026-01-31&to=2026-02-01").await,
        json!([
            point(date(1, 31), date(1, 31), [12, 12, 12, 12], Some(6)),
            point(date(2, 1), date(2, 1), [20, 20, 20, 20], Some(7)),
        ])
    );
    assert_eq!(usage("from=2026-03-01&to=2026-03-02").await, json!([]));
    for (query, field) in [
        ("from=2026-01-02&to=2026-01-01", "to"),
        ("from=2025-01-01&to=2026-02-05", "from"),
        ("limit=51", "limit"),
        ("limit=0", "limit"),
    ] {
        let reply = read(&w, &admin, &format!("usage?{query}")).await;
        let reply = reply.expect_error(422, "VALIDATION_FAILED");
        assert!(reply.body["error"]["fields"][field].is_string(), "{query}");
    }
    read(&w, &admin, "usage?from=2025-01-01&to=2026-02-04")
        .await
        .expect(200);
    for query in ["from=yesterday", "by=year", "of=mailboxes"] {
        let status = read(&w, &admin, &format!("usage?{query}")).await.status;
        assert!([400, 422].contains(&status.as_u16()), "{query}: {status}");
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_file_has_the_same_rights_and_no_formulas() {
    let w = World::new().await;
    let f = figures(&w).await;
    let t = &f.tree;
    sqlx::query(
        "UPDATE customer.customers SET name = '=HYPERLINK(\"http://x\",\"y\")' WHERE id = $1",
    )
    .bind(t.customer)
    .execute(&w.root)
    .await
    .unwrap();
    sqlx::query("UPDATE reseller.resellers SET name = '@sum' WHERE id = $1")
        .bind(t.reseller)
        .execute(&w.root)
        .await
        .unwrap();
    let reseller = w.sign_in(&t.reseller_admin).await;
    let reply = read(&w, &reseller, "usage/export").await.expect(200);
    assert_eq!(reply.headers["content-type"], "text/csv; charset=utf-8");
    assert_eq!(
        reply.headers["content-disposition"],
        "attachment; filename=\"usage.csv\""
    );
    assert_eq!(reply.headers["cache-control"], "no-store");
    let text = String::from_utf8(reply.bytes).unwrap();
    let mut lines: Vec<&str> = text.strip_prefix('\u{feff}').unwrap().lines().collect();
    assert_eq!(
        lines.remove(0),
        "Reseller,Customer,Period,Day of the figures,Domains,Mailboxes,Storage used (bytes),\
         Storage booked (bytes),Messages sent"
    );
    lines.sort_unstable();
    let day = f.day;
    assert_eq!(
        lines,
        [
            format!(
                "'@sum,\"'=HYPERLINK(\"\"http://x\"\",\"\"y\"\")\",{day},{day},1,100,1000,10000,"
            ),
            format!("'@sum,C,{day},{day},2,200,2000,20000,"),
        ]
    );
    let entry: (Uuid, Option<Uuid>, Value) = sqlx::query_as(
        "SELECT resource_id, reseller_id, detail FROM audit.audit_logs
         WHERE action = 'usage.exported'",
    )
    .fetch_one(&w.root)
    .await
    .unwrap();
    assert_eq!((entry.0, entry.1), (t.reseller, Some(t.reseller)));
    assert_eq!(
        (&entry.2["of"], &entry.2["by"]),
        (&json!("customers"), &json!("day"))
    );
    assert_eq!(entry.2["to"], today(&w).await.to_string());

    let admin = w.user(Home::Platform, "SUPER_ADMIN").await;
    let admin = w.sign_in(&admin).await;
    let reply = read(&w, &admin, "usage/export?by=month").await.expect(200);
    let text = String::from_utf8(reply.bytes).unwrap();
    assert_eq!(text.lines().count(), 5);
    assert!(text.contains("\nDirect customers,"));
    assert_eq!(
        w.count(
            "SELECT count(*) FROM audit.audit_logs
        WHERE action = 'usage.exported' AND reseller_id IS NULL AND $1::uuid IS NOT NULL",
            t.master
        )
        .await,
        1
    );

    // 100,000 lines are 250 tenants on 400 days.
    w.sql(
        "INSERT INTO customer.customers (id, name, contact_email)
         SELECT uuidv7(), 'C', 'c@example.com' FROM generate_series(1, 250)",
    )
    .await;
    let day = f.day;
    let path = format!(
        "usage/export?of=customers&from={}&to={day}",
        day - Duration::days(399)
    );
    let reply = read(&w, &admin, &path)
        .await
        .expect_error(422, "VALIDATION_FAILED");
    assert!(
        reply.body["error"]["fields"]["from"]
            .as_str()
            .unwrap()
            .contains("100,000")
    );
    read(&w, &admin, &format!("{path}&by=month"))
        .await
        .expect(200);
}

/// A version of this query was cut off by the 5 s limit of the database with 5,000 customers.
#[tokio::test]
#[ignore = "needs services"]
async fn usage_stays_fast_with_thousands_of_customers() {
    let w = World::new().await;
    let admin = w.user(Home::Platform, "SUPER_ADMIN").await;
    let admin = w.sign_in(&admin).await;
    let reseller = w.reseller(None).await;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO customer.customers (id, reseller_id, name)
             SELECT gen_random_uuid(), '{reseller}', 'Many ' || n FROM generate_series(1, 5000) n;
         INSERT INTO tenant.usage_daily
             SELECT id, billing.today() - n, 1, 2, 3, 4, 5
             FROM customer.customers, generate_series(1, 14) n WHERE reseller_id = '{reseller}';
         ANALYZE customer.customers, tenant.usage_daily"
    )))
    .execute(&w.root)
    .await
    .unwrap();
    let (from, to) = (today(&w).await - Duration::days(14), today(&w).await);
    let path = format!("usage/export?by=day&of=customers&from={from}&to={to}");
    let begin = std::time::Instant::now();
    let reply = read(&w, &admin, &path).await.expect(200);
    let taken = begin.elapsed();
    assert!(taken < std::time::Duration::from_secs(5), "{taken:?}");
    let lines = reply.bytes.iter().filter(|b| **b == b'\n').count();
    assert!(lines > 70_000, "{lines}");

    // After five runs PostgreSQL keeps one plan for all values if it looks cheap enough. The
    // one for everybody read the days of all customers for the usage of one.
    let customer: Uuid = sqlx::query_scalar("SELECT max(id::text)::uuid FROM customer.customers")
        .fetch_one(&w.root)
        .await
        .unwrap();
    for _ in 0..12 {
        let path = format!("customers/{customer}/usage");
        read(&w, &admin, &path).await.expect(200);
    }
    let mut connections = Vec::new();
    for _ in 0..w.app.options().get_max_connections() {
        connections.push(w.app.acquire().await.unwrap());
    }
    let (mut own, mut shared) = (0, 0);
    for connection in &mut connections {
        let found: (i64, i64) = sqlx::query_as(
            "SELECT coalesce(sum(custom_plans), 0)::bigint, coalesce(sum(generic_plans), 0)::bigint
             FROM pg_prepared_statements
             WHERE statement LIKE '%FROM days%' AND statement NOT LIKE '%pg_prepared%'",
        )
        .fetch_one(&mut **connection)
        .await
        .unwrap();
        (own, shared) = (own + found.0, shared + found.1);
    }
    assert_eq!((own, shared), (13, 0));
}

#[tokio::test]
#[ignore = "needs services"]
async fn sent_messages_are_filled_in_once_when_a_day_is_over() {
    let w = World::new().await;
    let (busy, quiet) = (w.customer(None).await, w.customer(None).await);
    let node = w.check_node().await;
    let domain = active_domain(&w, busy, node).await;
    let mailbox = mail_in(&w, busy, domain).await.mailbox;
    let now = today(&w).await;
    let (unknown, over) = (now - Duration::days(3), now - Duration::days(2));
    // Two days wait: the job did not run yesterday.
    let earlier = now - Duration::days(6);
    for customer in [busy, quiet] {
        day(&w, customer, earlier, [1, 1, 1, 1], None).await;
        day(&w, customer, unknown, [1, 1, 1, 1], None).await;
        day(&w, customer, over, [1, 1, 1, 1], None).await;
    }
    let count = async |day: Date, hour: i32, messages: i32| {
        sqlx::query(
            "INSERT INTO abuse.sending_counts (mailbox_id, customer_id, hour, messages)
             VALUES ($1, $2, ($3 + make_interval(hours => $4)) AT TIME ZONE 'UTC', $5)",
        )
        .bind(mailbox)
        .bind(busy)
        .bind(day)
        .bind(hour)
        .bind(messages)
        .execute(&w.root)
        .await
        .unwrap();
    };
    // Midnight in India is at half past six in the evening, UTC.
    count(over - Duration::days(1), 19, 4).await;
    count(over, 12, 3).await;
    count(earlier, 18, 2).await;
    // The day after, of which there is no row.
    count(earlier, 19, 90).await;
    count(now, 0, 50).await;
    let sent = async |customer| -> Vec<Option<i64>> {
        rows(&w, customer).await.iter().map(|row| row.5).collect()
    };

    record_usage(w.auth.db()).await.unwrap();
    assert_eq!(sent(busy).await, [Some(2), None, Some(7), None]);
    assert_eq!(sent(quiet).await, [Some(0), None, Some(0), None]);

    // What comes later still does not change a report that somebody has read.
    count(over, 13, 9).await;
    record_usage(w.auth.db()).await.unwrap();
    assert_eq!(sent(busy).await, [Some(2), None, Some(7), None]);
}
