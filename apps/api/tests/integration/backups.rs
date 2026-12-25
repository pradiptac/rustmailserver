//! What the backup containers report, and the lock after a restore.

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use resellermail_monitoring_worker::conditions::{all, collect};
use resellermail_rbac::Db;
use resellermail_runtime::{Recovery, guarded};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, PgPool, postgres::PgPoolOptions};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::{
    domains::{admin_of, platform},
    world::{Home, PASSWORD, World},
};

const REPORTER: &str = include_str!("../../../../infrastructure/backup/reporter.sql");

/// What the backup container of this server says, with its own role.
pub async fn report(
    root: &PgPool,
    server: &str,
    state: Value,
    job: Value,
) -> Result<(), sqlx::Error> {
    says(&reporter(root, server).await, state, job).await
}

async fn says(on: &PgPool, state: Value, job: Value) -> Result<(), sqlx::Error> {
    let or_null = |value: Value| (!value.is_null()).then_some(value);
    sqlx::query("SELECT infrastructure.report_backup($1, $2)")
        .bind(or_null(state))
        .bind(or_null(job))
        .execute(on)
        .await
        .map(drop)
}

/// As if the database had been restored since the platform last looked.
async fn restored(w: &World) {
    w.sql(
        "UPDATE infrastructure.recovery_state SET timeline = '0000000A' WHERE server = 'platform'",
    )
    .await;
}

async fn set_right(w: &World) {
    w.sql(
        "UPDATE infrastructure.recovery_state SET timeline = infrastructure.own_timeline()
         WHERE server = 'platform'",
    )
    .await;
}

