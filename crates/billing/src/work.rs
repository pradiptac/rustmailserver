//! Work of the billing worker on subscriptions and wallets.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use resellermail_monitoring::{Finding, report};
use resellermail_rbac::Db;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{BillingError, documents, emails::Emails, period::today, renew, summaries};

/// Another worker takes over after this time. Longer than any step.
const LEASE_SECONDS: f64 = 120.0;
const STEP_TIMEOUT: Duration = Duration::from_secs(90);

/// Renews subscriptions and compares wallets with their ledgers. Every step is
/// one transaction, so it can be interrupted at any point.
#[derive(Clone)]
pub struct Worker {
    db: Db,
    emails: Arc<Emails>,
    /// Whether the last comparison found every balance right.
    books_right: Arc<AtomicBool>,
    elsewhere: bool,
}

struct Claimed {
    id: Uuid,
    customer_id: Uuid,
    failures: i16,
    /// To notice a request that arrives during the work.
    next_run_at: OffsetDateTime,
}

/// 10 s, 20 s, 40 s, ... up to one hour.
fn backoff(failures: i16) -> f64 {
    f64::from(10 << i32::from(failures.clamp(0, 9))).min(3600.0)
}

impl Worker {
    pub fn new(db: Db, emails: Emails) -> Self {
        Self {
            db,
            emails: Arc::new(emails),
            books_right: Arc::new(AtomicBool::new(true)),
            elsewhere: false,
        }
    }

    /// Another portal bills. Then nobody is asked to pay, warned or blocked here. Charges and
    /// payments of before still get their invoices, and the books are still compared.
    #[must_use]
    pub const fn sold_elsewhere(mut self) -> Self {
        self.elsewhere = true;
        self
    }

    pub(crate) const fn db(&self) -> &Db {
        &self.db
    }

    /// Sends one summary to the administrators of a reseller. `false` if none is
    /// due.
    pub async fn summary_once(&self) -> Result<bool, BillingError> {
        if self.elsewhere {
            return summaries::forget_waiting(&self.db).await;
        }
        summaries::send(&self.db, &self.emails).await
    }

    /// Ends one first order that was never paid, which blocks nobody. `false` if there is none.
    pub async fn forget_once(&self) -> Result<bool, BillingError> {
        renew::forget_unpaid_order(&self.db).await
    }

    /// Looks after the subscription that is due first. `false` if there is none.
    /// `Err` means that the result could not be stored; the work comes back.
    pub async fn renew_once(&self) -> Result<bool, sqlx::Error> {
        if self.elsewhere {
            return Ok(false);
        }
        let Some(due) = self.claim().await? else {
            return Ok(false);
        };
        let step = renew::step(&self.db, &self.emails, due.id, due.customer_id);
        let kind = match tokio::time::timeout(STEP_TIMEOUT, step).await {
            Ok(Ok(())) => return Ok(true),
            Ok(Err(error)) => {
                tracing::error!(subscription_id = %due.id, %error, failures = due.failures + 1,
                    "a subscription could not be looked after");
                error_kind(&error)
            }
            Err(_) => {
                tracing::error!(subscription_id = %due.id, failures = due.failures + 1,
                    "a subscription took too long");
                "timeout"
            }
        };
        let mut tx = self.db.begin_system().await?;
        // A request that came in meanwhile keeps its time.
        sqlx::query!(
            "UPDATE billing.subscriptions SET
                 leased_until = NULL,
                 next_run_at = CASE WHEN next_run_at = $2
                                    THEN now() + make_interval(secs => $3) ELSE next_run_at END,
                 failures = least(failures + 1, 1000), last_error = $4
             WHERE id = $1",
            due.id,
            due.next_run_at,
            backoff(due.failures),
            kind
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    async fn claim(&self) -> Result<Option<Claimed>, sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        let claimed = sqlx::query_as!(
            Claimed,
            "WITH due AS (
                 SELECT id FROM billing.subscriptions
                 WHERE status IN ('active', 'grace', 'blocked') AND next_run_at <= now()
                   -- Those that `renew::step` leaves alone while the clock may be wrong.
                   AND ((status <> 'active' AND NOT cancel_at_period_end)
                        OR (SELECT infrastructure.time_is_sure()))
                   AND (leased_until IS NULL OR leased_until <= now())
                 ORDER BY next_run_at LIMIT 1 FOR UPDATE SKIP LOCKED
             )
             UPDATE billing.subscriptions s SET leased_until = now() + make_interval(secs => $1)
             FROM due WHERE s.id = due.id
             RETURNING s.id, s.customer_id, s.failures, s.next_run_at",
            LEASE_SECONDS
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(claimed)
    }

    /// While the clock may be wrong, nobody pays or is blocked. The monitoring worker looks as
    /// well, but the bills must not depend on that. `true` if there is more to put right, see
    /// [`Db::put_times_right`].
    pub async fn look_at_clock(&self) -> Result<bool, sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        let until = sqlx::query_scalar!("SELECT infrastructure.clock_seen()")
            .fetch_one(tx.conn())
            .await?;
        tx.commit().await?;
        if let Some(until) = until {
            tracing::warn!(%until, "the clock jumped: until then no bill is due and nothing \
                old is destroyed");
        }
        // On its own: if it fails, somebody has looked all the same.
        self.db.put_times_right().await
    }

