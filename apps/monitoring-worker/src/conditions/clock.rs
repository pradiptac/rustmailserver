//! A clock that jumped. While it may be wrong nothing is destroyed because of its age.

use std::sync::LazyLock;

use resellermail_metrics::Gauges;
use resellermail_rbac::SystemTx;

use super::Conditions;

static WAITS_UNTIL: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_clock_waits_until_timestamp_seconds",
        "The clock jumped: until then nothing old is destroyed. 0: all is well",
        &[],
    )
});

pub struct Clock;

#[async_trait::async_trait]
impl Conditions for Clock {
    fn part(&self) -> &'static str {
        "clock"
    }

    /// The only place that looks at the clock. If it stops, nothing old is destroyed either.
    async fn collect(&self, tx: &mut SystemTx) -> Result<(), sqlx::Error> {
        let until = sqlx::query_scalar!(
            r#"SELECT coalesce(extract(epoch FROM infrastructure.clock_seen()), 0)::float8 AS "until!""#
        )
        .fetch_one(tx.conn())
        .await?;
        WAITS_UNTIL.set(&[], until);
        Ok(())
    }

    fn clear(&self) {
        WAITS_UNTIL.clear();
    }
}
