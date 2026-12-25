//! What happens to a subscription as time passes: messages before the end of a
//! period, renewal, 7 days without payment, the block, and paying late.
//!
//! Each visit is one transaction and leaves behind when the next one is due.

use resellermail_audit::{Action, Event};
use resellermail_core::CustomerId;
use resellermail_rbac::{Db, Tenant};
use serde_json::json;
use sqlx::{Acquire, PgConnection};
use time::{Date, Duration, format_description::well_known::Iso8601};
use uuid::Uuid;

use crate::{
    BillingError,
    charge::{Buyer, ChargeKind, Charged, Line, Link, chain, charge},
    emails::{Emails, Notice, Problem},
    money::sum,
    period::{GRACE_DAYS, Interval, Period, time_is_sure, today},
    quote::{self, Wanted},
    requests::{self, ForSubscription, Purpose},
    subscriptions::{Open, Status, begin_period, detail, end, lock_open, use_fits},
    summaries,
};

/// From when on a direct customer can pay for the next period.
const PAY_BEFORE_DAYS: i64 = 7;
/// What can be asked for online.
const PAYABLE: std::ops::RangeInclusive<i64> = 100..=100_000_000_000;
const NOT_PAYABLE: BillingError = BillingError::Conflict("This amount cannot be paid online.");
/// A first order that is not paid ends after this time. Its payment link ends
/// after 7 days.
const FORGET_AFTER_DAYS: i32 = 14;
/// Notice of the message before the block, followed by its day.
const LAST_DAY: &str = "last_day:";
/// Notice that a payment link was still open when the block was due, with the day.
const SETTLING: &str = "settling:";
/// Until then the worker for payments has asked the provider.
const SETTLE_SECONDS: f64 = 300.0;
/// How often an unpaid renewal is tried again without a reason.
const RETRY_SECONDS: f64 = 3600.0;

/// Makes unpaid renewals of everything below a reseller due now. Each one runs
/// in a transaction of its own, later. Needs the system scope.
///
/// Call it after the entry in the wallet, in the same transaction. A renewal
/// that is running and therefore skipped here still has to lock the wallet, so
/// it sees the money.
pub async fn wake(conn: &mut PgConnection, reseller: Uuid) -> Result<(), BillingError> {
    sqlx::query!(
        "WITH unpaid AS (
             SELECT s.id FROM billing.subscriptions s
             JOIN customer.customers c ON c.id = s.customer_id
             JOIN reseller.reseller_hierarchy h ON h.descendant_id = c.reseller_id
             WHERE h.ancestor_id = $1 AND s.status IN ('grace', 'blocked')
             FOR UPDATE OF s SKIP LOCKED
         )
         UPDATE billing.subscriptions s SET next_run_at = now()
         FROM unpaid WHERE s.id = unpaid.id",
        reseller
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Why a period could not be paid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unpaid {
    /// The wallet of this reseller is too low.
    Balance(Uuid),
    /// The seller of this buyer has no price.
    Price(Buyer),
    Address(Buyer),
    /// A direct customer has to pay first.
    Payment,
    /// For example missing tax settings of the platform.
    Platform,
}

impl Unpaid {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Balance(_) => "balance",
            Self::Price(_) => "price",
            Self::Address(_) => "address",
            Self::Payment => "payment",
            Self::Platform => "platform",
        }
    }

    /// What does not work because of the data, not because of a fault.
    fn from(error: BillingError) -> Result<Self, BillingError> {
        match error {
            BillingError::NoPrice(buyer) => Ok(Self::Price(buyer)),
            BillingError::NoProfile(buyer) => Ok(Self::Address(buyer)),
            BillingError::Conflict(message) => {
                tracing::error!(message, "a subscription cannot be charged");
                Ok(Self::Platform)
            }
            other => Err(other),
        }
    }
}

