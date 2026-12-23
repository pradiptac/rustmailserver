//! What happens to a subscription as time passes.

use sqlx::PgConnection;
use uuid::Uuid;

use crate::BillingError;

/// Makes unpaid renewals of everything below a reseller due now. Each one runs
/// in a transaction of its own, later. Needs the system scope.
///
/// Call it after the entry in the wallet, in the same transaction. A renewal
/// that is running and therefore skipped here still has to lock the wallet, so
/// it sees the money.
pub async fn wake(conn: &mut PgConnection, reseller: Uuid) -> Result<(), BillingError> {
    sqlx::query!(
        "WITH unpaid AS (
             SELECT s.id FROM billing.subscriptions s
             JOIN customer.customers c ON c.id = s.customer_id
             JOIN reseller.reseller_hierarchy h ON h.descendant_id = c.reseller_id
             WHERE h.ancestor_id = $1 AND s.status IN ('grace', 'blocked')
             FOR UPDATE OF s SKIP LOCKED
         )
         UPDATE billing.subscriptions s SET next_run_at = now()
         FROM unpaid WHERE s.id = unpaid.id",
        reseller
    )
    .execute(conn)
    .await?;
    Ok(())
}
