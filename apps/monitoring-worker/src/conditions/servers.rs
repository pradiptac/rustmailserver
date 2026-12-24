//! What the checks of the mail servers found.

use std::sync::LazyLock;

use resellermail_metrics::Gauges;
use resellermail_rbac::SystemTx;

use super::{Conditions, figure};

fn gauges(name: &str, help: &str) -> Gauges {
    Gauges::new(name, help, &["node"])
}

static WATCHED: LazyLock<Gauges> = LazyLock::new(|| {
    gauges(
        "resellermail_mail_server_watched",
        "1: works for customers. 0: new or in maintenance, so nobody is told that it is down",
    )
});
static UP: LazyLock<Gauges> = LazyLock::new(|| {
    gauges(
        "resellermail_mail_server_up",
        "0: the last three checks failed. Missing: not checked in the last two minutes",
    )
});
static QUEUE: LazyLock<Gauges> = LazyLock::new(|| {
    gauges(
        "resellermail_mail_queue_length",
        "Messages that wait for delivery",
    )
});
static HASHES: LazyLock<Gauges> = LazyLock::new(|| {
    gauges(
        "resellermail_mail_server_shows_password_hashes",
        "1: every key that may read accounts reads the password hashes",
    )
});
static STORAGE: LazyLock<Gauges> = LazyLock::new(|| {
    gauges(
        "resellermail_mail_server_storage_used_ratio",
        "What mailboxes use, as a part of the storage that the mail server may use",
    )
});

pub struct Servers;

#[async_trait::async_trait]
impl Conditions for Servers {
    fn part(&self) -> &'static str {
        "servers"
    }

    async fn collect(&self, tx: &mut SystemTx) -> Result<(), sqlx::Error> {
        let nodes = sqlx::query!(
            r#"SELECT n.name, n.status IN ('active', 'draining') AS "watched!",
                      coalesce(usage.failing, false) AS "down!",
                      latest.queue_length AS "queue_length?",
                      latest.checked_at IS NOT NULL AS "fresh!",
                      monitoring.shows_secrets(n.id) AS shows_hashes,
                      usage.used_bytes::float8 / n.storage_bytes AS used
               FROM infrastructure.mail_nodes n
               JOIN infrastructure.mail_node_usage usage ON usage.id = n.id
               LEFT JOIN LATERAL (
                   SELECT c.checked_at, c.queue_length FROM monitoring.mail_node_checks c
                   WHERE c.mail_node_id = n.id AND c.checked_at > now() - interval '2 minutes'
                   ORDER BY c.checked_at DESC LIMIT 1) latest ON true
               WHERE n.status <> 'removed'"#
        )
        .fetch_all(tx.conn())
        .await?;
        self.clear();
        let yes = |yes| if yes { 1.0 } else { 0.0 };
        for node in nodes {
            let name = [node.name.as_str()];
            WATCHED.set(&name, yes(node.watched));
            if node.fresh {
                UP.set(&name, yes(!node.down));
            }
            if let Some(length) = node.queue_length {
                QUEUE.set(&name, figure(length));
            }
            if let Some(shows) = node.shows_hashes {
                HASHES.set(&name, yes(shows));
            }
            if let Some(used) = node.used {
                STORAGE.set(&name, used);
            }
        }
        Ok(())
    }

    fn clear(&self) {
        for gauges in [&WATCHED, &UP, &QUEUE, &HASHES, &STORAGE] {
            gauges.clear();
        }
    }
}
