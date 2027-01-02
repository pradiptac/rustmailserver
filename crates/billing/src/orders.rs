//! What signed-in users do with subscriptions.
//!
//! Permission, scope and input are checked with the rights of the user. Then the
//! same transaction goes on in the system scope, where all sellers above are
//! charged. From there on every query names the scope itself, and errors about
//! levels above the user go through [`Caller::explain`].

use resellermail_audit::{Action, Event};
use resellermail_core::{Client, CustomerId, Page, PageRequest, Refusal, UserId};
use resellermail_rbac::{
    Identity, Permission, ScopeFilter, ScopedTx, SystemTx, Tenant, TenantKind,
};
use resellermail_tenants::{resolve_customer, resolve_reseller};
use serde::Serialize;
use sqlx::PgConnection;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{
    Billing, BillingError, NOT_FOR_SALE,
    charge::{Buyer, ChargeKind, Charged, Line, chain, charge},
    money::{Tax, sum},
    period::{Interval, Period, today},
    plans::{Contents, own_link},
    quote::{Wanted, is_more, lines, owed, owed_as},
    requests::{ForSubscription, Purpose, ask, withdraw},
    subscriptions::{
        Numbers, Open, Status, apply_change, begin_period, detail, end, lock_open, misfit,
    },
};

/// When something that was ordered begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Effect {
    Now,
    /// Once it is paid online.
    Payment,
    /// With the next period, if the use fits by then.
    Renewal,
}

impl Effect {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Now => "now",
            Self::Payment => "payment",
            Self::Renewal => "renewal",
        }
    }
}

/// What an order or a change costs you: a reseller what its own seller takes, a
/// direct customer the whole price, and the platform what it gets.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Quote {
    /// To be paid now, with tax. Repeat it when you order.
    pub amount_minor: i64,
    pub net_minor: i64,
    pub tax_rate_bp: i32,
    pub cgst_minor: i64,
    pub sgst_minor: i64,
    pub igst_minor: i64,
    pub effect: Effect,
    /// What is paid now covers these days; the last is not included.
    pub period_start: Date,
    pub period_end: Date,
    /// Contained in the amount: days that were used after the last period.
    pub owed_days: i64,
    /// Of a whole period at the prices of today, with tax. Absent if it could not
    /// be renewed.
    pub renewal_minor: Option<i64>,
    /// Why this is not possible as long as the customer uses so much.
    pub too_much: Option<String>,
}

