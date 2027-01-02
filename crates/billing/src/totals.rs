//! What a reseller bought to divide, and how it does that: shares for its customers and, from a
//! master, totals for the resellers right below it.
//!
//! What was given away counts, not what is used. The sum and every change of it need the lock of
//! the total, see [`given::lock_totals`]. Locks are taken in the scope of the caller, so that
//! nobody holds up what does not concern them; only then the transaction goes on in the system
//! scope, which alone may write.

use std::collections::BTreeMap;

use resellermail_audit::{Action, Event};
use resellermail_core::{Client, Page, PageRequest, Refusal, RefusalKind, storage_words};
use resellermail_rbac::{Identity, Permission, ScopedTx, Tenant};
use resellermail_tenants::{resolve_customer, resolve_reseller};
use serde::Serialize;
use serde_json::json;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    Billing, BillingError,
    given::{self, By, Given, GivenPlan, NamedPlan, Total, no_total, total, valid_numbers},
    subscriptions::{Numbers, misfits},
};

/// Mailboxes and storage.
#[derive(Clone, Copy, Debug, Serialize, utoipa::ToSchema)]
pub struct Amount {
    pub mailboxes: i64,
    pub storage_bytes: i64,
}

/// What a reseller may divide.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct ResellerTotal {
    /// Of every share: the largest mailbox, domains, aliases and so on.
    pub plan: NamedPlan,
    pub mailboxes: i64,
    pub storage_bytes: i64,
    /// What its customers and the resellers right below it got, whether they use it or not.
    pub given: Amount,
    /// Not paid: nothing more can be given away. What was given goes on.
    pub blocked: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub since: OffsetDateTime,
}

#[derive(Clone, Copy, Debug)]
pub struct NewTotal {
    /// A master can leave it out: then it is that of its own total.
    pub plan: Option<Uuid>,
    pub mailboxes: i64,
    pub storage_bytes: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ShareKind {
    Customer,
    /// A reseller right below, with a total of its own.
    Reseller,
}

/// A part of a total.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Share {
    pub kind: ShareKind,
    /// Of the customer or reseller.
    pub id: Uuid,
    pub name: String,
    pub mailboxes: i64,
    pub storage_bytes: i64,
    /// The least that it can have: what counts towards the limits of a customer, or what a
    /// reseller has given away itself.
    #[serde(rename = "use")]
    pub in_use: Amount,
}

/// A reseller whose total the caller may set.
struct Target {
    id: Uuid,
    tenant: Tenant,
    parent: Option<Uuid>,
}

impl Billing {
    pub async fn reseller_total(
        &self,
        actor: &Identity,
        reseller: Uuid,
    ) -> Result<ResellerTotal, BillingError> {
        let mut tx = self.begin(actor, Permission::ResellersRead).await?;
        resolve_reseller(&mut tx, reseller).await?;
        let total = view(tx.conn(), reseller).await?;
        tx.commit().await?;
        total.ok_or(BillingError::NotFound)
    }

