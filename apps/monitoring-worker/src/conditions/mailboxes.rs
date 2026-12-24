//! Mailboxes that should be on a mail server.

use std::sync::LazyLock;

use resellermail_metrics::Gauges;
use resellermail_rbac::SystemTx;

use super::{Conditions, figure};

static MISSING: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_mailboxes_missing",
        "Mailboxes that the mail server no longer has",
        &["node"],
    )
});

pub struct Mailboxes;

#[async_trait::async_trait]
impl Conditions for Mailboxes {
    fn part(&self) -> &'static str {
        "mailboxes"
    }

    async fn collect(&self, tx: &mut SystemTx) -> Result<(), sqlx::Error> {
        let nodes = sqlx::query!(
            r#"SELECT n.name, count(m.id) AS "missing!"
               FROM infrastructure.mail_nodes n
               LEFT JOIN (mail.domains d JOIN mail.mailboxes m ON m.domain_id = d.id
                              AND m.missing_since IS NOT NULL AND m.status <> 'deleted')
                   ON d.mail_node_id = n.id
               WHERE n.status <> 'removed' GROUP BY n.name"#
        )
        .fetch_all(tx.conn())
        .await?;
        self.clear();
        for node in nodes {
            MISSING.set(&[&node.name], figure(node.missing));
        }
        Ok(())
    }

    fn clear(&self) {
        MISSING.clear();
    }
}
