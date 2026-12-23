//! Billing worker: renews subscriptions, blocks those that stay unpaid, and
//! compares the wallets with their ledgers.

use std::time::Duration;

use anyhow::Context;
use resellermail_billing::{emails::Emails, work::Worker};
use resellermail_billing_worker::{BooksCheck, work};
use resellermail_crypto::Sealer;
use resellermail_rbac::Db;

const IDLE: Duration = Duration::from_secs(2);

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    resellermail_runtime::run_worker_with_checks("billing-worker", |settings, pool| {
        let emails = settings
            .emails
            .as_ref()
            .context("the worker needs emails.encryption_keys and emails.portal_url")?;
        let emails = Emails::new(Sealer::new(&emails.encryption_keys)?, &emails.portal_url);
        let worker = Worker::new(Db::new(pool), emails);
        let check = Box::new(BooksCheck(worker.clone()));
        Ok((work(worker, IDLE), vec![check as _]))
    })
    .await
}
