//! What every customer had on each day, and the reports from it.
//!
//! A row of today changes with every run of the usage worker, so that the last run of
//! a day stays. The database refuses changes of finished days.

use std::collections::HashMap;

use resellermail_audit::{Action, Event, record};
use resellermail_core::{Client, CsvError, CsvFile, PageRequest};
use resellermail_rbac::{Db, Identity, Permission, ScopedTx, Tenant};
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::{Date, Duration, Month, OffsetDateTime, UtcOffset};
use uuid::Uuid;

use crate::{TenantError, Tenants, resolve_customer, resolve_reseller};

/// From the first to the last day of a report, both included.
const MOST_DAYS: i64 = 400;
/// Tenants on one page. Each has up to 400 rows.
pub const MOST_ON_A_PAGE: i64 = 50;
/// Lines of a file.
const MOST_LINES: i64 = 100_000;
const INDIA: Result<UtcOffset, time::error::ComponentRange> = UtcOffset::from_hms(5, 30, 0);

/// Writes today's figures of all customers and removes days older than three years.
/// Can be repeated at any time.
pub async fn record_usage(db: &Db) -> Result<(), sqlx::Error> {
    let mut tx = db.begin_system().await?;
    // A closed customer keeps its history and gets no new days, unless it still has
    // something that is being removed.
    sqlx::query!(
        "INSERT INTO tenant.usage_daily AS u
             (customer_id, day, domains, mailboxes, storage_used_bytes, storage_booked_bytes)
         SELECT c.id, billing.today(), coalesce(d.count, 0), coalesce(m.count, 0),
                coalesce(m.used, 0), coalesce(m.booked, 0)
         FROM customer.customers c
         LEFT JOIN (SELECT customer_id, count(*)::integer AS count FROM mail.domains
                    WHERE status <> 'deleted' GROUP BY 1) d ON d.customer_id = c.id
         -- As the limit of the plan counts them: shared ones are free up to a number.
         LEFT JOIN (SELECT customer_id,
                           mail.counted_mailboxes(customer_id, billing.shared_mailboxes(customer_id))
                               ::integer AS count,
                           sum(coalesce(used_bytes, 0))::bigint AS used,
                           sum(quota_bytes)::bigint AS booked
                    FROM mail.mailboxes WHERE status <> 'deleted' GROUP BY 1) m
             ON m.customer_id = c.id
         WHERE c.status <> 'closed' OR d.count > 0 OR m.booked > 0
         ON CONFLICT (customer_id, day) DO UPDATE SET
             domains = excluded.domains, mailboxes = excluded.mailboxes,
             storage_used_bytes = excluded.storage_used_bytes,
             storage_booked_bytes = excluded.storage_booked_bytes
         WHERE (u.domains, u.mailboxes, u.storage_used_bytes, u.storage_booked_bytes)
             IS DISTINCT FROM (excluded.domains, excluded.mailboxes,
                               excluded.storage_used_bytes, excluded.storage_booked_bytes)"
    )
    .execute(tx.conn())
    .await?;
    sqlx::query!(
        "DELETE FROM tenant.usage_daily WHERE day < billing.today() - interval '3 years'
             AND (SELECT infrastructure.time_is_sure())"
    )
    .execute(tx.conn())
    .await?;
    // Once for each finished day, an hour after its end, because events come late. Counts
    // are kept 30 days. They are per hour of UTC, so half an hour can belong to the day before.
    let days = sqlx::query_as!(
        Finished,
        r#"SELECT day AS "day!", day::timestamp AT TIME ZONE 'Asia/Kolkata' AS "begin!",
                  (day + 1)::timestamp AT TIME ZONE 'Asia/Kolkata' AS "end!"
           FROM tenant.usage_daily
           WHERE messages_sent IS NULL AND day > billing.today() - 28
             AND day < ((now() - interval '1 hour') AT TIME ZONE 'Asia/Kolkata')::date
           GROUP BY day ORDER BY day"#
    )
    .fetch_all(tx.conn())
    .await?;
    tx.commit().await?;
    for day in days {
        fill_in_messages(db, day).await?;
    }
    Ok(())
}

struct Finished {
    day: Date,
    begin: OffsetDateTime,
    end: OffsetDateTime,
}

