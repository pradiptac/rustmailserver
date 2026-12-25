//! Periods of a subscription. Whole days in India; the last day is not included.

use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use time::{Date, Month};

use crate::BillingError;

/// Days a subscription keeps working without payment.
pub const GRACE_DAYS: i64 = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Interval {
    Month,
    Year,
}

impl Interval {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Month => "month",
            Self::Year => "year",
        }
    }
    pub fn parse(text: &str) -> Result<Self, BillingError> {
        match text {
            "month" => Ok(Self::Month),
            "year" => Ok(Self::Year),
            _ => Err(BillingError::Data("interval")),
        }
    }
}

/// `anchor` is the day of the month on which periods start. After a shorter
/// month they return to it: 31 January, 28 February, 31 March.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Period {
    pub start: Date,
    pub end: Date,
    pub anchor: u8,
}

impl Period {
    /// The first period of a subscription.
    pub fn from(start: Date, interval: Interval) -> Result<Self, BillingError> {
        Self::after(start, start.day(), interval)
    }

    /// The period that follows one that ended on `start`.
    pub fn after(start: Date, anchor: u8, interval: Interval) -> Result<Self, BillingError> {
        let (year, month) = match interval {
            Interval::Year => (start.year() + 1, start.month()),
            Interval::Month if start.month() == Month::December => {
                (start.year() + 1, Month::January)
            }
            Interval::Month => (start.year(), start.month().next()),
        };
        let day = anchor.min(month.length(year));
        let end =
            Date::from_calendar_date(year, month, day).map_err(|_| BillingError::Data("period"))?;
        Ok(Self { start, end, anchor })
    }

    pub fn days(&self) -> i64 {
        (self.end - self.start).whole_days()
    }

    /// Days from `day` to the end, that day included. More than the period has if
    /// it was paid early and begins later than `day`.
    pub fn days_left(&self, day: Date) -> i64 {
        (self.end - day).whole_days().max(0)
    }
}

/// Year in which the Indian financial year of `day` starts.
pub fn fiscal_year(day: Date) -> i32 {
    if u8::from(day.month()) >= 4 {
        day.year()
    } else {
        day.year() - 1
    }
}

/// Today in India, for the whole transaction the same.
pub async fn today(conn: &mut PgConnection) -> Result<Date, sqlx::Error> {
    sqlx::query_scalar!(r#"SELECT billing.today() AS "today!""#)
        .fetch_one(conn)
        .await
}

/// Whether something may happen only because time has passed. Not for three days after the
/// clock jumped. Ask it in the transaction that does the work and that reads [`today`].
pub(crate) async fn time_is_sure(conn: &mut PgConnection) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(r#"SELECT infrastructure.time_is_sure() AS "sure!""#)
        .fetch_one(conn)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> Date {
        let format = time::format_description::well_known::Iso8601::DATE;
        Date::parse(text, &format).unwrap()
    }

    fn ends(start: &str, interval: Interval, count: usize) -> Vec<String> {
        let mut period = Period::from(day(start), interval).unwrap();
        (0..count)
            .map(|_| {
                let end = period.end;
                period = Period::after(end, period.anchor, interval).unwrap();
                end.to_string()
            })
            .collect()
    }

    #[test]
    fn periods_return_to_their_day() {
        assert_eq!(
            ends("2027-12-31", Interval::Month, 4),
            ["2028-01-31", "2028-02-29", "2028-03-31", "2028-04-30"]
        );
        assert_eq!(
            ends("2026-11-15", Interval::Month, 2),
            ["2026-12-15", "2027-01-15"]
        );
        assert_eq!(
            ends("2028-02-29", Interval::Year, 4),
            ["2029-02-28", "2030-02-28", "2031-02-28", "2032-02-29"]
        );
    }

    #[test]
    fn periods_follow_each_other_without_gaps() {
        for offset in 0..800 {
            let start = day("2027-01-01") + time::Duration::days(offset);
            for (interval, range) in [(Interval::Month, 28..=31), (Interval::Year, 365..=366)] {
                let first = Period::from(start, interval).unwrap();
                let second = Period::after(first.end, first.anchor, interval).unwrap();
                assert!(range.contains(&first.days()), "{first:?}");
                assert!(range.contains(&second.days()), "{second:?}");
                assert_eq!(first.days_left(first.start), first.days());
                assert_eq!(first.days_left(first.end), 0);
            }
        }
    }

    #[test]
    fn financial_years_start_in_april() {
        assert_eq!(fiscal_year(day("2027-03-31")), 2026);
        assert_eq!(fiscal_year(day("2027-04-01")), 2027);
        assert_eq!(fiscal_year(day("2027-12-31")), 2027);
    }
}
