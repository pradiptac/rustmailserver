//! The platform as a seller: its address and tax. Only staff of the platform
//! see and change it.

use resellermail_audit::{Action, Event, record};
use resellermail_core::Client;
use resellermail_rbac::{Db, Identity, Permission, ScopedTx, Tenant};
use serde::Serialize;
use serde_json::json;
use time::Date;
use uuid::Uuid;

use crate::{BillingError, gstin::Party, period};

/// Never changed: a correction is a new entry, for the same day or a later one.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct TaxSettings {
    pub id: Uuid,
    /// First day in India on which they apply.
    pub valid_from: Date,
    /// Whether they apply today.
    pub current: bool,
    pub legal_name: String,
    pub address: String,
    /// GST code of the state, for example `27`.
    pub state_code: String,
    /// Without one, no tax is charged.
    pub gstin: Option<String>,
    /// Service code on invoices.
    pub sac: String,
    /// Hundredths of a percent: 1800 is 18 %.
    pub rate_bp: i32,
    /// Whether a reseller gets a receipt voucher for each online top-up.
    pub receipt_vouchers: bool,
}

pub struct NewTaxSettings {
    pub valid_from: Date,
    pub seller: Party,
    pub sac: String,
    pub rate_bp: i32,
    pub receipt_vouchers: bool,
}

async fn begin(db: &Db, actor: &Identity, needs: Permission) -> Result<ScopedTx, BillingError> {
    actor.require(needs)?;
    crate::only_platform(actor)?;
    Ok(db.begin(actor.scope()).await?)
}

/// Newest start first.
async fn select(tx: &mut ScopedTx) -> Result<Vec<TaxSettings>, sqlx::Error> {
    sqlx::query_as!(
        TaxSettings,
        r#"SELECT id, valid_from,
                  id IS NOT DISTINCT FROM (SELECT id FROM billing.tax_settings
                      WHERE valid_from <= billing.today()
                      ORDER BY valid_from DESC, id DESC LIMIT 1) AS "current!",
                  legal_name, address, state_code, gstin, sac, rate_bp, receipt_vouchers
           FROM billing.tax_settings ORDER BY valid_from DESC, id DESC"#
    )
    .fetch_all(tx.conn())
    .await
}

pub async fn list(db: &Db, actor: &Identity) -> Result<Vec<TaxSettings>, BillingError> {
    let mut tx = begin(db, actor, Permission::BillingRead).await?;
    let settings = select(&mut tx).await?;
    tx.commit().await?;
    Ok(settings)
}

/// Charges and documents that exist already keep what they have.
pub async fn add(
    db: &Db,
    actor: &Identity,
    new: NewTaxSettings,
    client: &Client,
) -> Result<TaxSettings, BillingError> {
    let mut tx = begin(db, actor, Permission::PlansManage).await?;
    let invalid = |field, message| Err(BillingError::Invalid { field, message });
    let seller = new.seller.validate()?;
    let sac = new.sac.trim();
    if !(4..=8).contains(&sac.len()) || !sac.bytes().all(|byte| byte.is_ascii_digit()) {
        return invalid("sac", "Enter the service code, 4 to 8 digits.");
    }
    if !(0..=10_000).contains(&new.rate_bp) || new.rate_bp % 2 != 0 {
        return invalid(
            "rate_bp",
            "Enter an even number of hundredths of a percent; 1800 is 18 %.",
        );
    }
    if seller.gstin.is_none() && new.rate_bp != 0 {
        return invalid("rate_bp", "Without a GSTIN no tax can be charged. Enter 0.");
    }
    if new.valid_from < period::today(tx.conn()).await? {
        return invalid("valid_from", "The first day cannot be in the past.");
    }
    let id = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO billing.tax_settings (id, valid_from, legal_name, address, state_code, gstin,
             sac, rate_bp, receipt_vouchers, created_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        id,
        new.valid_from,
        seller.legal_name,
        seller.address,
        seller.state_code,
        seller.gstin,
        sac,
        new.rate_bp,
        new.receipt_vouchers,
        actor.user_id.as_uuid()
    )
    .execute(tx.conn())
    .await?;
    let detail = json!({
        "valid_from": new.valid_from, "legal_name": seller.legal_name, "address": seller.address,
        "state_code": seller.state_code, "gstin": seller.gstin, "sac": sac,
        "rate_bp": new.rate_bp, "receipt_vouchers": new.receipt_vouchers,
    });
    record(
        tx.conn(),
        Event {
            action: Action::TaxSettingsAdded,
            actor: Some(actor.user_id),
            resource: ("tax_settings", id),
            tenant: Tenant::Platform,
            client: Some(client),
            detail,
        },
    )
    .await?;
    let added = select(&mut tx)
        .await?
        .into_iter()
        .find(|settings| settings.id == id)
        .ok_or(BillingError::Data("tax settings"))?;
    tx.commit().await?;
    Ok(added)
}
