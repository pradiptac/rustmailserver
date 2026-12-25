//! Move worker: carries domains from one mail server to another. Its keys can open
//! every mailbox, so it runs only while a move needs it, and no other process has
//! them. `--wait` keeps it running. `redirections` only prints which domains each mail
//! server passes on to another one. `pass-on` lets restored servers pass on again what
//! has moved away, and `settle` ends the hold of a domain. All three are for
//! `scripts/after-restore.sh`. `restore-mailbox` brings back the lost mail of one mailbox,
//! for `scripts/restore-mailbox.sh`.
#![expect(clippy::print_stdout, reason = "commands that a person runs")]

use std::{collections::BTreeMap, sync::Arc};

use anyhow::Context;
use resellermail_crypto::Sealer;
use resellermail_mail_engine::{MailEngine, MoveNode, StalwartEngine, StalwartMovers};
use resellermail_mail_moves::{Pace, Worker};
use resellermail_move_worker::{Waits, restore_mailbox, work};
use resellermail_rbac::Db;
use resellermail_recovery::{AfterRestore, Note, Place};
use resellermail_runtime::{Parts, Settings};

/// What its container has, for its commands as well.
const SECRETS: [&str; 2] = ["move_nodes", "emails.encryption_keys"];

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

/// With the keys that this process has anyway: those of the provisioning worker, and those
/// that change what a server passes on.
fn after_restore(settings: &Settings, db: Db) -> anyhow::Result<AfterRestore> {
    let nodes = nodes(settings)?;
    let mut engines: BTreeMap<String, Arc<dyn MailEngine>> = BTreeMap::new();
    for node in &nodes {
        let engine = StalwartEngine::new(
            &node.base_url,
            node.provisioning_key.clone(),
            node.ca_certificate.as_deref(),
        )?;
        engines.insert(node.name.clone(), Arc::new(engine));
    }
    let movers = Arc::new(StalwartMovers::new(nodes)?);
    Ok(AfterRestore::new(db, engines).with_movers(movers))
}

fn show(notes: &[Note]) {
    for note in notes {
        println!("{note}");
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let stay = match std::env::args().nth(1).as_deref() {
        None => false,
        Some("--wait") => true,
        Some("redirections") => {
            return resellermail_runtime::run_command(&SECRETS, async |settings, _| {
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
        Some("pass-on") => {
            return resellermail_runtime::run_command(&SECRETS, async |settings, pool| {
                show(&after_restore(settings, Db::new(pool))?.pass_on().await?);
                Ok(())
            })
            .await;
        }
        Some("settle") => {
            const USAGE: &str = "expected: settle NAME --on SERVER | --go-on";
            let name = std::env::args().nth(2).context(USAGE)?;
            let how: Vec<String> = std::env::args().skip(3).collect();
            let place = Place::from_arguments(&how).context(USAGE)?;
            return resellermail_runtime::run_command(&SECRETS, async |settings, pool| {
                let all = after_restore(settings, Db::new(pool))?;
                let notes = all.settle(&name, place).await?;
                println!("{name} is no longer held.");
                show(&notes);
                Ok(())
            })
            .await;
        }
        Some("restore-mailbox") => {
            let command = restore_mailbox::Command::parse(std::env::args().skip(2))?;
            return resellermail_runtime::run_command(&SECRETS, async |settings, pool| {
                command.run(settings, Db::new(pool)).await
            })
            .await;
        }
        Some(other) => {
            anyhow::bail!(
                "unknown argument `{other}`; expected `--wait`, `redirections`, \
                 `pass-on`, `settle`, `restore-mailbox` or nothing"
            )
        }
    };
    resellermail_runtime::run_worker_until_done("move-worker", &SECRETS, |settings, pool| {
        let emails = settings.emails()?;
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
