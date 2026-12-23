//! The job loops. A library, so that the integration tests can run them.

use std::{fmt::Display, time::Duration};

use anyhow::Context;
use resellermail_mailboxes::Lane;
use tokio::task::JoinSet;

/// Domains worked on at the same time. A step mostly waits for DNS, and a slow
/// one must not hold up the others.
const DOMAINS: usize = 4;
/// Of these, reserved for domains with proof.
const PROVEN_ONLY: usize = 2;
const AFTER_ERROR: Duration = Duration::from_secs(10);

/// One loop per entry. The urgent lane never waits behind an import.
const MAILBOXES: [Lane; 4] = [Lane::Urgent, Lane::Mailboxes, Lane::Mailboxes, Lane::Rest];

/// Runs until it is dropped, which is safe at any point: whatever was being
/// worked on becomes due again.
pub async fn work(
    domains: resellermail_domains::Worker,
    mailboxes: resellermail_mailboxes::Worker,
    idle: Duration,
) -> anyhow::Result<()> {
    let mut loops = JoinSet::new();
    for number in 0..DOMAINS {
        let worker = domains.clone();
        let worker = if number < PROVEN_ONLY {
            worker.without_claims()
        } else {
            worker
        };
        loops.spawn(run(idle, move || {
            let worker = worker.clone();
            async move { worker.run_once().await }
        }));
    }
    for lane in MAILBOXES {
        let worker = mailboxes.clone();
        loops.spawn(run(idle, move || {
            let worker = worker.clone();
            async move { worker.run_once(lane).await }
        }));
    }
    // They never end, except by a panic. The process then starts anew.
    loops
        .join_next()
        .await
        .context("no job loop")?
        .context("a job loop failed")
}

/// Repeats `step` while it finds something to do.
async fn run<F, R, E>(idle: Duration, step: F)
where
    F: Fn() -> R,
    R: Future<Output = Result<bool, E>>,
    E: Display,
{
    loop {
        let pause = match step().await {
            Ok(true) => continue,
            Ok(false) => idle,
            Err(error) => {
                tracing::error!(%error, "cannot read or update the work");
                AFTER_ERROR
            }
        };
        tokio::time::sleep(pause).await;
    }
}
