//! States that are only in the database, as figures for the alarms. Each part of the
//! platform has a module here and an entry in [`all`].

mod absences;
mod abuse;
mod backups;
mod billing;
mod clock;
mod emails;
mod imports;
mod mailboxes;
mod moves;
mod selling;
mod servers;
mod work;

use std::{sync::LazyLock, time::Duration};

use resellermail_metrics::{Gauges, Job};
use resellermail_rbac::{Db, SystemTx};

const EVERY: Duration = Duration::from_secs(30);
const AT_MOST: Duration = Duration::from_secs(20);

static COLLECTED: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_conditions_collected",
        "Whether the states of this part could be read; without them no alarm can come",
        &["part"],
    )
});

#[async_trait::async_trait]
pub trait Conditions: Send + Sync {
    fn part(&self) -> &'static str;
    /// Reads the states and sets the metrics. Only counts and ages, never names of
    /// customers, domains or people.
    async fn collect(&self, tx: &mut SystemTx) -> Result<(), sqlx::Error>;
    /// Forgets the metrics, because nobody knows whether they are still true.
    fn clear(&self);
}

pub fn all() -> Vec<Box<dyn Conditions>> {
    vec![
        Box::new(abuse::Abuse),
        Box::new(backups::Backups),
        Box::new(emails::Emails),
        Box::new(servers::Servers),
        Box::new(mailboxes::Mailboxes),
        Box::new(moves::Moves),
        Box::new(selling::Selling),
        Box::new(imports::Imports),
        Box::new(absences::Absences),
        Box::new(billing::Billing),
        Box::new(work::Work),
        Box::new(clock::Clock),
    ]
}

#[expect(clippy::cast_precision_loss, reason = "a figure for an alarm")]
const fn figure(count: i64) -> f64 {
    count as f64
}

/// Reads every part once. One that fails does not keep the others from being read.
pub async fn collect(db: &Db, parts: &[Box<dyn Conditions>]) -> bool {
    let mut complete = true;
    for part in parts {
        let read = async {
            let mut tx = db.begin_system().await?;
            part.collect(&mut tx).await?;
            tx.commit().await
        };
        let error = match tokio::time::timeout(AT_MOST, read).await {
            Ok(Ok(())) => None,
            Ok(Err(error)) => Some(error.to_string()),
            Err(_) => Some("timed out".into()),
        };
        COLLECTED.set(&[part.part()], if error.is_none() { 1.0 } else { 0.0 });
        if let Some(error) = error {
            part.clear();
            complete = false;
            tracing::error!(part = part.part(), %error, "cannot read the state of a part");
        }
    }
    complete
}

/// Never ends.
pub async fn keep_collecting(db: Db) {
    let parts = all();
    let job = Job::new("conditions", EVERY);
    let mut ticks = crate::ticks(EVERY);
    loop {
        ticks.tick().await;
        if collect(&db, &parts).await {
            job.succeeded();
        } else {
            job.failed();
        }
    }
}
