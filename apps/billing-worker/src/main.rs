//! Billing worker: renews subscriptions, blocks those that stay unpaid,
//! writes the PDF files of documents, compares the wallets with their ledgers,
//! and collects and returns money online. Because it always runs, it also opens
//! domains again whose move has died. `compare-payments [--apply]` finds the payments that
//! were lost when the platform was restored.

use std::{sync::Arc, time::Duration};

use resellermail_billing::{emails::Emails, work::Worker};
use resellermail_billing_worker::{BooksCheck, collect, compare_payments, watch_moves, work};
use resellermail_crypto::Sealer;
use resellermail_mail_moves::Watch;
use resellermail_payments::Razorpay;
use resellermail_rbac::Db;
use resellermail_runtime::{Parts, PgPool, Settings};

const SECRETS: [&str; 2] = ["emails.encryption_keys", "razorpay.key_secret"];
const IDLE: Duration = Duration::from_secs(2);

fn payments(
    settings: &Settings,
    pool: &PgPool,
) -> anyhow::Result<Option<resellermail_payments::Worker>> {
    let Some((id, secret)) = settings.razorpay.key() else {
        tracing::info!("no razorpay.key_id: online payment is off");
        return Ok(None);
    };
    let emails = settings.emails()?;
    let provider = Razorpay::new(&settings.razorpay.api_url, id, secret.clone())?;
    Ok(Some(resellermail_payments::Worker::new(
        Db::new(pool.clone()),
        Sealer::new(&emails.encryption_keys)?,
        Arc::new(provider),
    )))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let apply = match arguments.as_slice() {
        [] => None,
        ["compare-payments"] => Some(false),
        ["compare-payments", "--apply"] => Some(true),
        _ => anyhow::bail!("expected nothing or `compare-payments [--apply]`"),
    };
    if let Some(apply) = apply {
        return resellermail_runtime::run_command(&SECRETS, async move |settings, pool| {
            let payments = payments(settings, &pool)?;
            compare_payments(&Db::new(pool), payments.as_ref(), apply).await
        })
        .await;
    }
    resellermail_runtime::run_worker("billing-worker", &SECRETS, |settings, pool| {
        let emails = settings.emails()?;
        let sealer = || Sealer::new(&emails.encryption_keys);
        let payments = payments(settings, &pool)?;
        let payments = async move {
            match payments {
                Some(payments) => collect(payments, IDLE).await,
                None => std::future::pending().await,
            }
        };
        let watch = Watch::new(Db::new(pool.clone()), sealer()?, settings.portals()?);
        let mut worker = Worker::new(Db::new(pool), Emails::new(sealer()?, settings.portals()?));
        if settings.selling.elsewhere {
            tracing::info!("selling.elsewhere: another portal bills, so nothing is renewed here");
            worker = worker.sold_elsewhere();
        }
        let check = Box::new(BooksCheck(worker.clone()));
        let jobs = async move {
            tokio::select! {
                ended = work(worker, IDLE) => ended,
                ended = payments => ended,
                ended = watch_moves(watch) => ended,
            }
        };
        Ok(Parts {
            checks: vec![check],
            ..Parts::jobs(jobs)
        })
    })
    .await
}
