//! Figures of everything that a user can see, for the first page of a portal.
//! One query for each block, and no block without the permission for its data.

use resellermail_rbac::{Identity, Permission, ScopedTx, Tenant, TenantKind};
use serde::Serialize;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{SubscriptionState, TenantError, Tenants};

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct ResellerCounts {
    pub active: i64,
    pub suspended: i64,
    pub closed: i64,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct CustomerCounts {
    pub active: i64,
    pub suspended: i64,
    pub closed: i64,
    /// Created in this month, as in India, and not closed again.
    pub new_this_month: i64,
}

/// Each domain counts once, except for `problems` and `being_prepared`.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct DomainCounts {
    pub pending: i64,
    pub verified: i64,
    pub active: i64,
    pub suspended: i64,
    pub deleting: i64,
    /// Those of the active ones whose DNS records are not all right, which is
    /// `dns_ok: false` in the list.
    pub problems: i64,
    /// Those of the pending ones that are proven and wait for a mail server with
    /// room. They are repeated until there is one.
    pub being_prepared: i64,
}

/// Each mailbox counts once.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct MailboxCounts {
    pub provisioning: i64,
    pub active: i64,
    pub suspended: i64,
    /// Deleted by a user, and still restorable for some days.
    pub deleting: i64,
}

/// Plans that were given by another portal or by a reseller count as well, as active or blocked.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct SubscriptionCounts {
    pub pending: i64,
    pub active: i64,
    /// Not paid, but everything still works.
    pub grace: i64,
    /// Not paid for too long.
    pub blocked: i64,
    /// Active ones whose period ends within the next 7 days and that go on.
    pub renewals_in_7_days: i64,
}

/// What arrived online in this month, as in India, and was used for what it was
/// meant for. Refunds are not taken off.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct PaymentsReceived {
    pub count: i64,
    pub amount_minor: i64,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct WalletSummary {
    pub currency: String,
    pub balance_minor: i64,
    pub credit_limit_minor: i64,
}

/// What a customer has and may have.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Usage {
    /// All that count towards the limit, so also deleted ones that can be restored, and
    /// shared ones beyond those that the plan includes.
    pub mailboxes: i64,
    pub mailboxes_included: i64,
    /// Also deleted ones that can be restored.
    pub shared_mailboxes: i64,
    /// Each further one counts as a mailbox.
    pub shared_mailboxes_included: i64,
    pub storage_used_bytes: i64,
    /// Sum of what the mailboxes may use.
    pub storage_allotted_bytes: i64,
    /// The most that they may have together. Absent: only each mailbox has a limit.
    pub storage_included_bytes: Option<i64>,
    /// Oldest check among the mailboxes: the used storage is at least as new.
    #[serde(with = "time::serde::rfc3339::option")]
    pub storage_checked_at: Option<OffsetDateTime>,
    pub aliases: i64,
    /// In all mailboxes together. The limit applies to each one.
    pub aliases_included: i64,
    pub aliases_per_mailbox: i64,
    /// Lists are among them.
    pub forwarders: i64,
    /// In all domains together. The limit applies to each one.
    pub forwarders_included: i64,
    pub forwarders_per_domain: i64,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct OwnSubscription {
    pub id: Uuid,
    pub plan_name: String,
    pub status: SubscriptionState,
    /// The first day after the paid period, on which it is renewed or ends.
    /// Absent before the first payment.
    pub period_end: Option<Date>,
    /// It ends then instead of being renewed.
    pub cancel_at_period_end: bool,
}

/// A plan without a price or an end here: another portal sold it, or the reseller gave it out of
/// its total.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct OwnPlan {
    pub plan_name: String,
    /// `platform` or `reseller`.
    pub from: String,
    /// Not paid: nobody can send, and nothing can be added. Mail still arrives.
    pub blocked: bool,
}

