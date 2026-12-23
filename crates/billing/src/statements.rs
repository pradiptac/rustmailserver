//! What was charged, for the seller and the buyer of each charge. Nobody sees
//! what the level above or below it charges.

use resellermail_core::{Page, PageRequest};
use resellermail_rbac::{Db, Identity, Permission};
use resellermail_tenants::resolve_reseller;
use serde::{Deserialize, Serialize};
use time::{Date, Month, OffsetDateTime};
use uuid::Uuid;

use crate::BillingError;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    /// The caller is the seller.
    Sale,
    /// The caller is the buyer.
    Purchase,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Statement {
    pub id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    pub side: Side,
    /// Buyer, if it is a reseller.
    pub reseller: Option<Uuid>,
    /// Whose subscription it is about. Absent if the caller cannot see this
    /// customer any more.
    pub customer: Option<Uuid>,
    /// `start`, `renewal`, `change` or `grace`.
    pub kind: String,
    pub description: String,
    pub period_start: Date,
    /// The first day that is not included.
    pub period_end: Date,
    pub net_minor: i64,
    pub tax_rate_bp: i32,
    pub cgst_minor: i64,
    pub sgst_minor: i64,
    pub igst_minor: i64,
    pub total_minor: i64,
    /// Of the platform; other sellers write their own.
    pub invoice: Option<Uuid>,
}

#[derive(Clone, Debug, Default)]
pub struct StatementFilter {
    /// First day of a month in India.
    pub month: Option<Date>,
    /// Only what this reseller bought.
    pub reseller: Option<Uuid>,
}

/// `2027-01` as its first day.
pub fn parse_month(text: &str) -> Result<Date, BillingError> {
    let parse = || {
        let (year, month) = text.split_once('-')?;
        if (year.len(), month.len()) != (4, 2) || !text.is_ascii() || text.contains('+') {
            return None;
        }
        let month = Month::try_from(month.parse::<u8>().ok()?).ok()?;
        let year = year.parse::<i32>().ok().filter(|year| *year >= 2000)?;
        Date::from_calendar_date(year, month, 1).ok()
    };
    parse().ok_or(BillingError::Invalid {
        field: "month",
        message: "Enter a month like 2027-01.",
    })
}

/// Newest first.
pub async fn list(
    db: &Db,
    actor: &Identity,
    filter: &StatementFilter,
    page: PageRequest,
) -> Result<Page<Statement>, BillingError> {
    actor.require(Permission::BillingRead)?;
    let mut tx = db.begin(actor.scope()).await?;
    if let Some(reseller) = filter.reseller {
        resolve_reseller(&mut tx, reseller).await?;
    }
    let scope = tx.scope().filter();
    let rows = sqlx::query!(
        r#"SELECT c.id, c.created_at,
                  coalesce(($1 AND c.seller_id IS NULL) OR c.seller_id = $2, false) AS "sale!",
                  c.buyer_reseller_id,
                  (SELECT u.id FROM billing.subscriptions s
                   JOIN customer.customers u ON u.id = s.customer_id
                   WHERE s.id = c.subscription_id AND ($1 OR u.id = $3
                       OR u.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                            WHERE ancestor_id = $2))) AS customer,
                  c.kind, c.description, c.period_start, c.period_end, c.net_minor, c.tax_rate_bp,
                  c.cgst_minor, c.sgst_minor, c.igst_minor, c.total_minor,
                  (SELECT i.document_id FROM billing.document_items i WHERE i.charge_id = c.id)
                      AS invoice
           FROM billing.charges c
           WHERE (($1 AND c.seller_id IS NULL) OR c.seller_id = $2 OR c.buyer_reseller_id = $2
                  OR c.buyer_customer_id = $3)
             AND ($4::uuid IS NULL OR c.buyer_reseller_id = $4)
             AND ($5::date IS NULL
                  OR (c.created_at >= $5::date::timestamp AT TIME ZONE 'Asia/Kolkata'
                      AND c.created_at < ($5::date + interval '1 month')
                          AT TIME ZONE 'Asia/Kolkata'))
             AND ($6::uuid IS NULL OR c.id < $6)
           ORDER BY c.id DESC LIMIT $7"#,
        scope.all,
        scope.reseller,
        scope.customer,
        filter.reseller,
        filter.month,
        page.before,
        page.limit + 1
    )
    .fetch_all(tx.conn())
    .await?;
    tx.commit().await?;
    let page = Page::from_rows(rows, page.limit, |row| row.id);
    Ok(Page {
        next: page.next,
        items: page
            .items
            .into_iter()
            .map(|row| Statement {
                id: row.id,
                created_at: row.created_at,
                side: if row.sale { Side::Sale } else { Side::Purchase },
                reseller: row.buyer_reseller_id,
                customer: row.customer,
                kind: row.kind,
                description: row.description,
                period_start: row.period_start,
                period_end: row.period_end,
                net_minor: row.net_minor,
                tax_rate_bp: row.tax_rate_bp,
                cgst_minor: row.cgst_minor,
                sgst_minor: row.sgst_minor,
                igst_minor: row.igst_minor,
                total_minor: row.total_minor,
                invoice: row.invoice,
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_months() {
        assert_eq!(parse_month("2027-01").unwrap().to_string(), "2027-01-01");
        for bad in [
            "",
            "2027",
            "2027-13",
            "2027-1",
            "27-01",
            "2027-01-01",
            "+027-01",
            "2027-+1",
        ] {
            assert!(parse_month(bad).is_err(), "{bad}");
        }
    }
}
