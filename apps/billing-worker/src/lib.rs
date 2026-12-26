//! The job loops. A library, so that the integration tests can run them.

use std::{sync::Arc, time::Duration};

use anyhow::Context;
use resellermail_api_common::health::HealthCheck;
use resellermail_billing::{BillingError, work::Worker};
use resellermail_mail_moves::Watch;
use resellermail_payments::{Lane, Missing};
use resellermail_rbac::Db;
use resellermail_recovery::{Note, NoteKind, payments_due, store_payments};
use resellermail_runtime::{repeat, repeat_after};
use tokio::{
    sync::Semaphore,
    task::{JoinSet, spawn_blocking},
};

/// A renewal may wait for a wallet that others use, so several run at once.
const RENEWALS: usize = 2;
const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(3600);
const KEY_CHECK: Duration = Duration::from_secs(600);
/// For the largest document this takes a few seconds.
const WRITING_TAKES_AT_MOST: Duration = Duration::from_secs(90);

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
        loops.spawn(repeat(lane.name(), idle, move || {
            let worker = worker.clone();
            async move { worker.run_once(lane).await }
        }));
    }
    loops.spawn(repeat("payment_key", KEY_CHECK, move || {
        let worker = worker.clone();
        async move { worker.check_key().await.map(|()| false) }
    }));
    first_end(loops).await
}

/// Finds and settles the payments that the platform forgot when it was restored.
#[expect(clippy::print_stdout, reason = "a command that a person runs")]
pub async fn compare_payments(
    db: &Db,
    payments: Option<&resellermail_payments::Worker>,
    apply: bool,
) -> anyhow::Result<()> {
    let Some(due) = payments_due(db).await? else {
        println!("The platform was not restored. Nothing to do.");
        return Ok(());
    };
    if due.done {
        println!("The payments were compared already.");
        return Ok(());
    }
    if apply && !due.begun {
        anyhow::bail!(
            "start scripts/after-restore.sh: it compares the payments at the right moment"
        );
    }
    let mut notes = Vec::new();
    match payments {
        None => notes.push(Note {
            kind: NoteKind::Check,
            text: "Online payment is off, so there was nothing to compare.".into(),
        }),
        Some(payments) => {
            for found in payments.compare(due.since, apply).await? {
                notes.push(Note {
                    kind: match found.what {
                        Missing::Unknown => NoteKind::Decide,
                        Missing::Refund => NoteKind::Check,
                        Missing::Payment | Missing::Unwanted => NoteKind::Changed,
                    },
                    text: found.text,
                });
            }
        }
    }
    for note in &notes {
        println!("{note}");
    }
    if apply {
        store_payments(db, &notes).await?;
    }
    if payments.is_some() {
        println!("{}", compared(due.since, notes.len()));
    }
    Ok(())
}

fn compared(since: impl std::fmt::Display, differences: usize) -> String {
    let what = match differences {
        0 => "no differences".into(),
        1 => "1 difference".into(),
        many => format!("{many} differences"),
    };
    format!("Payments since {since}: {what}.")
}

/// Looks after domains that are closed for a move. The move worker is off most of
/// the time, and nobody would open them again if it dies. Can be dropped like
/// [`work`].
pub async fn watch_moves(watch: Watch) -> anyhow::Result<()> {
    let watch = Arc::new(watch);
    repeat("dead_moves", MINUTE, move || {
        let watch = watch.clone();
        async move {
            if watch.cancel_once().await? {
                return Ok(true);
            }
            watch.report().await?;
            Ok::<_, anyhow::Error>(false)
        }
    })
    .await
}

/// Writes the PDF files of documents, one at a time.
#[derive(Clone)]
pub struct Files {
    worker: Worker,
    /// Held by the thread that writes, because nobody can stop it: a second file
    /// is not begun while one takes too long.
    turn: Arc<Semaphore>,
}

impl Files {
    pub fn new(worker: Worker) -> Self {
        Self {
            worker,
            turn: Arc::new(Semaphore::new(1)),
        }
    }

    /// `false` if no file is due. A document that fails is tried again later,
    /// and nothing else waits for it.
    pub async fn write_once(&self) -> Result<bool, BillingError> {
        let Ok(turn) = Arc::clone(&self.turn).acquire_owned().await else {
            return Ok(false);
        };
        let Some(detail) = self.worker.next_file().await? else {
            return Ok(false);
        };
        let id = detail.document.id;
        let writing = spawn_blocking(move || {
            let _turn = turn;
            resellermail_documents_pdf::render(&detail)
        });
        let why = match tokio::time::timeout(WRITING_TAKES_AT_MOST, writing).await {
            Ok(Ok(Ok(bytes))) => {
                self.worker.store_file(id, &bytes).await?;
                return Ok(true);
            }
            Ok(Ok(Err(error))) => {
                tracing::error!(document = %id, %error, "a PDF file could not be written");
                "layout"
            }
            Ok(Err(error)) => {
                tracing::error!(document = %id, %error, "writing a PDF file stopped");
                "panic"
            }
            Err(_) => {
                tracing::error!(document = %id, "writing a PDF file takes too long");
                "timeout"
            }
        };
        self.worker.file_failed(id, why).await?;
        Ok(true)
    }
}

/// Runs until it is dropped, which is safe at any point: whatever was being
/// worked on becomes due again.
pub async fn work(worker: Worker, idle: Duration) -> anyhow::Result<()> {
    let mut loops: JoinSet<anyhow::Result<()>> = JoinSet::new();
    for _ in 0..RENEWALS {
        let worker = worker.clone();
        loops.spawn(repeat("renewals", idle, move || {
            let worker = worker.clone();
            async move { worker.renew_once().await }
        }));
    }
    let clock = worker.clone();
    loops.spawn(repeat("clock", MINUTE, move || {
        let worker = clock.clone();
        async move { worker.look_at_clock().await }
    }));
    let files = Files::new(worker.clone());
    loops.spawn(repeat("pdf_files", idle, move || {
        let files = files.clone();
        async move { files.write_once().await }
    }));
    let summaries = worker.clone();
    loops.spawn(repeat("billing_emails", MINUTE, move || {
        let worker = summaries.clone();
        async move { worker.summary_once().await }
    }));
    let orders = worker.clone();
    loops.spawn(repeat("old_orders", HOUR, move || {
        let worker = orders.clone();
        async move { worker.forget_once().await }
    }));
    let invoices = worker.clone();
    // Looks at all charges, so a fault waits an hour as well.
    loops.spawn(repeat_after("monthly_invoices", HOUR, HOUR, move || {
        let worker = invoices.clone();
        async move { worker.invoice_once().await }
    }));
    let vouchers = worker.clone();
    loops.spawn(repeat("vouchers", HOUR, move || {
        let worker = vouchers.clone();
        async move { worker.write_missing_vouchers().await.map(|()| false) }
    }));
    loops.spawn(repeat("wallet_ledger", HOUR, move || {
        let worker = worker.clone();
        // Nothing more to do now, whatever the result.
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

#[cfg(test)]
mod tests {
    use super::compared;

    #[test]
    fn the_number_of_differences_reads_well() {
        for (differences, text) in [
            (0, "Payments since then: no differences."),
            (1, "Payments since then: 1 difference."),
            (2, "Payments since then: 2 differences."),
        ] {
            assert_eq!(compared("then", differences), text);
        }
    }
}
