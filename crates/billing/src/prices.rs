//! What a seller asks for a plan.

use sqlx::PgConnection;
use time::OffsetDateTime;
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
    find_at(conn, link, plan, interval, None).await
}

/// The same at an earlier time, for something that was offered then.
pub(crate) async fn find_at(
    conn: &mut PgConnection,
    link: &Link,
    plan: Uuid,
    interval: Interval,
    at: Option<OffsetDateTime>,
) -> Result<Option<Price>, BillingError> {
    Ok(sqlx::query_as!(
        Price,
        "SELECT base_minor AS base, extra_mailbox_minor AS extra_mailbox, plan_name
         FROM billing.prices
         WHERE plan_id = $1 AND interval = $2
           AND ($6::timestamptz IS NULL OR created_at <= $6)
           AND (ended_at IS NULL OR ended_at > $6)
           AND seller_id IS NOT DISTINCT FROM $3
           AND (buyer_reseller_id IS NULL OR buyer_reseller_id = $4)
           AND (buyer_customer_id IS NULL OR buyer_customer_id = $5)
         ORDER BY num_nonnulls(buyer_reseller_id, buyer_customer_id) DESC, created_at DESC LIMIT 1",
        plan,
        interval.as_str(),
        link.seller,
        link.buyer.reseller(),
        link.buyer.customer(),
        at
    )
    .fetch_optional(conn)
    .await?)
}

/// How the seller calls a plan towards this buyer, also if it no longer sells it.
pub async fn name(
    conn: &mut PgConnection,
    link: &Link,
    plan: Uuid,
) -> Result<String, BillingError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT coalesce((
               SELECT coalesce(s.plan_name, p.name) FROM billing.prices s
               WHERE s.plan_id = p.id AND s.seller_id IS NOT DISTINCT FROM $2
                 AND (s.buyer_reseller_id IS NULL OR s.buyer_reseller_id = $3)
                 AND (s.buyer_customer_id IS NULL OR s.buyer_customer_id = $4)
               ORDER BY s.ended_at IS NULL DESC,
                        num_nonnulls(s.buyer_reseller_id, s.buyer_customer_id) DESC, s.id DESC
               LIMIT 1), p.name) AS "name!"
           FROM billing.plans p WHERE p.id = $1"#,
        plan,
        link.seller,
        link.buyer.reseller(),
        link.buyer.customer()
    )
    .fetch_one(conn)
    .await?)
}
