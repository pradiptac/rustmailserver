//! Move worker: carries domains from one mail server to another. Its keys can open
//! every mailbox, so it runs only while a move needs it, and no other process has
//! them. `--wait` keeps it running. `redirections` only prints which domains each mail
//! server passes on to another one, for `scripts/after-restore.sh`. `restore-mailbox`
//! brings back the lost mail of one mailbox, for `scripts/restore-mailbox.sh`.
#![expect(clippy::print_stdout, reason = "commands that a person runs")]

use std::sync::Arc;

use anyhow::Context;
use resellermail_crypto::Sealer;
use resellermail_mail_engine::{MoveNode, StalwartMovers};
use resellermail_mail_moves::{Pace, Worker};
use resellermail_move_worker::{Waits, restore_mailbox, work};
use resellermail_rbac::Db;
use resellermail_runtime::{Parts, Settings};

fn nodes(settings: &Settings) -> anyhow::Result<Vec<MoveNode>> {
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
    Ok(nodes)
}

#[tokio::main]
#[expect(
    clippy::print_stdout,
    reason = "`redirections` is a command that a script reads"
)]
async fn main() -> anyhow::Result<()> {
    let stay = match std::env::args().nth(1).as_deref() {
        None => false,
        Some("--wait") => true,
        Some("redirections") => {
            return resellermail_runtime::run_command(async |settings, _| {
                for (node, domains) in StalwartMovers::new(nodes(settings)?)?
                    .redirections()
                    .await?
                {
                    println!("{node}={}", domains.join(","));
                }
                Ok(())
            })
            .await;
        }
        Some("restore-mailbox") => {
            let command = restore_mailbox::Command::parse(std::env::args().skip(2))?;
            return resellermail_runtime::run_command(async |settings, pool| {
                command.run(settings, Db::new(pool)).await
            })
            .await;
        }
        Some(other) => {
            anyhow::bail!(
                "unknown argument `{other}`; expected `--wait`, `redirections`, \
                 `restore-mailbox` or nothing"
            )
        }
    };
    resellermail_runtime::run_worker_until_done("move-worker", |settings, pool| {
        let emails = settings
            .emails
            .as_ref()
            .context("the worker needs emails.encryption_keys")?;
        let nodes = nodes(settings)?;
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
