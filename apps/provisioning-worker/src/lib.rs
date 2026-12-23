//! The job loop. A library, so that the integration tests can run it.

use std::time::Duration;

use anyhow::Context;
use resellermail_domains::Worker;
use tokio::task::JoinSet;

/// Domains worked on at the same time. A step mostly waits for DNS, and a slow
/// one must not hold up the others.
const PARALLEL: usize = 4;
const AFTER_ERROR: Duration = Duration::from_secs(10);

/// Runs until it is dropped, which is safe at any point: a domain that was being
/// worked on becomes due again.
pub async fn work(worker: Worker, idle: Duration) -> anyhow::Result<()> {
    let mut loops = JoinSet::new();
    for _ in 0..PARALLEL {
        loops.spawn(run(worker.clone(), idle));
    }
    // They never end, except by a panic. The process then starts anew.
    loops
        .join_next()
        .await
        .context("no job loop")?
        .context("a job loop failed")
}

async fn run(worker: Worker, idle: Duration) {
    loop {
        let pause = match worker.run_once().await {
            Ok(true) => continue,
            Ok(false) => idle,
            Err(error) => {
                tracing::error!(%error, "cannot read or update domains");
                AFTER_ERROR
            }
        };
        tokio::time::sleep(pause).await;
    }
}
