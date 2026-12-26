//! What a subscription costs, for each level that is charged.

use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    BillingError,
    charge::{Buyer, ChargeKind, Line, Link, chain},
    money::{Tax, price, share as share_of, sum},
    period::{GRACE_DAYS, Interval, Period, today},
    prices::{self, Price},
    tax,
};

/// What a subscription is, or is to become.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wanted {
    pub plan: Uuid,
    pub interval: Interval,
    pub extra_mailboxes: i32,
}

impl Wanted {
    /// For a whole period and without tax. `None` if further mailboxes are
    /// wanted, but not for sale.
    pub(crate) fn costs(&self, at: &Price) -> Result<Option<i64>, BillingError> {
        match at.extra_mailbox {
            None if self.extra_mailboxes > 0 => Ok(None),
            each => price(at.base, each.unwrap_or(0), self.extra_mailboxes).map(Some),
        }
    }
}

/// One line for each link of the chain above the customer, from the bottom up,
/// with tax. `share`: so many `days` `of` a period are charged, which can be more
/// than it has.
///
/// - `Start` and `Renewal`: `wanted` at the prices of today.
/// - `Grace`: `wanted` at the prices that `subscription` was sold at, if they
///   are known for this chain and plan, or else those of today.
/// - `Change`: the difference between what `subscription` is and `wanted`. If it
///   is negative, an error for the lowest link ([`is_more`] excludes that) and
///   nothing to pay for those above.
///
/// [`BillingError::NoPrice`] and [`BillingError::NoProfile`] may name a buyer
/// above the user. Needs the system scope.
#[allow(clippy::too_many_arguments)]
pub async fn lines(
    conn: &mut PgConnection,
    customer: Uuid,
    subscription: Uuid,
    wanted: &Wanted,
    period: &Period,
    kind: ChargeKind,
    reference: &str,
    share: Option<(i64, i64)>,
) -> Result<Vec<Line>, BillingError> {
    let today = today(conn).await?;
    let mut lines = Vec::new();
    for (level, link) in chain(conn, customer).await?.into_iter().enumerate() {
        let whole = match kind {
            ChargeKind::Start | ChargeKind::Renewal => {
                let price = prices::find(conn, &link, wanted.plan, wanted.interval).await?;
                cost(wanted, price.as_ref(), &link)?
            }
            ChargeKind::Grace => {
                let price = kept(conn, subscription, &link, wanted).await?;
                cost(wanted, price.as_ref(), &link)?
            }
            ChargeKind::Change => {
                let old = current(conn, subscription).await?;
                let before = kept(conn, subscription, &link, &old).await?;
                let after = kept(conn, subscription, &link, wanted).await?;
                let more =
                    cost(wanted, after.as_ref(), &link)? - cost(&old, before.as_ref(), &link)?;
                if level == 0 { more } else { more.max(0) }
            }
        };
        let net = match share {
            Some((days, of)) => {
                let bad = BillingError::Data("days of a period");
                let (Some(periods), Some(rest)) = (days.checked_div(of), days.checked_rem(of))
                else {
                    return Err(bad);
                };
                let periods = whole.checked_mul(periods).ok_or(bad)?;
                sum([periods, share_of(whole, rest, of)?])?
            }
            // Refuses a negative amount as well.
            None => share_of(whole, 1, 1)?,
        };
        let rule = match link.seller {
            None => Some(tax::rule(conn, link.buyer, today).await?),
            Some(_) => None,
        };
        lines.push(Line {
            seller: link.seller,
            buyer: link.buyer,
            kind,
            reference: reference.to_owned(),
            description: describe(conn, customer, &link, wanted, kind).await?,
            period_start: period.start,
            period_end: period.end,
            net,
            tax: rule
                .as_ref()
                .map_or(Ok(Tax::default()), |rule| rule.on(net))?,
            sac: rule.as_ref().map(|rule| rule.sac.clone()),
            seller_state: rule.as_ref().map(|rule| rule.seller_state.clone()),
            buyer_state: rule.map(|rule| rule.buyer_state),
        });
    }
    Ok(lines)
}

fn cost(wanted: &Wanted, price: Option<&Price>, link: &Link) -> Result<i64, BillingError> {
    price
        .map(|price| wanted.costs(price))
        .transpose()?
        .flatten()
        .ok_or(BillingError::NoPrice(link.buyer))
}

