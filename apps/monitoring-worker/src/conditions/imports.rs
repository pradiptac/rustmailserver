//! Old mail that does not come over although nothing at the old provider is in the way.

use std::sync::LazyLock;

use resellermail_metrics::Gauges;
use resellermail_rbac::SystemTx;

use super::{Conditions, figure};

/// Each gets a minute in turn, so many mailboxes may wait for some time.
const WAITS_AT_MOST_MINUTES: i32 = 60;
/// A mail server that is started again costs one or two attempts.
const ATTEMPTS: i16 = 5;

static STANDING: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_imports_standing",
        "Mailboxes whose old mail does not come over: nobody works on any, our mail server \
         refuses, or Microsoft refuses the app of the platform",
        &["reason"],
    )
});

pub struct Imports;

#[async_trait::async_trait]
impl Conditions for Imports {
    fn part(&self) -> &'static str {
        "imports"
    }

    async fn collect(&self, tx: &mut SystemTx) -> Result<(), sqlx::Error> {
        let found = sqlx::query!(
            r#"SELECT count(*) FILTER (WHERE i.next_run_at < now() - make_interval(mins => $1)
                          AND NOT EXISTS (SELECT 1 FROM imports.mailboxes w
                                          WHERE w.ended_at IS NULL AND w.leased_until > now())
                      ) AS "idle!",
                      count(*) FILTER (WHERE i.problem = 'mail_server' AND i.failures >= $2)
                          AS "mail_server!",
                      count(*) FILTER (WHERE i.problem = 'microsoft_app') AS "microsoft!"
               FROM imports.mailboxes i JOIN imports.jobs j ON j.id = i.job_id
               WHERE i.ended_at IS NULL AND i.state <> 'ready' AND i.refused_at IS NULL
                 AND (i.password_sealed IS NOT NULL OR j.microsoft_tenant IS NOT NULL)
                 AND NOT imports.stopped()"#,
            WAITS_AT_MOST_MINUTES,
            ATTEMPTS
        )
        .fetch_one(tx.conn())
        .await?;
        STANDING.set(&["idle"], figure(found.idle));
        STANDING.set(&["mail_server"], figure(found.mail_server));
        STANDING.set(&["microsoft"], figure(found.microsoft));
        Ok(())
    }

    fn clear(&self) {
        STANDING.clear();
    }
}