/// A day on which nothing was counted for anybody stays unknown. One day at a time, because
/// each has a few hundred thousand counts. The times are parameters: PostgreSQL does not use
/// an index for a time that it has to work out in a table with policies.
async fn fill_in_messages(db: &Db, of: Finished) -> Result<(), sqlx::Error> {
    let mut tx = db.begin_system().await?;
    sqlx::query!(
        "WITH counted AS MATERIALIZED (
             SELECT customer_id, sum(messages)::bigint AS messages FROM abuse.sending_counts
             WHERE hour >= $2 AND hour < $3 GROUP BY 1)
         UPDATE tenant.usage_daily u SET messages_sent = coalesce(c.messages, 0)
         FROM customer.customers k LEFT JOIN counted c ON c.customer_id = k.id
         WHERE u.customer_id = k.id AND u.day = $1 AND u.messages_sent IS NULL
           AND EXISTS (SELECT 1 FROM counted)",
        of.day,
        of.begin,
        of.end
    )
    .execute(tx.conn())
    .await?;
    tx.commit().await
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum UsagePeriod {
    #[default]
    Day,
    Month,
}

impl UsagePeriod {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Month => "month",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum UsageOf {
    /// Each with the sum of the customers directly under it.
    Resellers,
    Customers,
}

#[derive(Clone, Debug, Default)]
pub struct UsageFilter {
    pub from: Option<Date>,
    pub to: Option<Date>,
    pub by: UsagePeriod,
    /// Resellers for the platform and customers for resellers if absent.
    pub of: Option<UsageOf>,
    /// This reseller, or the customers directly under it.
    pub reseller: Option<Uuid>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct UsagePoint {
    /// The day, or the first day of the month.
    pub period: Date,
    /// The day that the figures are from: of a month the last one that was recorded.
    pub day: Date,
    pub domains: i64,
    /// As the limit of the plan counts them: without the shared ones that it includes.
    pub mailboxes: i64,
    pub storage_used_bytes: i64,
    /// Sum of what the mailboxes may use.
    pub storage_booked_bytes: i64,
    /// In the whole period, counted when a day is over. Absent if nobody counted.
    pub messages_sent: Option<i64>,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct TenantUsage {
    /// Reseller or customer. Absent for the customers directly under the platform.
    pub id: Option<Uuid>,
    pub name: Option<String>,
    /// The reseller above, if it is in your scope.
    pub reseller: Option<Uuid>,
    pub reseller_name: Option<String>,
    /// Oldest first. Periods without a record are missing.
    pub usage: Vec<UsagePoint>,
}

#[derive(Debug)]
pub struct UsagePage {
    pub items: Vec<TenantUsage>,
    pub next: Option<Uuid>,
}

/// Checked days, with the period that both queries use.
struct Range {
    from: Date,
    to: Date,
    by: UsagePeriod,
}

impl Range {
    fn check(filter: &UsageFilter) -> Result<Self, TenantError> {
        let offset = INDIA.map_err(|_| TenantError::Data("time zone"))?;
        let to = filter
            .to
            .unwrap_or_else(|| OffsetDateTime::now_utc().to_offset(offset).date());
        let from = filter.from.unwrap_or_else(|| match filter.by {
            UsagePeriod::Day => to.saturating_sub(Duration::days(29)),
            // Twelve months with this one.
            UsagePeriod::Month => {
                let next = to.month().next();
                let year = to.year() - i32::from(next != Month::January);
                Date::from_calendar_date(year, next, 1).unwrap_or(to)
            }
        });
        // In whole days, without overflowing for the year 9999.
        let days = i64::from(to.to_julian_day()) - i64::from(from.to_julian_day()) + 1;
        if days < 1 {
            return Err(TenantError::Invalid {
                field: "to",
                message: "The last day must not be before the first one.",
            });
        }
        if days > MOST_DAYS {
            return Err(TenantError::Invalid {
                field: "from",
                message: "Choose at most 400 days.",
            });
        }
        Ok(Self {
            from,
            to,
            by: filter.by,
        })
    }

    /// At most.
    fn periods(&self) -> i64 {
        match self.by {
            UsagePeriod::Day => {
                i64::from(self.to.to_julian_day()) - i64::from(self.from.to_julian_day()) + 1
            }
            UsagePeriod::Month => {
                let months =
                    |date: Date| i64::from(date.year()) * 12 + i64::from(u8::from(date.month()));
                months(self.to) - months(self.from) + 1
            }
        }
    }
}

struct Named {
    id: Option<Uuid>,
    name: Option<String>,
    reseller: Option<Uuid>,
    reseller_name: Option<String>,
}

/// Newest first. For the platform the customers without a reseller come first, so that
/// the sum of everything is complete.
async fn resellers(
    tx: &mut ScopedTx,
    only: Option<Uuid>,
    page: PageRequest,
) -> Result<Vec<Named>, sqlx::Error> {
    let scope = tx.scope().filter();
    let mut found = Vec::new();
    if scope.all && only.is_none() && page.before.is_none() {
        found.push(Named {
            id: None,
            name: None,
            reseller: None,
            reseller_name: None,
        });
    }
    // One more than fits says that there is a next page.
    found.extend(
        sqlx::query_as!(
            Named,
            r#"SELECT r.id AS "id?", r.name AS "name?",
                      CASE WHEN $2::uuid IS DISTINCT FROM r.id THEN r.parent_id END AS reseller,
                      (SELECT p.name FROM reseller.resellers p WHERE p.id = r.parent_id
                           AND $2::uuid IS DISTINCT FROM r.id) AS reseller_name
               FROM reseller.resellers r
               WHERE ($1 OR r.id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                     WHERE ancestor_id = $2))
                 AND ($3::uuid IS NULL OR r.id = $3)
                 AND ($4::uuid IS NULL OR r.id < $4)
               ORDER BY r.id DESC LIMIT $5"#,
            scope.all,
            scope.reseller,
            only,
            page.before,
            page.limit + 1
        )
        .fetch_all(tx.conn())
        .await?,
    );
    Ok(found)
}

async fn customers(
    tx: &mut ScopedTx,
    reseller: Option<Uuid>,
    only: Option<Uuid>,
    page: PageRequest,
) -> Result<Vec<Named>, sqlx::Error> {
    let scope = tx.scope().filter();
    sqlx::query_as!(
        Named,
        r#"SELECT c.id AS "id?", c.name AS "name?",
                  CASE WHEN $3::uuid IS NULL THEN c.reseller_id END AS reseller,
                  (SELECT r.name FROM reseller.resellers r WHERE r.id = c.reseller_id)
                      AS reseller_name
           FROM customer.customers c
           WHERE ($1 OR c.id = $3
                  OR c.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                       WHERE ancestor_id = $2))
             AND ($4::uuid IS NULL OR c.reseller_id = $4)
             AND ($5::uuid IS NULL OR c.id = $5)
             AND ($6::uuid IS NULL OR c.id < $6)
           ORDER BY c.id DESC LIMIT $7"#,
        scope.all,
        scope.reseller,
        scope.customer,
        reseller,
        only,
        page.before,
        page.limit + 1
    )
    .fetch_all(tx.conn())
    .await
}

struct PointRow {
    tenant: Option<Uuid>,
    period: Date,
    day: Date,
    domains: i64,
    mailboxes: i64,
    storage_used_bytes: i64,
    storage_booked_bytes: i64,
    messages_sent: Option<i64>,
}

/// Fills in the figures. The tenants come from a query with the scope; this one has it
/// again for the customers behind them.
async fn series(
    tx: &mut ScopedTx,
    tenants: Vec<Named>,
    of: UsageOf,
    range: &Range,
) -> Result<Vec<TenantUsage>, sqlx::Error> {
    let scope = tx.scope().filter();
    let ids: Vec<Uuid> = tenants.iter().filter_map(|tenant| tenant.id).collect();
    // Without this PostgreSQL keeps one plan after five runs, and reads the days of everybody
    // for the usage of one customer. For most other queries planning anew costs more.
    sqlx::query!("SET LOCAL plan_cache_mode = force_custom_plan")
        .execute(tx.conn())
        .await?;
    let rows = sqlx::query_as!(
        PointRow,
        r#"WITH customers AS MATERIALIZED (
               SELECT c.id, CASE WHEN $5 THEN c.reseller_id ELSE c.id END AS tenant
               FROM customer.customers c
               WHERE ($1 OR c.id = $3
                      OR c.reseller_id IN (SELECT descendant_id
                          FROM reseller.reseller_hierarchy WHERE ancestor_id = $2))
                 AND CASE WHEN $5 THEN c.reseller_id = ANY($4)
                                       OR ($6 AND $1 AND c.reseller_id IS NULL)
                          ELSE c.id = ANY($4) END
           ), days AS (
               SELECT c.tenant, u.day, date_trunc($7, u.day::timestamp)::date AS period,
                      sum(u.domains) AS domains, sum(u.mailboxes) AS mailboxes,
                      sum(u.storage_used_bytes) AS used, sum(u.storage_booked_bytes) AS booked,
                      sum(u.messages_sent) AS sent
               FROM customers c JOIN tenant.usage_daily u ON u.customer_id = c.id
               WHERE u.day BETWEEN $8 AND $9
               GROUP BY 1, 2
           )
           SELECT DISTINCT ON (tenant, period) tenant, period AS "period!", day AS "day!",
                  domains::bigint AS "domains!", mailboxes::bigint AS "mailboxes!",
                  used::bigint AS "storage_used_bytes!", booked::bigint AS "storage_booked_bytes!",
                  (sum(sent) OVER (PARTITION BY tenant, period))::bigint AS messages_sent
           FROM days ORDER BY tenant, period, day DESC"#,
        scope.all,
        scope.reseller,
        scope.customer,
        &ids,
        of == UsageOf::Resellers,
        tenants.iter().any(|tenant| tenant.id.is_none()),
        range.by.as_str(),
        range.from,
        range.to
    )
    .fetch_all(tx.conn())
    .await?;
    let mut points: HashMap<Option<Uuid>, Vec<UsagePoint>> = HashMap::new();
    for row in rows {
        points.entry(row.tenant).or_default().push(UsagePoint {
            period: row.period,
            day: row.day,
            domains: row.domains,
            mailboxes: row.mailboxes,
            storage_used_bytes: row.storage_used_bytes,
            storage_booked_bytes: row.storage_booked_bytes,
            messages_sent: row.messages_sent,
        });
    }
    Ok(tenants
        .into_iter()
        .map(|tenant| TenantUsage {
            usage: points.remove(&tenant.id).unwrap_or_default(),
            id: tenant.id,
            name: tenant.name,
            reseller: tenant.reseller,
            reseller_name: tenant.reseller_name,
        })
        .collect())
}

