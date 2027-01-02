//! The state of subscriptions.

use resellermail_audit::{Action, Event};
use resellermail_core::{CustomerId, Refusal, RefusalKind, storage_words};
use resellermail_rbac::Tenant;
use serde_json::json;
use sqlx::PgConnection;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{
    BillingError,
    charge::{Buyer, ChargeKind, Charged, Line, Link, chain, charge},
    period::{GRACE_DAYS, Interval, Period, today},
    prices::{self, Price},
    quote::{Wanted, current, kept},
    requests::withdraw,
};

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema,
)]
#[serde(rename_all = "lowercase")]
#[schema(as = SubscriptionStatus)]
pub enum Status {
    /// Waits for its first payment.
    Pending,
    Active,
    /// The period is over and the next one is not paid. Everything still works
    /// for 7 days.
    Grace,
    /// Unpaid for too long. Nobody can use the mailboxes; mail is kept.
    Blocked,
    Ended,
}

impl Status {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Active => "active",
            Self::Grace => "grace",
            Self::Blocked => "blocked",
            Self::Ended => "ended",
        }
    }
    pub fn parse(text: &str) -> Result<Self, BillingError> {
        [
            Self::Pending,
            Self::Active,
            Self::Grace,
            Self::Blocked,
            Self::Ended,
        ]
        .into_iter()
        .find(|status| status.as_str() == text)
        .ok_or(BillingError::Data("subscription status"))
    }
}

/// The subscription of a customer that has not ended.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Open {
    pub id: Uuid,
    pub status: Status,
    pub is: Wanted,
    /// `None` until the first payment.
    pub period: Option<Period>,
    pub has_target: bool,
    pub cancelled: bool,
    pub version: i64,
}

impl Open {
    /// The running period, if the subscription is paid on this day. The worker
    /// may not have noticed yet that a period is over.
    pub fn running(&self, today: Date) -> Option<Period> {
        self.period
            .filter(|period| self.status == Status::Active && today < period.end)
    }
}

/// Needs the lock of the customer.
pub(crate) async fn lock_open(
    conn: &mut PgConnection,
    customer: Uuid,
) -> Result<Option<Open>, BillingError> {
    let row = sqlx::query!(
        r#"SELECT id, status, plan_id, interval, extra_mailboxes, period_start, period_end,
                  anchor_day, next_plan_id IS NOT NULL AS "has_target!", cancel_at_period_end,
                  version
           FROM billing.subscriptions WHERE customer_id = $1 AND status <> 'ended'
           FOR NO KEY UPDATE"#,
        customer
    )
    .fetch_optional(conn)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let period = match (row.period_start, row.period_end, row.anchor_day) {
        (Some(start), Some(end), Some(anchor)) => Some(Period {
            start,
            end,
            anchor: u8::try_from(anchor).map_err(|_| BillingError::Data("anchor day"))?,
        }),
        _ => None,
    };
    Ok(Some(Open {
        id: row.id,
        status: Status::parse(&row.status)?,
        is: Wanted {
            plan: row.plan_id,
            interval: Interval::parse(&row.interval)?,
            extra_mailboxes: row.extra_mailboxes,
        },
        period,
        has_target: row.has_target,
        cancelled: row.cancel_at_period_end,
        version: row.version,
    }))
}

async fn customer_of(conn: &mut PgConnection, subscription: Uuid) -> Result<Uuid, BillingError> {
    Ok(sqlx::query_scalar!(
        "SELECT customer_id FROM billing.subscriptions WHERE id = $1",
        subscription
    )
    .fetch_one(conn)
    .await?)
}

/// Starts a period that was charged: active, with today's prices kept for what
/// is added later. Lifts the billing block, settles owed days and withdraws open
/// payment requests. Needs the system scope and the locks of the customer and
/// the subscription.
pub async fn begin_period(
    conn: &mut PgConnection,
    subscription: Uuid,
    wanted: &Wanted,
    period: &Period,
) -> Result<(), BillingError> {
    let customer = customer_of(conn, subscription).await?;
    let mut sold = Vec::new();
    for link in chain(conn, customer).await? {
        let price = prices::find(conn, &link, wanted.plan, wanted.interval)
            .await?
            .ok_or(BillingError::NoPrice(link.buyer))?;
        sold.push((link, price));
    }
    start(conn, subscription, customer, wanted, period, &sold).await
}

