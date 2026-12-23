//! Billing worker: renews subscriptions, blocks those that stay unpaid,
//! writes the PDF files of documents, compares the wallets with their ledgers,
//! and collects and returns money online.

use std::{sync::Arc, time::Duration};

use anyhow::Context;
use resellermail_billing::{emails::Emails, work::Worker};
use resellermail_billing_worker::{BooksCheck, collect, work};
use resellermail_crypto::Sealer;
use resellermail_payments::Razorpay;
use resellermail_rbac::Db;

const IDLE: Duration = Duration::from_secs(2);

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    resellermail_runtime::run_worker_with_checks("billing-worker", |settings, pool| {
        let emails = settings
            .emails
            .as_ref()
            .context("the worker needs emails.encryption_keys and emails.portal_url")?;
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
        let worker = Worker::new(Db::new(pool), Emails::new(sealer()?, &emails.portal_url));
        let check = Box::new(BooksCheck(worker.clone()));
        let jobs = async move {
            tokio::select! {
                ended = work(worker, IDLE) => ended,
                ended = payments => ended,
            }
        };
        Ok((jobs, vec![check as _]))
    })
    .await
}
