//! Whom invoices are made out to.

use resellermail_audit::{Action, Event, record};
use resellermail_core::Client;
use resellermail_rbac::{Db, Identity, Permission, ScopedTx, Tenant};
use resellermail_tenants::{TenantError, resolve_customer, resolve_reseller};
use serde_json::json;
use uuid::Uuid;

use crate::{BillingError, gstin::Party};

/// The reseller or customer with this ID, if the caller can see it.
async fn tenant(tx: &mut ScopedTx, id: Uuid) -> Result<Tenant, BillingError> {
    match resolve_customer(tx, id).await {
        Ok(customer) => Ok(Tenant::Customer(customer)),
        Err(TenantError::NotFound) => Ok(resolve_reseller(tx, id).await?),
        Err(error) => Err(error.into()),
    }
}

async fn find(tx: &mut ScopedTx, tenant: Tenant) -> Result<Option<Party>, sqlx::Error> {
    sqlx::query_as!(
        Party,
        "SELECT legal_name, address, state_code, gstin FROM billing.profiles
         WHERE reseller_id = $1 OR customer_id = $2",
        tenant.reseller_id(),
        tenant.customer_id()
    )
    .fetch_optional(tx.conn())
    .await
}

/// `None` until someone has entered it.
pub async fn get(db: &Db, actor: &Identity, id: Uuid) -> Result<Option<Party>, BillingError> {
    actor.require(Permission::BillingRead)?;
    let mut tx = db.begin(actor.scope()).await?;
    let tenant = tenant(&mut tx, id).await?;
    let profile = find(&mut tx, tenant).await?;
    tx.commit().await?;
    Ok(profile)
}

/// Another state changes the tax of future charges only.
pub async fn put(
    db: &Db,
    actor: &Identity,
    id: Uuid,
    party: Party,
    client: &Client,
) -> Result<Party, BillingError> {
    actor.require(Permission::BillingManage)?;
    let mut tx = db.begin(actor.scope()).await?;
    let tenant = tenant(&mut tx, id).await?;
    let party = party.validate()?;
    // One change at a time, and none while something is being charged. The row
    // policies limit both statements to the scope.
    let locked = if tenant.customer_id().is_some() {
        sqlx::query_scalar!(
            "SELECT id FROM customer.customers WHERE id = $1 FOR NO KEY UPDATE",
            id
        )
        .fetch_optional(tx.conn())
        .await?
    } else {
        sqlx::query_scalar!(
            "SELECT id FROM reseller.resellers WHERE id = $1 FOR NO KEY UPDATE",
            id
        )
        .fetch_optional(tx.conn())
        .await?
    };
    locked.ok_or(BillingError::NotFound)?;
    let before = find(&mut tx, tenant).await?;
    if before.is_some() {
        sqlx::query!(
            "UPDATE billing.profiles
             SET legal_name = $3, address = $4, state_code = $5, gstin = $6, updated_at = now()
             WHERE reseller_id = $1 OR customer_id = $2",
            tenant.reseller_id(),
            tenant.customer_id(),
            party.legal_name,
            party.address,
            party.state_code,
            party.gstin
        )
        .execute(tx.conn())
        .await?;
    } else {
        sqlx::query!(
            "INSERT INTO billing.profiles (id, reseller_id, customer_id, legal_name, address,
                 state_code, gstin)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
            Uuid::now_v7(),
            tenant.reseller_id(),
            tenant.customer_id(),
            party.legal_name,
            party.address,
            party.state_code,
            party.gstin
        )
        .execute(tx.conn())
        .await?;
    }
    let kind = if tenant.customer_id().is_some() {
        "customer"
    } else {
        "reseller"
    };
    let detail = json!({"from": before, "to": party});
    record(
        tx.conn(),
        Event {
            action: Action::BillingProfileChanged,
            actor: Some(actor.user_id),
            resource: (kind, id),
            tenant,
            client: Some(client),
            detail,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(party)
}