/// A block is `null` if it does not apply to this kind of tenant or if you lack
/// the permission to read its data.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Summary {
    pub kind: TenantKind,
    /// Without your own. For the platform and masters.
    pub resellers: Option<ResellerCounts>,
    /// For the platform and resellers.
    pub customers: Option<CustomerCounts>,
    pub domains: Option<DomainCounts>,
    /// For the platform and resellers.
    pub mailboxes: Option<MailboxCounts>,
    /// For the platform and resellers.
    pub subscriptions: Option<SubscriptionCounts>,
    /// Only for the platform.
    pub payments_this_month: Option<PaymentsReceived>,
    /// Your own wallet. Only for resellers.
    pub wallet: Option<WalletSummary>,
    /// Only for customers.
    pub usage: Option<Usage>,
    /// Only for customers, if there is one that has not ended.
    pub subscription: Option<OwnSubscription>,
    /// Only for customers, if it was given one. There is no subscription then.
    pub plan: Option<OwnPlan>,
}

async fn resellers(tx: &mut ScopedTx) -> Result<ResellerCounts, sqlx::Error> {
    let scope = tx.scope().filter();
    sqlx::query_as!(
        ResellerCounts,
        r#"SELECT count(*) FILTER (WHERE status = 'active') AS "active!",
                  count(*) FILTER (WHERE status = 'suspended') AS "suspended!",
                  count(*) FILTER (WHERE status = 'closed') AS "closed!"
           FROM reseller.resellers
           WHERE $1 OR id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                              WHERE ancestor_id = $2 AND depth > 0)"#,
        scope.all,
        scope.reseller
    )
    .fetch_one(tx.conn())
    .await
}

async fn customers(tx: &mut ScopedTx) -> Result<CustomerCounts, sqlx::Error> {
    let scope = tx.scope().filter();
    sqlx::query_as!(
        CustomerCounts,
        r#"SELECT count(*) FILTER (WHERE status = 'active') AS "active!",
                  count(*) FILTER (WHERE status = 'suspended') AS "suspended!",
                  count(*) FILTER (WHERE status = 'closed') AS "closed!",
                  count(*) FILTER (WHERE status <> 'closed'
                      AND created_at >= date_trunc('month', now(), 'Asia/Kolkata'))
                      AS "new_this_month!"
           FROM customer.customers
           WHERE $1 OR reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                       WHERE ancestor_id = $2)"#,
        scope.all,
        scope.reseller
    )
    .fetch_one(tx.conn())
    .await
}

async fn domains(tx: &mut ScopedTx) -> Result<DomainCounts, sqlx::Error> {
    let scope = tx.scope().filter();
    sqlx::query_as!(
        DomainCounts,
        r#"WITH customers AS MATERIALIZED (
               SELECT id FROM customer.customers
               WHERE id = $3 OR reseller_id IN (SELECT descendant_id
                   FROM reseller.reseller_hierarchy WHERE ancestor_id = $2)
           ), bad AS MATERIALIZED (
               SELECT DISTINCT r.domain_id FROM mail.domain_dns_records r
               WHERE r.purpose <> 'ownership'
                 AND (r.state IS DISTINCT FROM 'verified'
                      OR r.failing_since <= now() - interval '24 hours')
                 AND ($1 OR r.customer_id IN (SELECT id FROM customers))
           )
           SELECT count(*) FILTER (WHERE d.state = 'pending') AS "pending!",
                  count(*) FILTER (WHERE d.state = 'verified') AS "verified!",
                  count(*) FILTER (WHERE d.state = 'active') AS "active!",
                  count(*) FILTER (WHERE d.state = 'suspended') AS "suspended!",
                  count(*) FILTER (WHERE d.state = 'deleting') AS "deleting!",
                  count(*) FILTER (WHERE d.state = 'active'
                      AND d.id IN (SELECT domain_id FROM bad)) AS "problems!",
                  count(*) FILTER (WHERE d.state = 'pending' AND NOT d.name_taken
                      AND d.last_error = 'no_server') AS "being_prepared!"
           FROM mail.domains d
           WHERE d.status <> 'deleted' AND ($1 OR d.customer_id IN (SELECT id FROM customers))"#,
        scope.all,
        scope.reseller,
        scope.customer
    )
    .fetch_one(tx.conn())
    .await
}

