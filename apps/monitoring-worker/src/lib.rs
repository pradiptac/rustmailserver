//! Checks the mail server at regular intervals. A library, so that the
//! integration tests can run the loop.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use resellermail_mail_engine::MailQueue;
use resellermail_nodes::{CHECK_INTERVAL, Node, check, clean_up};
use resellermail_rbac::Db;
use tokio::time::MissedTickBehavior;

const CLEAN_UP_EVERY: Duration = Duration::from_secs(3600);

#[derive(Clone, Copy, Debug)]
pub struct Pace {
    pub interval: Duration,
    /// A server that takes longer has failed the check.
    pub timeout: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            interval: CHECK_INTERVAL,
            timeout: Duration::from_secs(10),
        }
    }
}

/// Runs until it is dropped. Neither the mail server nor the database can end
/// it: a check that cannot be stored is lost, and the next one follows.
pub async fn work(db: Db, queue: Arc<dyn MailQueue>, node: Node, pace: Pace) -> anyhow::Result<()> {
    let mut ticks = tokio::time::interval(pace.interval);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut cleaned: Option<Instant> = None;
    loop {
        ticks.tick().await;
        if let Err(error) = check(&db, &*queue, &node, pace.timeout).await {
            tracing::error!(%error, "cannot store the check of the mail server");
        }
        if cleaned.is_none_or(|at| at.elapsed() >= CLEAN_UP_EVERY) {
            match clean_up(&db).await {
                Ok(deleted) => {
                    cleaned = Some(Instant::now());
                    tracing::info!(deleted, "old checks deleted");
                }
                Err(error) => tracing::error!(%error, "cannot delete old checks"),
            }
        }
    }
}
