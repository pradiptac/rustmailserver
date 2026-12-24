//! Money: books that differ, and what the payment provider does not let us know.

use std::sync::LazyLock;

use resellermail_metrics::Gauges;
use resellermail_monitoring::Finding;
use resellermail_rbac::SystemTx;

use super::{Conditions, figure};

static DIFFER: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_wallets_differing",
        "Wallets whose balance is not the sum of their ledger. Missing: never compared",
        &[],
    )
});
static KEY: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_payment_key_refused",
        "1: the payment provider refuses our key. Missing: not tried in the last hour",
        &[],
    )
});
static GIVEN_UP: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_payment_notifications_given_up",
        "Payment notifications of the last day that could not be processed",
        &[],
    )
});

pub struct Billing;

#[async_trait::async_trait]
impl Conditions for Billing {
    fn part(&self) -> &'static str {
        "billing"
    }

    async fn collect(&self, tx: &mut SystemTx) -> Result<(), sqlx::Error> {
        // The key is only tried where people can pay online. That can be switched off
        // while it is wrong.
        let findings = sqlx::query!(
            "SELECT name, found FROM monitoring.findings
             WHERE name = $1 OR (name = $2 AND checked_at > now() - interval '1 hour')",
            Finding::WalletsDiffer.as_str(),
            Finding::PaymentKeyRefused.as_str()
        )
        .fetch_all(tx.conn())
        .await?;
        let given_up = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM billing.payment_webhooks
               WHERE last_error IS NOT NULL AND processed_at > now() - interval '1 day'"#
        )
        .fetch_one(tx.conn())
        .await?;
        self.clear();
        for finding in findings {
            let gauge = if finding.name == Finding::WalletsDiffer.as_str() {
                &DIFFER
            } else {
                &KEY
            };
            gauge.set(&[], figure(finding.found));
        }
        GIVEN_UP.set(&[], figure(given_up));
        Ok(())
    }

    fn clear(&self) {
        for gauges in [&DIFFER, &KEY, &GIVEN_UP] {
            gauges.clear();
        }
    }
}