    /// Writes one missing invoice of an earlier month. `false` if there is none.
    pub async fn invoice_once(&self) -> Result<bool, BillingError> {
        let mut tx = self.db.begin_system().await?;
        let day = today(tx.conn()).await?;
        documents::monthly_in(tx, day).await
    }

    /// Writes the receipt vouchers that could not be written when a person entered
    /// the money, or took it back.
    pub async fn write_missing_vouchers(&self) -> Result<(), sqlx::Error> {
        let mut after = Uuid::nil();
        loop {
            let mut tx = self.db.begin_system().await?;
            let open = sqlx::query_scalar!(
                "SELECT entry_id FROM billing.payment_reversals
                 WHERE settled_at IS NULL AND entry_id > $1 ORDER BY entry_id LIMIT 100",
                after
            )
            .fetch_all(tx.conn())
            .await?;
            tx.commit().await?;
            let Some(last) = open.last() else { break };
            after = *last;
            for entry in open {
                let mut tx = self.db.begin_system().await?;
                documents::try_reversal(tx.conn(), entry).await?;
                tx.commit().await?;
            }
        }
        let mut after = Uuid::nil();
        loop {
            let mut tx = self.db.begin_system().await?;
            // Only if vouchers were switched on when the money came.
            let entries = sqlx::query_scalar!(
                "SELECT l.id FROM reseller.wallet_ledger l
                 JOIN reseller.resellers r ON r.id = l.reseller_id
                 WHERE l.kind = 'manual_payment' AND r.parent_id IS NULL AND l.id > $1
                   AND NOT EXISTS (SELECT 1 FROM billing.documents d WHERE d.ledger_entry_id = l.id)
                   AND (SELECT t.receipt_vouchers AND t.gstin IS NOT NULL
                        FROM billing.tax_settings t
                        WHERE t.valid_from <= (l.created_at AT TIME ZONE 'Asia/Kolkata')::date
                        ORDER BY t.valid_from DESC, t.id DESC LIMIT 1)
                 ORDER BY l.id LIMIT 100",
                after
            )
            .fetch_all(tx.conn())
            .await?;
            tx.commit().await?;
            let Some(last) = entries.last() else {
                return Ok(());
            };
            after = *last;
            for entry in entries {
                let mut tx = self.db.begin_system().await?;
                documents::try_manual_payment(tx.conn(), entry).await?;
                tx.commit().await?;
            }
        }
    }

    /// Compares every balance with the sum of its ledger.
    pub async fn compare_books(&self) -> Result<bool, sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        let wrong = sqlx::query!(
            r#"SELECT w.reseller_id, w.balance_minor, coalesce(l.total, 0)::bigint AS "ledger!"
               FROM reseller.reseller_wallets w
               LEFT JOIN (SELECT reseller_id, sum(credit_minor - debit_minor) AS total
                          FROM reseller.wallet_ledger GROUP BY reseller_id) l USING (reseller_id)
               WHERE w.balance_minor <> coalesce(l.total, 0)"#
        )
        .fetch_all(tx.conn())
        .await?;
        let number = i64::try_from(wrong.len()).unwrap_or(i64::MAX);
        report(tx.conn(), Finding::WalletsDiffer, number).await?;
        tx.commit().await?;
        for wallet in &wrong {
            tracing::error!(reseller_id = %wallet.reseller_id, balance = wallet.balance_minor,
                ledger = wallet.ledger, "the balance of a wallet differs from its ledger");
        }
        self.books_right.store(wrong.is_empty(), Ordering::Relaxed);
        Ok(wrong.is_empty())
    }

    /// The result of the last comparison, for the readiness check.
    pub fn books_right(&self) -> bool {
        self.books_right.load(Ordering::Relaxed)
    }
}

const fn error_kind(error: &BillingError) -> &'static str {
    match error {
        BillingError::Database(_) => "database",
        _ => "internal",
    }
}
