//! Move worker: carries domains from one mail server to another. Its keys can open
//! every mailbox, so it runs only while a move needs it, and no other process has
//! them. `--wait` keeps it running.

use std::sync::Arc;

use anyhow::Context;
use resellermail_crypto::Sealer;
use resellermail_mail_engine::{MoveNode, StalwartMovers};
use resellermail_mail_moves::{Pace, Worker};
use resellermail_move_worker::{Waits, work};
use resellermail_rbac::Db;
use resellermail_runtime::Parts;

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
        let mut nodes = Vec::new();
        for (name, node) in settings.move_nodes()? {
            nodes.push(MoveNode {
                name: name.clone(),
                base_url: node.base_url.clone(),
                move_key: node.api_key.clone(),
                provisioning_key: node.provisioning_key.clone(),
                ca_certificate: resellermail_runtime::ca(node.ca_certificate_path.as_deref())?,
            });
        }
        let names = nodes.iter().map(|node| node.name.clone()).collect();
        let worker = Worker::new(
            Db::new(pool),
            Arc::new(StalwartMovers::new(nodes)?),
            Sealer::new(&emails.encryption_keys)?,
            settings.portals()?,
            names,
            Pace::default(),
        );
        Ok(Parts::jobs(work(worker, Waits::default(), stay)))
    })
    .await
}
