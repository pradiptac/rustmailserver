//! The job loops. A library, so that the integration tests can run them.

pub mod restore_mailbox;

use std::time::Duration;

use anyhow::{Context, bail};
use resellermail_mail_moves::Worker;
use resellermail_runtime::repeat;
use tokio::task::JoinSet;

/// Moves worked on at the same time. Each needs a short-lived key on two servers,
/// and a server allows five keys.
const MOVES: usize = 3;

/// How long the process waits between two looks.
#[derive(Clone, Copy, Debug)]
pub struct Waits {
    /// For new work.
    pub idle: Duration,
    /// Until its next sign of life.
    pub alive: Duration,
    /// For another process to end, and for mail servers that do not answer.
    pub retry: Duration,
}

impl Default for Waits {
    fn default() -> Self {
        Self {
            idle: Duration::from_secs(2),
            alive: Duration::from_secs(30),
            retry: Duration::from_secs(10),
        }
    }
}

/// Runs until no move needs it soon, or for ever with `stay`. Can be dropped at any
/// point: another process goes on after a few minutes.
pub async fn work(worker: Worker, waits: Waits, stay: bool) -> anyhow::Result<()> {
    // Two processes would destroy each other's keys.
    while !worker.hold().await.context("cannot reach the database")? {
        tracing::info!("another move worker runs or has just stopped; waiting");
        tokio::time::sleep(waits.retry).await;
    }
    while let Err(error) = worker.tidy().await {
        tracing::error!(%error, "cannot tidy up the mail servers; trying again");
        tokio::time::sleep(waits.retry).await;
        if !worker.hold().await? {
            bail!("another move worker has taken over");
        }
    }
    let mut loops: JoinSet<()> = JoinSet::new();
    for _ in 0..MOVES {
        let worker = worker.clone();
        loops.spawn(repeat("moves", waits.idle, move || {
            let worker = worker.clone();
            async move { worker.run_once().await }
        }));
    }
    loop {
        tokio::select! {
            ended = loops.join_next() => {
                ended.context("no job loop")?.context("a job loop failed")?;
            }
            () = tokio::time::sleep(waits.alive) => {
                match worker.hold().await {
                    Ok(true) => {}
                    Ok(false) => bail!("another move worker has taken over"),
                    // The leases end by themselves if this lasts.
                    Err(error) => {
                        tracing::error!(%error, "no sign of life stored");
                        continue;
                    }
                }
                if !stay && worker.is_idle().await? {
                    loops.shutdown().await;
                    worker.leave().await?;
                    tracing::info!("no move needs this process soon; it ends");
                    return Ok(());
                }
            }
        }
    }
}
