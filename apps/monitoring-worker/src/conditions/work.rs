//! Work on single things that fails again and again. The job that does it looks healthy.

use std::sync::LazyLock;

use resellermail_metrics::Gauges;
use resellermail_rbac::SystemTx;

use super::{Conditions, figure};

/// The pauses double from ten seconds on, so this is after about 20 minutes.
const TRIES: i16 = 8;
/// A document waits longer between two tries.
const TRIES_OF_FILES: i16 = 4;

static FAILING: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_work_failing",
        "Things whose work has failed eight times in a row or more",
        &["kind", "node"],
    )
});

pub struct Work;

#[async_trait::async_trait]
impl Conditions for Work {
    fn part(&self) -> &'static str {
        "work"
    }

    async fn collect(&self, tx: &mut SystemTx) -> Result<(), sqlx::Error> {
        // A mailbox that is missing counts there, and one without a password waits for
        // its owner.
        let failing = sqlx::query!(
            r#"SELECT f.kind AS "kind!", coalesce(n.name, '') AS "node!", count(*) AS "count!"
               FROM (
                   SELECT 'mailbox' AS kind, d.mail_node_id AS node
                   FROM mail.mailboxes m JOIN mail.domains d ON d.id = m.domain_id
                   WHERE m.failures > 0 AND m.failures >= $1 AND m.status <> 'deleted'
                     AND m.last_error NOT IN ('missing', 'password_missing')
                   UNION ALL
                   SELECT 'forwarder', d.mail_node_id
                   FROM mail.mail_forwarders m JOIN mail.domains d ON d.id = m.domain_id
                   WHERE m.failures > 0 AND m.failures >= $1 AND m.status <> 'deleted'
                   UNION ALL
                   SELECT 'domain', mail_node_id FROM mail.domains
                   WHERE failures > 0 AND failures >= $1 AND status <> 'deleted'
                   UNION ALL
                   SELECT 'move', target_node_id FROM infrastructure.mail_moves
                   WHERE failures >= $1 AND ended_at IS NULL
                   UNION ALL
                   SELECT 'dns_entries', NULL FROM infrastructure.mail_zone WHERE failures >= $1
                   UNION ALL
                   SELECT 'subscription', NULL FROM billing.subscriptions
                   WHERE failures >= $1 AND status <> 'ended'
                   UNION ALL
                   SELECT 'payment_link', NULL FROM billing.payment_requests
                   WHERE failures >= $1 AND status IN ('creating', 'open', 'cancelling')
                   UNION ALL
                   SELECT 'refund', NULL FROM billing.refunds
                   WHERE failures >= $1 AND finished_at IS NULL
                   UNION ALL
                   SELECT 'payment_notification', NULL FROM billing.payment_webhooks
                   WHERE last_error IS NOT NULL AND failures >= $1 AND processed_at IS NULL
                   UNION ALL
                   SELECT 'document_file', NULL FROM billing.document_file_work
                   WHERE failures >= $2 AND done_at IS NULL
               ) f
               LEFT JOIN infrastructure.mail_nodes n ON n.id = f.node
               GROUP BY f.kind, n.name"#,
            TRIES,
            TRIES_OF_FILES
        )
        .fetch_all(tx.conn())
        .await?;
        self.clear();
        for work in failing {
            FAILING.set(&[&work.kind, &work.node], figure(work.count));
        }
        Ok(())
    }

    fn clear(&self) {
        FAILING.clear();
    }
}
