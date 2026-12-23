//! Prepaid money of resellers. Only `reseller.post_wallet_entry` can change a
//! balance, and only together with an entry in the ledger.

use resellermail_core::UserId;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::BillingError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    TopUp,
    /// Money that arrived outside of the platform, for example by bank transfer.
    ManualPayment,
    /// A correction. No money arrived.
    ManualCredit,
    ManualDebit,
    Charge,
    /// Money paid back. Never out of credit.
    Refund,
    /// The provider refused the refund.
    RefundReturned,
    /// A lost dispute. Booked even if the balance is too low.
    Dispute,
    DisputeReturned,
}

impl EntryKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TopUp => "top_up",
            Self::ManualPayment => "manual_payment",
            Self::ManualCredit => "manual_credit",
            Self::ManualDebit => "manual_debit",
            Self::Charge => "charge",
            Self::Refund => "refund",
            Self::RefundReturned => "refund_returned",
            Self::Dispute => "dispute",
            Self::DisputeReturned => "dispute_returned",
        }
    }
    const fn is_credit(self) -> bool {
        matches!(
            self,
            Self::TopUp
                | Self::ManualPayment
                | Self::ManualCredit
                | Self::RefundReturned
                | Self::DisputeReturned
        )
    }
}

pub struct Entry<'a> {
    pub kind: EntryKind,
    /// Always positive; the kind says in which direction.
    pub amount: i64,
    /// Used once for each kind.
    pub reference: &'a str,
    pub description: &'a str,
    /// `None` for the system.
    pub actor: Option<UserId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Posted {
    Done,
    /// The same entry exists already.
    Repeated,
    /// Balance and credit do not cover it. Nothing happened.
    Insufficient,
}

/// Locks the wallet until the transaction ends. Needs the system scope.
pub async fn post(
    conn: &mut PgConnection,
    reseller: Uuid,
    entry: &Entry<'_>,
) -> Result<Posted, BillingError> {
    post_with_key(conn, reseller, entry, None).await
}

/// The same for something a person enters. `key` names the request.
pub async fn post_with_key(
    conn: &mut PgConnection,
    reseller: Uuid,
    entry: &Entry<'_>,
    key: Option<&str>,
) -> Result<Posted, BillingError> {
    if entry.amount <= 0 {
        return Err(BillingError::Data("amount of a wallet entry"));
    }
    let amount = if entry.kind.is_credit() {
        entry.amount
    } else {
        -entry.amount
    };
    let result = sqlx::query_scalar!(
        r#"SELECT reseller.post_wallet_entry($1, $2, $3, $4, $5, $6, $7, $8) AS "result!""#,
        Uuid::now_v7(),
        reseller,
        entry.kind.as_str(),
        amount,
        entry.reference,
        entry.description,
        entry.actor.map(UserId::as_uuid),
        key
    )
    .fetch_one(conn)
    .await?;
    match result.as_str() {
        "posted" => Ok(Posted::Done),
        "repeated" => Ok(Posted::Repeated),
        "insufficient" => Ok(Posted::Insufficient),
        "mismatch" => Err(BillingError::Conflict(
            "This reference was already used for another amount.",
        )),
        _ => Err(BillingError::Data("result of a wallet entry")),
    }
}
