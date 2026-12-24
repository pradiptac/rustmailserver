//! After a restore, a database is not the one that the platform worked with. Jobs
//! that went on would delete, open and charge by a state that is no longer true. So
//! none runs until `after-restore` has finished.

use std::{
    pin::pin,
    sync::{Arc, LazyLock, Mutex, PoisonError},
    time::Duration,
};

use resellermail_api_common::health::HealthCheck;
use resellermail_database::{PgPool, recovery_needed};
use resellermail_metrics::Gauges;

static NEEDED: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_recovery_needed",
        "Whether this process waits because a database was restored",
        &[],
    )
});

/// Explains why this mail server is closed.
static OF_MAIL_SERVER: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_recovery_of_mail_server",
        "The database of this mail server was restored, and nobody can reach it yet",
        &["node"],
    )
});

#[derive(Clone, Debug, PartialEq, Eq)]
enum State {
    /// Not compared yet, or the database does not answer.
    Unknown,
    Right,
    Restored(Vec<String>),
}

/// Result of the last comparison.
#[derive(Clone)]
pub struct Recovery(Arc<Mutex<State>>);

impl Default for Recovery {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(State::Unknown)))
    }
}

impl Recovery {
    async fn compare(&self, pool: &PgPool) -> State {
        let state = match recovery_needed(pool).await {
            Ok(servers) if servers.is_empty() => State::Right,
            Ok(servers) => State::Restored(servers),
            Err(error) => {
                tracing::warn!(%error, "cannot tell whether a database was restored");
                State::Unknown
            }
        };
        let restored = matches!(state, State::Restored(_));
        if state != State::Unknown {
            NEEDED.set(&[], if restored { 1.0 } else { 0.0 });
            OF_MAIL_SERVER.clear();
        }
        let mut last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let State::Restored(servers) = &state {
            for node in servers.iter().filter(|name| *name != "platform") {
                OF_MAIL_SERVER.set(&[node], 1.0);
            }
        }
        if let State::Restored(servers) = &state
            && *last != state
        {
            tracing::error!(
                ?servers,
                "a database was restored; no job runs until `after-restore` has finished"
            );
        }
        last.clone_from(&state);
        state
    }
}

#[async_trait::async_trait]
impl HealthCheck for Recovery {
    fn name(&self) -> &'static str {
        "recovery"
    }
    async fn check(&self) -> Result<(), String> {
        match &*self.0.lock().unwrap_or_else(PoisonError::into_inner) {
            State::Right => Ok(()),
            State::Unknown => Err("not compared".into()),
            State::Restored(servers) => Err(format!("restored: {servers:?}")),
        }
    }
}

/// Runs `jobs` only while no database was restored. The comparison has a pool of its
/// own, because that of the jobs can be used up. Ends with an error when it has stopped
/// the jobs and they may run again: the process then starts anew.
pub async fn guarded<F>(
    recovery: &Recovery,
    pool: &PgPool,
    every: Duration,
    jobs: F,
) -> anyhow::Result<()>
where
    F: Future<Output = anyhow::Result<()>>,
{
    while recovery.compare(pool).await != State::Right {
        tokio::time::sleep(every).await;
    }
    {
        let mut jobs = pin!(jobs);
        loop {
            // While the database is away the jobs get no connection either, and a new
            // one is compared before they get it.
            let restored = async {
                tokio::time::sleep(every).await;
                matches!(recovery.compare(pool).await, State::Restored(_))
            };
            tokio::select! {
                ended = &mut jobs => return ended,
                restored = restored => if restored { break },
            }
        }
    }
    while recovery.compare(pool).await != State::Right {
        tokio::time::sleep(every).await;
    }
    anyhow::bail!("a database was restored and set right; starting anew")
}