/// The plan as it stands on invoices.
fn with_further(plan: String, mailboxes: i32) -> String {
    match mailboxes {
        ..=0 => plan,
        1 => format!("{plan} with 1 further mailbox"),
        many => format!("{plan} with {many} further mailboxes"),
    }
}

/// How the seller of this link calls the plan. The name stays inside the link:
/// a reseller does not see how its seller buys it.
async fn describe(
    conn: &mut PgConnection,
    customer: Uuid,
    link: &Link,
    wanted: &Wanted,
    kind: ChargeKind,
) -> Result<String, BillingError> {
    let mut text = prices::name(conn, link, wanted.plan).await?;
    text = with_further(text, wanted.extra_mailboxes);
    if link.buyer != Buyer::Customer(customer) {
        let name = sqlx::query_scalar!(
            "SELECT name FROM customer.customers WHERE id = $1",
            customer
        )
        .fetch_one(conn)
        .await?;
        text = format!("{text} for {name}");
    }
    Ok(match kind {
        ChargeKind::Start | ChargeKind::Renewal => text,
        ChargeKind::Change => format!("{text}: added until the end of the period"),
        ChargeKind::Grace => format!("{text}: days before the late payment"),
    })
}

/// What a subscription is now.
pub(crate) async fn current(
    conn: &mut PgConnection,
    subscription: Uuid,
) -> Result<Wanted, BillingError> {
    let row = sqlx::query!(
        "SELECT plan_id, interval, extra_mailboxes FROM billing.subscriptions WHERE id = $1",
        subscription
    )
    .fetch_one(conn)
    .await?;
    Ok(Wanted {
        plan: row.plan_id,
        interval: Interval::parse(&row.interval)?,
        extra_mailboxes: row.extra_mailboxes,
    })
}

/// The price that the running period was sold at, if `wanted` is the same plan
/// and the customer still has the same sellers. Otherwise the price of today.
pub(crate) async fn kept(
    conn: &mut PgConnection,
    subscription: Uuid,
    link: &Link,
    wanted: &Wanted,
) -> Result<Option<Price>, BillingError> {
    let now = prices::find(conn, link, wanted.plan, wanted.interval).await?;
    let sold = sqlx::query!(
        "SELECT p.base_minor, p.extra_mailbox_minor
         FROM billing.subscription_prices p
         JOIN billing.subscriptions s ON s.id = p.subscription_id
         WHERE s.id = $1 AND s.plan_id = $2 AND s.interval = $3
           AND p.seller_id IS NOT DISTINCT FROM $4
           AND p.buyer_reseller_id IS NOT DISTINCT FROM $5
           AND p.buyer_customer_id IS NOT DISTINCT FROM $6",
        subscription,
        wanted.plan,
        wanted.interval.as_str(),
        link.seller,
        link.buyer.reseller(),
        link.buyer.customer()
    )
    .fetch_optional(conn)
    .await?;
    Ok(match sold {
        Some(sold) => Some(Price {
            base: sold.base_minor,
            extra_mailbox: sold
                .extra_mailbox_minor
                .or(now.as_ref().and_then(|now| now.extra_mailbox)),
            plan_name: now.and_then(|now| now.plan_name),
        }),
        None => now,
    })
}

/// What the customer's own reseller asks for `wanted`, as far as it is known.
/// The one of the running period counts for the same plan.
async fn sale(
    conn: &mut PgConnection,
    customer: Uuid,
    subscription: Uuid,
    wanted: &Wanted,
) -> Result<Option<i64>, BillingError> {
    let row = sqlx::query!(
        "SELECT c.reseller_id, s.plan_id, s.interval, s.sale_base_minor, s.sale_extra_mailbox_minor
         FROM billing.subscriptions s JOIN customer.customers c ON c.id = s.customer_id
         WHERE s.id = $1",
        subscription
    )
    .fetch_one(&mut *conn)
    .await?;
    let Some(reseller) = row.reseller_id else {
        return Ok(None);
    };
    let link = Link {
        seller: Some(reseller),
        buyer: Buyer::Customer(customer),
    };
    let now = prices::find(conn, &link, wanted.plan, wanted.interval).await?;
    let same = row.plan_id == wanted.plan && row.interval == wanted.interval.as_str();
    let price = match row.sale_base_minor.filter(|_| same) {
        Some(base) => Some(Price {
            base,
            extra_mailbox: row
                .sale_extra_mailbox_minor
                .or(now.and_then(|now| now.extra_mailbox)),
            plan_name: None,
        }),
        None => now,
    };
    Ok(price
        .map(|price| wanted.costs(&price))
        .transpose()?
        .flatten())
}

