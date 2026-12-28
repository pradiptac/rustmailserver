//! Automatic replies that the platform cannot bring into order. That Exchange is on is an alarm
//! of its own, which the provisioning worker raises also when there is no reply.

use std::sync::LazyLock;

use resellermail_metrics::Gauges;
use resellermail_rbac::SystemTx;

use super::{Conditions, figure};

/// A mail server that is started again costs one or two attempts.
const ATTEMPTS: i16 = 5;

static STANDING: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_absences_standing",
        "Automatic replies that do not start or end: there is no key for them, or the mail \
         server refuses",
        &["reason"],
    )
});

pub struct Absences;

#[async_trait::async_trait]
impl Conditions for Absences {
    fn part(&self) -> &'static str {
        "absences"
    }

    async fn collect(&self, tx: &mut SystemTx) -> Result<(), sqlx::Error> {
        let found = sqlx::query!(
            r#"SELECT count(*) FILTER (WHERE last_error = 'no_key') AS "no_key!",
                      count(*) FILTER (WHERE last_error NOT IN ('exchange_on', 'no_key')
                                         AND failures >= $1) AS "mail_server!"
               FROM mail.mailbox_absences WHERE next_run_at IS NOT NULL"#,
            ATTEMPTS
        )
        .fetch_one(tx.conn())
        .await?;
        STANDING.set(&["no_key"], figure(found.no_key));
        STANDING.set(&["mail_server"], figure(found.mail_server));
        Ok(())
    }

    fn clear(&self) {
        STANDING.clear();
    }
}