async fn mailboxes(tx: &mut ScopedTx) -> Result<MailboxCounts, sqlx::Error> {
    let scope = tx.scope().filter();
    sqlx::query_as!(
        MailboxCounts,
        r#"WITH customers AS MATERIALIZED (
               SELECT id FROM customer.customers
               WHERE reseller_id IN (SELECT descendant_id
                   FROM reseller.reseller_hierarchy WHERE ancestor_id = $2)
           )
           SELECT count(*) FILTER (WHERE state = 'provisioning') AS "provisioning!",
                  count(*) FILTER (WHERE state = 'active') AS "active!",
                  count(*) FILTER (WHERE state = 'suspended') AS "suspended!",
                  count(*) FILTER (WHERE state = 'deleting') AS "deleting!"
           FROM mail.mailboxes
           WHERE $1 OR customer_id IN (SELECT id FROM customers)"#,
        scope.all,
        scope.reseller
    )
    .fetch_one(tx.conn())
    .await
}

async fn subscriptions(tx: &mut ScopedTx) -> Result<SubscriptionCounts, sqlx::Error> {
    let scope = tx.scope().filter();
    sqlx::query_as!(
        SubscriptionCounts,
        r#"WITH customers AS MATERIALIZED (
               SELECT id FROM customer.customers
               WHERE reseller_id IN (SELECT descendant_id
                   FROM reseller.reseller_hierarchy WHERE ancestor_id = $2)
           )
           SELECT count(*) FILTER (WHERE status = 'pending') AS "pending!",
                  count(*) FILTER (WHERE status = 'active') AS "active!",
                  count(*) FILTER (WHERE status = 'grace') AS "grace!",
                  count(*) FILTER (WHERE status = 'blocked') AS "blocked!",
                  count(*) FILTER (WHERE status = 'active' AND NOT cancel_at_period_end
                      AND period_end <= (SELECT billing.today()) + 7) AS "renewals_in_7_days!"
           FROM (SELECT customer_id, status, cancel_at_period_end, period_end
                 FROM billing.subscriptions WHERE status <> 'ended'
                 UNION ALL
                 SELECT g.customer_id, CASE WHEN c.billing_blocked_at IS NULL THEN 'active'
                                            ELSE 'blocked' END, false, NULL
                 FROM billing.given_plans g JOIN customer.customers c ON c.id = g.customer_id) s
           WHERE $1 OR customer_id IN (SELECT id FROM customers)"#,
        scope.all,
        scope.reseller
    )
    .fetch_one(tx.conn())
    .await
}

async fn payments(tx: &mut ScopedTx) -> Result<PaymentsReceived, sqlx::Error> {
    let scope = tx.scope().filter();
    sqlx::query_as!(
        PaymentsReceived,
        r#"SELECT count(*) AS "count!", coalesce(sum(amount_minor), 0)::bigint AS "amount_minor!"
           FROM billing.payments
           WHERE $1 AND outcome = 'applied'
             AND created_at >= date_trunc('month', now(), 'Asia/Kolkata')"#,
        scope.all
    )
    .fetch_one(tx.conn())
    .await
}

async fn wallet(tx: &mut ScopedTx) -> Result<Option<WalletSummary>, sqlx::Error> {
    let scope = tx.scope().filter();
    sqlx::query_as!(
        WalletSummary,
        "SELECT currency, balance_minor, credit_limit_minor
         FROM reseller.reseller_wallets WHERE reseller_id = $1",
        scope.reseller
    )
    .fetch_optional(tx.conn())
    .await
}

async fn usage(tx: &mut ScopedTx) -> Result<Option<Usage>, sqlx::Error> {
    let scope = tx.scope().filter();
    sqlx::query_as!(
        Usage,
        r#"SELECT mail.counted_mailboxes(c.id, billing.shared_mailboxes(c.id)) AS "mailboxes!",
                  l.mailboxes AS "mailboxes_included!", m.shared AS "shared_mailboxes!",
                  billing.shared_mailboxes(c.id) AS "shared_mailboxes_included!",
                  m.used AS "storage_used_bytes!", m.allotted AS "storage_allotted_bytes!",
                  billing.company_storage(c.id) AS storage_included_bytes,
                  m.checked_at AS storage_checked_at,
                  (SELECT count(*) FROM mail.addresses a
                   WHERE a.customer_id = c.id AND a.alias) AS "aliases!",
                  l.aliases * m.count AS "aliases_included!", l.aliases AS "aliases_per_mailbox!",
                  (SELECT count(*) FROM mail.mail_forwarders f
                   WHERE f.customer_id = c.id AND f.status <> 'deleted'
                     AND f.local_part NOT IN ('postmaster', 'abuse')) AS "forwarders!",
                  l.forwarders * (SELECT count(*) FROM mail.domains d WHERE d.customer_id = c.id
                                  AND d.status IN ('verified', 'active')) AS "forwarders_included!",
                  l.forwarders AS "forwarders_per_domain!"
           FROM customer.customers c
           CROSS JOIN LATERAL billing.limits(c.id) l
           CROSS JOIN LATERAL (
               SELECT count(*) AS count, count(*) FILTER (WHERE b.kind = 'shared') AS shared,
                      coalesce(sum(b.used_bytes), 0)::bigint AS used,
                      coalesce(sum(b.quota_bytes), 0)::bigint AS allotted,
                      min(b.checked_at) AS checked_at
               FROM mail.mailboxes b WHERE b.customer_id = c.id AND b.status <> 'deleted') m
           WHERE c.id = $1"#,
        scope.customer
    )
    .fetch_optional(tx.conn())
    .await
}

