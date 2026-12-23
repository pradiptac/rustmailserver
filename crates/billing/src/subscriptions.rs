//! The state of subscriptions.

use sqlx::PgConnection;
use time::Date;
use uuid::Uuid;

use crate::{BillingError, period::Period, quote::Wanted};

/// Starts a period that was charged: active, with today's prices kept for what
/// is added later. Lifts the billing block and settles owed days. Needs the
/// system scope and the locks of the customer and the subscription.
pub async fn begin_period(
    _conn: &mut PgConnection,
    _subscription: Uuid,
    _wanted: &Wanted,
    _period: &Period,
) -> Result<(), BillingError> {
    Err(BillingError::Data("not built yet"))
}

/// Ends a subscription on `day`, whatever the reason: blocks the customer, keeps
/// unpaid days as owed and withdraws open payment requests. Needs the system
/// scope and the locks of the customer and the subscription.
pub async fn end(
    _conn: &mut PgConnection,
    _subscription: Uuid,
    _day: Date,
) -> Result<(), BillingError> {
    Err(BillingError::Data("not built yet"))
}

/// Gives a direct customer what it paid for and writes its charges. `false` if
/// the subscription has changed since; then nothing happened and the payment has
/// to be refunded. Needs the system scope; locks the customer and the
/// subscription itself.
pub async fn paid(_conn: &mut PgConnection, _request: Uuid) -> Result<bool, BillingError> {
    Err(BillingError::Data("not built yet"))
}

/// Whether what a customer has fits into a plan with `extra` further mailboxes.
/// Needs the lock of the customer.
pub async fn use_fits(
    _conn: &mut PgConnection,
    _customer: Uuid,
    _plan: Uuid,
    _extra: i32,
) -> Result<bool, BillingError> {
    Err(BillingError::Data("not built yet"))
}