/// One visit. Holds the locks of the customer and the subscription.
struct Visit<'a> {
    emails: &'a Emails,
    customer: Uuid,
    name: String,
    open: Open,
    period: Period,
    today: Date,
    /// What was ordered for the next period.
    target: Option<Wanted>,
    /// Messages that were sent about this period.
    notices: Vec<String>,
    chain: Vec<Link>,
    payer: Buyer,
}

/// When to look again: after some time, or when this day begins in India,
/// whatever comes first.
struct Next {
    seconds: Option<f64>,
    day: Date,
    error: Option<&'static str>,
}

pub(crate) async fn step(
    db: &Db,
    emails: &Emails,
    subscription: Uuid,
    customer: Uuid,
) -> Result<(), BillingError> {
    let mut tx = db.begin_system().await?;
    let conn = tx.conn();
    let name = sqlx::query_scalar!(
        "SELECT name FROM customer.customers WHERE id = $1 FOR NO KEY UPDATE",
        customer
    )
    .fetch_one(&mut *conn)
    .await?;
    let open = lock_open(conn, customer).await?;
    let Some((open, period)) = open
        .filter(|open| open.id == subscription)
        .and_then(|open| Some((open, open.period?)))
    else {
        // Ended since it was claimed.
        return Ok(());
    };
    let row = sqlx::query!(
        "SELECT notices, next_plan_id, next_interval, next_extra_mailboxes
         FROM billing.subscriptions WHERE id = $1",
        subscription
    )
    .fetch_one(&mut *conn)
    .await?;
    let target = match (
        row.next_plan_id,
        row.next_interval,
        row.next_extra_mailboxes,
    ) {
        (Some(plan), Some(interval), Some(extra_mailboxes)) => Some(Wanted {
            plan,
            interval: Interval::parse(&interval)?,
            extra_mailboxes,
        }),
        _ => None,
    };
    let chain = chain(conn, customer).await?;
    let payer = chain.first().ok_or(BillingError::Data("chain"))?.buyer;
    let mut visit = Visit {
        emails,
        customer,
        name,
        today: today(conn).await?,
        open,
        period,
        target,
        notices: row.notices,
        chain,
        payer,
    };
    let running = open.running(visit.today).is_some();
    let next = if !time_is_sure(conn).await? {
        if open.status == Status::Active || open.cancelled {
            // It stays due: this is made up for once the clock is right.
            sqlx::query!(
                "UPDATE billing.subscriptions SET leased_until = NULL WHERE id = $1",
                subscription
            )
            .execute(&mut *conn)
            .await?;
            tx.commit().await?;
            return Ok(());
        }
        visit.only_pay(conn).await?
    } else if running {
        Some(visit.before_the_end(conn).await?)
    } else if open.cancelled {
        visit.finish(conn).await?;
        None
    } else {
        visit.renew(conn).await?
    };
    match next {
        Some(next) => {
            sqlx::query!(
                "UPDATE billing.subscriptions
                 SET next_run_at = least(now() + make_interval(secs => $2),
                                         $3::date::timestamp AT TIME ZONE 'Asia/Kolkata'),
                     leased_until = NULL, failures = 0, last_error = $4
                 WHERE id = $1",
                subscription,
                next.seconds,
                next.day,
                next.error
            )
            .execute(&mut *conn)
            .await?;
        }
        // Due at once: after a long downtime the new period may be over as well.
        None => {
            sqlx::query!(
                "UPDATE billing.subscriptions SET leased_until = NULL WHERE id = $1",
                subscription
            )
            .execute(&mut *conn)
            .await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

impl Visit<'_> {
    async fn before_the_end(&mut self, conn: &mut PgConnection) -> Result<Next, BillingError> {
        let end = self.period.end;
        let left = (end - self.today).whole_days();
        // Paying starts the new plan, so another one waits for the end of what is
        // already paid.
        let same = self.target.is_none_or(|target| target == self.open.is);
        // After a downtime only the message that is still right.
        let first = left <= PAY_BEFORE_DAYS && self.once(conn, "ending_7").await?;
        let last = left <= 1 && self.once(conn, "ending_1").await?;
        if first || last {
            let notice = Notice::Ending {
                on: end,
                cancelled: self.open.cancelled,
                change: !same,
                tomorrow: last,
            };
            self.tell(conn, self.payer, &notice).await?;
        }
        let paying = left <= PAY_BEFORE_DAYS && self.is_direct() && !self.open.cancelled && same;
        let mut error = None;
        if paying {
            let (wanted, lines) = match self.offer(conn).await {
                Ok(offer) => offer,
                Err(failure) => {
                    error = Some(Unpaid::from(failure)?.as_str());
                    return Ok(self.next_before_the_end(paying, error));
                }
            };
            if let Err(failure) = self.ask(conn, &wanted, &lines).await {
                error = Some(Unpaid::from(failure)?.as_str());
            }
        }
        Ok(self.next_before_the_end(paying, error))
    }

    fn next_before_the_end(&self, paying: bool, error: Option<&'static str>) -> Next {
        let end = self.period.end;
        let day = [PAY_BEFORE_DAYS, 1]
            .into_iter()
            .map(|days| end - Duration::days(days))
            .find(|day| *day > self.today)
            .unwrap_or(end);
        Next {
            // The request may have expired or been replaced.
            seconds: paying.then_some(RETRY_SECONDS),
            day,
            error,
        }
    }

    /// The period is over and nobody wants another one.
    async fn finish(&mut self, conn: &mut PgConnection) -> Result<(), BillingError> {
        // What was used after the end of a paid period because the worker came
        // late is not the customer's debt.
        let day = match self.open.status {
            Status::Active => self.period.end,
            _ => self.today,
        };
        end(conn, self.open.id, day).await?;
        self.audit(conn, Action::SubscriptionEnded, json!({})).await
    }

    /// It was unpaid before the clock jumped. Money that came meanwhile counts, but time does
    /// not: no message, and no block. `None` if a new period has begun.
    async fn only_pay(&mut self, conn: &mut PgConnection) -> Result<Option<Next>, BillingError> {
        let problem = self.pay(conn, false).await?;
        Ok(problem.map(|problem| Next {
            seconds: Some(RETRY_SECONDS),
            day: self.today + Duration::days(1),
            error: Some(problem.as_str()),
        }))
    }

    /// `None` if a new period has begun.
    async fn renew(&mut self, conn: &mut PgConnection) -> Result<Option<Next>, BillingError> {
        let over = (self.today - self.period.end).whole_days();
        // Nobody is blocked without a message on an earlier day, not even if the
        // worker was down all the time.
        let warned = self.noted_on(LAST_DAY)?;
        let due = self.open.status != Status::Blocked
            && over >= GRACE_DAYS
            && warned.is_some_and(|day| day < self.today);
        let problem = match self.pay(conn, !due).await? {
            None => return Ok(None),
            Some(problem) => problem,
        };
        let next = Next {
            seconds: Some(RETRY_SECONDS),
            day: self.today + Duration::days(1),
            error: Some(problem.as_str()),
        };
        if self.open.status == Status::Blocked {
            return Ok(Some(next));
        }
        if due {
            if self.may_be_paid(conn).await? {
                return Ok(Some(Next {
                    seconds: Some(SETTLE_SECONDS),
                    ..next
                }));
            }
            self.block(conn, problem).await?;
            return Ok(Some(next));
        }
        if self.open.status == Status::Active {
            sqlx::query!(
                "UPDATE billing.subscriptions SET status = 'grace' WHERE id = $1",
                self.open.id
            )
            .execute(&mut *conn)
            .await?;
            self.audit(conn, Action::SubscriptionUnpaid, json!({}))
                .await?;
        }
        let last_day = over >= GRACE_DAYS - 1 && warned.is_none();
        if last_day {
            let notice = format!("{LAST_DAY}{}", self.today);
            self.once(conn, &notice).await?;
        }
        let failed = self.once(conn, "failed").await?;
        let blocked_on = self.block_day();
        if last_day {
            let notice = Notice::LastDay {
                problem: self.problem_for(self.payer, problem),
            };
            self.tell(conn, self.payer, &notice).await?;
        } else if failed {
            let notice = Notice::Failed {
                problem: self.problem_for(self.payer, problem),
                blocked_on,
            };
            self.tell(conn, self.payer, &notice).await?;
        }
        // Whoever can do something about it, if that is somebody above.
        if failed && let Some(other) = self.responsible(problem).filter(|r| *r != self.payer) {
            let notice = Notice::Failed {
                problem: self.problem_for(other, problem),
                blocked_on,
            };
            self.tell(conn, other, &notice).await?;
        }
        Ok(Some(next))
    }

    /// Whether a link for this renewal is still open: perhaps it was paid and
    /// nobody told us. Has the provider asked at once. Only on one day, so that
    /// an outage of the provider does not put the block off for ever.
    async fn may_be_paid(&mut self, conn: &mut PgConnection) -> Result<bool, BillingError> {
        let since = self.noted_on(SETTLING)?;
        if since.is_some_and(|day| day < self.today) {
            return Ok(false);
        }
        let open = sqlx::query!(
            "UPDATE billing.payment_requests SET next_run_at = now()
             WHERE subscription_id = $1 AND subscription_version = $2 AND purpose = 'renewal'
               AND status IN ('creating', 'open')",
            self.open.id,
            self.open.version
        )
        .execute(&mut *conn)
        .await?
        .rows_affected()
            > 0;
        if open && since.is_none() {
            let notice = format!("{SETTLING}{}", self.today);
            self.once(conn, &notice).await?;
        }
        Ok(open)
    }

    /// Day on which the subscription is blocked if nothing is paid.
    fn block_day(&self) -> Date {
        (self.period.end + Duration::days(GRACE_DAYS)).max(self.today + Duration::days(1))
    }

    async fn block(
        &mut self,
        conn: &mut PgConnection,
        problem: Unpaid,
    ) -> Result<(), BillingError> {
        // A new version: from now on a period starts on the day of payment, so
        // a link for the old renewal is worth nothing.
        sqlx::query!(
            "UPDATE billing.subscriptions SET status = 'blocked', version = version + 1
             WHERE id = $1",
            self.open.id
        )
        .execute(&mut *conn)
        .await?;
        // Mail follows by a trigger.
        sqlx::query!(
            "UPDATE customer.customers
             SET billing_blocked_at = coalesce(billing_blocked_at, now()) WHERE id = $1",
            self.customer
        )
        .execute(&mut *conn)
        .await?;
        requests::withdraw(conn, self.open.id).await?;
        self.audit(conn, Action::SubscriptionBlocked, json!({}))
            .await?;
        let notice = Notice::Blocked {
            problem: self.problem_for(self.payer, problem),
        };
        self.tell(conn, self.payer, &notice).await
    }

    /// Charges the next period and starts it, or says why not. A direct customer
    /// is only asked to pay if it `may_ask`.
    async fn pay(
        &mut self,
        conn: &mut PgConnection,
        may_ask: bool,
    ) -> Result<Option<Unpaid>, BillingError> {
        let (wanted, lines) = match self.offer(conn).await {
            Ok(offer) => offer,
            Err(error) => return Unpaid::from(error).map(Some),
        };
        if self.is_direct() && total(&lines)? > 0 {
            if !PAYABLE.contains(&total(&lines)?) {
                return Unpaid::from(NOT_PAYABLE).map(Some);
            }
            // After the block the customer orders again by itself.
            if may_ask && self.open.status != Status::Blocked {
                self.ask(conn, &wanted, &lines).await?;
            }
            return Ok(Some(Unpaid::Payment));
        }
        // Held also if a charge fails and is rolled back, until the result is
        // stored: money that arrives meanwhile waits, and then finds a
        // subscription that it can wake.
        self.lock_wallets(conn).await?;
        let mut attempt = conn.begin().await?;
        match charge(&mut attempt, self.open.id, &lines, None).await? {
            Charged::Done => attempt.commit().await?,
            Charged::Insufficient(reseller) => {
                attempt.rollback().await?;
                return Ok(Some(Unpaid::Balance(reseller)));
            }
        }
        let period = self.next_period(&wanted)?;
        begin_period(conn, self.open.id, &wanted, &period).await?;
        let action = match self.open.status {
            Status::Blocked => Action::SubscriptionStarted,
            _ => Action::SubscriptionRenewed,
        };
        self.audit(conn, action, detail(&wanted)).await?;
        if self.open.status != Status::Active {
            let notice = Notice::Renewed { until: period.end };
            self.tell(conn, self.payer, &notice).await?;
        }
        Ok(None)
    }

    /// In time or within the grace period the new period follows the old one.
    /// After a block it starts today.
    fn next_period(&self, wanted: &Wanted) -> Result<Period, BillingError> {
        match self.open.status {
            Status::Blocked => Period::from(self.today, wanted.interval),
            _ => Period::after(self.period.end, self.period.anchor, wanted.interval),
        }
    }

    /// What the next period is and costs: what was ordered for it, or else the
    /// present plan.
    async fn offer(
        &mut self,
        conn: &mut PgConnection,
    ) -> Result<(Wanted, Vec<Line>), BillingError> {
        if let Some(target) = self.target {
            let plan = target.plan;
            if use_fits(conn, self.customer, plan, target.extra_mailboxes).await? {
                match self.lines(conn, &target).await {
                    Err(BillingError::NoPrice(_)) => {}
                    other => return Ok((target, other?)),
                }
            }
        }
        let present = self.open.is;
        let lines = self.lines(conn, &present).await?;
        if self.target.is_some() && self.once(conn, "change").await? {
            self.tell(conn, self.payer, &Notice::ChangeNotPossible)
                .await?;
        }
        Ok((present, lines))
    }

    async fn lines(
        &self,
        conn: &mut PgConnection,
        wanted: &Wanted,
    ) -> Result<Vec<Line>, BillingError> {
        let period = self.next_period(wanted)?;
        let (kind, reference, mut lines) = match self.open.status {
            Status::Blocked => (
                ChargeKind::Start,
                format!("start:{}", self.today),
                quote::owed(conn, self.customer).await?,
            ),
            _ => (
                ChargeKind::Renewal,
                format!("renewal:{}", self.period.end),
                Vec::new(),
            ),
        };
        let (customer, id) = (self.customer, self.open.id);
        lines.extend(
            quote::lines(conn, customer, id, wanted, &period, kind, &reference, None).await?,
        );
        Ok(lines)
    }

    /// Asks a direct customer to pay, unless the same question is open already.
    async fn ask(
        &self,
        conn: &mut PgConnection,
        wanted: &Wanted,
        lines: &[Line],
    ) -> Result<(), BillingError> {
        let amount = total(lines)?;
        if amount == 0 {
            return Ok(());
        }
        if !PAYABLE.contains(&amount) {
            return Err(NOT_PAYABLE);
        }
        let known = sqlx::query!(
            r#"SELECT purpose, subscription_version AS "version!", plan_id AS "plan!",
                      interval AS "interval!", extra_mailboxes AS "extra_mailboxes!"
               FROM billing.payment_requests
               WHERE subscription_id = $1 AND status IN ('creating', 'open')
                 AND expires_at > now()"#,
            self.open.id
        )
        .fetch_optional(&mut *conn)
        .await?;
        if let Some(known) = known {
            let same = known.purpose == "renewal"
                && known.version == self.open.version
                && known.plan == wanted.plan
                && known.interval == wanted.interval.as_str()
                && known.extra_mailboxes == wanted.extra_mailboxes;
            // The customer is about to add something to the running period.
            let change = known.purpose == "change" && self.open.running(self.today).is_some();
            if same || change {
                return Ok(());
            }
        }
        let expires_at = sqlx::query_scalar!(
            r#"SELECT greatest($1::date::timestamp AT TIME ZONE 'Asia/Kolkata',
                               now() + interval '1 hour') AS "at!""#,
            self.block_day()
        )
        .fetch_one(&mut *conn)
        .await?;
        let request = ForSubscription {
            customer: self.customer,
            subscription: self.open.id,
            version: self.open.version,
            purpose: Purpose::Renewal,
            plan: wanted.plan,
            interval: wanted.interval,
            extra_mailboxes: wanted.extra_mailboxes,
            lines,
            description: "Renewal of the mail subscription",
            expires_at,
            key: None,
            actor: None,
        };
        requests::ask(conn, &request).await?;
        Ok(())
    }

    /// All resellers from the bottom up, then their wallets.
    async fn lock_wallets(&self, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        let resellers = || self.chain.iter().filter_map(|link| link.buyer.reseller());
        for reseller in resellers() {
            sqlx::query!(
                "SELECT id FROM reseller.resellers WHERE id = $1 FOR SHARE",
                reseller
            )
            .fetch_one(&mut *conn)
            .await?;
        }
        for reseller in resellers() {
            sqlx::query!(
                "SELECT reseller_id FROM reseller.reseller_wallets
                 WHERE reseller_id = $1 FOR UPDATE",
                reseller
            )
            .fetch_one(&mut *conn)
            .await?;
        }
        Ok(())
    }

    fn is_direct(&self) -> bool {
        self.payer.customer().is_some()
    }

    /// Who can solve it, if it is known and not the platform.
    fn responsible(&self, problem: Unpaid) -> Option<Buyer> {
        match problem {
            Unpaid::Balance(reseller) => Some(Buyer::Reseller(reseller)),
            Unpaid::Address(buyer) => Some(buyer),
            Unpaid::Price(buyer) => self
                .chain
                .iter()
                .find(|link| link.buyer == buyer)
                .and_then(|link| link.seller)
                .map(Buyer::Reseller),
            Unpaid::Payment => Some(self.payer),
            Unpaid::Platform => None,
        }
    }

    fn problem_for(&self, receiver: Buyer, problem: Unpaid) -> Problem {
        if self.responsible(problem) != Some(receiver) {
            return Problem::Seller;
        }
        match problem {
            Unpaid::Balance(_) => Problem::Balance,
            Unpaid::Address(_) => Problem::Address,
            Unpaid::Price(_) => Problem::OwnPrice,
            Unpaid::Payment => Problem::Payment,
            Unpaid::Platform => Problem::Seller,
        }
    }

    /// The day behind a notice that has one.
    fn noted_on(&self, name: &str) -> Result<Option<Date>, BillingError> {
        self.notices
            .iter()
            .find_map(|notice| notice.strip_prefix(name))
            .map(|day| Date::parse(day, &Iso8601::DATE))
            .transpose()
            .map_err(|_| BillingError::Data("day of a notice"))
    }

    fn told(&self, notice: &str) -> bool {
        self.notices.iter().any(|known| known == notice)
    }

    /// Notes that a message goes out. `false` if it did before in this period.
    async fn once(&mut self, conn: &mut PgConnection, notice: &str) -> Result<bool, sqlx::Error> {
        if self.told(notice) {
            return Ok(false);
        }
        sqlx::query!(
            "UPDATE billing.subscriptions SET notices = array_append(notices, $2) WHERE id = $1",
            self.open.id,
            notice
        )
        .execute(conn)
        .await?;
        self.notices.push(notice.to_owned());
        Ok(true)
    }

    /// A reseller hears of it in a summary.
    async fn tell(
        &self,
        conn: &mut PgConnection,
        receiver: Buyer,
        notice: &Notice,
    ) -> Result<(), BillingError> {
        match receiver {
            Buyer::Reseller(id) => {
                summaries::note(conn, id, self.open.id, &self.name, notice).await
            }
            Buyer::Customer(_) => self.emails.tell(conn, receiver, &self.name, notice).await,
        }
    }

    /// Moves along with the customer, so it never says who pays or how much.
    async fn audit(
        &self,
        conn: &mut PgConnection,
        action: Action,
        detail: serde_json::Value,
    ) -> Result<(), BillingError> {
        record(conn, self.customer, self.open.id, action, detail).await
    }
}

fn total(lines: &[Line]) -> Result<i64, BillingError> {
    sum(lines
        .iter()
        .map(Line::total)
        .collect::<Result<Vec<_>, _>>()?)
}

/// Ends one first order that nobody paid within [`FORGET_AFTER_DAYS`]. `false` if
/// there is none.
///
/// Not while a link may still be paid, nor before the provider has said that it
/// ended unpaid. Money that arrives even later finds a subscription that has
/// ended, gives nothing and goes back.
pub(crate) async fn forget_unpaid_order(db: &Db) -> Result<bool, BillingError> {
    let mut tx = db.begin_system().await?;
    let conn = tx.conn();
    let Some(old) = unpaid_order(conn, None).await? else {
        return Ok(false);
    };
    sqlx::query!(
        "SELECT id FROM customer.customers WHERE id = $1 FOR NO KEY UPDATE",
        old.customer_id
    )
    .fetch_one(&mut *conn)
    .await?;
    lock_open(conn, old.customer_id).await?;
    // Paid, ordered again or ended meanwhile: then there may be others.
    if unpaid_order(conn, Some(old.id)).await?.is_none() {
        return Ok(true);
    }
    let today = today(conn).await?;
    end(conn, old.id, today).await?;
    let detail = json!({"reason": "never_paid"});
    let action = Action::SubscriptionEnded;
    record(conn, old.customer_id, old.id, action, detail).await?;
    tx.commit().await?;
    Ok(true)
}

struct UnpaidOrder {
    id: Uuid,
    customer_id: Uuid,
}

/// The oldest one, or this one if it still is one.
async fn unpaid_order(
    conn: &mut PgConnection,
    id: Option<Uuid>,
) -> Result<Option<UnpaidOrder>, sqlx::Error> {
    sqlx::query_as!(
        UnpaidOrder,
        "SELECT s.id, s.customer_id FROM billing.subscriptions s
         WHERE s.status = 'pending' AND ($1::uuid IS NULL OR s.id = $1)
           AND (SELECT infrastructure.time_is_sure())
           AND s.created_at < now() - make_interval(days => $2)
           AND NOT EXISTS (
               SELECT 1 FROM billing.payment_requests r
               WHERE r.subscription_id = s.id
                 AND (r.status IN ('creating', 'open', 'cancelling')
                      OR r.created_at >= now() - make_interval(days => $2)))
         ORDER BY s.id LIMIT 1",
        id,
        FORGET_AFTER_DAYS
    )
    .fetch_optional(conn)
    .await
}

pub(crate) async fn record(
    conn: &mut PgConnection,
    customer: Uuid,
    subscription: Uuid,
    action: Action,
    detail: serde_json::Value,
) -> Result<(), BillingError> {
    resellermail_audit::record(
        conn,
        Event {
            action,
            actor: None,
            resource: ("subscription", subscription),
            tenant: Tenant::Customer(CustomerId::from_uuid(customer)),
            client: None,
            detail,
        },
    )
    .await?;
    Ok(())
}
