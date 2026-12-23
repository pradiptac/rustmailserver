//! The job loops. A library, so that the integration tests can run them.

use std::time::Duration;

use anyhow::Context;
use resellermail_mailboxes::Lane;
use resellermail_runtime::repeat;
use tokio::task::JoinSet;

/// Domains worked on at the same time. A step mostly waits for DNS, and a slow
/// one must not hold up the others.
const DOMAINS: usize = 4;
/// Of these, reserved for domains with proof.
const PROVEN_ONLY: usize = 2;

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
        loops.spawn(repeat(idle, move || {
            let worker = worker.clone();
            async move { worker.run_once().await }
        }));
    }
    for lane in MAILBOXES {
        let worker = mailboxes.clone();
        loops.spawn(repeat(idle, move || {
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