async fn start(
    conn: &mut PgConnection,
    subscription: Uuid,
    customer: Uuid,
    wanted: &Wanted,
    period: &Period,
    sold: &[(Link, Price)],
) -> Result<(), BillingError> {
    keep_prices(conn, subscription, sold).await?;
    let reseller = sqlx::query_scalar!(
        "SELECT reseller_id FROM customer.customers WHERE id = $1",
        customer
    )
    .fetch_one(&mut *conn)
    .await?;
    let sale = match reseller {
        Some(_) => {
            let link = Link {
                seller: reseller,
                buyer: Buyer::Customer(customer),
            };
            prices::find(conn, &link, wanted.plan, wanted.interval).await?
        }
        None => None,
    };
    sqlx::query!(
        "UPDATE billing.subscriptions
         SET status = 'active', plan_id = $2, interval = $3, extra_mailboxes = $4,
             period_start = $5, period_end = $6, anchor_day = $7, sale_base_minor = $8,
             sale_extra_mailbox_minor = $9, next_plan_id = NULL, next_interval = NULL,
             next_extra_mailboxes = NULL, cancel_at_period_end = false, notices = '{}',
             version = version + 1, next_run_at = now(), failures = 0, last_error = NULL
         WHERE id = $1",
        subscription,
        wanted.plan,
        wanted.interval.as_str(),
        wanted.extra_mailboxes,
        period.start,
        period.end,
        i16::from(period.anchor),
        sale.as_ref().map(|sale| sale.base),
        sale.as_ref().and_then(|sale| sale.extra_mailbox)
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE customer.customers
         SET billing_blocked_at = NULL, billing_exempt = false, billing_owed_days = 0
         WHERE id = $1",
        customer
    )
    .execute(&mut *conn)
    .await?;
    withdraw(conn, subscription).await
}