fn csv(of: UsageOf, tenants: &[TenantUsage]) -> Result<Vec<u8>, CsvError> {
    let mut head = vec!["Reseller"];
    if of == UsageOf::Customers {
        head.push("Customer");
    }
    head.extend([
        "Period",
        "Day of the figures",
        "Domains",
        "Mailboxes",
        "Storage used (bytes)",
        "Storage booked (bytes)",
        "Messages sent",
    ]);
    let mut file = CsvFile::new(&head)?;
    for tenant in tenants {
        let name = tenant
            .name
            .as_deref()
            .unwrap_or("Direct customers")
            .to_owned();
        let names = match of {
            UsageOf::Resellers => vec![name],
            UsageOf::Customers => {
                vec![tenant.reseller_name.clone().unwrap_or_default(), name]
            }
        };
        for point in &tenant.usage {
            let figures = [
                point.period.to_string(),
                point.day.to_string(),
                point.domains.to_string(),
                point.mailboxes.to_string(),
                point.storage_used_bytes.to_string(),
                point.storage_booked_bytes.to_string(),
                point
                    .messages_sent
                    .map(|n| n.to_string())
                    .unwrap_or_default(),
            ];
            file.line(names.iter().chain(&figures))?;
        }
    }
    file.finish()
}

impl Tenants {
    /// The caller, the checked days, and whose figures.
    async fn begin_usage(
        &self,
        actor: &Identity,
        filter: &UsageFilter,
    ) -> Result<(ScopedTx, Range, UsageOf), TenantError> {
        let mut tx = self.begin(actor, Permission::CustomersRead).await?;
        let range = Range::check(filter)?;
        if let Some(reseller) = filter.reseller {
            resolve_reseller(&mut tx, reseller).await?;
        }
        let of = filter.of.unwrap_or(match actor.tenant {
            Tenant::Platform => UsageOf::Resellers,
            _ => UsageOf::Customers,
        });
        Ok((tx, range, of))
    }

