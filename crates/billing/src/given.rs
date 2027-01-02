//! Plans that customers were given, without an order, a price or an end: by the platform for a
//! portal that sells elsewhere, or by a reseller as a share of its total.
//!
//! Everything that writes `billing.given_plans` goes through [`write`] and [`end`], so that the
//! rules are the same whoever asks:
//!
//! - Nobody gives away more than there is. What a reseller gave, and every change of it, needs
//!   the lock of its total ([`lock_totals`]).
//! - A plan never becomes smaller than what is in use.
//! - Only the first plan lifts a block for not paying. A mere change does not.
//!
//! Order of the locks: totals of masters, totals of resellers, customers, resellers, the rest.
//! [`lock`] does the first three. Whoever has locked a customer already must not ask for a total
//! afterwards. Taking away needs no total: who counts at the same time sees more than there is,
//! never less.
//!
//! How another module uses it, after the permission and the scope of the caller were checked:
//!
//! ```ignore
//! let mut tx = tx.into_system().await?;
//! let customer = given::lock(tx.conn(), id, &[]).await?;
//! let wanted = Given { plan, mailboxes, storage_bytes: None, reseller: None };
//! given::write(tx.conn(), &customer, &wanted, &By::of(actor, client)).await?;
//! tx.commit().await?;
//! ```

use resellermail_audit::{Action, Event};
use resellermail_core::{Client, CustomerId, Refusal, RefusalKind, UserId, storage_words};
use resellermail_rbac::{Identity, Permission, Tenant};
use serde::Serialize;
use serde_json::json;
use sqlx::{Connection, PgConnection};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    BillingError,
    renew::record,
    subscriptions::{Numbers, misfit, replace},
};

/// The most that fits into the columns.
pub const MOST_MAILBOXES: i64 = 10_000_000;
pub const MOST_STORAGE: i64 = 1_125_899_906_842_624_000;

/// What a customer has or is to have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Given {
    pub plan: Uuid,
    /// All of them, with those that the plan names.
    pub mailboxes: i64,
    /// Of the whole company. `None`: only each mailbox has a limit, that of the plan.
    pub storage_bytes: Option<i64>,
    /// From whose total it is. `None`: from the platform directly.
    pub reseller: Option<Uuid>,
}

/// Who does it, for the audit entry.
#[derive(Clone, Copy, Debug)]
pub struct By<'a> {
    pub user: Option<UserId>,
    pub client: Option<&'a Client>,
    /// May give plans of the platform ([`Permission::PlansAssign`]). Nobody else lifts a block
    /// that the platform had set.
    pub platform: bool,
}

impl<'a> By<'a> {
    pub fn of(actor: &Identity, client: &'a Client) -> Self {
        Self {
            user: Some(actor.user_id),
            client: Some(client),
            platform: actor.has(Permission::PlansAssign),
        }
    }
    /// What follows from something else that has its own entry, such as moving or closing.
    pub const fn itself() -> Self {
        Self {
            user: None,
            client: None,
            platform: false,
        }
    }
}

