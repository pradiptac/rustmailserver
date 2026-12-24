//! States from the database as figures for the alarms.

use resellermail_monitoring_worker::conditions::{Conditions, all, collect};
use resellermail_rbac::{Db, SystemTx};

use crate::world::World;

/// The metrics belong to the process, so only one test may look at one part.
fn shows(line: &str) -> bool {
    resellermail_metrics::text().lines().any(|l| l == line)
}

struct Broken;

#[async_trait::async_trait]
impl Conditions for Broken {
    fn part(&self) -> &'static str {
        "broken"
    }
    async fn collect(&self, tx: &mut SystemTx) -> Result<(), sqlx::Error> {
        sqlx::query("SELECT 1/0").execute(tx.conn()).await.map(drop)
    }
    fn clear(&self) {}
}

#[tokio::test]
#[ignore = "needs services"]
async fn emails_that_do_not_leave_are_counted() {
    let w = World::new().await;
    sqlx::query(
        "INSERT INTO identity.outgoing_emails (id, kind, status, payload, created_at, finished_at)
         VALUES (gen_random_uuid(), 'message', 'queued', 'x', now(), NULL),
                (gen_random_uuid(), 'message', 'queued', 'x', now() - interval '6 minutes', NULL),
                (gen_random_uuid(), 'message', 'done', NULL, now() - interval '1 hour', now()),
                (gen_random_uuid(), 'message', 'failed', NULL, now() - interval '3 days', now()),
                (gen_random_uuid(), 'message', 'failed', NULL, now(), now()),
                (gen_random_uuid(), 'message', 'failed', NULL, now(), now() - interval '2 days')",
    )
    .execute(&w.root)
    .await
    .unwrap();
    // A part that fails does not hide the others.
    let mut parts: Vec<Box<dyn Conditions>> = vec![Box::new(Broken)];
    parts.extend(all());
    assert!(!collect(&Db::new(w.app.clone()), &parts).await);
    assert!(shows(
        "resellermail_conditions_collected{part=\"broken\"} 0"
    ));
    assert!(shows(
        "resellermail_conditions_collected{part=\"emails\"} 1"
    ));
    assert!(
        shows("resellermail_emails{state=\"late\"} 1"),
        "{}",
        resellermail_metrics::text()
    );
    assert!(shows("resellermail_emails{state=\"failed\"} 2"));
}
