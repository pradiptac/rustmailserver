//! Which tax applies to a sale of the platform.

use sqlx::PgConnection;
use time::Date;

use crate::{BillingError, charge::Buyer, money::Tax};

/// The platform as a seller and a buyer, as both are on one day.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub rate_bp: i32,
    pub sac: String,
    pub seller_state: String,
    /// Place of supply: the state of the buyer.
    pub buyer_state: String,
}

impl Rule {
    pub fn same_state(&self) -> bool {
        self.seller_state == self.buyer_state
    }
    pub fn on(&self, net: i64) -> Result<Tax, BillingError> {
        Tax::on(net, self.rate_bp, self.same_state())
    }
    pub fn within(&self, total: i64) -> Result<Tax, BillingError> {
        Tax::within(total, self.rate_bp, self.same_state())
    }
}

/// Needs the system scope. A sale is only possible once both addresses are
/// known, because the state decides about the tax.
pub async fn rule(conn: &mut PgConnection, buyer: Buyer, day: Date) -> Result<Rule, BillingError> {
    let seller = sqlx::query!(
        "SELECT rate_bp, sac, state_code FROM billing.tax_settings
         WHERE valid_from <= $1 ORDER BY valid_from DESC, id DESC LIMIT 1",
        day
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(BillingError::Conflict(
        "The platform cannot sell yet: its tax settings are missing.",
    ))?;
    let buyer_state = sqlx::query_scalar!(
        "SELECT state_code FROM billing.profiles
         WHERE reseller_id = $1 OR customer_id = $2",
        buyer.reseller(),
        buyer.customer()
    )
    .fetch_optional(conn)
    .await?
    .ok_or(BillingError::NoProfile(buyer))?;
    Ok(Rule {
        rate_bp: seller.rate_bp,
        sac: seller.sac,
        seller_state: seller.state_code,
        buyer_state,
    })
}
