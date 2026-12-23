//! Invoices, credit notes and vouchers of the platform.
//!
//! All functions that issue one need the system scope and may be repeated: the
//! second time they return what was issued the first time.

use resellermail_rbac::Db;
use sqlx::PgConnection;
use time::Date;
use uuid::Uuid;

use crate::BillingError;

/// Tax invoice for an applied payment of a direct customer, from its charges,
/// which must exist already. `None` if the payment needs no invoice.
pub async fn for_payment(
    _conn: &mut PgConnection,
    _payment: Uuid,
) -> Result<Option<Uuid>, BillingError> {
    Err(BillingError::Data("not written yet"))
}

/// Receipt voucher for an applied top-up. `None` if vouchers are switched off.
/// The reseller must have a billing profile: check that before asking for money.
pub async fn for_top_up(
    _conn: &mut PgConnection,
    _payment: Uuid,
) -> Result<Option<Uuid>, BillingError> {
    Err(BillingError::Data("not written yet"))
}

/// Refund voucher for a refund with status `done`. `None` if the payment has no
/// receipt voucher.
pub async fn for_refund(
    _conn: &mut PgConnection,
    _refund: Uuid,
) -> Result<Option<Uuid>, BillingError> {
    Err(BillingError::Data("not written yet"))
}

/// Writes one missing monthly invoice of a reseller; `false` if none is left.
pub async fn monthly(_db: &Db, _today: Date) -> Result<bool, BillingError> {
    Err(BillingError::Data("not written yet"))
}