/// A price without tax.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = SubscriptionPrice)]
pub struct Sold {
    pub base_minor: i64,
    pub extra_mailbox_minor: Option<i64>,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct SubscriptionPlan {
    pub id: Uuid,
    /// As your seller calls it.
    pub name: String,
    #[serde(flatten)]
    pub contents: Contents,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct NextPeriod {
    pub plan: Uuid,
    pub plan_name: String,
    pub interval: Interval,
    pub extra_mailboxes: i32,
}

/// Something to pay online.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct OpenPayment {
    pub id: Uuid,
    pub amount_minor: i64,
    /// Absent for a few seconds, until the payment provider has answered.
    pub url: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Subscription {
    pub id: Uuid,
    pub customer: Uuid,
    pub customer_name: String,
    pub plan: SubscriptionPlan,
    pub interval: Interval,
    pub extra_mailboxes: i32,
    pub status: Status,
    /// The last day is not included.
    pub period_start: Option<Date>,
    pub period_end: Option<Date>,
    /// Waits for the next period.
    pub next: Option<NextPeriod>,
    pub cancel_at_period_end: bool,
    /// What you pay for a period, or for the platform what it gets.
    pub price: Option<Sold>,
    /// What the reseller of the customer asks for. Only shown.
    pub sale_price: Option<Sold>,
    pub payment: Option<OpenPayment>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub ended_at: Option<OffsetDateTime>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SubscriptionFilter {
    pub customer: Option<Uuid>,
    /// Its customers and those of all resellers below it.
    pub reseller: Option<Uuid>,
    pub status: Option<Status>,
}

const PRICE_CHANGED: BillingError =
    BillingError::Conflict("The amount has changed. Look at the preview again.");
const KEY_USED: BillingError =
    BillingError::Conflict("This Idempotency-Key was already used for another request.");
/// About something above the user. No more than that.
const UNAVAILABLE: BillingError =
    BillingError::Conflict("Your provider cannot provide this at the moment. Please contact them.");

struct Row {
    id: Uuid,
    customer_id: Uuid,
    customer_name: String,
    plan_id: Uuid,
    plan_name: String,
    mailboxes: i32,
    storage_bytes: i64,
    domains: i32,
    forwarders: i32,
    aliases: i32,
    api_access: bool,
    shared_mailboxes: i32,
    interval: String,
    extra_mailboxes: i32,
    status: String,
    period_start: Option<Date>,
    period_end: Option<Date>,
    next_plan_id: Option<Uuid>,
    next_plan_name: Option<String>,
    next_interval: Option<String>,
    next_extra_mailboxes: Option<i32>,
    cancel_at_period_end: bool,
    base_minor: Option<i64>,
    extra_mailbox_minor: Option<i64>,
    sale_base_minor: Option<i64>,
    sale_extra_mailbox_minor: Option<i64>,
    request_id: Option<Uuid>,
    amount_minor: Option<i64>,
    url: Option<String>,
    expires_at: Option<OffsetDateTime>,
    created_at: OffsetDateTime,
    ended_at: Option<OffsetDateTime>,
}

impl TryFrom<Row> for Subscription {
    type Error = BillingError;
    fn try_from(row: Row) -> Result<Self, BillingError> {
        let next = match (
            row.next_plan_id,
            row.next_plan_name,
            row.next_interval,
            row.next_extra_mailboxes,
        ) {
            (Some(plan), Some(plan_name), Some(interval), Some(extra_mailboxes)) => {
                Some(NextPeriod {
                    plan,
                    plan_name,
                    interval: Interval::parse(&interval)?,
                    extra_mailboxes,
                })
            }
            _ => None,
        };
        let payment = match (row.request_id, row.amount_minor, row.expires_at) {
            (Some(id), Some(amount_minor), Some(expires_at)) => Some(OpenPayment {
                id,
                amount_minor,
                url: row.url,
                expires_at,
            }),
            _ => None,
        };
        Ok(Self {
            id: row.id,
            customer: row.customer_id,
            customer_name: row.customer_name,
            plan: SubscriptionPlan {
                id: row.plan_id,
                name: row.plan_name,
                contents: Contents {
                    mailboxes: row.mailboxes,
                    storage_bytes: row.storage_bytes,
                    domains: row.domains,
                    forwarders: row.forwarders,
                    aliases: row.aliases,
                    api_access: row.api_access,
                    shared_mailboxes: row.shared_mailboxes,
                },
            },
            interval: Interval::parse(&row.interval)?,
            extra_mailboxes: row.extra_mailboxes,
            status: Status::parse(&row.status)?,
            period_start: row.period_start,
            period_end: row.period_end,
            next,
            cancel_at_period_end: row.cancel_at_period_end,
            price: row.base_minor.map(|base_minor| Sold {
                base_minor,
                extra_mailbox_minor: row.extra_mailbox_minor,
            }),
            sale_price: row.sale_base_minor.map(|base_minor| Sold {
                base_minor,
                extra_mailbox_minor: row.sale_extra_mailbox_minor,
            }),
            payment,
            created_at: row.created_at,
            ended_at: row.ended_at,
        })
    }
}

/// Names the scope itself, so it is safe in the system scope as well.
async fn select(
    conn: &mut PgConnection,
    scope: ScopeFilter,
    id: Option<Uuid>,
    filter: SubscriptionFilter,
    page: PageRequest,
) -> Result<Vec<Row>, sqlx::Error> {
    let link = own_link(conn, scope).await?;
    sqlx::query_as!(
        Row,
        r#"
        WITH customers AS MATERIALIZED (
            SELECT c.id FROM customer.customers c
            WHERE c.id = $3 OR c.reseller_id IN (
                SELECT descendant_id FROM reseller.reseller_hierarchy WHERE ancestor_id = $2)
        ), names AS (
            -- How the seller of the caller calls each plan.
            SELECT DISTINCT ON (n.plan_id) n.plan_id, n.plan_name
            FROM billing.prices n
            WHERE NOT $1 AND n.seller_id IS NOT DISTINCT FROM $4
              AND (n.buyer_reseller_id IS NULL OR n.buyer_reseller_id = $2)
              AND (n.buyer_customer_id IS NULL OR n.buyer_customer_id = $3)
            ORDER BY n.plan_id, n.ended_at IS NULL DESC,
                     num_nonnulls(n.buyer_reseller_id, n.buyer_customer_id) DESC, n.id DESC
        )
        SELECT s.id AS "id!", s.customer_id AS "customer_id!",
               c.name AS "customer_name!", s.plan_id AS "plan_id!",
               coalesce(n.plan_name, p.name) AS "plan_name!", p.mailboxes AS "mailboxes!",
               p.storage_bytes AS "storage_bytes!", p.domains AS "domains!",
               p.forwarders AS "forwarders!", p.aliases AS "aliases!",
               p.api_access AS "api_access!", p.shared_mailboxes AS "shared_mailboxes!", s.interval AS "interval!",
               s.extra_mailboxes AS "extra_mailboxes!", s.status AS "status!", s.period_start,
               s.period_end, s.next_plan_id, coalesce(m.plan_name, q.name) AS next_plan_name,
               s.next_interval, s.next_extra_mailboxes,
               s.cancel_at_period_end AS "cancel_at_period_end!",
               o.base_minor AS "base_minor?", o.extra_mailbox_minor AS "extra_mailbox_minor?",
               -- Between a reseller and its customer. The master is not told.
               CASE WHEN $1 OR c.id = $3 OR c.reseller_id = $2 THEN s.sale_base_minor END
                   AS sale_base_minor,
               CASE WHEN $1 OR c.id = $3 OR c.reseller_id = $2 THEN s.sale_extra_mailbox_minor END
                   AS sale_extra_mailbox_minor,
               r.id AS "request_id?", r.amount_minor AS "amount_minor?", r.url,
               r.expires_at AS "expires_at?", s.created_at AS "created_at!", s.ended_at
        FROM billing.subscriptions s
        JOIN customer.customers c ON c.id = s.customer_id
        JOIN billing.plans p ON p.id = s.plan_id
        LEFT JOIN billing.plans q ON q.id = s.next_plan_id
        LEFT JOIN names n ON n.plan_id = s.plan_id
        LEFT JOIN names m ON m.plan_id = s.next_plan_id
        LEFT JOIN billing.subscription_prices o ON o.subscription_id = s.id
            AND (($1 AND o.seller_id IS NULL) OR o.buyer_reseller_id = $2
                 OR o.buyer_customer_id = $3)
        LEFT JOIN billing.payment_requests r ON r.subscription_id = s.id
            AND r.status IN ('creating', 'open') AND ($1 OR r.buyer_customer_id = $3)
        WHERE ($1 OR s.customer_id IN (SELECT id FROM customers))
          AND ($5::uuid IS NULL OR s.id = $5)
          AND ($6::uuid IS NULL OR s.customer_id = $6)
          AND ($7::text IS NULL OR s.status = $7)
          AND ($8::uuid IS NULL OR s.id < $8)
          AND ($10::uuid IS NULL OR c.reseller_id IN (
              SELECT descendant_id FROM reseller.reseller_hierarchy WHERE ancestor_id = $10))
        ORDER BY s.id DESC LIMIT $9
        "#,
        scope.all,
        scope.reseller,
        scope.customer,
        link.and_then(|link| link.seller),
        id,
        filter.customer,
        filter.status.map(Status::as_str),
        page.before,
        page.limit + 1,
        filter.reseller,
    )
    .fetch_all(conn)
    .await
}

async fn find(
    conn: &mut PgConnection,
    scope: ScopeFilter,
    id: Uuid,
) -> Result<Subscription, BillingError> {
    let page = PageRequest {
        limit: 1,
        before: None,
    };
    select(conn, scope, Some(id), SubscriptionFilter::default(), page)
        .await?
        .pop()
        .ok_or(BillingError::NotFound)?
        .try_into()
}

fn valid(wanted: &Wanted) -> Result<(), BillingError> {
    if (0..=10_000).contains(&wanted.extra_mailboxes) {
        return Ok(());
    }
    Err(BillingError::Invalid {
        field: "extra_mailboxes",
        message: "Enter between 0 and 10000.",
    })
}

fn valid_key(key: &str) -> Result<(), BillingError> {
    if (1..=100).contains(&key.len()) {
        return Ok(());
    }
    Err(BillingError::Invalid {
        field: "Idempotency-Key",
        message: "Use between 1 and 100 characters.",
    })
}

/// Who asks, for which customer. The customer is locked.
struct Caller {
    user: UserId,
    scope: ScopeFilter,
    customer: Uuid,
    /// Directly under the platform, so it pays online.
    direct: bool,
    /// Buyers that the caller may hear about, from the bottom up. The last one is
    /// the caller itself, or for the platform whoever pays it.
    known: Vec<Buyer>,
    /// There are sellers above, whom the caller does not know.
    more_above: bool,
}

impl Caller {
    async fn new(
        actor: &Identity,
        mut tx: ScopedTx,
        customer: Uuid,
    ) -> Result<(Self, SystemTx), BillingError> {
        sqlx::query!(
            "SELECT id FROM customer.customers WHERE id = $1 FOR NO KEY UPDATE",
            customer
        )
        .fetch_optional(tx.conn())
        .await?;
        let customer = resolve_customer(&mut tx, customer).await?.as_uuid();
        let scope = tx.scope().filter();
        let mut tx = tx.into_system().await?;
        let mut known: Vec<Buyer> = chain(tx.conn(), customer)
            .await?
            .into_iter()
            .map(|link| link.buyer)
            .collect();
        let direct = known == [Buyer::Customer(customer)];
        if actor.tenant.kind() == TenantKind::Customer && !direct {
            // Ordering would spend the money of the reseller.
            return Err(BillingError::Forbidden(
                "Your provider manages your subscription. Please contact them.",
            ));
        }
        let all = known.len();
        if let Some(own) = scope.reseller {
            let own = known.iter().position(|b| *b == Buyer::Reseller(own));
            known.truncate(own.ok_or(BillingError::Data("chain of a customer"))? + 1);
        }
        let caller = Self {
            user: actor.user_id,
            scope,
            customer,
            direct,
            more_above: known.len() < all,
            known,
        };
        Ok((caller, tx))
    }

    fn is_own(&self, buyer: Buyer) -> bool {
        !self.scope.all && self.known.last() == Some(&buyer)
    }

    /// What went wrong while the chain was calculated, in words for the caller.
    fn explain(&self, error: BillingError) -> BillingError {
        match error {
            BillingError::NoPrice(buyer) if self.known.contains(&buyer) => NOT_FOR_SALE,
            BillingError::NoProfile(buyer) if self.is_own(buyer) => BillingError::Conflict(
                "Your billing address is missing. Enter it first; its state decides about the tax.",
            ),
            BillingError::NoProfile(buyer) if self.known.contains(&buyer) => {
                BillingError::Conflict(
                    "The billing address of the buyer is missing. Enter it first.",
                )
            }
            BillingError::NoPrice(_) | BillingError::NoProfile(_) => UNAVAILABLE,
            // Taxes and amounts of a level above.
            BillingError::Conflict(_) if self.more_above => UNAVAILABLE,
            other => other,
        }
    }

    fn too_low(&self, reseller: Uuid) -> BillingError {
        let buyer = Buyer::Reseller(reseller);
        if self.is_own(buyer) {
            BillingError::Conflict("Your balance is too low. Top it up first.")
        } else if self.known.contains(&buyer) {
            BillingError::Conflict(
                "The balance of a reseller above this customer is too low. It has to be topped up \
                 first.",
            )
        } else {
            UNAVAILABLE
        }
    }

    /// The lines that the caller itself pays.
    fn own_lines<'a>(&self, lines: &'a [Line]) -> impl Iterator<Item = &'a Line> {
        let own = self.known.last().copied();
        lines.iter().filter(move |line| Some(line.buyer) == own)
    }

    fn amount(&self, lines: &[Line]) -> Result<i64, BillingError> {
        let totals: Vec<i64> = self
            .own_lines(lines)
            .map(Line::total)
            .collect::<Result<_, _>>()?;
        sum(totals)
    }

    async fn record(
        &self,
        conn: &mut PgConnection,
        action: Action,
        subscription: Uuid,
        wanted: &Wanted,
        effect: &str,
        client: &Client,
    ) -> Result<(), sqlx::Error> {
        let mut detail = detail(wanted);
        detail["effect"] = effect.into();
        let event = Event {
            action,
            actor: Some(self.user),
            resource: ("subscription", subscription),
            tenant: Tenant::Customer(CustomerId::from_uuid(self.customer)),
            client: Some(client),
            detail,
        };
        resellermail_audit::record(conn, event).await
    }
}

/// Everything that an order or a change comes down to.
struct Outcome {
    effect: Effect,
    /// Empty if there is nothing to charge.
    lines: Vec<Line>,
    period: Period,
    owed_days: i64,
    too_much: Option<Refusal>,
}

/// Makes a charge belong to one request: the same key with another content is
/// noticed, and the same request is charged once.
async fn reference(
    conn: &mut PgConnection,
    kind: ChargeKind,
    key: &str,
    wanted: &Wanted,
) -> Result<String, sqlx::Error> {
    let hash = sqlx::query_scalar!(r#"SELECT md5($1) AS "hash!""#, key)
        .fetch_one(conn)
        .await?;
    Ok(format!(
        "{}:{hash}:{}:{}:{}",
        kind.as_str(),
        wanted.plan.simple(),
        wanted.interval.as_str(),
        wanted.extra_mailboxes
    ))
}

/// The subscription that this very request already ordered or changed.
async fn repeated(
    conn: &mut PgConnection,
    customer: Uuid,
    kind: ChargeKind,
    key: &str,
    wanted: &Wanted,
) -> Result<Option<Uuid>, BillingError> {
    let reference = reference(conn, kind, key, wanted).await?;
    let charged = sqlx::query!(
        "SELECT c.subscription_id, c.reference
         FROM billing.subscriptions s JOIN billing.charges c ON c.subscription_id = s.id
         WHERE s.customer_id = $1 AND c.kind IN ('start', 'change')
           AND split_part(c.reference, ':', 2) = md5($2) LIMIT 1",
        customer,
        key
    )
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(charged) = charged {
        return if charged.reference == reference {
            Ok(Some(charged.subscription_id))
        } else {
            Err(KEY_USED)
        };
    }
    let asked = sqlx::query!(
        "SELECT purpose, subscription_id, plan_id, interval, extra_mailboxes
         FROM billing.payment_requests WHERE buyer_customer_id = $1 AND request_key = $2",
        customer,
        key
    )
    .fetch_optional(conn)
    .await?;
    let Some(asked) = asked else { return Ok(None) };
    let same = asked.purpose == kind.as_str()
        && asked.plan_id == Some(wanted.plan)
        && asked.interval.as_deref() == Some(wanted.interval.as_str())
        && asked.extra_mailboxes == Some(wanted.extra_mailboxes);
    if same {
        Ok(asked.subscription_id)
    } else {
        Err(KEY_USED)
    }
}

async fn is_offered(conn: &mut PgConnection, plan: Uuid) -> Result<(), BillingError> {
    sqlx::query!(
        "SELECT id FROM billing.plans WHERE id = $1 AND status = 'active'",
        plan
    )
    .fetch_optional(conn)
    .await?
    .map(|_| ())
    .ok_or(NOT_FOR_SALE)
}

impl Caller {
    /// Calculates a first period from today, also after a block.
    async fn order(
        &self,
        conn: &mut PgConnection,
        open: Option<&Open>,
        wanted: &Wanted,
        reference: &str,
    ) -> Result<Outcome, BillingError> {
        let active = sqlx::query_scalar!(
            r#"SELECT identity.tenant_active(NULL, $1) AS "active!""#,
            self.customer
        )
        .fetch_one(&mut *conn)
        .await?;
        if !active {
            return Err(BillingError::Conflict(
                "This customer is suspended or closed.",
            ));
        }
        if open.is_some_and(|open| matches!(open.status, Status::Active | Status::Grace)) {
            return Err(BillingError::Conflict(
                "This customer already has a subscription. Change it instead.",
            ));
        }
        is_offered(conn, wanted.plan).await?;
        let numbers = Numbers::Extra(wanted.extra_mailboxes);
        let too_much = misfit(conn, self.customer, wanted.plan, numbers).await?;
        let period = Period::from(today(conn).await?, wanted.interval)?;
        let kind = ChargeKind::Start;
        // No price of a running period applies to a start.
        let id = open.map_or_else(Uuid::nil, |open| open.id);
        let mut all = owed(conn, self.customer).await;
        // Nobody sells the old plan any more. The days are still owed.
        if matches!(all, Err(BillingError::NoPrice(_))) {
            all = owed_as(conn, self.customer, Some(wanted)).await;
        }
        let mut all = all.map_err(|error| self.explain(error))?;
        let owed_days = all
            .first()
            .map_or(0, |line| (line.period_end - line.period_start).whole_days());
        let start = lines(
            conn,
            self.customer,
            id,
            wanted,
            &period,
            kind,
            reference,
            None,
        )
        .await
        .map_err(|error| self.explain(error))?;
        all.extend(start);
        Ok(Outcome {
            effect: self.effect(&all)?,
            lines: all,
            period,
            owed_days,
            too_much,
        })
    }

    fn effect(&self, lines: &[Line]) -> Result<Effect, BillingError> {
        Ok(if self.direct && self.amount(lines)? > 0 {
            Effect::Payment
        } else {
            Effect::Now
        })
    }

    async fn change(
        &self,
        conn: &mut PgConnection,
        open: &Open,
        wanted: &Wanted,
        reference: &str,
    ) -> Result<Outcome, BillingError> {
        let period = match (open.status, open.period) {
            (Status::Active | Status::Grace, Some(period)) => period,
            (Status::Blocked, _) => {
                return Err(BillingError::Conflict(
                    "This subscription is blocked because it was not paid. Order again to go on.",
                ));
            }
            _ => {
                return Err(BillingError::Conflict(
                    "This subscription waits for its first payment. Pay it, or order again.",
                ));
            }
        };
        let today = today(conn).await?;
        if open.is == *wanted {
            return Ok(Outcome {
                effect: Effect::Now,
                lines: Vec::new(),
                period,
                owed_days: 0,
                too_much: None,
            });
        }
        // A cheaper plan would also make the days cheaper that were used already.
        let Some(running) = open.running(today) else {
            return Err(BillingError::Conflict(
                "This subscription is not paid. Pay it before you change it, or cancel it and \
                 order again.",
            ));
        };
        if open.is.plan != wanted.plan {
            is_offered(conn, wanted.plan).await?;
        }
        let more = is_more(conn, self.customer, open.id, wanted)
            .await
            .map_err(|error| self.explain(error))?;
        if more {
            let rest = Period {
                start: today,
                ..running
            };
            let share = Some((running.days_left(today), running.days()));
            let kind = ChargeKind::Change;
            let all = lines(
                conn,
                self.customer,
                open.id,
                wanted,
                &rest,
                kind,
                reference,
                share,
            )
            .await
            .map_err(|error| self.explain(error))?;
            return Ok(Outcome {
                effect: self.effect(&all)?,
                lines: all,
                period: rest,
                owed_days: 0,
                too_much: None,
            });
        }
        if open.cancelled {
            return Err(BillingError::Conflict(
                "This subscription ends with its period. Take the cancellation back first.",
            ));
        }
        // Everybody has to sell it, or it could never begin.
        self.renewal(conn, open.id, wanted)
            .await
            .map_err(|error| self.explain(error))?;
        Ok(Outcome {
            effect: Effect::Renewal,
            lines: Vec::new(),
            period: Period::after(period.end, period.anchor, wanted.interval)?,
            owed_days: 0,
            too_much: misfit(
                conn,
                self.customer,
                wanted.plan,
                Numbers::Extra(wanted.extra_mailboxes),
            )
            .await?,
        })
    }

    /// What the caller would pay for a whole period today.
    async fn renewal(
        &self,
        conn: &mut PgConnection,
        subscription: Uuid,
        wanted: &Wanted,
    ) -> Result<i64, BillingError> {
        let period = Period::from(today(conn).await?, wanted.interval)?;
        let kind = ChargeKind::Renewal;
        let customer = self.customer;
        let lines = lines(
            conn,
            customer,
            subscription,
            wanted,
            &period,
            kind,
            "preview",
            None,
        )
        .await?;
        self.amount(&lines)
    }

    async fn quote(
        &self,
        conn: &mut PgConnection,
        subscription: Uuid,
        wanted: &Wanted,
        outcome: &Outcome,
    ) -> Result<Quote, BillingError> {
        let own: Vec<&Line> = self.own_lines(&outcome.lines).collect();
        let add = |part: fn(&Line) -> i64| sum(own.iter().map(|line| part(line)));
        let renewal_minor = match self.renewal(conn, subscription, wanted).await {
            Ok(amount) => Some(amount),
            Err(BillingError::NoPrice(_)) => None,
            Err(error) => return Err(self.explain(error)),
        };
        Ok(Quote {
            amount_minor: self.amount(&outcome.lines)?,
            net_minor: add(|line| line.net)?,
            tax_rate_bp: own.last().map_or(Tax::default(), |line| line.tax).rate_bp,
            cgst_minor: add(|line| line.tax.cgst)?,
            sgst_minor: add(|line| line.tax.sgst)?,
            igst_minor: add(|line| line.tax.igst)?,
            effect: outcome.effect,
            period_start: outcome.period.start,
            period_end: outcome.period.end,
            owed_days: outcome.owed_days,
            renewal_minor,
            too_much: outcome.too_much.as_ref().map(|r| r.message.clone()),
        })
    }

    /// Asks a direct customer for the money. Nothing happens before it is there.
    #[allow(clippy::too_many_arguments)]
    async fn ask(
        &self,
        conn: &mut PgConnection,
        subscription: Uuid,
        version: i64,
        purpose: Purpose,
        wanted: &Wanted,
        outcome: &Outcome,
        key: &str,
    ) -> Result<(), BillingError> {
        let amount = self.amount(&outcome.lines)?;
        if amount < 100 {
            return Err(BillingError::Conflict(
                "Less than one rupee cannot be paid online. Try again after the next renewal.",
            ));
        }
        if amount > 100_000_000_000 {
            return Err(BillingError::Conflict("This amount is too large."));
        }
        // A change is only offered for the running period. Payment links live for
        // at least a quarter of an hour.
        let expires_at = sqlx::query_scalar!(
            r#"SELECT CASE WHEN $1 THEN greatest(now() + interval '30 minutes', least(
                              now() + interval '3 days',
                              $2::date::timestamp AT TIME ZONE 'Asia/Kolkata'))
                           ELSE now() + interval '7 days' END AS "at!""#,
            purpose == Purpose::Change,
            outcome.period.end
        )
        .fetch_one(&mut *conn)
        .await?;
        let description = outcome
            .lines
            .last()
            .map_or("Subscription", |line| line.description.as_str());
        let request = ForSubscription {
            customer: self.customer,
            subscription,
            version,
            purpose,
            plan: wanted.plan,
            interval: wanted.interval,
            extra_mailboxes: wanted.extra_mailboxes,
            lines: &outcome.lines,
            description,
            expires_at,
            key: Some(key),
            actor: Some(self.user),
        };
        ask(conn, &request).await?;
        Ok(())
    }

