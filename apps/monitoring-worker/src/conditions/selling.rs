//! Messages to the portal that sells.

use std::sync::LazyLock;

use resellermail_metrics::Gauges;
use resellermail_rbac::SystemTx;

use super::{Conditions, figure};

static MESSAGES: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_selling_messages",
        "Messages to the selling portal: waiting, late after an hour, given up in the last day",
        &["state"],
    )
});

pub struct Selling;

#[async_trait::async_trait]
impl Conditions for Selling {
    fn part(&self) -> &'static str {
        "selling"
    }

    async fn collect(&self, tx: &mut SystemTx) -> Result<(), sqlx::Error> {
        // Not what was given up for a reason of our own: nobody has to do anything about it.
        let found = sqlx::query!(
            r#"SELECT waiting.all AS "waiting!", waiting.late AS "late!", ended.given_up AS "given_up!"
               FROM (SELECT count(*) AS all,
                         count(*) FILTER (WHERE waiting_since < now() - interval '1 hour') AS late
                     FROM infrastructure.webhook_messages WHERE state = 'waiting') waiting,
                    (SELECT count(*) AS given_up FROM infrastructure.webhook_messages
                     WHERE state = 'given_up' AND finished_at > now() - interval '1 day'
                       AND kind <> 'test' AND problem NOT IN ('receiver_removed', 'restored')) ended"#
        )
        .fetch_one(tx.conn())
        .await?;
        for (state, number) in [
            ("waiting", found.waiting),
            ("late", found.late),
            ("given_up", found.given_up),
        ] {
            MESSAGES.set(&[state], figure(number));
        }
        Ok(())
    }

    fn clear(&self) {
        MESSAGES.clear();
    }
}
