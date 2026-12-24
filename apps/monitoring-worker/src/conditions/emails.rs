//! Emails of the platform to its users.

use std::sync::LazyLock;

use resellermail_metrics::Gauges;
use resellermail_rbac::SystemTx;

use super::Conditions;

static EMAILS: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_emails",
        "Emails to users: waiting for more than five minutes, or given up in the last day",
        &["state"],
    )
});

pub struct Emails;

#[async_trait::async_trait]
impl Conditions for Emails {
    fn part(&self) -> &'static str {
        "emails"
    }

    async fn collect(&self, tx: &mut SystemTx) -> Result<(), sqlx::Error> {
        let found = sqlx::query!(
            r#"SELECT count(*) FILTER (WHERE status = 'queued'
                          AND created_at < now() - interval '5 minutes') AS "late!",
                      count(*) FILTER (WHERE status = 'failed'
                          AND finished_at > now() - interval '1 day') AS "failed!"
               FROM identity.outgoing_emails"#
        )
        .fetch_one(tx.conn())
        .await?;
        #[expect(clippy::cast_precision_loss, reason = "a figure for a chart")]
        for (state, number) in [("late", found.late), ("failed", found.failed)] {
            EMAILS.set(&[state], number as f64);
        }
        Ok(())
    }

    fn clear(&self) {
        EMAILS.clear();
    }
}