/// Signed in as the backup container of this server. The settings of its role are those
/// of reporter.sql, without what only psql knows.
async fn reporter(root: &PgPool, server: &str) -> PgPool {
    let role = format!("backup_of_{server}");
    let sql: String = REPORTER
        .lines()
        .filter(|line| {
            !line.starts_with('\\') && !line.contains(":'") && !line.ends_with("\\gexec")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let name: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(root)
        .await
        .unwrap();
    let sql = sql
        .replace("resellermail_platform", &name)
        .replace(":\"role\"", &role);
    // Tests that run at the same time change the same role. A lock of PostgreSQL would hold
    // for one database only, and each test has its own.
    static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _alone = ONE_AT_A_TIME.lock().await;
    let mut tx = root.begin().await.unwrap();
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT FROM pg_roles WHERE rolname = $1)")
            .bind(&role)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    let create = if exists {
        String::new()
    } else {
        format!("CREATE ROLE {role};")
    };
    sqlx::raw_sql(sqlx::AssertSqlSafe(create + &sql))
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let options = (*root.connect_options()).clone();
    PgPoolOptions::new()
        .max_connections(1)
        .after_connect(move |connection, _| {
            let sql = format!("SET SESSION AUTHORIZATION {role}");
            Box::pin(async move {
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .execute(connection)
                    .await
                    .map(drop)
            })
        })
        .connect_lazy_with(options)
}

/// The container of one mail server could otherwise lock the platform by reporting that
/// another one went back in time, or end the lock after a real restore.
#[tokio::test]
#[ignore = "needs services"]
async fn a_backup_container_speaks_for_its_own_server_only() {
    let w = World::new().await;
    w.check_node().await;
    w.sql(
        "INSERT INTO infrastructure.mail_nodes (id, name, hostname)
         VALUES (uuidv7(), 'node02', 'mail2.example.com')",
    )
    .await;
    let needed = async || w.auth.db().recovery_needed().await.unwrap();
    let state = |timeline: &str| json!({"timeline": timeline});
    for node in ["node01", "node02"] {
        report(&w.root, node, state("00000001"), Value::Null)
            .await
            .unwrap();
    }
    report(&w.root, "node02", state("00000002"), Value::Null)
        .await
        .unwrap();
    assert_eq!(needed().await, ["node02"]);
    // What it writes about the name does not count.
    let node = reporter(&w.root, "node01").await;
    let forged = json!({"timeline": "00000001", "server": "node02"});
    let now = OffsetDateTime::now_utc().format(&Rfc3339).unwrap();
    let job = |kind: &str| {
        json!({"kind": kind, "result": "ok", "started_at": now, "finished_at": now,
            "server": "node02"})
    };
    says(&node, forged, job("full")).await.unwrap();
    assert_eq!(needed().await, ["node02"]);
    let of: Vec<String> = sqlx::query_scalar("SELECT server FROM infrastructure.backup_jobs")
        .fetch_all(&w.root)
        .await
        .unwrap();
    assert_eq!(of, ["node01"]);
    let old = sqlx::query("SELECT infrastructure.report_backup('node02', '{}', NULL)")
        .execute(&node)
        .await;
    assert!(old.is_err(), "the name can still be chosen");

    // Those of the settings have no database, and only they make that kind of backup.
    assert!(says(&node, Value::Null, job("files")).await.is_err());
    let files = reporter(&w.root, "files").await;
    says(&files, Value::Null, job("files")).await.unwrap();
    assert!(says(&files, Value::Null, job("full")).await.is_err());
    assert!(says(&files, state("00000001"), Value::Null).await.is_err());
    // Nobody else reports, not even the administrator of the database.
    assert!(says(&w.root, state("00000001"), Value::Null).await.is_err());
    assert!(says(&w.app, state("00000001"), Value::Null).await.is_err());
    assert_eq!(needed().await, ["node02"]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_backup_container_can_report_and_nothing_else() {
    let w = World::new().await;
    w.check_node().await;
    let pool = reporter(&w.root, "node01").await;
    says(
        &pool,
        json!({"log_archived_until": "2026-01-01T00:00:00Z", "log_files_waiting": 0,
            "timeline": "00000001", "stored_bytes": 5}),
        json!({"kind": "full", "result": "ok", "started_at": "2026-01-01T00:00:00Z",
            "finished_at": "2026-01-01T00:01:00Z"}),
    )
    .await
    .unwrap();
    // A server that does not exist, and words that nobody knows.
    assert!(
        report(&w.root, "node77", json!({}), Value::Null)
            .await
            .is_err()
    );
    for job in [
        json!({"kind": "holiday", "result": "ok", "started_at": "2026-01-01T00:00:00Z",
            "finished_at": "2026-01-01T00:01:00Z"}),
        json!({"kind": "full", "result": "failed", "started_at": "2026-01-01T00:00:00Z",
            "finished_at": "2026-01-01T00:01:00Z", "error": "ERROR: secret at /path"}),
    ] {
        assert!(says(&pool, Value::Null, job).await.is_err());
    }
    // It reads and writes no table, and calls no other function that could.
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT format('%I.%I', schemaname, tablename) FROM pg_tables
         WHERE schemaname NOT IN ('pg_catalog', 'information_schema')",
    )
    .fetch_all(&w.root)
    .await
    .unwrap();
    assert!(tables.len() > 40);
    for table in tables {
        let sql = format!("SELECT 1 FROM {table}");
        let read = sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await;
        assert!(read.is_err(), "{table}");
    }
    let powerful: Vec<String> = sqlx::query_scalar(
        "SELECT p.oid::regprocedure::text FROM pg_proc p
         JOIN pg_namespace n ON n.oid = p.pronamespace
         WHERE p.prosecdef AND has_schema_privilege('backup_of_node01', n.oid, 'USAGE')
           AND has_function_privilege('backup_of_node01', p.oid, 'EXECUTE')
           AND p.prorettype <> 'trigger'::regtype ORDER BY 1",
    )
    .fetch_all(&w.root)
    .await
    .unwrap();
    assert_eq!(powerful, ["infrastructure.report_backup(jsonb,jsonb)"]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn administrators_see_backups_and_what_is_missing() {
    let w = World::new().await;
    w.check_node().await;
    let token = platform(&w).await;
    let state = |until: &str| {
        json!({"log_archived_until": until, "log_files_waiting": 2, "oldest_restorable":
            "2026-01-01T00:00:00Z", "newest_restorable": until, "stored_bytes": 100,
            "storage_bytes": 1000, "next_backup_at": "2026-01-03T00:00:00Z",
            "timeline": "00000001"})
    };
    let job = |kind: &str, result: &str, day: u8| {
        let error = (result == "failed").then_some("no_storage");
        json!({"kind": kind, "result": result, "started_at": format!("2026-01-0{day}T00:00:00Z"),
            "finished_at": format!("2026-01-0{day}T00:01:00Z"), "stored_bytes": 70, "error": error})
    };
    report(
        &w.root,
        "node01",
        state("2026-01-02T00:00:00Z"),
        job("full", "ok", 1),
    )
    .await
    .unwrap();
    report(&w.root, "node01", Value::Null, job("full", "failed", 2))
        .await
        .unwrap();
    report(&w.root, "node01", Value::Null, job("test_restore", "ok", 1))
        .await
        .unwrap();
    let reply = w
        .get("/api/v1/backups")
        .token(&token)
        .send()
        .await
        .expect(200);
    let servers = reply.data().as_array().unwrap();
    let names: Vec<&str> = servers
        .iter()
        .map(|s| s["server"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["platform", "node01", "files"]);
    assert_eq!(servers[0]["reported_at"], Value::Null);
    let node = &servers[1];
    assert_eq!(node["last_backup_at"], "2026-01-01T00:01:00Z", "{node}");
    assert_eq!(node["log_archived_until"], "2026-01-02T00:00:00Z");
    assert_eq!(node["recovery_needed"], false);
    assert_eq!(
        node["last_jobs"],
        json!([{"kind": "full", "result": "failed", "finished_at": "2026-01-02T00:01:00Z",
                "error": "no_storage"},
               {"kind": "test_restore", "result": "ok", "finished_at": "2026-01-01T00:01:00Z",
                "error": null}])
    );
    let jobs = |query: &str| {
        let path = format!("/api/v1/backup-jobs{query}");
        let (w, token) = (&w, &token);
        async move { w.get(&path).token(token).send().await }
    };
    let first = jobs("?limit=2").await.expect(200);
    assert_eq!(first.data().as_array().unwrap().len(), 2);
    let cursor = first.body["page"]["next_cursor"].as_str().unwrap();
    let rest = jobs(&format!("?limit=2&cursor={cursor}")).await.expect(200);
    assert_eq!(rest.data().as_array().unwrap().len(), 1);
    for (query, number) in [
        ("?server=node01", 3),
        ("?server=platform", 0),
        ("?kind=full", 2),
        ("?kind=full&result=failed", 1),
    ] {
        let found = jobs(query).await.expect(200);
        assert_eq!(found.data().as_array().unwrap().len(), number, "{query}");
    }
    jobs("?kind=holiday")
        .await
        .expect_error(422, "VALIDATION_FAILED");
}

#[tokio::test]
#[ignore = "needs services"]
async fn after_a_restore_nothing_can_be_changed_but_people_can_sign_in() {
    let w = World::new().await;
    let customer = w.customer(None).await;
    let token = admin_of(&w, customer).await;
    let admin = w.user(Home::Platform, "SUPER_ADMIN").await;
    let change = async || {
        w.post("/api/v1/domains", json!({"name": "new-one.com"}))
            .token(&token)
            .send()
            .await
    };
    restored(&w).await;
    let refused = change().await.expect_error(503, "SERVICE_UNAVAILABLE");
    assert!(
        refused.body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("restored")
    );
    // Also without a session, so that nobody can try things out.
    w.login(&admin.email, PASSWORD).await.expect(200);
    let signed_in = w.sign_in(&admin).await;
    w.get("/api/v1/domains")
        .token(&token)
        .send()
        .await
        .expect(200);
    let servers = w
        .get("/api/v1/backups")
        .token(&signed_in)
        .send()
        .await
        .expect(200);
    assert_eq!(servers.data()[0]["recovery_needed"], true);
    set_right(&w).await;
    change().await.expect(201);
}

/// A mail server is compared as well: its backup container reports the state.
#[tokio::test]
#[ignore = "needs services"]
async fn a_mail_server_that_went_back_locks_the_platform_too() {
    let w = World::new().await;
    w.check_node().await;
    let needed = async || w.auth.db().recovery_needed().await.unwrap();
    let state = |timeline: &str, id: Option<&str>| json!({"timeline": timeline, "restore_id": id});
    report(&w.root, "node01", state("00000001", None), Value::Null)
        .await
        .unwrap();
    // The first report says what is normal.
    assert!(needed().await.is_empty());
    // One that says nothing about it changes nothing.
    report(
        &w.root,
        "node01",
        json!({"log_files_waiting": 1}),
        Value::Null,
    )
    .await
    .unwrap();
    assert!(needed().await.is_empty());
    let id = "0190a0a0-0000-7000-8000-000000000001";
    report(&w.root, "node01", state("00000001", Some(id)), Value::Null)
        .await
        .unwrap();
    assert_eq!(needed().await, ["node01"]);
    restored(&w).await;
    assert_eq!(needed().await, ["platform", "node01"]);
    // A server whose first report comes from a restored database.
    w.sql("DELETE FROM infrastructure.recovery_state WHERE server = 'node01'")
        .await;
    report(&w.root, "node01", state("00000002", Some(id)), Value::Null)
        .await
        .unwrap();
    assert_eq!(needed().await, ["platform", "node01"]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn jobs_stop_after_a_restore_and_start_only_when_it_is_set_right() {
    let w = World::new().await;
    let every = Duration::from_millis(20);
    let steps = Arc::new(AtomicUsize::new(0));
    let run = |recovery: Recovery| {
        let (steps, pool) = (Arc::clone(&steps), w.app.clone());
        tokio::spawn(async move {
            let jobs = async move {
                loop {
                    steps.fetch_add(1, Ordering::Relaxed);
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            guarded(&recovery, &pool, every, jobs).await
        })
    };
    let later = async || tokio::time::sleep(Duration::from_millis(300)).await;
    let count = || steps.load(Ordering::Relaxed);

    restored(&w).await;
    let worker = run(Recovery::default());
    later().await;
    assert_eq!(count(), 0, "a job ran before the comparison");
    set_right(&w).await;
    later().await;
    assert!(count() > 0);
    // It is restored while they run.
    restored(&w).await;
    later().await;
    let stopped = count();
    later().await;
    assert_eq!(count(), stopped);
    assert!(!worker.is_finished(), "the process has to stay up");
    let of_node = r#"resellermail_recovery_of_mail_server{node="node01"} 1"#;
    let shown = || resellermail_metrics::text();
    assert!(shown().contains("resellermail_recovery_needed 1"));
    assert!(!shown().contains(of_node));
    // Its own alarm explains why the mail server is closed.
    w.check_node().await;
    for timeline in ["00000001", "00000002"] {
        let state = json!({"timeline": timeline});
        report(&w.root, "node01", state, Value::Null).await.unwrap();
    }
    later().await;
    assert!(shown().contains(of_node));
    w.sql("UPDATE infrastructure.recovery_state SET timeline = '00000002' WHERE server = 'node01'")
        .await;
    later().await;
    assert!(!shown().contains(of_node));
    set_right(&w).await;
    let ended = tokio::time::timeout(Duration::from_secs(5), worker)
        .await
        .unwrap()
        .unwrap();
    assert!(ended.is_err(), "the process starts anew");
}

/// Every connection breaks at a restore. A job that asks for a new one before the next
/// comparison gets none.
#[tokio::test]
#[ignore = "needs services"]
async fn jobs_get_no_connection_to_a_restored_database() {
    let w = World::new().await;
    let name: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&w.root)
        .await
        .unwrap();
    let url = std::env::var("TEST_DATABASE_URL").unwrap();
    let url = url.replace("resellermail_platform", &name).into();
    let pool = resellermail_database::connect_lazy_for_jobs(&url, 2).unwrap();
    let work = async || Db::new(pool.clone()).begin_system().await.map(drop);
    work().await.unwrap();
    restored(&w).await;
    sqlx::query(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
         WHERE datname = current_database() AND usename = 'platform_app'",
    )
    .execute(&w.root)
    .await
    .unwrap();
    assert!(work().await.is_err());
    set_right(&w).await;
    work().await.unwrap();
}

/// The metrics belong to the process, so only one test may look at them.
#[tokio::test]
#[ignore = "needs services"]
async fn a_server_without_a_backup_is_measured() {
    let w = World::new().await;
    w.check_node().await;
    let measure = async || {
        assert!(collect(&Db::new(w.app.clone()), &all()).await);
        resellermail_metrics::text()
    };
    let text = measure().await;
    for server in ["platform", "node01", "files"] {
        let line = format!(
            "resellermail_backup_last_success_timestamp_seconds{{server=\"{server}\"}} 0\n"
        );
        assert!(text.contains(&line), "{line} in {text}");
    }
    assert!(!text.contains("resellermail_backup_log_archived_timestamp_seconds{server=\"files\"}"));
    let job = |kind: &str, result: &str, error: Option<&str>| {
        json!({"kind": kind, "result": result, "started_at": "2026-01-01T00:00:00Z",
            "finished_at": "2026-01-01T00:00:10Z", "error": error})
    };
    report(
        &w.root,
        "node01",
        json!({"log_archived_until": "2026-01-01T00:00:00Z", "log_files_waiting": 3,
            "stored_bytes": 90, "storage_bytes": 100}),
        job("full", "ok", None),
    )
    .await
    .unwrap();
    for job in [
        job("log_check", "failed", Some("gap")),
        job("test_restore", "ok", None),
    ] {
        report(&w.root, "node01", Value::Null, job).await.unwrap();
    }
    let text = measure().await;
    for line in [
        "resellermail_backup_last_success_timestamp_seconds{server=\"node01\"} 1767225610",
        "resellermail_backup_log_archived_timestamp_seconds{server=\"node01\"} 1767225600",
        "resellermail_backup_log_archived_timestamp_seconds{server=\"platform\"} 0",
        "resellermail_backup_log_files_waiting{server=\"node01\"} 3",
        "resellermail_backup_test_restore_timestamp_seconds{server=\"node01\"} 1767225610",
        "resellermail_backup_failed{kind=\"log_check\",server=\"node01\"} 1",
        "resellermail_backup_failed{kind=\"test_restore\",server=\"node01\"} 0",
        "resellermail_backup_storage_used_ratio 0.9",
        "resellermail_moves_held 0",
    ] {
        assert!(text.lines().any(|l| l == line), "{line} in {text}");
    }
}

/// A new database begins with a state of its own.
#[tokio::test]
#[ignore = "needs services"]
async fn a_new_database_needs_no_recovery() {
    let w = World::new().await;
    assert!(w.auth.db().recovery_needed().await.unwrap().is_empty());
    // What scripts/restore.sh leaves in the settings of the server.
    let mut own = PgConnection::connect_with(&(*w.app.connect_options()).clone().options([(
        "resellermail.restore_id",
        "0190a0a0-0000-7000-8000-000000000001",
    )]))
    .await
    .unwrap();
    let needed: Vec<String> = sqlx::query_scalar("SELECT infrastructure.recovery_needed()")
        .fetch_one(&mut own)
        .await
        .unwrap();
    assert_eq!(needed, ["platform"]);
}

/// One stolen backup container, or a clock that is wrong, must not hide for years that
/// there is no backup. The platform cannot delete a job.
#[tokio::test]
#[ignore = "needs services"]
async fn a_backup_from_the_future_is_refused() {
    let w = World::new().await;
    w.check_node().await;
    let pool = reporter(&w.root, "node01").await;
    let in_days = |days| {
        let time = OffsetDateTime::now_utc() + time::Duration::days(days);
        time.format(&Rfc3339).unwrap()
    };
    let now = in_days(0);
    let job = |started: &str, finished: &str, newest: &str| {
        json!({"kind": "full", "result": "ok", "started_at": started, "finished_at": finished,
            "newest_restorable": newest})
    };
    let tomorrow = in_days(1);
    for job in [
        job(&now, &tomorrow, &now),
        job(&now, "infinity", &now),
        job("-infinity", &now, &now),
        job(&now, &now, &tomorrow),
    ] {
        let refused = says(&pool, Value::Null, job.clone()).await;
        assert!(refused.is_err(), "{job}");
    }
    for (name, value) in [
        ("log_archived_until", &*tomorrow),
        ("oldest_restorable", "-infinity"),
        ("newest_restorable", "infinity"),
        ("restored_to", &tomorrow),
        ("next_backup_at", "infinity"),
        ("next_backup_at", &in_days(60)),
    ] {
        let state = json!({"timeline": "00000001", name: value});
        let refused = says(&pool, state, Value::Null).await;
        assert!(refused.is_err(), "{name} {value}");
    }
    let state = json!({"timeline": "00000001", "log_archived_until": now,
        "next_backup_at": tomorrow});
    says(&pool, state, job(&now, &now, &now)).await.unwrap();
}

/// The container that tells what `backup-files` did keeps the list of customers whose data
/// must not come back with a restore. IDs and times, and never a name.
#[tokio::test]
#[ignore = "needs services"]
async fn the_list_of_gone_customers_has_no_names_and_one_reader() {
    let w = World::new().await;
    w.check_node().await;
    let [open, closed, erased] = [
        w.customer(None).await,
        w.customer(None).await,
        w.customer(None).await,
    ];
    w.sql("UPDATE customer.customers SET name = 'Quillon'")
        .await;
    for (id, erase) in [(closed, "NULL"), (erased, "'2026-05-01T12:00:00+05:30'")] {
        let sql = format!(
            "UPDATE customer.customers SET status = 'closed', erase_requested_at = {erase}
             WHERE id = '{id}'"
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&w.root)
            .await
            .unwrap();
    }
    let asks = async |server: &str| {
        sqlx::query_scalar::<_, String>("SELECT infrastructure.gone_customers()")
            .fetch_all(&reporter(&w.root, server).await)
            .await
    };
    assert!(asks("files").await.is_err());
    let grant = REPORTER
        .lines()
        .find(|line| line.contains("gone_customers"))
        .and_then(|line| line.split('\'').nth(1));
    let grant = grant.unwrap().to_owned();
    sqlx::raw_sql(sqlx::AssertSqlSafe(grant))
        .execute(&w.root)
        .await
        .unwrap();
    assert!(asks("node01").await.is_err());
    let list = asks("files").await.unwrap();
    assert_eq!(list.len(), 3);
    assert!(list[0].starts_with("customers 1 20"), "{list:?}");
    assert!(list.contains(&format!("erased {erased} 2026-05-01T06:30:00.000000Z")));
    let text = list.join(" ");
    assert!(text.contains(&format!("closed {closed} ")));
    assert!(!text.contains("Quillon") && !text.contains(&open.to_string()));

    // Then it knows less than the list.
    restored(&w).await;
    assert!(asks("files").await.unwrap().is_empty());
}
