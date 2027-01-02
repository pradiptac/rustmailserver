//! The tenant of an administrator, seen from inside.

use resellermail_audit::Action;
use resellermail_core::Client;
use resellermail_rbac::{Identity, Role, ScopedTx, Tenant, TenantKind};
use serde::Serialize;
use serde_json::json;
use uuid::Uuid;

use crate::{Changes, Entry, TenantError, Tenants};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum BillingState {
    /// From before subscriptions existed, with fixed limits.
    Exempt,
    /// The subscription runs.
    Paid,
    /// Keeps what it has, but nothing can be added.
    Unpaid,
    /// No subscription yet.
    None,
}

impl BillingState {
    fn parse(text: &str) -> Result<Self, TenantError> {
        Ok(match text {
            "exempt" => Self::Exempt,
            "paid" => Self::Paid,
            "unpaid" => Self::Unpaid,
            "none" => Self::None,
            _ => return Err(TenantError::Data("state of limits")),
        })
    }
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct OwnTenant {
    pub id: Uuid,
    /// `master`, `reseller` or `customer`.
    pub kind: TenantKind,
    pub name: String,
    pub contact_email: Option<String>,
    pub contact_phone: Option<String>,
    /// Buys from the platform and not from a reseller.
    pub direct: bool,
    /// Only for customers.
    pub billing_state: Option<BillingState>,
    /// Only for customers: mail is blocked because something is unpaid.
    pub billing_blocked: Option<bool>,
}

struct Row {
    name: String,
    contact_email: Option<String>,
    contact_phone: Option<String>,
    direct: bool,
    billing_state: Option<String>,
    billing_blocked: Option<bool>,
}

/// Staff can be given many permissions, but not this.
fn administers(actor: &Identity) -> Result<Tenant, TenantError> {
    let administrator = matches!(
        actor.role,
        Role::MasterReseller | Role::ResellerAdmin | Role::CustomerAdmin
    );
    if administrator && actor.session().is_some() {
        Ok(actor.tenant)
    } else {
        Err(TenantError::Forbidden(
            "Only administrators of a reseller or customer can do this.",
        ))
    }
}

async fn read(tx: &mut ScopedTx, tenant: Tenant) -> Result<OwnTenant, TenantError> {
    let scope = tx.scope().filter();
    let (id, row) = if let Some(id) = tenant.reseller_id() {
        let row = sqlx::query_as!(
            Row,
            r#"SELECT name, contact_email, contact_phone, parent_id IS NULL AS "direct!",
                      NULL::text AS billing_state, NULL::boolean AS billing_blocked
               FROM reseller.resellers WHERE id = $1 AND id = $2"#,
            id,
            scope.reseller
        )
        .fetch_optional(tx.conn())
        .await?;
        (id, row)
    } else if let Some(id) = tenant.customer_id() {
        let row = sqlx::query_as!(
            Row,
            r#"SELECT c.name, c.contact_email, c.contact_phone, c.reseller_id IS NULL AS "direct!",
                      (SELECT l.state FROM billing.limits(c.id) l) AS billing_state,
                      c.billing_blocked_at IS NOT NULL AS billing_blocked
               FROM customer.customers c WHERE c.id = $1 AND c.id = $2"#,
            id,
            scope.customer
        )
        .fetch_optional(tx.conn())
        .await?;
        (id, row)
    } else {
        return Err(TenantError::NotFound);
    };
    let row = row.ok_or(TenantError::NotFound)?;
    Ok(OwnTenant {
        id,
        kind: tenant.kind(),
        name: row.name,
        contact_email: row.contact_email,
        contact_phone: row.contact_phone,
        direct: row.direct,
        billing_state: row
            .billing_state
            .as_deref()
            .map(BillingState::parse)
            .transpose()?,
        billing_blocked: row.billing_blocked,
    })
}

impl Tenants {
    pub async fn own(&self, actor: &Identity) -> Result<OwnTenant, TenantError> {
        let tenant = administers(actor)?;
        let mut tx = self.auth.db().begin(actor.scope()).await?;
        let own = read(&mut tx, tenant).await?;
        tx.commit().await?;
        Ok(own)
    }

    /// `None` leaves a field as it is and an empty text removes it.
    pub async fn change_own(
        &self,
        actor: &Identity,
        contact_email: Option<String>,
        contact_phone: Option<String>,
        client: &Client,
    ) -> Result<OwnTenant, TenantError> {
        let tenant = administers(actor)?;
        let changes = Changes {
            name: None,
            contact_email,
            contact_phone,
            external_id: None,
        }
        .validate()?;
        let mut tx = self.auth.db().begin(actor.scope()).await?;
        let before = read(&mut tx, tenant).await?;
        // The row policies let nobody write their own tenant's row.
        sqlx::query!(
            "SELECT identity.change_own_contact($1, $2)",
            changes.contact_email,
            changes.contact_phone
        )
        .execute(tx.conn())
        .await?;
        let after = read(&mut tx, tenant).await?;
        let (resource, action) = match tenant {
            Tenant::Customer(_) => ("customer", Action::CustomerChanged),
            _ => ("reseller", Action::ResellerChanged),
        };
        let contact = |t: &OwnTenant| json!({"contact_email": t.contact_email, "contact_phone": t.contact_phone});
        Entry {
            actor,
            resource: (resource, after.id),
            tenant,
            client,
        }
        .record(
            &mut tx,
            action,
            json!({"from": contact(&before), "to": contact(&after)}),
        )
        .await?;
        tx.commit().await?;
        Ok(after)
    }
}
