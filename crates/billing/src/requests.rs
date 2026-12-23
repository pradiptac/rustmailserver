//! Asking for money online. The billing worker creates a payment link for each
//! request and tells the provider when it is no longer wanted.

use resellermail_core::UserId;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    BillingError,
    charge::{Buyer, Line},
    money::sum,
    period::Interval,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// First period, also after a block.
    Start,
    Renewal,
    Change,
}

impl Purpose {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Renewal => "renewal",
            Self::Change => "change",
        }
    }
}

/// What a direct customer is asked to pay for. Paying it is only worth something
/// while the subscription still has this `version`.
pub struct ForSubscription<'a> {
    pub customer: Uuid,
    pub subscription: Uuid,
    pub version: i64,
    pub purpose: Purpose,
    pub plan: Uuid,
    pub interval: Interval,
    pub extra_mailboxes: i32,
    pub lines: &'a [Line],
    pub description: &'a str,
    pub expires_at: OffsetDateTime,
    pub key: Option<&'a str>,
    pub actor: Option<UserId>,
}

/// Replaces an earlier request about the same subscription. Needs the system
/// scope and the locks of the customer and the subscription.
pub async fn ask(
    conn: &mut PgConnection,
    wanted: &ForSubscription<'_>,
) -> Result<Uuid, BillingError> {
    withdraw(conn, wanted.subscription).await?;
    let mut totals = Vec::new();
    for line in wanted.lines {
        if line.buyer != Buyer::Customer(wanted.customer) || line.seller.is_some() {
            return Err(BillingError::Data("payment request for somebody else"));
        }
        totals.push(line.total()?);
    }
    let id = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO billing.payment_requests (id, buyer_customer_id, purpose, subscription_id,
             subscription_version, plan_id, interval, extra_mailboxes, charges, description,
             amount_minor, expires_at, request_key, created_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
        id,
        wanted.customer,
        wanted.purpose.as_str(),
        wanted.subscription,
        wanted.version,
        wanted.plan,
        wanted.interval.as_str(),
        wanted.extra_mailboxes,
        serde_json::to_value(wanted.lines)
            .map_err(|_| BillingError::Data("charges of a payment request"))?,
        wanted.description,
        sum(totals)?,
        wanted.expires_at,
        wanted.key,
        wanted.actor.map(UserId::as_uuid)
    )
    .execute(conn)
    .await?;
    Ok(id)
}

/// Takes back whatever is still open. The provider may accept a payment until
/// it hears of it; that payment is then refunded.
pub async fn withdraw(conn: &mut PgConnection, subscription: Uuid) -> Result<(), BillingError> {
    sqlx::query!(
        "UPDATE billing.payment_requests SET status = 'cancelling', next_run_at = now()
         WHERE subscription_id = $1 AND status IN ('creating', 'open')",
        subscription
    )
    .execute(conn)
    .await?;
    Ok(())
}
