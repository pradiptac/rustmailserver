//! The job loops. A library, so that the integration tests can run them.

use std::{convert::Infallible, time::Duration};

use anyhow::Context;
use resellermail_api_common::health::HealthCheck;
use resellermail_billing::work::Worker;
use resellermail_payments::Lane;
use resellermail_runtime::repeat;
use tokio::task::JoinSet;

/// A renewal may wait for a wallet that others use, so several run at once.
const RENEWALS: usize = 2;
const HOUR: Duration = Duration::from_secs(3600);
const DAY: Duration = Duration::from_secs(24 * 3600);

/// Down once the balance of a wallet differs from its ledger.
pub struct BooksCheck(pub Worker);

#[async_trait::async_trait]
impl HealthCheck for BooksCheck {
    fn name(&self) -> &'static str {
        "wallet_ledger"
    }
    async fn check(&self) -> Result<(), String> {
        if self.0.books_right() {
            Ok(())
        } else {
            Err("a balance differs from its ledger".into())
        }
    }
}

/// Payment links, refunds and what the payment provider reports. Can be dropped
/// like [`work`].
pub async fn collect(worker: resellermail_payments::Worker, idle: Duration) -> anyhow::Result<()> {
    let mut loops = JoinSet::new();
    for lane in Lane::ALL {
        let worker = worker.clone();
        loops.spawn(repeat(idle, move || {
            let worker = worker.clone();
            async move { worker.run_once(lane).await }
        }));
    }
    first_end(loops).await
}

/// Runs until it is dropped, which is safe at any point: whatever was being
/// worked on becomes due again.
pub async fn work(worker: Worker, idle: Duration) -> anyhow::Result<()> {
    let mut loops: JoinSet<anyhow::Result<()>> = JoinSet::new();
    for _ in 0..RENEWALS {
        let worker = worker.clone();
        loops.spawn(repeat(idle, move || {
            let worker = worker.clone();
            async move { worker.renew_once().await }
        }));
    }
    let invoices = worker.clone();
    loops.spawn(repeat(HOUR, move || {
        let worker = invoices.clone();
        async move {
            // Looks at all charges, so a fault waits an hour as well.
            Ok::<_, Infallible>(worker.invoice_once().await.unwrap_or_else(|error| {
                tracing::error!(%error, "cannot write the monthly invoices");
                false
            }))
        }
    }));
    let vouchers = worker.clone();
    loops.spawn(repeat(HOUR, move || {
        let worker = vouchers.clone();
        async move { worker.write_missing_vouchers().await.map(|()| false) }
    }));
    loops.spawn(repeat(DAY, move || {
        let worker = worker.clone();
        // Nothing more to do today, whatever the result.
        async move { worker.compare_books().await.map(|_| false) }
    }));
    first_end(loops).await
}

/// They never end, except by a panic. The process then starts anew.
async fn first_end(mut loops: JoinSet<anyhow::Result<()>>) -> anyhow::Result<()> {
    loops
        .join_next()
        .await
        .context("no job loop")?
        .context("a job loop failed")?
}