    async fn charge(
        &self,
        conn: &mut PgConnection,
        subscription: Uuid,
        lines: &[Line],
    ) -> Result<(), BillingError> {
        match charge(conn, subscription, lines, Some(self.user)).await? {
            Charged::Done => Ok(()),
            Charged::Insufficient(reseller) => Err(self.too_low(reseller)),
        }
    }
}

/// Finds a subscription in the scope of the user and locks it with its customer.
async fn target(
    actor: &Identity,
    mut tx: ScopedTx,
    id: Uuid,
) -> Result<(Caller, SystemTx, Option<Open>), BillingError> {
    let scope = tx.scope().filter();
    let customer = find(tx.conn(), scope, id).await?.customer;
    let (caller, mut tx) = Caller::new(actor, tx, customer).await?;
    let open = lock_open(tx.conn(), customer)
        .await?
        .filter(|open| open.id == id);
    Ok((caller, tx, open))
}

const ENDED: BillingError =
    BillingError::Conflict("This subscription has ended. Order a new one instead.");

/// Needs the lock of the customer.
async fn has_given_plan(conn: &mut PgConnection, customer: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM billing.given_plans WHERE customer_id = $1) AS "has!""#,
        customer
    )
    .fetch_one(conn)
    .await
}

impl Billing {
    pub async fn subscriptions(
        &self,
        actor: &Identity,
        filter: SubscriptionFilter,
        page: PageRequest,
    ) -> Result<Page<Subscription>, BillingError> {
        let mut tx = self.begin(actor, Permission::BillingRead).await?;
        if let Some(customer) = filter.customer {
            resolve_customer(&mut tx, customer).await?;
        }
        if let Some(reseller) = filter.reseller {
            resolve_reseller(&mut tx, reseller).await?;
        }
        let scope = tx.scope().filter();
        let rows = select(tx.conn(), scope, None, filter, page).await?;
        tx.commit().await?;
        let page = Page::from_rows(rows, page.limit, |row| row.id);
        Ok(Page {
            items: page
                .items
                .into_iter()
                .map(Subscription::try_from)
                .collect::<Result<_, _>>()?,
            next: page.next,
        })
    }