/// A customer that is locked, with what it has now.
#[derive(Clone, Copy, Debug)]
pub struct Locked {
    pub customer: Uuid,
    /// To whom it belongs. Stays so until the end of the transaction.
    pub reseller: Option<Uuid>,
    pub before: Option<Given>,
    closed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Done {
    /// It was so already. No audit entry.
    Nothing,
    Given,
    Changed,
}

/// Locks the totals of these resellers until the end of the transaction, also for those that
/// have none yet: nobody else can then give one of them a total, or a customer a part of it.
/// Masters first, then by ID. Call it once, with all of them, before a customer is locked. One
/// that the scope of the transaction does not see is [`BillingError::NotFound`].
pub async fn lock_totals(conn: &mut PgConnection, resellers: &[Uuid]) -> Result<(), BillingError> {
    let mut wanted = resellers.to_vec();
    wanted.sort_unstable();
    wanted.dedup();
    let ordered = sqlx::query_scalar!(
        "SELECT id FROM reseller.resellers WHERE id = ANY($1)
         ORDER BY parent_id IS NOT NULL, id",
        &wanted
    )
    .fetch_all(&mut *conn)
    .await?;
    if ordered.len() != wanted.len() {
        return Err(BillingError::NotFound);
    }
    for reseller in ordered {
        // Not the row: there may be none, and it would stand in the way of closing.
        sqlx::query!(
            "SELECT pg_advisory_xact_lock(hashtextextended('billing.total:' || $1::uuid::text, 0))",
            reseller
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Locks the total of the customer's reseller and then the customer. `also` are further totals
/// that the action touches, such as that of the reseller it moves to. They are locked in the
/// same go. Works in the scope of a user as well; what it does not see is not found.
pub async fn lock(
    conn: &mut PgConnection,
    customer: Uuid,
    also: &[Uuid],
) -> Result<Locked, BillingError> {
    loop {
        // If it got another reseller while we waited, the wrong total is locked. Going back to
        // this point frees both, so the order stays right.
        let mut tx = conn.begin().await?;
        let reseller = sqlx::query_scalar!(
            "SELECT reseller_id FROM customer.customers WHERE id = $1",
            customer
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(BillingError::NotFound)?;
        let mut totals = also.to_vec();
        totals.extend(reseller);
        lock_totals(&mut tx, &totals).await?;
        sqlx::query!(
            "SELECT id FROM customer.customers WHERE id = $1 FOR NO KEY UPDATE",
            customer
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(BillingError::NotFound)?;
        let locked = read(&mut tx, customer).await?;
        if locked.reseller == reseller {
            tx.commit().await?;
            return Ok(locked);
        }
        tx.rollback().await?;
    }
}

/// What a customer has, if it is locked already. For [`end`], and for [`write`] only if the
/// totals were locked before.
pub async fn read(conn: &mut PgConnection, customer: Uuid) -> Result<Locked, BillingError> {
    let row = sqlx::query!(
        r#"SELECT c.reseller_id, c.status = 'closed' AS "closed!", g.plan_id AS "plan_id?",
                  g.mailboxes AS "mailboxes?", g.storage_bytes, g.reseller_id AS "from?"
           FROM customer.customers c LEFT JOIN billing.given_plans g ON g.customer_id = c.id
           WHERE c.id = $1"#,
        customer
    )
    .fetch_optional(conn)
    .await?
    .ok_or(BillingError::NotFound)?;
    Ok(Locked {
        customer,
        reseller: row.reseller_id,
        before: row
            .plan_id
            .zip(row.mailboxes)
            .map(|(plan, mailboxes)| Given {
                plan,
                mailboxes,
                storage_bytes: row.storage_bytes,
                reseller: row.from,
            }),
        closed: row.closed,
    })
}

/// Gives a customer a plan, or changes the one it has, at once and in both directions. Needs the
/// system scope and [`lock`].
///
/// - The same again: [`Done::Nothing`].
/// - A share (`wanted.reseller`) needs room in the total of that reseller, which has to be the
///   customer's own: [`RefusalKind::LimitReached`], [`RefusalKind::NoPlan`], and
///   [`RefusalKind::Unpaid`] if the total is blocked and the share begins or grows. The plan has
///   to be that of the total.
/// - Less than what is in use: [`RefusalKind::DoesNotFit`].
/// - A plan that is retired can be kept but not chosen.
/// - An open subscription of ours ends, without blocking.
/// - The first plan also lifts the block for not paying, see [`By::platform`].
pub async fn write(
    conn: &mut PgConnection,
    customer: &Locked,
    wanted: &Given,
    by: &By<'_>,
) -> Result<Done, BillingError> {
    if customer.closed {
        return Err(BillingError::Conflict(
            "This customer is closed. Restore it first.",
        ));
    }
    if customer.before.as_ref() == Some(wanted) {
        return Ok(Done::Nothing);
    }
    valid_numbers(wanted.mailboxes, wanted.storage_bytes)?;
    match wanted.reseller {
        Some(reseller) => has_room(conn, customer, reseller, wanted).await?,
        None if customer.before.is_some_and(|b| b.plan == wanted.plan) => {}
        None => is_offered(conn, wanted.plan).await?,
    }
    let numbers = Numbers::Given {
        mailboxes: wanted.mailboxes,
        storage_bytes: wanted.storage_bytes,
    };
    if let Some(refusal) = misfit(conn, customer.customer, wanted.plan, numbers).await? {
        return Err(refusal.into());
    }
    store(conn, customer, wanted, by).await
}

/// [`write`] without any check, for who has made them for many customers at once.
pub(crate) async fn store(
    conn: &mut PgConnection,
    customer: &Locked,
    wanted: &Given,
    by: &By<'_>,
) -> Result<Done, BillingError> {
    let id = customer.customer;
    sqlx::query!(
        "INSERT INTO billing.given_plans
             (customer_id, plan_id, mailboxes, storage_bytes, reseller_id)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (customer_id) DO UPDATE
         SET plan_id = $2, mailboxes = $3, storage_bytes = $4, reseller_id = $5,
             updated_at = now()",
        id,
        wanted.plan,
        wanted.mailboxes,
        wanted.storage_bytes,
        wanted.reseller
    )
    .execute(&mut *conn)
    .await?;
    if let Some(old) = replace(conn, id).await? {
        record(conn, id, old, Action::SubscriptionEnded, json!({})).await?;
    }
    if customer.before.is_none() {
        // In one statement: what was blocked stays so, if the platform did it.
        sqlx::query!(
            "UPDATE customer.customers
             SET billing_blocked_at = CASE WHEN billing_block_kept AND NOT $2
                     THEN billing_blocked_at END,
                 billing_block_kept = billing_block_kept AND NOT $2
                     AND billing_blocked_at IS NOT NULL,
                 billing_exempt = false
             WHERE id = $1",
            id,
            by.platform
        )
        .execute(&mut *conn)
        .await?;
    }
    let share = wanted.reseller.is_some();
    let same_kind = customer
        .before
        .is_some_and(|before| before.reseller.is_some() == share);
    let action = match (share, same_kind) {
        (true, true) => Action::CustomerShareChanged,
        (true, false) => Action::CustomerShareGiven,
        (false, true) => Action::CustomerPlanChanged,
        (false, false) => Action::CustomerPlanGiven,
    };
    let detail = json!({
        "from": customer.before.as_ref().map(words),
        "to": words(wanted),
    });
    audit(conn, id, action, detail, by).await?;
    Ok(match customer.before {
        Some(_) => Done::Changed,
        None => Done::Given,
    })
}

/// Takes the plan away. Nobody can send then, and no mail is deleted. Without effect if there is
/// none. Needs the system scope and the lock of the customer alone, see [`read`]; its total gets
/// back what it had.
pub async fn end(
    conn: &mut PgConnection,
    customer: &Locked,
    by: &By<'_>,
) -> Result<bool, BillingError> {
    let Some(before) = customer.before else {
        return Ok(false);
    };
    sqlx::query!(
        "DELETE FROM billing.given_plans WHERE customer_id = $1",
        customer.customer
    )
    .execute(&mut *conn)
    .await?;
    // A block that is there already was set by the platform: the plan would have lifted any other.
    sqlx::query!(
        "UPDATE customer.customers
         SET billing_block_kept = billing_blocked_at IS NOT NULL,
             billing_blocked_at = coalesce(billing_blocked_at, now())
         WHERE id = $1",
        customer.customer
    )
    .execute(&mut *conn)
    .await?;
    let action = match before.reseller {
        Some(_) => Action::CustomerShareEnded,
        None => Action::CustomerPlanEnded,
    };
    let detail = json!({"from": words(&before)});
    audit(conn, customer.customer, action, detail, by).await?;
    Ok(true)
}

/// The audit entry for who got another plan because that of the total changed. The row has it.
pub(crate) async fn plan_followed(
    conn: &mut PgConnection,
    customer: Uuid,
    before: &Given,
    plan: Uuid,
    by: &By<'_>,
) -> Result<(), sqlx::Error> {
    let after = Given { plan, ..*before };
    let detail = json!({"from": words(before), "to": words(&after)});
    audit(conn, customer, Action::CustomerShareChanged, detail, by).await
}

/// For audit entries of the customer. Not from whose total: see [`Action`].
fn words(given: &Given) -> serde_json::Value {
    json!({
        "plan": given.plan,
        "mailboxes": given.mailboxes,
        "storage_bytes": given.storage_bytes,
    })
}

async fn audit(
    conn: &mut PgConnection,
    customer: Uuid,
    action: Action,
    detail: serde_json::Value,
    by: &By<'_>,
) -> Result<(), sqlx::Error> {
    let event = Event {
        action,
        actor: by.user,
        resource: ("customer", customer),
        tenant: Tenant::Customer(CustomerId::from_uuid(customer)),
        client: by.client,
        detail,
    };
    resellermail_audit::record(conn, event).await
}

pub(crate) fn valid_numbers(mailboxes: i64, storage: Option<i64>) -> Result<(), BillingError> {
    if !(0..=MOST_MAILBOXES).contains(&mailboxes) {
        return Err(BillingError::Invalid {
            field: "mailboxes",
            message: "Enter between 0 and 10000000.",
        });
    }
    if storage.is_some_and(|bytes| !(0..=MOST_STORAGE).contains(&bytes)) {
        return Err(BillingError::Invalid {
            field: "storage_bytes",
            message: "This is not an amount of storage that can be given.",
        });
    }
    Ok(())
}

/// A plan can be chosen if it exists and is not retired.
pub(crate) async fn is_offered(conn: &mut PgConnection, plan: Uuid) -> Result<(), BillingError> {
    let status = sqlx::query_scalar!("SELECT status FROM billing.plans WHERE id = $1", plan)
        .fetch_optional(conn)
        .await?;
    match status.as_deref() {
        Some("active") => Ok(()),
        Some(_) => Err(BillingError::Conflict(
            "This plan is retired. Choose another one.",
        )),
        None => Err(BillingError::Invalid {
            field: "plan",
            message: "There is no such plan.",
        }),
    }
}

/// What a reseller may divide, and what it has given away.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Total {
    pub plan: Uuid,
    pub mailboxes: i64,
    pub storage_bytes: i64,
    pub given_mailboxes: i64,
    pub given_storage: i64,
    pub blocked: bool,
}

/// Needs the lock of the total for a decision.
pub(crate) async fn total(
    conn: &mut PgConnection,
    reseller: Uuid,
) -> Result<Option<Total>, BillingError> {
    Ok(sqlx::query_as!(
        Total,
        r#"SELECT t.plan_id AS plan, t.mailboxes, t.storage_bytes,
                  g.mailboxes AS "given_mailboxes!", g.storage_bytes AS "given_storage!",
                  t.blocked_at IS NOT NULL AS "blocked!"
           FROM billing.reseller_totals t CROSS JOIN LATERAL billing.given_away(t.reseller_id) g
           WHERE t.reseller_id = $1"#,
        reseller
    )
    .fetch_optional(conn)
    .await?)
}

impl Total {
    /// Whether somebody can get a part of it who has none yet, even one of nothing.
    pub fn may_begin(&self) -> Result<(), Refusal> {
        if self.blocked {
            return Err(total_unpaid());
        }
        Ok(())
    }

    /// Whether one part of the total can become `new` (mailboxes, storage) instead of `old`. A
    /// part that becomes smaller always can.
    pub fn allows(&self, old: (i64, i64), new: (i64, i64)) -> Result<(), Refusal> {
        let more = (new.0 > old.0, new.1 > old.1);
        if !more.0 && !more.1 {
            return Ok(());
        }
        if self.blocked {
            return Err(total_unpaid());
        }
        let left = (
            (self.mailboxes - self.given_mailboxes + old.0).max(0),
            (self.storage_bytes - self.given_storage + old.1).max(0),
        );
        let mut refusal = Refusal::new(
            RefusalKind::LimitReached,
            "The total of this reseller has not so much left. Give less, take some back from \
             others, or ask for a larger total.",
        );
        if more.0 && new.0 > left.0 {
            refusal = refusal.field(
                "mailboxes",
                format!(
                    "Mailboxes asked for: {}, possible here: {}. Total: {}, given away: {}.",
                    new.0, left.0, self.mailboxes, self.given_mailboxes
                ),
            );
        }
        if more.1 && new.1 > left.1 {
            refusal = refusal.field(
                "storage",
                format!(
                    "Storage asked for: {}, possible here: {}. Total: {}, given away: {}.",
                    storage_words(new.1),
                    storage_words(left.1),
                    storage_words(self.storage_bytes),
                    storage_words(self.given_storage)
                ),
            );
        }
        if refusal.fields.is_empty() {
            Ok(())
        } else {
            Err(refusal)
        }
    }
}

/// Whether the total has what the share begins or grows by.
async fn has_room(
    conn: &mut PgConnection,
    customer: &Locked,
    reseller: Uuid,
    wanted: &Given,
) -> Result<(), BillingError> {
    if customer.reseller != Some(reseller) {
        return Err(BillingError::Data("share out of another reseller's total"));
    }
    let storage = wanted
        .storage_bytes
        .ok_or(BillingError::Data("share without storage"))?;
    let total = total(conn, reseller).await?.ok_or_else(no_total)?;
    if total.plan != wanted.plan {
        return Err(BillingError::Data("share with another plan"));
    }
    let old = customer
        .before
        .filter(|before| before.reseller == Some(reseller));
    if old.is_none() {
        total.may_begin()?;
    }
    let old = old.map_or((0, 0), |o| (o.mailboxes, o.storage_bytes.unwrap_or(0)));
    Ok(total.allows(old, (wanted.mailboxes, storage))?)
}

fn total_unpaid() -> Refusal {
    Refusal::new(
        RefusalKind::Unpaid,
        "The total of this reseller is not paid. Until it is, nothing more can be given away; \
         what was given stays.",
    )
}

pub(crate) fn no_total() -> BillingError {
    Refusal::new(
        RefusalKind::NoPlan,
        "This reseller has no total yet, so there is nothing to give a share of.",
    )
    .into()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum GivenBy {
    Platform,
    /// A share of the reseller's total.
    Reseller,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct NamedPlan {
    pub id: Uuid,
    pub name: String,
}

/// What counts towards the limits.
#[derive(Clone, Copy, Debug, Serialize, utoipa::ToSchema)]
pub struct InUse {
    /// With shared ones beyond those that the plan includes, and deleted ones until they are
    /// destroyed.
    pub mailboxes: i64,
    /// What all mailboxes may hold together, not what is in them.
    pub storage_bytes: i64,
    pub domains: i64,
}

/// The plan that a customer was given.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct GivenPlan {
    pub plan: NamedPlan,
    /// All of them, not in addition to those of the plan.
    pub mailboxes: i64,
    /// Of the whole company. Absent: only each mailbox has a limit, that of the plan.
    pub storage_bytes: Option<i64>,
    pub from: GivenBy,
    /// Whose total it is a share of.
    pub reseller: Option<Uuid>,
    #[serde(with = "time::serde::rfc3339")]
    pub since: OffsetDateTime,
    /// Not paid: nobody can send, and nothing can be added. Mail still arrives.
    pub blocked: bool,
    #[serde(rename = "use")]
    pub in_use: InUse,
}

/// For an answer, in the scope of whoever asks. `None`: there is none, or it is not visible.
pub async fn view(
    conn: &mut PgConnection,
    customer: Uuid,
) -> Result<Option<GivenPlan>, BillingError> {
    let row = sqlx::query!(
        r#"SELECT g.plan_id, billing.plan_name(g.plan_id) AS "name!", g.mailboxes,
                  g.storage_bytes, g.reseller_id, g.created_at,
                  c.billing_blocked_at IS NOT NULL AS "blocked!",
                  mail.counted_mailboxes(c.id, billing.shared_mailboxes(c.id)) AS "used!",
                  (SELECT coalesce(sum(quota_bytes), 0)::bigint FROM mail.mailboxes
                   WHERE customer_id = c.id AND status <> 'deleted') AS "booked!",
                  (SELECT count(*) FROM mail.domains
                   WHERE customer_id = c.id AND status <> 'deleted') AS "domains!"
           FROM billing.given_plans g JOIN customer.customers c ON c.id = g.customer_id
           WHERE g.customer_id = $1"#,
        customer
    )
    .fetch_optional(conn)
    .await?;
    Ok(row.map(|row| GivenPlan {
        plan: NamedPlan {
            id: row.plan_id,
            name: row.name,
        },
        mailboxes: row.mailboxes,
        storage_bytes: row.storage_bytes,
        from: match row.reseller_id {
            Some(_) => GivenBy::Reseller,
            None => GivenBy::Platform,
        },
        reseller: row.reseller_id,
        since: row.created_at,
        blocked: row.blocked,
        in_use: InUse {
            mailboxes: row.used,
            storage_bytes: row.booked,
            domains: row.domains,
        },
    }))
}