    /// `page.limit` is at most [`MOST_ON_A_PAGE`].
    pub async fn usage(
        &self,
        actor: &Identity,
        filter: &UsageFilter,
        page: PageRequest,
    ) -> Result<UsagePage, TenantError> {
        let (mut tx, range, of) = self.begin_usage(actor, filter).await?;
        let mut tenants = match of {
            UsageOf::Resellers => resellers(&mut tx, filter.reseller, page).await?,
            UsageOf::Customers => customers(&mut tx, filter.reseller, None, page).await?,
        };
        // The one without an ID is an extra that does not count.
        let limit = usize::try_from(page.limit).map_err(|_| TenantError::Data("limit"))?
            + usize::from(tenants.first().is_some_and(|tenant| tenant.id.is_none()));
        let more = tenants.len() > limit;
        tenants.truncate(limit);
        let next = tenants.last().filter(|_| more).and_then(|tenant| tenant.id);
        let items = series(&mut tx, tenants, of, &range).await?;
        tx.commit().await?;
        Ok(UsagePage { items, next })
    }

    pub async fn customer_usage(
        &self,
        actor: &Identity,
        customer: Uuid,
        filter: &UsageFilter,
    ) -> Result<TenantUsage, TenantError> {
        let mut tx = self.begin(actor, Permission::CustomersRead).await?;
        resolve_customer(&mut tx, customer).await?;
        let range = Range::check(filter)?;
        let one = PageRequest {
            limit: 1,
            before: None,
        };
        let found = customers(&mut tx, None, Some(customer), one).await?;
        let mut items = series(&mut tx, found, UsageOf::Customers, &range).await?;
        tx.commit().await?;
        items.pop().ok_or(TenantError::NotFound)
    }