    /// Who has which part of a total. The newest customers and resellers first.
    pub async fn shares(
        &self,
        actor: &Identity,
        reseller: Uuid,
        page: PageRequest,
    ) -> Result<Page<Share>, BillingError> {
        let mut tx = self.begin(actor, Permission::CustomersRead).await?;
        resolve_reseller(&mut tx, reseller).await?;
        let rows = sqlx::query!(
            r#"SELECT p.id AS "id!", p.customer AS "customer!", p.name AS "name!",
                      p.mailboxes AS "mailboxes!", p.storage_bytes AS "storage_bytes!",
                      CASE WHEN p.customer
                          THEN mail.counted_mailboxes(p.id, billing.shared_mailboxes(p.id))
                          ELSE (SELECT g.mailboxes FROM billing.given_away(p.id) g) END
                          AS "used_mailboxes!",
                      CASE WHEN p.customer
                          THEN (SELECT coalesce(sum(m.quota_bytes), 0)::bigint FROM mail.mailboxes m
                                WHERE m.customer_id = p.id AND m.status <> 'deleted')
                          ELSE (SELECT g.storage_bytes FROM billing.given_away(p.id) g) END
                          AS "used_storage!"
               FROM (SELECT c.id, true AS customer, c.name, g.mailboxes, g.storage_bytes
                     FROM billing.given_plans g JOIN customer.customers c ON c.id = g.customer_id
                     WHERE g.reseller_id = $1
                     UNION ALL
                     SELECT r.id, false, r.name, t.mailboxes, t.storage_bytes
                     FROM billing.reseller_totals t JOIN reseller.resellers r ON r.id = t.reseller_id
                     WHERE r.parent_id = $1) p
               WHERE $2::uuid IS NULL OR p.id < $2
               ORDER BY p.id DESC LIMIT $3"#,
            reseller,
            page.before,
            page.limit + 1
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        let rows = rows.into_iter().map(|row| Share {
            kind: if row.customer {
                ShareKind::Customer
            } else {
                ShareKind::Reseller
            },
            id: row.id,
            name: row.name,
            mailboxes: row.mailboxes,
            storage_bytes: row.storage_bytes,
            in_use: Amount {
                mailboxes: row.used_mailboxes,
                storage_bytes: row.used_storage,
            },
        });
        Ok(Page::from_rows(rows.collect(), page.limit, |row| row.id))
    }

    /// Gives a reseller a total or changes it, at once and in both directions.
    ///
    /// The platform does it for any reseller. A master does it for a reseller right below it, out
    /// of its own total. Whoever does it: below a master with a total it counts there. Another
    /// plan also goes to every share, and in the tree of a master to the totals that have the same
    /// old plan.
    pub async fn set_total(
        &self,
        actor: &Identity,
        reseller: Uuid,
        wanted: &NewTotal,
        client: &Client,
    ) -> Result<ResellerTotal, BillingError> {
        let (mut tx, target) = self.total_of(actor, reseller).await?;
        valid_numbers(wanted.mailboxes, Some(wanted.storage_bytes))?;
        let by = By::of(actor, client);
        let below = lock_tree(tx.conn(), &target).await?;
        let mut tx = tx.into_system().await?;
        let conn = tx.conn();

        let before = total(conn, target.id).await?;
        let above = match target.parent {
            Some(parent) => total(conn, parent).await?,
            None => None,
        };
        let present = before.map(|total| total.plan);
        let plan = if by.platform {
            wanted.plan.ok_or(BillingError::Invalid {
                field: "plan",
                message: "Choose a plan.",
            })?
        } else {
            let own = above.ok_or(OWN_TOTAL_MISSING).map_err(refused)?.plan;
            let plan = wanted.plan.or(present).unwrap_or(own);
            if plan != own && Some(plan) != present {
                return Err(BillingError::Invalid {
                    field: "plan",
                    message: "You can only give the plan of your own total.",
                });
            }
            plan
        };
        if by.platform && Some(plan) != present {
            given::is_offered(conn, plan).await?;
        }
        let amount = (wanted.mailboxes, wanted.storage_bytes);
        let old = before.map(|total| (total.mailboxes, total.storage_bytes));
        if old == Some(amount) && present == Some(plan) {
            tx.commit().await?;
            return self.answer(actor, target.id).await;
        }
        if let Some(above) = above {
            if old.is_none() {
                above.may_begin()?;
            }
            above.allows(old.unwrap_or_default(), amount)?;
        }
        // Also before the first total: the platform may have given one to somebody below already.
        let given = sqlx::query_as!(
            Amount,
            r#"SELECT mailboxes AS "mailboxes!", storage_bytes AS "storage_bytes!"
               FROM billing.given_away($1)"#,
            target.id
        )
        .fetch_one(&mut *conn)
        .await?;
        not_below_given(given, amount)?;
        if let Some(present) = present.filter(|present| *present != plan) {
            change_plan(conn, &below, present, plan, &by).await?;
        }
        // After the customers, as everywhere. From here on it cannot be closed.
        let status = sqlx::query_scalar!(
            "SELECT status FROM reseller.resellers WHERE id = $1 FOR SHARE",
            target.id
        )
        .fetch_one(&mut *conn)
        .await?;
        if status == "closed" {
            return Err(BillingError::Conflict(
                "This reseller is closed. Restore it first.",
            ));
        }
        sqlx::query!(
            "INSERT INTO billing.reseller_totals (reseller_id, plan_id, mailboxes, storage_bytes)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (reseller_id) DO UPDATE
             SET plan_id = $2, mailboxes = $3, storage_bytes = $4, updated_at = now()",
            target.id,
            plan,
            amount.0,
            amount.1
        )
        .execute(&mut *conn)
        .await?;
        let action = match before {
            Some(_) => Action::ResellerTotalChanged,
            None => Action::ResellerTotalGiven,
        };
        let detail = json!({
            "from": before.map(|total| words(&total)),
            "to": {"plan": plan, "mailboxes": amount.0, "storage_bytes": amount.1},
        });
        record(conn, target.tenant, target.id, action, detail, &by).await?;
        tx.commit().await?;
        self.answer(actor, target.id).await
    }

    /// Takes the total of a reseller away, as long as nothing of it is given away. Without effect
    /// if it has none.
    pub async fn end_total(
        &self,
        actor: &Identity,
        reseller: Uuid,
        client: &Client,
    ) -> Result<(), BillingError> {
        let (mut tx, target) = self.total_of(actor, reseller).await?;
        lock_tree(tx.conn(), &target).await?;
        let mut tx = tx.into_system().await?;
        let divided = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM billing.given_plans WHERE reseller_id = $1)
                   OR EXISTS (SELECT 1 FROM billing.reseller_totals t
                              JOIN reseller.resellers r ON r.id = t.reseller_id
                              WHERE r.parent_id = $1) AS "divided!""#,
            target.id
        )
        .fetch_one(tx.conn())
        .await?;
        if divided {
            return Err(BillingError::Conflict(
                "Customers or resellers below this one still have a part of its total. Take it \
                 back from them first, or give them another plan.",
            ));
        }
        drop_total(tx.conn(), target.id, target.tenant, &By::of(actor, client)).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Gives a customer a share of its reseller's total or changes it. Then it has the plan of
    /// that total.
    pub async fn set_share(
        &self,
        actor: &Identity,
        customer: Uuid,
        share: Amount,
        client: &Client,
    ) -> Result<GivenPlan, BillingError> {
        let mut tx = self.share_of(actor, customer).await?;
        valid_numbers(share.mailboxes, Some(share.storage_bytes))?;
        let by = By::of(actor, client);
        // In the scope of the caller: if the customer moves out of it meanwhile, it is not found.
        let locked = given::lock(tx.conn(), customer, &[]).await?;
        let mut tx = tx.into_system().await?;
        let reseller = locked.reseller.ok_or(BillingError::Conflict(
            "This customer belongs to no reseller, so there is no total to take a share of.",
        ))?;
        if locked
            .before
            .is_some_and(|before| before.reseller.is_none())
            && !by.platform
        {
            return Err(FROM_PLATFORM);
        }
        let total = total(tx.conn(), reseller).await?.ok_or_else(no_total)?;
        let wanted = Given {
            plan: total.plan,
            mailboxes: share.mailboxes,
            storage_bytes: Some(share.storage_bytes),
            reseller: Some(reseller),
        };
        given::write(tx.conn(), &locked, &wanted, &by).await?;
        tx.commit().await?;
        // In the caller's own words for the plan.
        let mut tx = self.auth.db().begin(actor.scope()).await?;
        let plan = given::view(tx.conn(), customer).await?;
        tx.commit().await?;
        plan.ok_or(BillingError::NotFound)
    }

