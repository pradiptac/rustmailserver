//! A database that was upgraded has a new history. It is taken only if a person announced it
//! and it still holds every row. scripts/test-failover.sh does it with a real PostgreSQL.

use std::collections::BTreeMap;

use resellermail_recovery::{Contents, Identity, RecoveryError, Upgrades};
use serde_json::{Value, json};

use crate::{backups::report, world::World};

const NODE: &str = "node01";

fn identity(system: &str, timeline: &str) -> Identity {
    Identity {
        system: system.into(),
        timeline: timeline.into(),
        restore_id: None,
    }
}
fn contents(rows: &[(&str, i64, &str)]) -> Contents {
    let rows = rows.iter();
    Contents(
        rows.map(|(name, count, sum)| ((*name).into(), (*count, (*sum).into())))
            .collect(),
    )
}
async fn reports(w: &World, timeline: &str) {
    report(&w.root, NODE, json!({"timeline": timeline}), Value::Null)
        .await
        .unwrap();
}
/// The words of a refusal.
fn refused(result: Result<(), RecoveryError>) -> String {
    match result {
        Err(RecoveryError::Refused(why)) => why,
        other => panic!("not refused: {other:?}"),
    }
}

struct Upgrade {
    w: World,
    upgrades: Upgrades,
}

impl Upgrade {
    async fn new() -> Self {
        let w = World::new().await;
        w.check_node().await;
        // It was restored once, so its history has another number than a new one.
        reports(&w, "00000002").await;
        w.sql("UPDATE infrastructure.recovery_state SET timeline = '00000002' WHERE server = 'node01'")
            .await;
        let upgrades = Upgrades::new(w.auth.db().clone());
        Self { w, upgrades }
    }
    async fn needed(&self) -> Vec<String> {
        self.w.auth.db().recovery_needed().await.unwrap()
    }
    async fn log(&self) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT concat_ws(' ', action, detail->>'name', detail->>'reason') FROM audit.audit_logs
             WHERE action LIKE 'database_upgrade.%' ORDER BY id",
        )
        .fetch_all(&self.w.root)
        .await
        .unwrap()
    }
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_upgraded_database_with_every_row_is_accepted() {
    let u = Upgrade::new().await;
    let old = identity("71", "00000002");
    let new = identity("72", "00000001");
    let all = contents(&[
        ("stalwart.public.a", 5, "91"),
        ("stalwart.public.b", 0, "0"),
    ]);
    assert!(u.needed().await.is_empty());
    u.upgrades
        .announce(NODE, &old, "PostgreSQL 19")
        .await
        .unwrap();
    // Nothing may change from here on, although the database is still the old one.
    assert_eq!(u.needed().await, [NODE]);
    // Cut off and started again: no second announcement.
    u.upgrades
        .announce(NODE, &old, "PostgreSQL 19")
        .await
        .unwrap();
    u.upgrades.count(NODE, &old, &all).await.unwrap();

    // The new one reports.
    reports(&u.w, "00000001").await;
    assert_eq!(u.needed().await, [NODE]);
    u.upgrades.accept(NODE, &new, &all).await.unwrap();
    assert!(u.needed().await.is_empty());
    // Twice does nothing.
    refused(u.upgrades.accept(NODE, &new, &all).await);
    assert_eq!(
        u.log().await,
        [
            "database_upgrade.announced node01 PostgreSQL 19",
            "database_upgrade.accepted node01 PostgreSQL 19",
        ]
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn a_database_that_is_not_the_same_is_never_accepted() {
    let u = Upgrade::new().await;
    let old = identity("71", "00000002");
    let new = identity("72", "00000001");
    let all = contents(&[
        ("stalwart.public.a", 5, "91"),
        ("stalwart.public.b", 2, "8"),
    ]);
    // Without an announcement there is nothing to compare with.
    reports(&u.w, "00000001").await;
    assert!(refused(u.upgrades.accept(NODE, &new, &all).await).contains("was announced"));
    // And then it is too late for one.
    assert!(
        refused(u.upgrades.announce(NODE, &new, "too late").await).contains("already is another")
    );
    assert_eq!(u.needed().await, [NODE]);
    reports(&u.w, "00000002").await;

    refused(u.upgrades.announce(NODE, &old, " no ").await);
    refused(u.upgrades.announce("node77", &old, "PostgreSQL 19").await);
    u.upgrades
        .announce(NODE, &old, "PostgreSQL 19")
        .await
        .unwrap();
    // Nobody counted.
    assert!(refused(u.upgrades.accept(NODE, &new, &all).await).contains("nobody counted"));
    refused(
        u.upgrades
            .count(NODE, &old, &Contents(BTreeMap::new()))
            .await,
    );
    // The new one cannot say what the old one held.
    refused(u.upgrades.count(NODE, &new, &all).await);
    u.upgrades.count(NODE, &old, &all).await.unwrap();
    reports(&u.w, "00000001").await;

    for (now, words) in [
        (
            vec![
                ("stalwart.public.a", 4, "90"),
                ("stalwart.public.b", 2, "8"),
            ],
            "a: 5 rows before, 4 now",
        ),
        (
            vec![
                ("stalwart.public.a", 6, "99"),
                ("stalwart.public.b", 2, "8"),
            ],
            "a: 5 rows before, 6 now",
        ),
        (
            vec![
                ("stalwart.public.a", 5, "92"),
                ("stalwart.public.b", 2, "8"),
            ],
            "5 rows, but not the same ones",
        ),
        (vec![("stalwart.public.a", 5, "91")], "b: 2 rows, now gone"),
        (
            vec![
                ("stalwart.public.a", 5, "91"),
                ("stalwart.public.b", 2, "8"),
                ("stalwart.public.c", 1, "1"),
            ],
            "c: was not there",
        ),
    ] {
        let why = refused(u.upgrades.accept(NODE, &new, &contents(&now)).await);
        assert!(why.contains(words), "{why}");
        assert_eq!(u.needed().await, [NODE]);
    }
    // It is not the old one, so it cannot be said that nothing happened.
    refused(u.upgrades.cancel(NODE, &new).await);
    // The report is still of another database than the one that was counted now.
    let third = identity("73", "00000003");
    assert!(refused(u.upgrades.accept(NODE, &third, &all).await).contains("reports"));
    assert_eq!(u.needed().await, [NODE]);
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_upgrade_that_lost_something_is_compared_like_a_restore() {
    let u = Upgrade::new().await;
    let old = identity("71", "00000002");
    u.upgrades
        .announce(NODE, &old, "PostgreSQL 19")
        .await
        .unwrap();
    u.upgrades.lost(NODE).await.unwrap();
    // Locked, even with a database that calls itself the known one.
    assert_eq!(u.needed().await, [NODE]);
    refused(u.upgrades.announce(NODE, &old, "once more").await);
    assert_eq!(
        u.log().await.last().unwrap(),
        "database_upgrade.lost node01 PostgreSQL 19"
    );
}

#[tokio::test]
#[ignore = "needs services"]
async fn an_upgrade_can_be_cancelled_and_the_platform_can_be_upgraded_too() {
    let u = Upgrade::new().await;
    let old = identity("71", "00000002");
    u.upgrades
        .announce(NODE, &old, "PostgreSQL 19")
        .await
        .unwrap();
    u.upgrades.cancel(NODE, &old).await.unwrap();
    assert!(u.needed().await.is_empty());

    let own: String = sqlx::query_scalar("SELECT infrastructure.own_timeline()")
        .fetch_one(&u.w.root)
        .await
        .unwrap();
    let all = contents(&[("resellermail_platform.audit.audit_logs", 5, "91")]);
    // As if it had been another one when it was announced.
    let before = identity("80", "0000000A");
    u.upgrades
        .announce("platform", &before, "PostgreSQL 19")
        .await
        .unwrap();
    u.upgrades.count("platform", &before, &all).await.unwrap();
    assert_eq!(u.needed().await, ["platform"]);
    u.w.sql(
        "UPDATE infrastructure.recovery_state SET timeline = '0000000A' WHERE server = 'platform'",
    )
    .await;
    // What a person says does not count, only what the platform sees itself.
    refused(
        u.upgrades
            .accept("platform", &identity("81", "0000000B"), &all)
            .await,
    );
    u.upgrades
        .accept("platform", &identity("81", &own), &all)
        .await
        .unwrap();
    assert!(u.needed().await.is_empty());
}

type Protection = BTreeMap<String, (i64, String)>;

/// Rows alone are not enough: without a policy, one customer could see another.
#[tokio::test]
#[ignore = "needs services"]
async fn a_protection_that_is_gone_is_noticed() {
    let w = World::new().await;
    let look = async || -> Protection {
        let sql = include_str!("../../../../scripts/database-protection.sql");
        let sql = format!(
            "SELECT * FROM ({}) p (count, sum, what)",
            sql.trim_end().trim_end_matches(';')
        );
        let rows: Vec<(i64, String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(
            sql.replace("SELECT *", "SELECT count, sum::text, what"),
        ))
        .fetch_all(&w.root)
        .await
        .unwrap();
        let name = |what: String| what.split_once(": ").unwrap().1.to_owned();
        rows.into_iter()
            .map(|(count, sum, what)| (name(what), (count, sum)))
            .collect()
    };
    let mut before = look().await;
    assert_eq!(before, look().await);
    assert_eq!(before.len(), 10, "{before:?}");
    for (sql, what) in [
        (
            "ALTER TABLE customer.customers DISABLE ROW LEVEL SECURITY",
            "tables, views and indexes",
        ),
        (
            "DROP POLICY scope ON identity.attempt_delays",
            "policies of rows",
        ),
        (
            "ALTER TABLE reseller.resellers DISABLE TRIGGER USER",
            "triggers",
        ),
        (
            "ALTER TABLE billing.plans DROP CONSTRAINT plans_name_check",
            "constraints",
        ),
        ("GRANT DELETE ON audit.audit_logs TO platform_app", "rights"),
        (
            "GRANT EXECUTE ON FUNCTION infrastructure.time_is_sure() TO public",
            "rights",
        ),
        ("GRANT UPDATE (name) ON billing.plans TO public", "rights"),
        (
            "ALTER FUNCTION infrastructure.time_is_sure() SECURITY INVOKER",
            "functions",
        ),
        (
            "ALTER TABLE identity.outgoing_emails ALTER COLUMN created_at DROP NOT NULL",
            "columns",
        ),
    ] {
        w.sql(sql).await;
        let now = look().await;
        assert_ne!(before.get(what), now.get(what), "{sql}");
        before = now;
    }
}
