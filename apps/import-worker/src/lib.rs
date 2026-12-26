//! The job loops. A library, so that the integration tests can run them.

use std::{net::IpAddr, sync::Arc, time::Duration};

use anyhow::{Context, bail};
use resellermail_config::Portals;
use resellermail_mail_imports::Worker;
use resellermail_mail_source::Internet;
use resellermail_rbac::Db;
use resellermail_runtime::repeat;
use tokio::task::JoinSet;

/// Mailboxes worked on at the same time.
const MAILBOXES: usize = 4;

/// How long the process waits between two looks.
#[derive(Clone, Copy, Debug)]
pub struct Waits {
    /// For new work.
    pub idle: Duration,
    /// At what happens by time, and at the MX records.
    pub look: Duration,
    /// Until its next sign of life.
    pub alive: Duration,
    /// For another process to end.
    pub retry: Duration,
}

impl Default for Waits {
    fn default() -> Self {
        Self {
            idle: Duration::from_secs(2),
            look: Duration::from_secs(20),
            alive: Duration::from_secs(30),
            retry: Duration::from_secs(10),
        }
    }
}

/// Runs for ever. Can be dropped at any point: another process goes on after a few minutes.
pub async fn work(worker: Worker, waits: Waits) -> anyhow::Result<()> {
    while !worker.hold().await.context("cannot reach the database")? {
        tracing::info!("another import worker runs or has just stopped; waiting");
        tokio::time::sleep(waits.retry).await;
    }
    let mut loops: JoinSet<()> = JoinSet::new();
    for _ in 0..MAILBOXES {
        let worker = worker.clone();
        loops.spawn(repeat("imports", waits.idle, move || {
            let worker = worker.clone();
            async move { worker.run_once().await }
        }));
    }
    let looking = worker.clone();
    loops.spawn(repeat("import-times", waits.look, move || {
        let worker = looking.clone();
        async move { worker.look_after().await }
    }));
    loop {
        tokio::select! {
            ended = loops.join_next() => {
                ended.context("no job loop")?.context("a job loop failed")?;
            }
            () = tokio::time::sleep(waits.alive) => {
                match worker.hold().await {
                    Ok(true) => {}
                    Ok(false) => bail!("another import worker has taken over"),
                    // The leases end by themselves if this lasts.
                    Err(error) => tracing::error!(%error, "no sign of life stored"),
                }
            }
        }
    }
}

/// Our own servers are never an old mail server: somebody would reach through us what is
/// closed from outside.
pub async fn own_addresses(db: &Db, portals: &Portals) -> Result<Vec<IpAddr>, sqlx::Error> {
    let mut tx = db.begin_system().await?;
    let nodes = sqlx::query!(
        "SELECT hostname, host(ipv4) AS ipv4, host(ipv6) AS ipv6
         FROM infrastructure.mail_nodes WHERE status <> 'removed'"
    )
    .fetch_all(tx.conn())
    .await?;
    tx.commit().await?;
    let mut own = Vec::new();
    let mut hosts: Vec<String> = portals.hosts().map(str::to_owned).collect();
    for node in nodes {
        let addresses = [node.ipv4, node.ipv6].into_iter().flatten();
        own.extend(addresses.filter_map(|address| address.parse::<IpAddr>().ok()));
        hosts.push(node.hostname);
    }
    for host in hosts {
        // One without an address leads nowhere.
        if let Ok(found) = tokio::net::lookup_host((&*host, 443)).await {
            own.extend(found.map(|address| address.ip()));
        }
    }
    own.sort_unstable();
    own.dedup();
    Ok(own)
}

/// They can change while we run.
pub async fn know_own_addresses(db: Db, portals: Portals, internet: Arc<Internet>) {
    loop {
        tokio::time::sleep(Duration::from_secs(600)).await;
        match own_addresses(&db, &portals).await {
            Ok(own) => internet.set_own_addresses(own),
            Err(error) => tracing::warn!(%error, "cannot read our own addresses"),
        }
    }
}
