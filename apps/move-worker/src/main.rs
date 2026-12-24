//! Move worker: carries domains from one mail server to another. Its keys can open
//! every mailbox, so it runs only while a move needs it, and no other process has
//! them. `--wait` keeps it running.

use std::sync::Arc;

use anyhow::Context;
use resellermail_crypto::Sealer;
use resellermail_mail_engine::Movers;
use resellermail_mail_moves::{Pace, Worker};
use resellermail_move_worker::{Waits, work};
use resellermail_rbac::Db;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let stay = match std::env::args().nth(1).as_deref() {
        None => false,
        Some("--wait") => true,
        Some(other) => anyhow::bail!("unknown argument `{other}`; expected `--wait` or nothing"),
    };
    resellermail_runtime::run_worker_until_done("move-worker", |settings, pool| {
        let emails = settings
            .emails
            .as_ref()
            .context("the worker needs emails.encryption_keys")?;
        let zone = settings
            .mail_names
            .zone
            .as_deref()
            .context("the worker needs mail_names.zone")?;
        let names = settings.move_nodes()?.keys().cloned().collect();
        let movers: Arc<dyn Movers> =
            anyhow::bail!("this version cannot copy between mail servers");
        #[allow(unreachable_code)]
        let worker = Worker::new(
            Db::new(pool),
            movers,
            Sealer::new(&emails.encryption_keys)?,
            settings.portals()?,
            Some(zone),
            names,
            Pace::default(),
        );
        Ok((work(worker, Waits::default(), stay), Vec::new()))
    })
    .await
}