    /// Takes the share of a customer away. It is blocked then, and its mail is kept.
    pub async fn end_share(
        &self,
        actor: &Identity,
        customer: Uuid,
        client: &Client,
    ) -> Result<(), BillingError> {
        let mut tx = self.share_of(actor, customer).await?;
        let locked = given::lock(tx.conn(), customer, &[]).await?;
        if locked
            .before
            .is_some_and(|before| before.reseller.is_none())
        {
            return Err(FROM_PLATFORM);
        }
        let mut tx = tx.into_system().await?;
        given::end(tx.conn(), &locked, &By::of(actor, client)).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Permission, scope and the switch for a share.
    async fn share_of(&self, actor: &Identity, customer: Uuid) -> Result<ScopedTx, BillingError> {
        let mut tx = self.begin(actor, Permission::CustomersManage).await?;
        resolve_customer(&mut tx, customer).await?;
        self.require_elsewhere()?;
        Ok(tx)
    }

    /// The same for a total. Nobody sets their own: that would be more for nothing.
    async fn total_of(
        &self,
        actor: &Identity,
        reseller: Uuid,
    ) -> Result<(ScopedTx, Target), BillingError> {
        let needs = match actor.tenant {
            Tenant::Platform => Permission::PlansAssign,
            _ => Permission::ResellersManage,
        };
        let mut tx = self.begin(actor, needs).await?;
        let tenant = resolve_reseller(&mut tx, reseller).await?;
        let own = actor.tenant.reseller_id();
        if own == Some(reseller) {
            return Err(BillingError::Forbidden(
                "You cannot change your own total. Ask whoever is above you.",
            ));
        }
        let parent = sqlx::query_scalar!(
            "SELECT parent_id FROM reseller.resellers WHERE id = $1",
            reseller
        )
        .fetch_one(tx.conn())
        .await?;
        if own.is_some() && own != parent {
            return Err(BillingError::NotFound);
        }
        self.require_elsewhere()?;
        let target = Target {
            id: reseller,
            tenant,
            parent,
        };
        Ok((tx, target))
    }

    async fn answer(
        &self,
        actor: &Identity,
        reseller: Uuid,
    ) -> Result<ResellerTotal, BillingError> {
        let mut tx = self.auth.db().begin(actor.scope()).await?;
        let total = view(tx.conn(), reseller).await?;
        tx.commit().await?;
        total.ok_or(BillingError::NotFound)
    }
}

const FROM_PLATFORM: BillingError = BillingError::Conflict(
    "This customer has its plan directly from the platform, and not from the total of its \
     reseller. Only the platform can change that.",
);
const OWN_TOTAL_MISSING: &str =
    "You have no total of your own yet, so there is nothing to give. Ask whoever is above you.";

fn refused(message: &'static str) -> BillingError {
    Refusal::new(RefusalKind::NoPlan, message).into()
}

async fn view(
    conn: &mut PgConnection,
    reseller: Uuid,
) -> Result<Option<ResellerTotal>, BillingError> {
    let Some(total) = total(conn, reseller).await? else {
        return Ok(None);
    };
    let row = sqlx::query!(
        r#"SELECT billing.plan_name(plan_id) AS "name!", created_at
           FROM billing.reseller_totals WHERE reseller_id = $1"#,
        reseller
    )
    .fetch_one(conn)
    .await?;
    Ok(Some(ResellerTotal {
        plan: NamedPlan {
            id: total.plan,
            name: row.name,
        },
        mailboxes: total.mailboxes,
        storage_bytes: total.storage_bytes,
        given: Amount {
            mailboxes: total.given_mailboxes,
            storage_bytes: total.given_storage,
        },
        blocked: total.blocked,
        since: row.created_at,
    }))
}

/// Locks the total of the reseller, of the one above it and of all right below it, because
/// another plan goes down to them. Returns those below.
async fn lock_tree(conn: &mut PgConnection, target: &Target) -> Result<Vec<Uuid>, BillingError> {
    let below = sqlx::query_scalar!(
        "SELECT id FROM reseller.resellers WHERE parent_id = $1",
        target.id
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut all = below.clone();
    all.push(target.id);
    all.extend(target.parent);
    // A reseller that is created after this has no total. It gets one only with the lock of its
    // master, which is among these.
    given::lock_totals(conn, &all).await?;
    let mut trees = vec![target.id];
    trees.extend(below);
    Ok(trees)
}

fn not_below_given(given: Amount, new: (i64, i64)) -> Result<(), Refusal> {
    let mut refusal = Refusal::new(
        RefusalKind::DoesNotFit,
        "More than that was given away already. Take some back first.",
    );
    if new.0 < given.mailboxes {
        refusal = refusal.field(
            "mailboxes",
            format!("Mailboxes given away: {}.", given.mailboxes),
        );
    }
    if new.1 < given.storage_bytes {
        refusal = refusal.field(
            "storage",
            format!(
                "Storage given away: {}.",
                storage_words(given.storage_bytes)
            ),
        );
    }
    if refusal.fields.is_empty() {
        Ok(())
    } else {
        Err(refusal)
    }
}

/// Another plan for all shares of these resellers, and for the totals of those below the first
/// one. All of them must have `old`; what the platform gave with another plan stays as it is.
async fn change_plan(
    conn: &mut PgConnection,
    resellers: &[Uuid],
    old: Uuid,
    plan: Uuid,
    by: &By<'_>,
) -> Result<(), BillingError> {
    // The same order for everybody. What is read afterwards stays so: closing and ending need
    // the customer, giving needs the total.
    sqlx::query!(
        "SELECT c.id FROM customer.customers c
         WHERE c.id IN (SELECT customer_id FROM billing.given_plans
                        WHERE reseller_id = ANY($1) AND plan_id = $2)
         ORDER BY c.id FOR NO KEY UPDATE",
        resellers,
        old
    )
    .fetch_all(&mut *conn)
    .await?;
    let shares = sqlx::query!(
        "SELECT customer_id, mailboxes, storage_bytes, reseller_id FROM billing.given_plans
         WHERE reseller_id = ANY($1) AND plan_id = $2 ORDER BY customer_id",
        resellers,
        old
    )
    .fetch_all(&mut *conn)
    .await?;
    let customers: Vec<Uuid> = shares.iter().map(|share| share.customer_id).collect();
    let wrong = misfits(conn, &customers, plan, Numbers::Kept).await?;
    if let Some((first, mut refusal)) = wrong.first().cloned() {
        let name = sqlx::query_scalar!("SELECT name FROM customer.customers WHERE id = $1", first)
            .fetch_one(&mut *conn)
            .await?;
        refusal.message = format!(
            "Customers with a share of this total do not fit into that plan: {}. The first one is \
             {name}.",
            wrong.len()
        );
        return Err(refusal.into());
    }
    let mut before: BTreeMap<Uuid, Total> = BTreeMap::new();
    for below in resellers.iter().skip(1) {
        if let Some(total) = total(conn, *below).await?.filter(|t| t.plan == old) {
            before.insert(*below, total);
        }
    }
    let totals: Vec<Uuid> = before.keys().copied().collect();
    sqlx::query!(
        "UPDATE billing.reseller_totals SET plan_id = $2, updated_at = now()
         WHERE reseller_id = ANY($1)",
        &totals,
        plan
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE billing.given_plans SET plan_id = $2, updated_at = now()
         WHERE customer_id = ANY($1)",
        &customers,
        plan
    )
    .execute(&mut *conn)
    .await?;
    for (reseller, total) in before {
        let mut to = words(&total);
        to["plan"] = json!(plan);
        let detail = json!({"from": words(&total), "to": to});
        // Only a master has somebody below.
        let tenant = Tenant::Reseller(reseller_id(reseller));
        let action = Action::ResellerTotalChanged;
        record(conn, tenant, reseller, action, detail, by).await?;
    }
    for share in shares {
        let old = Given {
            plan: old,
            mailboxes: share.mailboxes,
            storage_bytes: share.storage_bytes,
            reseller: share.reseller_id,
        };
        given::plan_followed(conn, share.customer_id, &old, plan, by).await?;
    }
    Ok(())
}

const fn reseller_id(id: Uuid) -> resellermail_core::ResellerId {
    resellermail_core::ResellerId::from_uuid(id)
}

fn words(total: &Total) -> serde_json::Value {
    json!({
        "plan": total.plan,
        "mailboxes": total.mailboxes,
        "storage_bytes": total.storage_bytes,
    })
}

/// Takes the total away with its audit entry, if there is one. Nobody below may have a part of
/// it: see the two callers. More room above needs no lock there.
pub(crate) async fn drop_total(
    conn: &mut PgConnection,
    reseller: Uuid,
    tenant: Tenant,
    by: &By<'_>,
) -> Result<(), BillingError> {
    let Some(before) = total(conn, reseller).await? else {
        return Ok(());
    };
    sqlx::query!(
        "DELETE FROM billing.reseller_totals WHERE reseller_id = $1",
        reseller
    )
    .execute(&mut *conn)
    .await?;
    let detail = json!({"from": words(&before)});
    record(
        conn,
        tenant,
        reseller,
        Action::ResellerTotalEnded,
        detail,
        by,
    )
    .await?;
    Ok(())
}

async fn record(
    conn: &mut PgConnection,
    tenant: Tenant,
    reseller: Uuid,
    action: Action,
    detail: serde_json::Value,
    by: &By<'_>,
) -> Result<(), sqlx::Error> {
    let event = Event {
        action,
        actor: by.user,
        resource: ("reseller", reseller),
        tenant,
        client: by.client,
        detail,
    };
    resellermail_audit::record(conn, event).await
}