async fn keep_prices(
    conn: &mut PgConnection,
    subscription: Uuid,
    sold: &[(Link, Price)],
) -> Result<(), BillingError> {
    sqlx::query!(
        "DELETE FROM billing.subscription_prices WHERE subscription_id = $1",
        subscription
    )
    .execute(&mut *conn)
    .await?;
    for (level, (link, price)) in sold.iter().enumerate() {
        sqlx::query!(
            "INSERT INTO billing.subscription_prices (subscription_id, level, seller_id,
                 buyer_reseller_id, buyer_customer_id, base_minor, extra_mailbox_minor)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
            subscription,
            i16::try_from(level).map_err(|_| BillingError::Data("level"))?,
            link.seller,
            link.buyer.reseller(),
            link.buyer.customer(),
            price.base,
            price.extra_mailbox
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// More within the running period, already charged. The latest wish counts, so
/// a change that waited for the next period is gone.
pub(crate) async fn apply_change(
    conn: &mut PgConnection,
    subscription: Uuid,
    customer: Uuid,
    wanted: &Wanted,
) -> Result<(), BillingError> {
    let mut sold = Vec::new();
    for link in chain(conn, customer).await? {
        let price = kept(conn, subscription, &link, wanted)
            .await?
            .ok_or(BillingError::NoPrice(link.buyer))?;
        sold.push((link, price));
    }
    change_to(conn, subscription, wanted, &sold).await
}

async fn change_to(
    conn: &mut PgConnection,
    subscription: Uuid,
    wanted: &Wanted,
    sold: &[(Link, Price)],
) -> Result<(), BillingError> {
    let customer = customer_of(conn, subscription).await?;
    let old = current(conn, subscription).await?;
    keep_prices(conn, subscription, sold).await?;
    // The price of the customer's own seller for another plan.
    if old.plan != wanted.plan {
        let seller = sqlx::query_scalar!(
            "SELECT reseller_id FROM customer.customers WHERE id = $1",
            customer
        )
        .fetch_one(&mut *conn)
        .await?;
        let link = Link {
            seller,
            buyer: Buyer::Customer(customer),
        };
        let sale = match seller {
            Some(_) => prices::find(conn, &link, wanted.plan, wanted.interval).await?,
            None => None,
        };
        sqlx::query!(
            "UPDATE billing.subscriptions
             SET sale_base_minor = $2, sale_extra_mailbox_minor = $3 WHERE id = $1",
            subscription,
            sale.as_ref().map(|sale| sale.base),
            sale.as_ref().and_then(|sale| sale.extra_mailbox)
        )
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query!(
        "UPDATE billing.subscriptions
         SET plan_id = $2, interval = $3, extra_mailboxes = $4, next_plan_id = NULL,
             next_interval = NULL, next_extra_mailboxes = NULL, version = version + 1,
             next_run_at = now()
         WHERE id = $1",
        subscription,
        wanted.plan,
        wanted.interval.as_str(),
        wanted.extra_mailboxes
    )
    .execute(&mut *conn)
    .await?;
    withdraw(conn, subscription).await
}

/// Ends a subscription on `day`, whatever the reason: blocks the customer, keeps
/// unpaid days as owed and withdraws open payment requests. One that never began
/// just goes. Without effect if it has ended already. Needs the system scope and
/// the locks of the customer and the subscription.
pub async fn end(
    conn: &mut PgConnection,
    subscription: Uuid,
    day: Date,
) -> Result<(), BillingError> {
    end_with(conn, subscription, Some(day)).await
}

/// Ends a subscription because the customer gets its plan from elsewhere: nothing is blocked and
/// nothing is owed. Everything else is as with [`end`]. Returns its ID, or `None` if there was no
/// open one. Needs the system scope and the lock of the customer.
pub(crate) async fn replace(
    conn: &mut PgConnection,
    customer: Uuid,
) -> Result<Option<Uuid>, BillingError> {
    let Some(open) = lock_open(conn, customer).await? else {
        return Ok(None);
    };
    end_with(conn, open.id, None).await?;
    Ok(Some(open.id))
}

async fn end_with(
    conn: &mut PgConnection,
    subscription: Uuid,
    blocks: Option<Date>,
) -> Result<(), BillingError> {
    let row = sqlx::query!(
        "SELECT customer_id, status, period_end FROM billing.subscriptions WHERE id = $1",
        subscription
    )
    .fetch_one(&mut *conn)
    .await?;
    let status = Status::parse(&row.status)?;
    if status == Status::Ended {
        return Ok(());
    }
    sqlx::query!(
        "UPDATE billing.subscriptions
         SET status = 'ended', ended_at = now(), next_plan_id = NULL, next_interval = NULL,
             next_extra_mailboxes = NULL, version = version + 1
         WHERE id = $1",
        subscription
    )
    .execute(&mut *conn)
    .await?;
    if let Some(day) = blocks.filter(|_| status != Status::Pending) {
        let end = row.period_end.ok_or(BillingError::Data("period"))?;
        let owed = (day - end).whole_days().clamp(0, GRACE_DAYS);
        sqlx::query!(
            "UPDATE customer.customers
             SET billing_blocked_at = coalesce(billing_blocked_at, now()), billing_owed_days = $2
             WHERE id = $1",
            row.customer_id,
            i16::try_from(owed).map_err(|_| BillingError::Data("owed days"))?
        )
        .execute(&mut *conn)
        .await?;
    }
    withdraw(conn, subscription).await
}

/// To be called when a customer gets another reseller: the new one does not see
/// what the old one asked for. Needs the system scope and the lock of the
/// customer.
pub async fn forget_sale_price(
    conn: &mut PgConnection,
    customer: Uuid,
) -> Result<(), BillingError> {
    sqlx::query!(
        "UPDATE billing.subscriptions
         SET sale_base_minor = NULL, sale_extra_mailbox_minor = NULL WHERE customer_id = $1",
        customer
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Gives a direct customer what it paid for, writes its charges and marks the
/// request as paid. `false` if the subscription has changed since; then nothing
/// happened and the payment has to be refunded. Call it once per request: a
/// second call finds a changed subscription. Needs the system scope; locks the
/// customer and the subscription itself, so lock no payment before.
pub async fn paid(conn: &mut PgConnection, request: Uuid) -> Result<bool, BillingError> {
    let customer = sqlx::query_scalar!(
        r#"SELECT buyer_customer_id AS "customer!" FROM billing.payment_requests
           WHERE id = $1 AND purpose <> 'top_up'"#,
        request
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(BillingError::Data("payment request of a subscription"))?;
    let direct = sqlx::query_scalar!(
        r#"SELECT status <> 'closed' AND reseller_id IS NULL AS "direct!"
           FROM customer.customers WHERE id = $1 FOR NO KEY UPDATE"#,
        customer
    )
    .fetch_one(&mut *conn)
    .await?;
    let Some(open) = lock_open(conn, customer).await?.filter(|_| direct) else {
        return Ok(false);
    };
    let row = sqlx::query!(
        r#"SELECT purpose, subscription_id, subscription_version AS "version!",
                  plan_id AS "plan!", interval AS "interval!",
                  extra_mailboxes AS "extra_mailboxes!", charges, created_at
           FROM billing.payment_requests WHERE id = $1"#,
        request
    )
    .fetch_one(&mut *conn)
    .await?;
    if row.subscription_id != Some(open.id) || row.version != open.version {
        return Ok(false);
    }
    let wanted = Wanted {
        plan: row.plan,
        interval: Interval::parse(&row.interval)?,
        extra_mailboxes: row.extra_mailboxes,
    };
    let mut lines: Vec<Line> =
        serde_json::from_value(row.charges).map_err(|_| BillingError::Data("charges"))?;
    let today = today(conn).await?;
    let started = open.status != Status::Pending;
    let same =
        started && open.is.plan == wanted.plan && open.is.extra_mailboxes <= wanted.extra_mailboxes;
    let (period, action) = match row.purpose.as_str() {
        "start" if matches!(open.status, Status::Pending | Status::Blocked) => (
            Some(Period::from(today, wanted.interval)?),
            Action::SubscriptionStarted,
        ),
        "renewal" if matches!(open.status, Status::Active | Status::Grace) && !open.cancelled => {
            let over = open.period.ok_or(BillingError::Data("period"))?;
            (
                Some(Period::after(over.end, over.anchor, wanted.interval)?),
                Action::SubscriptionRenewed,
            )
        }
        "change" if open.running(today).is_some() => (None, Action::SubscriptionChanged),
        _ => return Ok(false),
    };
    if period.is_some()
        && !same
        && !use_fits(conn, customer, wanted.plan, wanted.extra_mailboxes).await?
    {
        return Ok(false);
    }
    // The first period starts on the day of the payment, not of the question.
    if let Some(period) = period {
        for line in lines.iter_mut().filter(|l| l.kind == ChargeKind::Start) {
            (line.period_start, line.period_end) = (period.start, period.end);
        }
    }
    let link = Link {
        seller: None,
        buyer: Buyer::Customer(customer),
    };
    // Money has arrived for what was offered then, whatever the price is now.
    let price = match period {
        None => kept(conn, open.id, &link, &wanted).await?,
        Some(_) => None,
    };
    let price = match price {
        Some(price) if open.is.plan == wanted.plan => price,
        _ => offered(conn, &link, &wanted, row.created_at, &lines).await?,
    };
    if charge(conn, open.id, &lines, None).await? != Charged::Done {
        return Err(BillingError::Data("wallet of a direct customer"));
    }
    sqlx::query!(
        "UPDATE billing.payment_requests SET status = 'paid', paid_at = coalesce(paid_at, now())
         WHERE id = $1",
        request
    )
    .execute(&mut *conn)
    .await?;
    let sold = [(link, price)];
    match period {
        Some(period) => start(conn, open.id, customer, &wanted, &period, &sold).await?,
        None => change_to(conn, open.id, &wanted, &sold).await?,
    }
    resellermail_audit::record(
        conn,
        Event {
            action,
            actor: None,
            resource: ("subscription", open.id),
            tenant: Tenant::Customer(CustomerId::from_uuid(customer)),
            client: None,
            detail: detail(&wanted),
        },
    )
    .await?;
    Ok(true)
}

/// The price behind a payment request.
async fn offered(
    conn: &mut PgConnection,
    link: &Link,
    wanted: &Wanted,
    at: OffsetDateTime,
    lines: &[Line],
) -> Result<Price, BillingError> {
    if let Some(price) = prices::find_at(conn, link, wanted.plan, wanted.interval, Some(at)).await?
    {
        return Ok(price);
    }
    // Replaced in the same moment. The whole amount as the base is as good.
    Ok(Price {
        base: lines
            .iter()
            .find(|line| line.kind != ChargeKind::Grace)
            .map_or(0, |line| line.net),
        extra_mailbox: None,
        plan_name: None,
    })
}

/// For audit entries of the customer: no names, because the seller chooses
/// them, and no amounts.
pub fn detail(wanted: &Wanted) -> serde_json::Value {
    json!({
        "plan": wanted.plan,
        "interval": wanted.interval,
        "extra_mailboxes": wanted.extra_mailboxes,
    })
}

/// Whether what a customer has fits into a plan with `extra` further mailboxes.
/// Needs the lock of the customer.
pub async fn use_fits(
    conn: &mut PgConnection,
    customer: Uuid,
    plan: Uuid,
    extra: i32,
) -> Result<bool, BillingError> {
    Ok(misfit(conn, customer, plan, Numbers::Extra(extra))
        .await?
        .is_none())
}

/// How many mailboxes and how much storage a customer is to have with a plan.
#[derive(Clone, Copy, Debug)]
pub enum Numbers {
    /// Of a subscription: so many more mailboxes than the plan includes. No limit for the
    /// storage of the whole company.
    Extra(i32),
    /// Of a plan that was given. They take the place of what the plan says.
    Given {
        mailboxes: i64,
        /// Of all mailboxes together.
        storage_bytes: Option<i64>,
    },
    /// What it was given before, only with another plan.
    Kept,
}

/// What a customer has too much of for a plan, with one sentence for each limit, and what to do
/// about the first. `None`: everything fits. Needs the lock of the customer.
pub async fn misfit(
    conn: &mut PgConnection,
    customer: Uuid,
    plan: Uuid,
    numbers: Numbers,
) -> Result<Option<Refusal>, BillingError> {
    let found = misfits(conn, &[customer], plan, numbers).await?;
    Ok(found.into_iter().next().map(|(_, refusal)| refusal))
}

/// The same for many customers. Only those are returned that do not fit.
pub(crate) async fn misfits(
    conn: &mut PgConnection,
    customers: &[Uuid],
    plan: Uuid,
    numbers: Numbers,
) -> Result<Vec<(Uuid, Refusal)>, BillingError> {
    let (extra, mailboxes, storage) = match numbers {
        Numbers::Extra(extra) => (i64::from(extra), None, None),
        Numbers::Given {
            mailboxes,
            storage_bytes,
        } => (0, Some(mailboxes), storage_bytes),
        Numbers::Kept => (0, None, None),
    };
    let rows = sqlx::query!(
        r#"SELECT c.id AS "customer!",
                  mail.counted_mailboxes(c.id, p.shared_mailboxes) AS "mailboxes!",
                  CASE WHEN $6 THEN g.mailboxes ELSE coalesce($4::bigint, p.mailboxes + $3::bigint) END
                      AS "most_mailboxes!",
                  m.shared AS "shared!", p.shared_mailboxes::bigint AS "most_shared!",
                  m.largest AS "largest!", p.storage_bytes AS "most_largest!",
                  m.booked AS "booked!",
                  CASE WHEN $6 THEN g.storage_bytes ELSE $5::bigint END AS most_booked,
                  (SELECT count(*) FROM mail.domains
                   WHERE customer_id = c.id AND status <> 'deleted') AS "domains!",
                  p.domains::bigint AS "most_domains!",
                  coalesce((SELECT max(n) FROM (
                      SELECT count(*) AS n FROM mail.mail_forwarders
                      WHERE customer_id = c.id AND status <> 'deleted'
                          AND local_part NOT IN ('postmaster', 'abuse')
                      GROUP BY domain_id) f), 0) AS "forwarders!",
                  p.forwarders::bigint AS "most_forwarders!",
                  coalesce((SELECT max(n) FROM (
                      SELECT count(*) AS n FROM mail.addresses
                      WHERE customer_id = c.id AND alias GROUP BY mailbox_id) a), 0) AS "aliases!",
                  p.aliases::bigint AS "most_aliases!"
           FROM unnest($1::uuid[]) c (id)
           JOIN billing.plans p ON p.id = $2
           LEFT JOIN billing.given_plans g ON g.customer_id = c.id
           CROSS JOIN LATERAL (
               SELECT count(*) FILTER (WHERE kind = 'shared') AS shared,
                      coalesce(max(quota_bytes), 0) AS largest,
                      coalesce(sum(quota_bytes), 0)::bigint AS booked
               FROM mail.mailboxes WHERE customer_id = c.id AND status <> 'deleted') m
           ORDER BY c.id"#,
        customers,
        plan,
        extra,
        mailboxes,
        storage,
        matches!(numbers, Numbers::Kept)
    )
    .fetch_all(conn)
    .await?;
    let mut found = Vec::new();
    for row in rows {
        // In this order: the first one is what people are told.
        let checks = [
            (
                row.mailboxes > row.most_mailboxes,
                "mailboxes",
                "This customer has more mailboxes than that. Order further mailboxes, or delete \
                 some. Shared mailboxes beyond those that the plan includes count as well, and \
                 deleted ones until they are destroyed.",
                format!(
                    "Mailboxes in use: {}, allowed: {}.",
                    row.mailboxes, row.most_mailboxes
                ),
            ),
            (
                row.mailboxes > row.most_mailboxes && row.shared > row.most_shared,
                "shared_mailboxes",
                "",
                format!(
                    "Shared mailboxes in use: {}, included: {}. Each further one counts as a \
                     mailbox.",
                    row.shared, row.most_shared
                ),
            ),
            (
                row.largest > row.most_largest,
                "mailbox_size",
                "A mailbox is larger than this plan allows. Make it smaller first.",
                format!(
                    "The largest mailbox has {}, allowed: {} for each.",
                    storage_words(row.largest),
                    storage_words(row.most_largest)
                ),
            ),
            (
                row.most_booked.is_some_and(|most| row.booked > most),
                "storage",
                "The mailboxes of this customer have more storage together than that. Make some \
                 smaller, or delete some. Deleted ones count until they are destroyed.",
                format!(
                    "All mailboxes together have {}, allowed: {}.",
                    storage_words(row.booked),
                    storage_words(row.most_booked.unwrap_or_default())
                ),
            ),
            (
                row.domains > row.most_domains,
                "domains",
                "This customer has more domains than this plan allows. Delete some first.",
                format!(
                    "Domains in use: {}, allowed: {}.",
                    row.domains, row.most_domains
                ),
            ),
            (
                row.forwarders > row.most_forwarders,
                "forwarders",
                "A domain has more forwarding addresses than this plan allows. Delete some first.",
                format!(
                    "Forwarding addresses of one domain: {}, allowed: {} for each.",
                    row.forwarders, row.most_forwarders
                ),
            ),
            (
                row.aliases > row.most_aliases,
                "aliases",
                "A mailbox has more aliases than this plan allows. Remove some first.",
                format!(
                    "Aliases of one mailbox: {}, allowed: {} for each.",
                    row.aliases, row.most_aliases
                ),
            ),
        ];
        let mut refusal: Option<Refusal> = None;
        for (_, limit, advice, sentence) in checks.into_iter().filter(|(wrong, ..)| *wrong) {
            let all = refusal
                .take()
                .unwrap_or_else(|| Refusal::new(RefusalKind::DoesNotFit, advice));
            refusal = Some(all.field(limit, sentence));
        }
        found.extend(refusal.map(|refusal| (row.customer, refusal)));
    }
    Ok(found)
}
