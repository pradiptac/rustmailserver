//! Backups, as their containers report them. A server that has never reported has the
//! time 0, so that every alarm about age finds it.

use std::sync::LazyLock;

use resellermail_metrics::Gauges;
use resellermail_rbac::SystemTx;

use super::Conditions;

fn gauges(name: &str, help: &str, labels: &[&str]) -> Gauges {
    Gauges::new(name, help, labels)
}

static LAST_SUCCESS: LazyLock<Gauges> = LazyLock::new(|| {
    gauges(
        "resellermail_backup_last_success_timestamp_seconds",
        "End of the last good backup",
        &["server"],
    )
});
static LOG: LazyLock<Gauges> = LazyLock::new(|| {
    gauges(
        "resellermail_backup_log_archived_timestamp_seconds",
        "Up to when every change is in the storage",
        &["server"],
    )
});
static WAITING: LazyLock<Gauges> = LazyLock::new(|| {
    gauges(
        "resellermail_backup_log_files_waiting",
        "Files of the log that the database keeps because the storage does not take them",
        &["server"],
    )
});
static TEST_RESTORE: LazyLock<Gauges> = LazyLock::new(|| {
    gauges(
        "resellermail_backup_test_restore_timestamp_seconds",
        "End of the last good test restore",
        &["server"],
    )
});
static FAILED: LazyLock<Gauges> = LazyLock::new(|| {
    gauges(
        "resellermail_backup_failed",
        "Whether the last job of this kind failed",
        &["server", "kind"],
    )
});
static STORAGE: LazyLock<Gauges> = LazyLock::new(|| {
    gauges(
        "resellermail_backup_storage_used_ratio",
        "Part of the storage that the backups of all servers use",
        &[],
    )
});
static HELD: LazyLock<Gauges> = LazyLock::new(|| {
    gauges(
        "resellermail_moves_held",
        "Moves that wait for a decision after a restore",
        &[],
    )
});

pub struct Backups;

#[async_trait::async_trait]
impl Conditions for Backups {
    fn part(&self) -> &'static str {
        "backups"
    }

    async fn collect(&self, tx: &mut SystemTx) -> Result<(), sqlx::Error> {
        let servers = sqlx::query!(
            r#"SELECT e.server AS "server!", b.log_files_waiting AS "waiting?",
                   coalesce(extract(epoch FROM b.log_archived_until), 0)::float8 AS "log!",
                   coalesce(extract(epoch FROM (
                       SELECT max(j.finished_at) FROM infrastructure.backup_jobs j
                       WHERE j.server = e.server AND j.result = 'ok'
                         AND j.kind IN ('full', 'differential', 'files'))), 0)::float8 AS "backup!",
                   coalesce(extract(epoch FROM (
                       SELECT max(j.finished_at) FROM infrastructure.backup_jobs j
                       WHERE j.server = e.server AND j.result = 'ok'
                         AND j.kind = 'test_restore')), 0)::float8 AS "test_restore!"
               FROM (SELECT 'platform' AS server
                     UNION ALL SELECT 'files'
                     UNION ALL SELECT n.name FROM infrastructure.mail_nodes n
                     WHERE n.status <> 'removed') e
               LEFT JOIN infrastructure.backup_servers b USING (server)"#
        )
        .fetch_all(tx.conn())
        .await?;
        let jobs = sqlx::query!(
            r#"SELECT DISTINCT ON (server, kind) server, kind, result = 'failed' AS "failed!"
               FROM infrastructure.backup_jobs ORDER BY server, kind, finished_at DESC"#
        )
        .fetch_all(tx.conn())
        .await?;
        let whole = sqlx::query!(
            r#"SELECT (SELECT (sum(stored_bytes) / max(storage_bytes))::float8
                       FROM infrastructure.backup_servers) AS used,
                   ((SELECT count(*) FROM infrastructure.mail_moves m
                     WHERE m.held_since IS NOT NULL
                       AND (m.ended_at IS NULL OR m.clean_at IS NOT NULL))
                    -- Closed although nothing moves it.
                    + (SELECT count(*) FROM mail.domains d
                       WHERE d.moving_since IS NOT NULL AND NOT EXISTS (
                           SELECT 1 FROM infrastructure.mail_moves m
                           WHERE m.domain_id = d.id AND m.ended_at IS NULL)))::float8
                       AS "held!""#
        )
        .fetch_one(tx.conn())
        .await?;
        // A mail server that is gone must not stay here.
        self.clear();
        for row in &servers {
            let server = [&*row.server];
            LAST_SUCCESS.set(&server, row.backup);
            if row.server == "files" {
                continue;
            }
            LOG.set(&server, row.log);
            TEST_RESTORE.set(&server, row.test_restore);
            if let Some(waiting) = row.waiting {
                WAITING.set(&server, f64::from(waiting));
            }
        }
        for job in &jobs {
            if servers.iter().any(|row| row.server == job.server) {
                let failed = if job.failed { 1.0 } else { 0.0 };
                FAILED.set(&[&job.server, &job.kind], failed);
            }
        }
        if let Some(used) = whole.used {
            STORAGE.set(&[], used);
        }
        HELD.set(&[], whole.held);
        Ok(())
    }

    fn clear(&self) {
        for gauges in [
            &LAST_SUCCESS,
            &LOG,
            &WAITING,
            &TEST_RESTORE,
            &FAILED,
            &STORAGE,
            &HELD,
        ] {
            gauges.clear();
        }
    }
}