    pub async fn subscription(
        &self,
        actor: &Identity,
        id: Uuid,
    ) -> Result<Subscription, BillingError> {
        let mut tx = self.begin(actor, Permission::BillingRead).await?;
        let scope = tx.scope().filter();
        let subscription = find(tx.conn(), scope, id).await?;
        tx.commit().await?;
        Ok(subscription)
    }

    async fn for_order(
        &self,
        actor: &Identity,
        customer: Option<Uuid>,
        wanted: &Wanted,
    ) -> Result<(Caller, SystemTx), BillingError> {
        let tx = self.begin_sale(actor, Permission::BillingManage).await?;
        valid(wanted)?;
        let customer = customer
            .or(actor.tenant.customer_id())
            .ok_or(BillingError::Invalid {
                field: "customer",
                message: "Say which customer the subscription is for.",
            })?;
        let (caller, mut tx) = Caller::new(actor, tx, customer).await?;
        // Only while the switch is off again. It would pay for what does not count.
        if has_given_plan(tx.conn(), caller.customer).await? {
            return Err(BillingError::Conflict(
                "This customer has a plan from another portal. It has to end first.",
            ));
        }
        Ok((caller, tx))
    }

    /// The exact amount of an order. Changes nothing.
    pub async fn preview_order(
        &self,
        actor: &Identity,
        customer: Option<Uuid>,
        wanted: &Wanted,
    ) -> Result<Quote, BillingError> {
        let (caller, mut tx) = self.for_order(actor, customer, wanted).await?;
        let conn = tx.conn();
        let open = lock_open(conn, caller.customer).await?;
        let outcome = caller.order(conn, open.as_ref(), wanted, "preview").await?;
        let id = open.map_or_else(Uuid::nil, |open| open.id);
        caller.quote(conn, id, wanted, &outcome).await
    }

