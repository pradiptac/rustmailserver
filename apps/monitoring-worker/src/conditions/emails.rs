//! Emails of the platform to its users.

use std::sync::LazyLock;

use resellermail_metrics::Gauges;
use resellermail_rbac::SystemTx;

use super::{Conditions, figure};

static EMAILS: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_emails",
        "Emails to users: late and refused ones wait, for more than five minutes or because the \
         provider refuses them; given up in the last day, or the last hour if outdated",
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
            // Three questions, because each has an index and all of a year together have none.
            r#"SELECT waiting.late AS "late!", waiting.refused AS "refused!",
                      ended.failed AS "failed!", ended.address AS "address!",
                      ended.outdated AS "outdated!"
               FROM (SELECT count(*) FILTER (WHERE created_at < now() - interval '5 minutes') AS late,
                         count(*) FILTER (WHERE refused_since > coalesce(
                             (SELECT max(finished_at) FROM identity.outgoing_emails
                              WHERE status = 'done' AND kind = 'message'), '-infinity')) AS refused
                     FROM identity.outgoing_emails WHERE status = 'queued') waiting,
                    (SELECT count(*) FILTER (WHERE given_up IS NULL OR given_up = 'provider') AS failed,
                         count(*) FILTER (WHERE given_up = 'address') AS address,
                         count(*) FILTER (WHERE given_up = 'outdated'
                             AND finished_at > now() - interval '1 hour') AS outdated
                     FROM identity.outgoing_emails
                     WHERE status = 'failed' AND finished_at > now() - interval '1 day') ended"#
        )
        .fetch_one(tx.conn())
        .await?;
        for (state, number) in [
            ("late", found.late),
            ("refused", found.refused),
            ("failed", found.failed),
            ("wrong_address", found.address),
            ("outdated", found.outdated),
        ] {
            EMAILS.set(&[state], figure(number));
        }
        Ok(())
    }

    fn clear(&self) {
        EMAILS.clear();
    }
}
