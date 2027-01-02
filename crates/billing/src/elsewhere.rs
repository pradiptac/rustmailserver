//! What another portal decides, once it sells and bills: who has which plan, and who has not
//! paid. All of it is done in the scope of the system, because nobody else may write what costs
//! money. So each function first looks for the tenant in the scope of the caller.

use resellermail_audit::{Action, Event};
use resellermail_core::{Client, CustomerId, Refusal, RefusalKind};
use resellermail_rbac::{Identity, Permission, SystemTx, Tenant};
use resellermail_tenants::{resolve_customer, resolve_reseller};
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    Billing, BillingError,
    given::{self, By, Given, GivenPlan, Locked},
    renew::record,
    subscriptions::replace,
};

const MOST_EXTRA_MAILBOXES: i64 = 10_000;

/// A plan as the other portal orders it.
#[derive(Clone, Copy, Debug)]
pub struct GivePlan {
    pub plan: Uuid,
    /// Beyond those of the plan.
    pub extra_mailboxes: i64,
    /// Of the whole company.
    pub storage_bytes: Option<i64>,
}

impl Billing {
    /// What the customer was given, by the platform or by its reseller.
    pub async fn given_plan(
        &self,
        actor: &Identity,
        customer: Uuid,
    ) -> Result<GivenPlan, BillingError> {
        let mut tx = self.begin(actor, Permission::CustomersRead).await?;
        let customer = resolve_customer(&mut tx, customer).await?.as_uuid();
        let plan = given::view(tx.conn(), customer).await?;
        tx.commit().await?;
        plan.ok_or(BillingError::NotFound)
    }