struct SubscriptionRow {
    id: Uuid,
    plan_name: String,
    status: String,
    period_end: Option<Date>,
    cancel_at_period_end: bool,
}

async fn subscription(tx: &mut ScopedTx) -> Result<Option<OwnSubscription>, TenantError> {
    let scope = tx.scope().filter();
    sqlx::query_as!(
        SubscriptionRow,
        r#"SELECT id, billing.plan_name(plan_id) AS "plan_name!", status, period_end,
                  cancel_at_period_end
           FROM billing.subscriptions WHERE customer_id = $1 AND status <> 'ended'"#,
        scope.customer
    )
    .fetch_optional(tx.conn())
    .await?
    .map(|row| {
        Ok(OwnSubscription {
            id: row.id,
            plan_name: row.plan_name,
            status: SubscriptionState::parse(&row.status)?,
            period_end: row.period_end,
            cancel_at_period_end: row.cancel_at_period_end,
        })
    })
    .transpose()
}

async fn plan(tx: &mut ScopedTx) -> Result<Option<OwnPlan>, sqlx::Error> {
    let scope = tx.scope().filter();
    sqlx::query_as!(
        OwnPlan,
        r#"SELECT billing.plan_name(g.plan_id) AS "plan_name!",
                  CASE WHEN g.reseller_id IS NULL THEN 'platform' ELSE 'reseller' END AS "from!",
                  c.billing_blocked_at IS NOT NULL AS "blocked!"
           FROM billing.given_plans g JOIN customer.customers c ON c.id = g.customer_id
           WHERE g.customer_id = $1"#,
        scope.customer
    )
    .fetch_optional(tx.conn())
    .await
}

impl Tenants {
    pub async fn summary(&self, actor: &Identity) -> Result<Summary, TenantError> {
        let has = |permission| actor.has(permission);
        let platform = actor.tenant == Tenant::Platform;
        let customer = actor.tenant.customer_id().is_some();
        let seller = !customer;
        let mut summary = Summary {
            kind: actor.tenant.kind(),
            resellers: None,
            customers: None,
            domains: None,
            mailboxes: None,
            subscriptions: None,
            payments_this_month: None,
            wallet: None,
            usage: None,
            subscription: None,
            plan: None,
        };
        let mut tx = self.auth.db().begin(actor.scope()).await?;
        if has(Permission::ResellersRead) && (platform || matches!(actor.tenant, Tenant::Master(_)))
        {
            summary.resellers = Some(resellers(&mut tx).await?);
        }
        if has(Permission::CustomersRead) && seller {
            summary.customers = Some(customers(&mut tx).await?);
        }
        if has(Permission::DomainsRead) {
            summary.domains = Some(domains(&mut tx).await?);
        }
        if has(Permission::MailboxesRead) {
            if customer {
                summary.usage = usage(&mut tx).await?;
            } else {
                summary.mailboxes = Some(mailboxes(&mut tx).await?);
            }
        }
        if has(Permission::BillingRead) {
            if customer {
                summary.subscription = subscription(&mut tx).await?;
                summary.plan = plan(&mut tx).await?;
            } else {
                summary.subscriptions = Some(subscriptions(&mut tx).await?);
            }
            if platform {
                summary.payments_this_month = Some(payments(&mut tx).await?);
            } else if seller {
                summary.wallet = wallet(&mut tx).await?;
            }
        }
        tx.commit().await?;
        Ok(summary)
    }
}
