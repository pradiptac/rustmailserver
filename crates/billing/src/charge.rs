//! Who pays whom for a customer, and taking it from the wallets.
//!
//! Everything here needs the system scope: a reseller neither sees nor locks
//! what is above it. Never pass on prices of a higher level.
//!
//! Locks are always taken in this order: customer, subscription, resellers from
//! the bottom up, their wallets from the bottom up, payment, number series.

use resellermail_core::UserId;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use time::Date;
use uuid::Uuid;

use crate::{
    BillingError,
    money::{Tax, sum},
    wallet::{self, EntryKind, Posted},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Buyer {
    Reseller(Uuid),
    /// Directly under the platform.
    Customer(Uuid),
}

impl Buyer {
    pub const fn reseller(self) -> Option<Uuid> {
        match self {
            Self::Reseller(id) => Some(id),
            Self::Customer(_) => None,
        }
    }
    pub const fn customer(self) -> Option<Uuid> {
        match self {
            Self::Customer(id) => Some(id),
            Self::Reseller(_) => None,
        }
    }
}

/// One sale in the chain above a customer. The seller is a master, or `None` for
/// the platform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub seller: Option<Uuid>,
    pub buyer: Buyer,
}

/// Everything that is charged for a customer, from the bottom up. What a
/// reseller takes from its own customer is not part of it.
pub async fn chain(conn: &mut PgConnection, customer: Uuid) -> Result<Vec<Link>, BillingError> {
    let resellers = sqlx::query_scalar!(
        "SELECT h.ancestor_id FROM customer.customers c
         JOIN reseller.reseller_hierarchy h ON h.descendant_id = c.reseller_id
         WHERE c.id = $1 ORDER BY h.depth",
        customer
    )
    .fetch_all(conn)
    .await?;
    if resellers.is_empty() {
        return Ok(vec![Link {
            seller: None,
            buyer: Buyer::Customer(customer),
        }]);
    }
    Ok(resellers
        .iter()
        .enumerate()
        .map(|(level, &buyer)| Link {
            seller: resellers.get(level + 1).copied(),
            buyer: Buyer::Reseller(buyer),
        })
        .collect())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ChargeKind {
    /// The first period, also after a block.
    Start,
    Renewal,
    /// More within a running period.
    Change,
    /// Days that were used before a late payment.
    Grace,
}

impl ChargeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Renewal => "renewal",
            Self::Change => "change",
            Self::Grace => "grace",
        }
    }
}

/// One amount between a seller and a buyer. Stored with a payment request, so
/// that what is paid is what was shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    pub seller: Option<Uuid>,
    pub buyer: Buyer,
    pub kind: ChargeKind,
    /// Makes the charge unique within its subscription and seller, for example
    /// `renewal:2027-01-31`.
    pub reference: String,
    pub description: String,
    pub period_start: Date,
    pub period_end: Date,
    pub net: i64,
    pub tax: Tax,
    pub sac: Option<String>,
    pub seller_state: Option<String>,
    pub buyer_state: Option<String>,
}

impl Line {
    pub fn total(&self) -> Result<i64, BillingError> {
        sum([self.net, self.tax.total()?])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Charged {
    Done,
    /// The wallet of this reseller is too low. Nothing was charged; the
    /// transaction must not be committed.
    Insufficient(Uuid),
}

/// Charges all lines or, on [`Charged::Insufficient`] or an error, none, because
/// the caller then drops the transaction. Repeating a charge has no effect. The
/// customer and the subscription must be locked.
///
/// Lines of a direct customer have no wallet: call this only with the payment
/// that covers them.
pub async fn charge(
    conn: &mut PgConnection,
    subscription: Uuid,
    lines: &[Line],
    actor: Option<UserId>,
) -> Result<Charged, BillingError> {
    // Keeps all of them from being closed meanwhile, and before any wallet.
    let mut buyers: Vec<Uuid> = Vec::new();
    for line in lines {
        if let Some(reseller) = line.buyer.reseller()
            && !buyers.contains(&reseller)
        {
            buyers.push(reseller);
        }
    }
    // The bottom one is the deepest in the tree. Lines may come in any order.
    let buyers = sqlx::query_scalar!(
        r#"SELECT h.descendant_id FROM reseller.reseller_hierarchy h
           WHERE h.descendant_id = ANY($1)
           GROUP BY h.descendant_id ORDER BY max(h.depth) DESC, h.descendant_id"#,
        &buyers
    )
    .fetch_all(&mut *conn)
    .await?;
    for reseller in &buyers {
        sqlx::query!(
            "SELECT id FROM reseller.resellers WHERE id = $1 FOR SHARE",
            reseller
        )
        .fetch_optional(&mut *conn)
        .await?;
    }
    for reseller in &buyers {
        for line in lines {
            if line.buyer == Buyer::Reseller(*reseller)
                && !charge_line(conn, subscription, line, actor).await?
            {
                return Ok(Charged::Insufficient(*reseller));
            }
        }
    }
    for line in lines {
        if line.buyer.customer().is_some() {
            charge_line(conn, subscription, line, actor).await?;
        }
    }
    Ok(Charged::Done)
}

/// `false` if the wallet is too low.
async fn charge_line(
    conn: &mut PgConnection,
    subscription: Uuid,
    line: &Line,
    actor: Option<UserId>,
) -> Result<bool, BillingError> {
    let id = Uuid::now_v7();
    let total = line.total()?;
    let added = sqlx::query!(
        "INSERT INTO billing.charges (id, subscription_id, seller_id, buyer_reseller_id,
             buyer_customer_id, kind, reference, description, period_start, period_end, net_minor,
             tax_rate_bp, cgst_minor, sgst_minor, igst_minor, total_minor, sac, seller_state,
             buyer_state)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18,
             $19)
         ON CONFLICT (subscription_id, seller_id, reference) DO NOTHING",
        id,
        subscription,
        line.seller,
        line.buyer.reseller(),
        line.buyer.customer(),
        line.kind.as_str(),
        line.reference,
        line.description,
        line.period_start,
        line.period_end,
        line.net,
        line.tax.rate_bp,
        line.tax.cgst,
        line.tax.sgst,
        line.tax.igst,
        total,
        line.sac,
        line.seller_state,
        line.buyer_state
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    let Some(reseller) = line.buyer.reseller() else {
        return Ok(true);
    };
    if added == 0 || total == 0 {
        return Ok(true);
    }
    let entry = wallet::Entry {
        kind: EntryKind::Charge,
        amount: total,
        reference: &id.to_string(),
        description: &line.description,
        actor,
    };
    match wallet::post(conn, reseller, &entry).await? {
        Posted::Done => Ok(true),
        Posted::Insufficient => Ok(false),
        Posted::Repeated => Err(BillingError::Data("a new charge was already in the ledger")),
    }
}
