//! Checks the mail servers at regular intervals. A library, so that the
//! integration tests can run the loop.

pub mod abuse;
pub mod certificates;
pub mod conditions;
pub mod hooks;
pub mod portals;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::Context;
use resellermail_countries::Countries;
use resellermail_mail_engine::MailQueue;
use resellermail_metrics::Job;
use resellermail_nodes::{CHECK_INTERVAL, Node, check, clean_up};
use resellermail_rbac::Db;
use resellermail_runtime::repeat;
use tokio::{
    task::JoinSet,
    time::{Interval, MissedTickBehavior},
};

const CLEAN_UP_EVERY: Duration = Duration::from_secs(3600);
const PUT_RIGHT_EVERY: Duration = Duration::from_secs(60);
const LEARN_EVERY: Duration = Duration::from_secs(60);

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

/// Runs until it is dropped. Neither a mail server nor the database can end it: a
/// check that cannot be stored is lost, and the next one follows. Each node has a
/// loop of its own, so that a slow one delays no other.
pub async fn work(
    db: Db,
    nodes: Vec<(Node, Arc<dyn MailQueue>)>,
    pace: Pace,
) -> anyhow::Result<()> {
    let mut loops = JoinSet::new();
    for (node, queue) in nodes {
        let db = db.clone();
        loops.spawn(async move {
            let mut ticks = ticks(pace.interval);
            let job = Job::new("server_checks", pace.interval);
            loop {
                ticks.tick().await;
                let checked = check(&db, &*queue, &node, pace.timeout).await;
                if checked.is_ok() {
                    job.succeeded();
                }
                if let Err(error) = checked {
                    job.failed();
                    tracing::error!(node = node.name, %error, "cannot store the check of the mail server");
                }
            }
        });
    }
    loops.spawn(conditions::keep_collecting(db.clone()));
    // The billing worker does it as well, but the alarms must not depend on that.
    let ahead = db.clone();
    loops.spawn(repeat("times_ahead", PUT_RIGHT_EVERY, move || {
        let db = ahead.clone();
        async move { db.put_times_right().await }
    }));
    loops.spawn(async move {
        let mut ticks = ticks(pace.interval);
        let job = Job::new("old_checks", CLEAN_UP_EVERY);
        let mut cleaned: Option<Instant> = None;
        loop {
            ticks.tick().await;
            if cleaned.is_some_and(|at| at.elapsed() < CLEAN_UP_EVERY) {
                continue;
            }
            match clean_up(&db).await {
                Ok(deleted) => {
                    cleaned = Some(Instant::now());
                    job.succeeded();
                    tracing::info!(deleted, "old checks deleted");
                }
                Err(error) => {
                    job.failed();
                    tracing::error!(%error, "cannot delete old checks");
                }
            }
        }
    });
    // They never end, except by a panic. The process then starts anew.
    loops
        .join_next()
        .await
        .context("no loop")?
        .context("a loop failed")
}

/// Which countries the mail log knows already, for each company once. Here, because this process
/// takes in the log.
pub async fn learn_countries(db: Db, countries: Countries) {
    let (db, countries) = (&db, &countries);
    repeat("countries", LEARN_EVERY, || {
        resellermail_mail_log::learn(db, countries)
    })
    .await
}

fn ticks(interval: Duration) -> Interval {
    let mut ticks = tokio::time::interval(interval);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ticks
}