    /// Everything in the caller's scope as one sum for each period, oldest first.
    pub async fn total_usage(
        &self,
        actor: &Identity,
        filter: &UsageFilter,
    ) -> Result<Vec<UsagePoint>, TenantError> {
        let mut tx = self.begin(actor, Permission::CustomersRead).await?;
        let range = Range::check(filter)?;
        let scope = tx.scope().filter();
        // As for the single tenants: no plan that suits everybody.
        sqlx::query!("SET LOCAL plan_cache_mode = force_custom_plan")
            .execute(tx.conn())
            .await?;
        let points = sqlx::query_as!(
            UsagePoint,
            r#"WITH customers AS MATERIALIZED (
                   SELECT c.id FROM customer.customers c
                   WHERE $1 OR c.id = $3
                      OR c.reseller_id IN (SELECT descendant_id
                          FROM reseller.reseller_hierarchy WHERE ancestor_id = $2)
               ), days AS (
                   SELECT u.day, date_trunc($4, u.day::timestamp)::date AS period,
                          sum(u.domains) AS domains, sum(u.mailboxes) AS mailboxes,
                          sum(u.storage_used_bytes) AS used, sum(u.storage_booked_bytes) AS booked,
                          sum(u.messages_sent) AS sent
                   FROM customers c JOIN tenant.usage_daily u ON u.customer_id = c.id
                   WHERE u.day BETWEEN $5 AND $6
                   GROUP BY 1
               )
               SELECT DISTINCT ON (period) period AS "period!", day AS "day!",
                      domains::bigint AS "domains!", mailboxes::bigint AS "mailboxes!",
                      used::bigint AS "storage_used_bytes!",
                      booked::bigint AS "storage_booked_bytes!",
                      (sum(sent) OVER (PARTITION BY period))::bigint AS messages_sent
               FROM days ORDER BY period, day DESC"#,
            scope.all,
            scope.reseller,
            scope.customer,
            range.by.as_str(),
            range.from,
            range.to
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(points)
    }