    /// Gives or changes a plan at once. The same again changes nothing.
    pub async fn give_plan(
        &self,
        actor: &Identity,
        customer: Uuid,
        wanted: GivePlan,
        client: &Client,
    ) -> Result<GivenPlan, BillingError> {
        let (mut tx, customer) = self.begin_for(actor, customer).await?;
        if !(0..=MOST_EXTRA_MAILBOXES).contains(&wanted.extra_mailboxes) {
            return Err(BillingError::Invalid {
                field: "extra_mailboxes",
                message: "Enter between 0 and 10000.",
            });
        }
        let included = sqlx::query_scalar!(
            r#"SELECT mailboxes::bigint AS "mailboxes!" FROM billing.plans WHERE id = $1"#,
            wanted.plan
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(BillingError::Invalid {
            field: "plan",
            message: "There is no such plan.",
        })?;
        let wanted = Given {
            plan: wanted.plan,
            mailboxes: included + wanted.extra_mailboxes,
            storage_bytes: wanted.storage_bytes,
            reseller: None,
        };
        given::write(tx.conn(), &customer, &wanted, &By::of(actor, client)).await?;
        let plan = given::view(tx.conn(), customer.customer).await?;
        tx.commit().await?;
        plan.ok_or(BillingError::Data("plan that was just given"))
    }

    /// Ends whatever the customer has. Nobody there can send then, and all mail stays.
    pub async fn end_plan(
        &self,
        actor: &Identity,
        customer: Uuid,
        client: &Client,
    ) -> Result<(), BillingError> {
        let (mut tx, customer) = self.begin_for(actor, customer).await?;
        let conn = tx.conn();
        let given = given::end(conn, &customer, &By::of(actor, client)).await?;
        if !given {
            // From before the other portal. It would go on for ever without being paid.
            let id = customer.customer;
            let open = replace(conn, id).await?;
            if let Some(open) = open {
                record(conn, id, open, Action::SubscriptionEnded, json!({})).await?;
            }
            let exempt = sqlx::query_scalar!(
                "UPDATE customer.customers SET billing_exempt = false
                 WHERE id = $1 AND billing_exempt RETURNING id",
                id
            )
            .fetch_optional(&mut *conn)
            .await?;
            if (open.is_some() || exempt.is_some()) && block(conn, id).await? {
                let action = Action::CustomerBillingBlocked;
                tell(conn, action, actor, tenant_of(id), client).await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }

    /// The customer has not paid: nobody can send or add anything, and mail still arrives.
    pub async fn block_customer(
        &self,
        actor: &Identity,
        customer: Uuid,
        client: &Client,
    ) -> Result<(), BillingError> {
        let (mut tx, customer) = self.begin_for(actor, customer).await?;
        let id = customer.customer;
        if block(tx.conn(), id).await? {
            let action = Action::CustomerBillingBlocked;
            tell(tx.conn(), action, actor, tenant_of(id), client).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// It has paid. Never touches a suspension, which is about something else.
    pub async fn free_customer(
        &self,
        actor: &Identity,
        customer: Uuid,
        client: &Client,
    ) -> Result<(), BillingError> {
        let (mut tx, customer) = self.begin_for(actor, customer).await?;
        let id = customer.customer;
        let conn = tx.conn();
        let blocked = sqlx::query_scalar!(
            r#"SELECT billing_blocked_at IS NOT NULL AS "blocked!"
               FROM customer.customers WHERE id = $1"#,
            id
        )
        .fetch_one(&mut *conn)
        .await?;
        if blocked {
            // Otherwise it would be free and still have nothing, which helps nobody. A
            // subscription that our own billing had blocked stays unpaid as well.
            let has_something = sqlx::query_scalar!(
                r#"SELECT c.billing_exempt
                       OR EXISTS (SELECT 1 FROM billing.given_plans WHERE customer_id = c.id)
                       OR EXISTS (SELECT 1 FROM billing.subscriptions
                                  WHERE customer_id = c.id AND status = 'active') AS "has!"
                   FROM customer.customers c WHERE c.id = $1"#,
                id
            )
            .fetch_one(&mut *conn)
            .await?;
            if !has_something {
                return Err(Refusal::new(
                    RefusalKind::NoPlan,
                    "This customer has no plan that is paid. Give it one, which also ends the \
                     block.",
                )
                .into());
            }
            sqlx::query!(
                "UPDATE customer.customers
                 SET billing_blocked_at = NULL, billing_block_kept = false WHERE id = $1",
                id
            )
            .execute(&mut *conn)
            .await?;
            let action = Action::CustomerBillingFreed;
            tell(conn, action, actor, tenant_of(id), client).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Whether the total of a reseller is paid. If not, nothing more of it can be given away.
    /// Its customers go on: they have paid, and the reseller has not.
    pub async fn block_reseller(
        &self,
        actor: &Identity,
        reseller: Uuid,
        blocked: bool,
        client: &Client,
    ) -> Result<(), BillingError> {
        let mut tx = self.begin(actor, Permission::PlansAssign).await?;
        let tenant = resolve_reseller(&mut tx, reseller).await?;
        self.require_elsewhere()?;
        let mut tx = tx.into_system().await?;
        given::lock_totals(tx.conn(), &[reseller]).await?;
        let before = sqlx::query_scalar!(
            r#"SELECT blocked_at IS NOT NULL AS "blocked!"
               FROM billing.reseller_totals WHERE reseller_id = $1"#,
            reseller
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or_else(given::no_total)?;
        if before != blocked {
            sqlx::query!(
                "UPDATE billing.reseller_totals
                 SET blocked_at = CASE WHEN $2 THEN now() END, updated_at = now()
                 WHERE reseller_id = $1",
                reseller,
                blocked
            )
            .execute(tx.conn())
            .await?;
            let action = if blocked {
                Action::ResellerBillingBlocked
            } else {
                Action::ResellerBillingFreed
            };
            tell(tx.conn(), action, actor, tenant, client).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Finds the customer in the scope of the caller, then locks its total and it.
    async fn begin_for(
        &self,
        actor: &Identity,
        customer: Uuid,
    ) -> Result<(SystemTx, Locked), BillingError> {
        let mut tx = self.begin(actor, Permission::PlansAssign).await?;
        let customer = resolve_customer(&mut tx, customer).await?.as_uuid();
        // After that, so that a wrong ID is a wrong ID whatever the setting says.
        self.require_elsewhere()?;
        let mut tx = tx.into_system().await?;
        let locked = given::lock(tx.conn(), customer, &[]).await?;
        Ok((tx, locked))
    }
}

const fn tenant_of(customer: Uuid) -> Tenant {
    Tenant::Customer(CustomerId::from_uuid(customer))
}

/// `false` if it was blocked already. Without a plan the block also stays when its reseller
/// gives it a share: otherwise that would be a way around it. With a plan, `given::end` sees to
/// that.
async fn block(conn: &mut PgConnection, customer: Uuid) -> Result<bool, sqlx::Error> {
    let new = sqlx::query_scalar!(
        r#"UPDATE customer.customers c
           SET billing_blocked_at = coalesce(c.billing_blocked_at, now()),
               billing_block_kept = c.billing_block_kept OR NOT EXISTS
                   (SELECT 1 FROM billing.given_plans g WHERE g.customer_id = c.id)
           FROM customer.customers before
           WHERE c.id = $1 AND before.id = c.id
           RETURNING before.billing_blocked_at IS NULL AS "new!""#,
        customer
    )
    .fetch_one(conn)
    .await?;
    Ok(new)
}

async fn tell(
    conn: &mut PgConnection,
    action: Action,
    actor: &Identity,
    tenant: Tenant,
    client: &Client,
) -> Result<(), BillingError> {
    let event = Event {
        action,
        actor: Some(actor.user_id),
        resource: tenant.as_resource(),
        tenant,
        client: Some(client),
        detail: json!({}),
    };
    resellermail_audit::record(conn, event).await?;
    Ok(())
}
