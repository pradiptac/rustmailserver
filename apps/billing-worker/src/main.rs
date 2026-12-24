//! Billing worker: renews subscriptions, blocks those that stay unpaid,
//! writes the PDF files of documents, compares the wallets with their ledgers,
//! and collects and returns money online. Because it always runs, it also opens
//! domains again whose move has died.

use std::{sync::Arc, time::Duration};

use anyhow::Context;
use resellermail_billing::{emails::Emails, work::Worker};
use resellermail_billing_worker::{BooksCheck, collect, watch_moves, work};
use resellermail_crypto::Sealer;
use resellermail_mail_moves::Watch;
use resellermail_payments::Razorpay;
use resellermail_rbac::Db;
use resellermail_runtime::Parts;

const IDLE: Duration = Duration::from_secs(2);

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    resellermail_runtime::run_worker("billing-worker", |settings, pool| {
        let emails = settings
            .emails
            .as_ref()
            .context("the worker needs emails.encryption_keys")?;
        let sealer = || Sealer::new(&emails.encryption_keys);
        let payments = match settings.razorpay.key() {
            Some((id, secret)) => {
                let provider = Razorpay::new(&settings.razorpay.api_url, id, secret.clone())?;
                let db = Db::new(pool.clone());
                Some(resellermail_payments::Worker::new(
                    db,
                    sealer()?,
                    Arc::new(provider),
                ))
            }
            None => {
                tracing::info!("no razorpay.key_id: online payment is off");
                None
            }
        };
        let payments = async move {
            match payments {
                Some(payments) => collect(payments, IDLE).await,
                None => std::future::pending().await,
            }
        };
        let watch = Watch::new(Db::new(pool.clone()), sealer()?, settings.portals()?);
        let worker = Worker::new(Db::new(pool), Emails::new(sealer()?, settings.portals()?));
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
