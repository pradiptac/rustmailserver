//! Invoices and vouchers for money that came or went. Money counts whether or
//! not its document can be written; what is missing is written later.

use resellermail_billing::{BillingError, documents};
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

use crate::work::Worker;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Paper {
    /// For a payment of a direct customer.
    Invoice,
    /// For a top-up.
    Voucher,
    /// For a refund.
    RefundVoucher,
}

/// Writes a document in the transaction of what it is about. If that fails,
/// everything else in the transaction stays.
pub(crate) async fn write(
    conn: &mut PgConnection,
    paper: Paper,
    id: Uuid,
) -> Result<(), sqlx::Error> {
    let mut inner = conn.begin().await?;
    let written: Result<_, BillingError> = match paper {
        Paper::Invoice => documents::for_payment(&mut inner, id).await,
        Paper::Voucher => documents::for_top_up(&mut inner, id).await,
        Paper::RefundVoucher => documents::for_refund(&mut inner, id).await,
    };
    match written {
        Ok(_) => inner.commit().await,
        Err(error) => {
            tracing::error!(%id, ?paper, %error, "a tax document could not be written");
            inner.rollback().await
        }
    }
}

impl Worker {
    /// Writes every document that could not be written when the money moved.
    pub async fn write_missing_documents(&self) -> Result<(), sqlx::Error> {
        // Refunds last: their voucher refers to the one of the payment.
        for paper in [Paper::Invoice, Paper::Voucher, Paper::RefundVoucher] {
            let mut after = Uuid::nil();
            loop {
                let ids = self.missing(paper, after).await?;
                let Some(last) = ids.last() else { break };
                after = *last;
                for id in ids {
                    let mut tx = self.db().begin_system().await?;
                    write(tx.conn(), paper, id).await?;
                    tx.commit().await?;
                }
            }
        }
        Ok(())
    }

    async fn missing(&self, paper: Paper, after: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
        let mut tx = self.db().begin_system().await?;
        match paper {
            Paper::Invoice => {
                sqlx::query_scalar!(
                    "SELECT p.id FROM billing.payments p
                     WHERE p.outcome = 'applied' AND p.buyer_customer_id IS NOT NULL AND p.id > $1
                       AND NOT EXISTS (SELECT 1 FROM billing.documents d
                                       WHERE d.payment_id = p.id AND d.kind = 'invoice')
                     ORDER BY p.id LIMIT 100",
                    after
                )
                .fetch_all(tx.conn())
                .await
            }
            Paper::Voucher => {
                // Only if vouchers were switched on when the money came.
                sqlx::query_scalar!(
                    "SELECT p.id FROM billing.payments p
                     WHERE p.outcome = 'applied' AND p.buyer_reseller_id IS NOT NULL AND p.id > $1
                       AND NOT EXISTS (SELECT 1 FROM billing.documents d
                                       WHERE d.payment_id = p.id AND d.kind = 'receipt_voucher')
                       AND (SELECT t.receipt_vouchers AND t.gstin IS NOT NULL
                            FROM billing.tax_settings t
                            WHERE t.valid_from <= (p.created_at AT TIME ZONE 'Asia/Kolkata')::date
                            ORDER BY t.valid_from DESC, t.id DESC LIMIT 1)
                     ORDER BY p.id LIMIT 100",
                    after
                )
                .fetch_all(tx.conn())
                .await
            }
            Paper::RefundVoucher => {
                sqlx::query_scalar!(
                    "SELECT r.id FROM billing.refunds r
                     JOIN billing.documents v ON v.payment_id = r.payment_id
                         AND v.kind = 'receipt_voucher'
                     WHERE r.status = 'done' AND r.id > $1
                       AND NOT EXISTS (SELECT 1 FROM billing.documents d WHERE d.refund_id = r.id)
                     ORDER BY r.id LIMIT 100",
                    after
                )
                .fetch_all(tx.conn())
                .await
            }
        }
    }
}