    /// All tenants in one file.
    pub async fn export_usage(
        &self,
        actor: &Identity,
        filter: &UsageFilter,
        client: &Client,
    ) -> Result<Vec<u8>, TenantError> {
        let (mut tx, range, of) = self.begin_usage(actor, filter).await?;
        // Decided before anything is added up.
        let page = PageRequest {
            limit: MOST_LINES / range.periods(),
            before: None,
        };
        let tenants = match of {
            UsageOf::Resellers => resellers(&mut tx, filter.reseller, page).await?,
            UsageOf::Customers => customers(&mut tx, filter.reseller, None, page).await?,
        };
        let count = tenants.iter().filter(|tenant| tenant.id.is_some()).count();
        if i64::try_from(count).map_or(true, |count| count > page.limit) {
            return Err(TenantError::Invalid {
                field: "from",
                message: "This would be more than 100,000 lines. Choose fewer days, months \
                          instead of days, or one reseller.",
            });
        }
        let tenants = series(&mut tx, tenants, of, &range).await?;
        let file = csv(of, &tenants)?;
        record(
            tx.conn(),
            Event {
                action: Action::UsageExported,
                actor: Some(actor.user_id),
                // The nil ID for the platform.
                resource: ("usage", actor.tenant.reseller_id().unwrap_or_default()),
                tenant: actor.tenant,
                client: Some(client),
                detail: json!({"from": range.from.to_string(), "to": range.to.to_string(),
                    "by": range.by.as_str(), "of": match of {
                        UsageOf::Resellers => "resellers",
                        UsageOf::Customers => "customers",
                    }, "reseller": filter.reseller}),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(file)
    }
}

#[cfg(test)]
mod tests {
    use resellermail_core::harmless;
    use time::macros::date;

    use super::*;

    fn filter(by: UsagePeriod, from: Option<Date>, to: Date) -> UsageFilter {
        UsageFilter {
            from,
            to: Some(to),
            by,
            ..UsageFilter::default()
        }
    }

    #[test]
    fn a_report_has_at_most_400_days() {
        let (from, last) = (date!(2026 - 01 - 01), date!(2027 - 02 - 04));
        let range = Range::check(&filter(UsagePeriod::Day, Some(from), last)).unwrap();
        assert_eq!(range.periods(), 400);
        let range = Range::check(&filter(UsagePeriod::Month, Some(from), last)).unwrap();
        assert_eq!(range.periods(), 14);
        for (from, to) in [
            (from, last.next_day().unwrap()),
            (last, from),
            (Date::MIN, Date::MAX),
        ] {
            assert!(Range::check(&filter(UsagePeriod::Day, Some(from), to)).is_err());
        }
    }

    #[test]
    fn without_a_first_day_there_are_30_days_or_12_months() {
        let range = Range::check(&filter(UsagePeriod::Day, None, date!(2026 - 03 - 15))).unwrap();
        assert_eq!(range.from, date!(2026 - 02 - 14));
        for (to, from) in [
            (date!(2026 - 03 - 15), date!(2025 - 04 - 01)),
            (date!(2026 - 12 - 31), date!(2026 - 01 - 01)),
            (date!(2026 - 01 - 01), date!(2025 - 02 - 01)),
        ] {
            let range = Range::check(&filter(UsagePeriod::Month, None, to)).unwrap();
            assert_eq!((range.from, range.periods()), (from, 12), "{to}");
        }
    }

    #[test]
    fn a_name_is_no_formula() {
        for text in ["=1+1", "+1", "-1", "@SUM(A1)", "\t=1", "\r=1", "\n=1"] {
            assert_eq!(harmless(text), format!("'{text}"));
        }
        for text in ["Acme = Co", "a-b", "'=1", ""] {
            assert_eq!(harmless(text), text);
        }
        let tenant = |name: &str| TenantUsage {
            id: None,
            name: Some(name.into()),
            reseller: None,
            reseller_name: Some("@above".into()),
            usage: vec![UsagePoint {
                period: date!(2026 - 03 - 01),
                day: date!(2026 - 03 - 31),
                domains: 1,
                mailboxes: 2,
                storage_used_bytes: 3,
                storage_booked_bytes: 4,
                messages_sent: None,
            }],
        };
        let file = csv(UsageOf::Customers, &[tenant("=cmd|' /C calc'!A0,\"x\"")]).unwrap();
        let text = String::from_utf8(file).unwrap();
        let mut lines = text.strip_prefix('\u{feff}').unwrap().lines();
        assert!(
            lines
                .next()
                .unwrap()
                .starts_with("Reseller,Customer,Period")
        );
        assert_eq!(
            lines.next().unwrap(),
            "'@above,\"'=cmd|' /C calc'!A0,\"\"x\"\"\",2026-03-01,2026-03-31,1,2,3,4,"
        );
    }
}
