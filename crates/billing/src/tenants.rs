//! What closing and moving tenants means for their subscriptions and wallets.

use resellermail_audit::Action;
use resellermail_tenants::{Billing, TenantError};
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    BillingError,
    charge::{Link, chain},
    period::{Interval, today},
    prices,
    quote::Wanted,
    renew::record,
    requests::withdraw,
    subscriptions::{Status, detail, end, forget_sale_price, lock_open},
};

pub struct Subscriptions;

impl From<BillingError> for TenantError {
    fn from(error: BillingError) -> Self {
        match error {
            BillingError::NotFound => Self::NotFound,
            BillingError::Conflict(message) => Self::Conflict(message),
            BillingError::Limit(refusal) => Self::Limit(refusal),
            BillingError::Database(error) => Self::Database(error),
            BillingError::Data(what) => Self::Data(what),
            _ => Self::Data("billing of a tenant"),
        }
    }
}

#[async_trait::async_trait]
impl Billing for Subscriptions {
    async fn customer_closed(
        &self,
        conn: &mut PgConnection,
        customer: Uuid,
    ) -> Result<(), TenantError> {
        Ok(close(conn, customer).await?)
    }
    async fn customer_moved(
        &self,
        conn: &mut PgConnection,
        customer: Uuid,
    ) -> Result<(), TenantError> {
        Ok(moved(conn, customer).await?)
    }
    async fn reseller_closed(
        &self,
        conn: &mut PgConnection,
        reseller: Uuid,
    ) -> Result<(), TenantError> {
        Ok(close_wallet(conn, reseller).await?)
    }
}

async fn close(conn: &mut PgConnection, customer: Uuid) -> Result<(), BillingError> {
    let Some(open) = lock_open(conn, customer).await? else {
        return Ok(());
    };
    let day = today(conn).await?;
    end(conn, open.id, day).await?;
    record(
        conn,
        customer,
        open.id,
        Action::SubscriptionEnded,
        json!({}),
    )
    .await
}

/// The paid period stays. The next one is charged to the new chain, so that has
/// to sell the plan.
async fn moved(conn: &mut PgConnection, customer: Uuid) -> Result<(), BillingError> {
    // Also of subscriptions that have ended.
    forget_sale_price(conn, customer).await?;
    let Some(open) = lock_open(conn, customer).await? else {
        return Ok(());
    };
    // It was never paid, and the new seller has not agreed to it.
    if open.status == Status::Pending {
        return close(conn, customer).await;
    }
    let chain = chain(conn, customer).await?;
    if !open.cancelled && !is_sold(conn, &chain, &open.is).await? {
        return Err(BillingError::Conflict(
            "The plan of this customer is not for sale there. Its price has to be set at every \
             level first.",
        ));
    }
    let row = sqlx::query!(
        "SELECT next_plan_id, next_interval, next_extra_mailboxes
         FROM billing.subscriptions WHERE id = $1",
        open.id
    )
    .fetch_one(&mut *conn)
    .await?;
    let target_gone = match (
        row.next_plan_id,
        row.next_interval,
        row.next_extra_mailboxes,
    ) {
        (Some(plan), Some(interval), Some(extra_mailboxes)) => {
            let target = Wanted {
                plan,
                interval: Interval::parse(&interval)?,
                extra_mailboxes,
            };
            !is_sold(conn, &chain, &target).await?
        }
        _ => false,
    };
    // A new version, because somebody else pays now. The new one also gets the
    // messages, but no further days.
    sqlx::query!(
        "UPDATE billing.subscriptions
         SET version = version + 1, next_run_at = now(),
             notices = ARRAY(SELECT n FROM unnest(notices) n WHERE n LIKE 'last_day:%'),
             next_plan_id = CASE WHEN $2 THEN NULL ELSE next_plan_id END,
             next_interval = CASE WHEN $2 THEN NULL ELSE next_interval END,
             next_extra_mailboxes = CASE WHEN $2 THEN NULL ELSE next_extra_mailboxes END
         WHERE id = $1",
        open.id,
        target_gone
    )
    .execute(&mut *conn)
    .await?;
    withdraw(conn, open.id).await?;
    if target_gone {
        let action = Action::SubscriptionChanged;
        record(conn, customer, open.id, action, detail(&open.is)).await?;
    }
    Ok(())
}

async fn is_sold(
    conn: &mut PgConnection,
    chain: &[Link],
    wanted: &Wanted,
) -> Result<bool, BillingError> {
    for link in chain {
        let price = prices::find(conn, link, wanted.plan, wanted.interval).await?;
        let cost = price.map(|price| wanted.costs(&price)).transpose()?;
        if cost.flatten().is_none() {
            return Ok(false);
        }
    }
    Ok(true)
}

async fn close_wallet(conn: &mut PgConnection, reseller: Uuid) -> Result<(), BillingError> {
    let balance = sqlx::query_scalar!(
        "SELECT balance_minor FROM reseller.reseller_wallets WHERE reseller_id = $1 FOR UPDATE",
        reseller
    )
    .fetch_one(&mut *conn)
    .await?;
    if balance != 0 {
        return Err(BillingError::Conflict(
            "The wallet of this reseller is not empty. Pay the money back or settle the debt \
             first.",
        ));
    }
    sqlx::query!(
        "UPDATE billing.payment_requests SET status = 'cancelling', next_run_at = now()
         WHERE buyer_reseller_id = $1 AND status IN ('creating', 'open')",
        reseller
    )
    .execute(conn)
    .await?;
    Ok(())
}