    /// Starts a subscription, also again after a block. `amount` is the one of
    /// the preview.
    pub async fn order(
        &self,
        actor: &Identity,
        customer: Option<Uuid>,
        wanted: &Wanted,
        amount: i64,
        key: &str,
        client: &Client,
    ) -> Result<Subscription, BillingError> {
        valid_key(key)?;
        let (caller, mut tx) = self.for_order(actor, customer, wanted).await?;
        let (kind, customer) = (ChargeKind::Start, caller.customer);
        if let Some(id) = repeated(tx.conn(), customer, kind, key, wanted).await? {
            return find(tx.conn(), caller.scope, id).await;
        }
        let open = lock_open(tx.conn(), customer).await?;
        let reference = reference(tx.conn(), kind, key, wanted).await?;
        let outcome = caller
            .order(tx.conn(), open.as_ref(), wanted, &reference)
            .await?;
        if let Some(refusal) = outcome.too_much {
            return Err(refusal.into());
        }
        if caller.amount(&outcome.lines)? != amount {
            return Err(PRICE_CHANGED);
        }
        let id = open.map_or_else(Uuid::now_v7, |open| open.id);
        if open.is_none() {
            sqlx::query!(
                "INSERT INTO billing.subscriptions (id, customer_id, plan_id, interval,
                     extra_mailboxes, status, request_key)
                 VALUES ($1, $2, $3, $4, $5, 'pending', $6)",
                id,
                customer,
                wanted.plan,
                wanted.interval.as_str(),
                wanted.extra_mailboxes,
                key
            )
            .execute(tx.conn())
            .await?;
        }
        let action = if outcome.effect == Effect::Payment {
            // Whoever is blocked keeps the old plan until the money is there. An
            // earlier order that nobody paid is replaced.
            let version = sqlx::query_scalar!(
                "UPDATE billing.subscriptions
                 SET version = version + 1, next_run_at = now(),
                     plan_id = CASE status WHEN 'pending' THEN $2 ELSE plan_id END,
                     interval = CASE status WHEN 'pending' THEN $3 ELSE interval END,
                     extra_mailboxes = CASE status WHEN 'pending' THEN $4 ELSE extra_mailboxes END
                 WHERE id = $1 RETURNING version",
                id,
                wanted.plan,
                wanted.interval.as_str(),
                wanted.extra_mailboxes
            )
            .fetch_one(tx.conn())
            .await?;
            self.require_online()?;
            let purpose = Purpose::Start;
            caller
                .ask(tx.conn(), id, version, purpose, wanted, &outcome, key)
                .await?;
            Action::SubscriptionOrdered
        } else {
            caller.charge(tx.conn(), id, &outcome.lines).await?;
            begin_period(tx.conn(), id, wanted, &outcome.period).await?;
            Action::SubscriptionStarted
        };
        caller
            .record(
                tx.conn(),
                action,
                id,
                wanted,
                outcome.effect.as_str(),
                client,
            )
            .await?;
        let subscription = find(tx.conn(), caller.scope, id).await?;
        tx.commit().await?;
        Ok(subscription)
    }

    /// The exact amount of a change, and when it begins. Changes nothing.
    pub async fn preview_change(
        &self,
        actor: &Identity,
        id: Uuid,
        wanted: &Wanted,
    ) -> Result<Quote, BillingError> {
        let tx = self.begin_sale(actor, Permission::BillingManage).await?;
        valid(wanted)?;
        let (caller, mut tx, open) = target(actor, tx, id).await?;
        let open = open.ok_or(ENDED)?;
        let outcome = caller.change(tx.conn(), &open, wanted, "preview").await?;
        caller.quote(tx.conn(), id, wanted, &outcome).await
    }

    /// More begins at once, for whoever pays online once it is paid. Everything
    /// else waits for the next period. What the subscription is already takes a
    /// waiting change back.
    pub async fn change_subscription(
        &self,
        actor: &Identity,
        id: Uuid,
        wanted: &Wanted,
        amount: i64,
        key: &str,
        client: &Client,
    ) -> Result<Subscription, BillingError> {
        let tx = self.begin_sale(actor, Permission::BillingManage).await?;
        valid_key(key)?;
        valid(wanted)?;
        let (caller, mut tx, open) = target(actor, tx, id).await?;
        let kind = ChargeKind::Change;
        if let Some(known) = repeated(tx.conn(), caller.customer, kind, key, wanted).await? {
            return find(tx.conn(), caller.scope, known).await;
        }
        let open = open.ok_or(ENDED)?;
        let reference = reference(tx.conn(), kind, key, wanted).await?;
        let outcome = caller.change(tx.conn(), &open, wanted, &reference).await?;
        if caller.amount(&outcome.lines)? != amount {
            return Err(PRICE_CHANGED);
        }
        match outcome.effect {
            Effect::Payment => {
                self.require_online()?;
                let (purpose, version) = (Purpose::Change, open.version);
                caller
                    .ask(tx.conn(), id, version, purpose, wanted, &outcome, key)
                    .await?;
            }
            Effect::Now if open.is == *wanted => {
                if !open.has_target {
                    return find(tx.conn(), caller.scope, id).await;
                }
                self.set_target(tx.conn(), id, None).await?;
            }
            Effect::Now => {
                caller.charge(tx.conn(), id, &outcome.lines).await?;
                apply_change(tx.conn(), id, caller.customer, wanted).await?;
            }
            Effect::Renewal => self.set_target(tx.conn(), id, Some(wanted)).await?,
        }
        let action = if outcome.effect == Effect::Payment {
            Action::SubscriptionOrdered
        } else {
            Action::SubscriptionChanged
        };
        caller
            .record(
                tx.conn(),
                action,
                id,
                wanted,
                outcome.effect.as_str(),
                client,
            )
            .await?;
        let subscription = find(tx.conn(), caller.scope, id).await?;
        tx.commit().await?;
        Ok(subscription)
    }

    /// What the next period shall be. A payment that was asked for before is for
    /// something else.
    async fn set_target(
        &self,
        conn: &mut PgConnection,
        id: Uuid,
        wanted: Option<&Wanted>,
    ) -> Result<(), BillingError> {
        sqlx::query!(
            "UPDATE billing.subscriptions
             SET next_plan_id = $2, next_interval = $3, next_extra_mailboxes = $4,
                 version = version + 1, next_run_at = now()
             WHERE id = $1",
            id,
            wanted.map(|wanted| wanted.plan),
            wanted.map(|wanted| wanted.interval.as_str()),
            wanted.map(|wanted| wanted.extra_mailboxes)
        )
        .execute(&mut *conn)
        .await?;
        withdraw(conn, id).await
    }

    /// Ends the subscription with its period, or at once if that is over.
    pub async fn cancel(
        &self,
        actor: &Identity,
        id: Uuid,
        client: &Client,
    ) -> Result<Subscription, BillingError> {
        let tx = self.begin_sale(actor, Permission::BillingManage).await?;
        let (caller, mut tx, open) = target(actor, tx, id).await?;
        let open = open.ok_or(ENDED)?;
        if open.cancelled {
            return find(tx.conn(), caller.scope, id).await;
        }
        let today = today(tx.conn()).await?;
        if open.running(today).is_some() {
            self.set_cancelled(tx.conn(), id, true).await?;
        } else {
            end(tx.conn(), id, today).await?;
        }
        let action = Action::SubscriptionCancelled;
        caller
            .record(tx.conn(), action, id, &open.is, "cancelled", client)
            .await?;
        let subscription = find(tx.conn(), caller.scope, id).await?;
        tx.commit().await?;
        Ok(subscription)
    }

    /// Takes a cancellation back, as long as the period runs.
    pub async fn resume(
        &self,
        actor: &Identity,
        id: Uuid,
        client: &Client,
    ) -> Result<Subscription, BillingError> {
        let tx = self.begin_sale(actor, Permission::BillingManage).await?;
        let (caller, mut tx, open) = target(actor, tx, id).await?;
        let open = open.ok_or(ENDED)?;
        if !open.cancelled {
            return find(tx.conn(), caller.scope, id).await;
        }
        let today = today(tx.conn()).await?;
        if open.running(today).is_none() {
            return Err(ENDED);
        }
        self.set_cancelled(tx.conn(), id, false).await?;
        let action = Action::SubscriptionChanged;
        caller
            .record(tx.conn(), action, id, &open.is, "resumed", client)
            .await?;
        let subscription = find(tx.conn(), caller.scope, id).await?;
        tx.commit().await?;
        Ok(subscription)
    }

    async fn set_cancelled(
        &self,
        conn: &mut PgConnection,
        id: Uuid,
        cancelled: bool,
    ) -> Result<(), BillingError> {
        sqlx::query!(
            "UPDATE billing.subscriptions
             SET cancel_at_period_end = $2, version = version + 1, next_run_at = now()
             WHERE id = $1",
            id,
            cancelled
        )
        .execute(&mut *conn)
        .await?;
        withdraw(conn, id).await
    }
}
