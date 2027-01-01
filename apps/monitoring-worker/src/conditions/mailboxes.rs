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

static KEY: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_mailbox_key_unusable",
        "1 if owners of mailboxes cannot set up two-step sign-in, because the API or the \
         provisioning worker has no key for it or another one",
        &[],
    )
});
static NOT_TOLD: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_two_step_not_told",
        "Mailboxes whose time for two-step sign-in is over for a day, but no reminder has left",
        &[],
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
        let rules = sqlx::query!(
            r#"SELECT (EXISTS (SELECT 1 FROM infrastructure.mailbox_key WHERE readable IS NOT TRUE)
                       OR NOT EXISTS (SELECT 1 FROM infrastructure.mailbox_key)
                          AND EXISTS (SELECT 1 FROM customer.sign_in_rules
                                      WHERE mailbox_two_step_days IS NOT NULL)) AS "no_key!",
                      (SELECT count(*) FROM mail.mailboxes
                       WHERE two_step_due_at <= now() - interval '1 day' AND two_step_told_at IS NULL
                         AND two_step = false AND NOT two_step_exempt AND kind = 'person'
                         AND status = 'active' AND purge_at IS NULL AND suspension_reason IS NULL
                      ) AS "not_told!""#
        )
        .fetch_one(tx.conn())
        .await?;
        self.clear();
        KEY.set(&[], if rules.no_key { 1.0 } else { 0.0 });
        NOT_TOLD.set(&[], figure(rules.not_told));
        for node in nodes {
            MISSING.set(&[&node.name], figure(node.missing));
        }
        Ok(())
    }

    fn clear(&self) {
        MISSING.clear();
        KEY.clear();
        NOT_TOLD.clear();
    }
}