/// Whether `wanted` can start before the next period: no limit falls, nor what
/// the lowest reseller or the direct customer pays, nor what that reseller asks
/// from its customer. Prices further above do not count, because the answer
/// would tell the user about them.
pub async fn is_more(
    conn: &mut PgConnection,
    customer: Uuid,
    subscription: Uuid,
    wanted: &Wanted,
) -> Result<bool, BillingError> {
    let old = current(conn, subscription).await?;
    if old.interval != wanted.interval || !covers(conn, &old, wanted).await? {
        return Ok(false);
    }
    let chain = chain(conn, customer).await?;
    let link = chain.first().ok_or(BillingError::Data("chain"))?;
    let before = kept(conn, subscription, link, &old).await?;
    let after = kept(conn, subscription, link, wanted).await?;
    let Some(before) = before.map(|price| old.costs(&price)).transpose()?.flatten() else {
        return Ok(false);
    };
    if cost(wanted, after.as_ref(), link)? < before {
        return Ok(false);
    }
    let before = sale(conn, customer, subscription, &old).await?;
    let after = sale(conn, customer, subscription, wanted).await?;
    Ok(before
        .zip(after)
        .is_none_or(|(before, after)| after >= before))
}

/// Whether no limit of `new` is below that of `old`.
pub async fn covers(
    conn: &mut PgConnection,
    old: &Wanted,
    new: &Wanted,
) -> Result<bool, BillingError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT n.mailboxes + $4 >= o.mailboxes + $3 AND n.storage_bytes >= o.storage_bytes
                  AND n.domains >= o.domains AND n.forwarders >= o.forwarders
                  AND n.aliases >= o.aliases AND n.api_access >= o.api_access
                  AND n.shared_mailboxes >= o.shared_mailboxes AS "covers!"
           FROM billing.plans o, billing.plans n WHERE o.id = $1 AND n.id = $2"#,
        old.plan,
        new.plan,
        old.extra_mailboxes,
        new.extra_mailboxes
    )
    .fetch_one(conn)
    .await?)
}

/// Days that were used after the end of a period and never paid: the whole
/// grace period of a blocked subscription, or what one that ended left behind.
/// They are charged with the next start; `lines` is empty if there are none.
/// Needs the system scope and the lock of the customer.
pub async fn owed(conn: &mut PgConnection, customer: Uuid) -> Result<Vec<Line>, BillingError> {
    owed_as(conn, customer, None).await
}

/// The same days, but at the price of another plan if one is given: for when
/// nobody sells the old one any more.
pub async fn owed_as(
    conn: &mut PgConnection,
    customer: Uuid,
    plan: Option<&Wanted>,
) -> Result<Vec<Line>, BillingError> {
    let row = sqlx::query!(
        r#"SELECT s.id, s.period_end AS "end!", s.anchor_day AS "anchor!",
                  CASE s.status WHEN 'blocked' THEN $2::bigint
                       ELSE c.billing_owed_days END::bigint AS "days!"
           FROM billing.subscriptions s JOIN customer.customers c ON c.id = s.customer_id
           WHERE s.customer_id = $1 AND s.status IN ('blocked', 'ended')
             AND s.period_end IS NOT NULL
           ORDER BY s.status = 'blocked' DESC, s.id DESC LIMIT 1"#,
        customer,
        GRACE_DAYS
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(row) = row.filter(|row| row.days > 0) else {
        return Ok(Vec::new());
    };
    let used = match plan {
        Some(plan) => *plan,
        None => current(conn, row.id).await?,
    };
    let anchor = u8::try_from(row.anchor).map_err(|_| BillingError::Data("anchor day"))?;
    let unpaid = Period::after(row.end, anchor, used.interval)?;
    let days = Period {
        end: row.end + time::Duration::days(row.days),
        ..unpaid
    };
    let reference = format!("grace:{}", row.end);
    let share = Some((row.days, unpaid.days()));
    let kind = ChargeKind::Grace;
    lines(
        conn, customer, row.id, &used, &days, kind, &reference, share,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::with_further;

    #[test]
    fn invoices_count_further_mailboxes_properly() {
        let text = |count| with_further("Starter".to_owned(), count);
        assert_eq!(text(0), "Starter");
        assert_eq!(text(1), "Starter with 1 further mailbox");
        assert_eq!(text(2), "Starter with 2 further mailboxes");
    }
}
