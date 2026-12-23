//! What a subscription costs, for each level that is charged.

use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    BillingError,
    charge::{ChargeKind, Line},
    period::{Interval, Period},
};

/// What a subscription is, or is to become.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wanted {
    pub plan: Uuid,
    pub interval: Interval,
    pub extra_mailboxes: i32,
}

/// One line for each link of the chain above the customer, from the bottom up,
/// at the prices of today and with tax. `share`: only so many `days` `of` the
/// period are charged. Needs the system scope.
#[allow(clippy::too_many_arguments)]
pub async fn lines(
    _conn: &mut PgConnection,
    _customer: Uuid,
    _subscription: Uuid,
    _wanted: &Wanted,
    _period: &Period,
    _kind: ChargeKind,
    _reference: &str,
    _share: Option<(i64, i64)>,
) -> Result<Vec<Line>, BillingError> {
    Err(BillingError::Data("not built yet"))
}
