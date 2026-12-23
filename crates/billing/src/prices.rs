//! What a seller asks for a plan.

use sqlx::PgConnection;
use uuid::Uuid;

use crate::{BillingError, charge::Link, period::Interval};

/// Without tax, for a whole period.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Price {
    pub base: i64,
    /// For each mailbox beyond the included ones; `None` if there are none for
    /// sale.
    pub extra_mailbox: Option<i64>,
    /// The seller's own name for the plan.
    pub plan_name: Option<String>,
}

/// The price for one buyer: its own one, or else the one for everybody. For what
/// a reseller asks from its customer, the seller is that reseller and the buyer
/// the customer. Sees only what the scope of the transaction shows.
pub async fn find(
    conn: &mut PgConnection,
    link: &Link,
    plan: Uuid,
    interval: Interval,
) -> Result<Option<Price>, BillingError> {
    Ok(sqlx::query_as!(
        Price,
        "SELECT base_minor AS base, extra_mailbox_minor AS extra_mailbox, plan_name
         FROM billing.prices
         WHERE plan_id = $1 AND interval = $2 AND ended_at IS NULL
           AND seller_id IS NOT DISTINCT FROM $3
           AND (buyer_reseller_id IS NULL OR buyer_reseller_id = $4)
           AND (buyer_customer_id IS NULL OR buyer_customer_id = $5)
         ORDER BY num_nonnulls(buyer_reseller_id, buyer_customer_id) DESC LIMIT 1",
        plan,
        interval.as_str(),
        link.seller,
        link.buyer.reseller(),
        link.buyer.customer()
    )
    .fetch_optional(conn)
    .await?)
}
