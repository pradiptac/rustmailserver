//! The job loops. A library, so that the integration tests can run them.

pub mod after_restore;

use std::{
    convert::Infallible,
    sync::{LazyLock, Mutex, PoisonError},
    time::{Duration, Instant},
};

use anyhow::Context;
use resellermail_domains::Names;
use resellermail_mailboxes::{AbsenceWorker, Lane, RuleWorker};
use resellermail_metrics::Gauges;
use resellermail_rbac::Db;
use resellermail_runtime::repeat;
use tokio::task::JoinSet;

/// Domains worked on at the same time. A step mostly waits for DNS, and a slow
/// one must not hold up the others.
const DOMAINS: usize = 4;
/// Of these, reserved for domains with proof.
const PROVEN_ONLY: usize = 2;

/// One loop per entry. The urgent lane never waits behind an import.
const MAILBOXES: [Lane; 5] = [
    Lane::Urgent,
    Lane::Mailboxes,
    Lane::Mailboxes,
    Lane::Rest,
    Lane::OldMail,
];

/// Both work on the same mail server.
pub struct Workers {
    pub domains: resellermail_domains::Worker,
    pub mailboxes: resellermail_mailboxes::Worker,
    pub absences: AbsenceWorker,
    pub name: String,
}

/// With an address of Exchange open, the key for automatic replies would open every mailbox. That is
/// so when somebody switched Exchange on, and when the rule that closes the rest of it is gone while
/// phones use ActiveSync. Somebody has to hear of it, also while there is no reply to set.
static EXCHANGE: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_absence_exchange",
        "Whether an address of Exchange is open at a mail server, where the key for automatic replies would \
         then open every mailbox",
        &["node"],
    )
});

/// Runs until it is dropped, which is safe at any point: whatever was being
/// worked on becomes due again. Each mail server has loops of its own, so that one
/// that is down delays no other.
pub async fn work(nodes: Vec<Workers>, idle: Duration) -> anyhow::Result<()> {
    let mut loops = JoinSet::new();
    for node in &nodes {
        start(&mut loops, node, idle);
    }
    // They never end, except by a panic. The process then starts anew.
    loops
        .join_next()
        .await
        .context("no job loop")?
        .context("a job loop failed")
}

/// Our own DNS entries. Never ends. Lookups can be slow, so writing does not wait
/// for them.
pub async fn work_on_names(names: &Names, idle: Duration) {
    let ((), (), ()) = tokio::join!(
        repeat("own_dns_publish", idle, || names.publish_once()),
        repeat("own_dns_check", idle, || names.look_once()),
        // Looks through all domains.
        repeat("own_dns_follow", idle * 15, || names.follow_once()),
    );
}

/// `postmaster@` and `abuse@` of all domains. Never ends. Looks through all of them, and
/// nobody waits for the result.
pub async fn work_on_contacts(db: &Db) {
    repeat("contact_addresses", Duration::from_secs(30), || {
        resellermail_mailboxes::provide_contacts(db)
    })
    .await
}

/// Companies whose mail rules are written at the same time. One with a mail server that hangs
/// must not hold up the others.
const COMPANIES: usize = 3;
/// A mail server or a database that came back from a backup has old rules.
const COMPARE_RULES: Duration = Duration::from_secs(24 * 3600);

/// Mail rules of companies. Never ends.
pub async fn work_on_rules(rules: &RuleWorker, idle: Duration) {
    let mut loops: JoinSet<()> = JoinSet::new();
    for _ in 0..COMPANIES {
        let rules = rules.clone();
        loops.spawn(repeat("mail_rules", idle, move || {
            let rules = rules.clone();
            async move { rules.run_once().await }
        }));
    }
    for node in rules.nodes() {
        let rules = rules.clone();
        // Once after each start, and then every day.
        let last: Mutex<Option<Instant>> = Mutex::new(None);
        let last: &'static Mutex<_> = Box::leak(Box::new(last));
        loops.spawn(repeat("mail_rules_compare", idle * 30, move || {
            let (rules, node) = (rules.clone(), node.clone());
            async move {
                let before = *last.lock().unwrap_or_else(PoisonError::into_inner);
                let fresh = before.is_some_and(|before| before.elapsed() < COMPARE_RULES);
                let done = if fresh {
                    Ok(false)
                } else {
                    rules.compare(&node).await
                };
                done.map(|done| {
                    if done {
                        *last.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
                    }
                    false
                })
            }
        }));
    }
    // They never end, except by a panic.
    while loops.join_next().await.is_some() {}
}

fn start(loops: &mut JoinSet<()>, node: &Workers, idle: Duration) {
    for number in 0..DOMAINS {
        let worker = node.domains.clone();
        let worker = if number < PROVEN_ONLY {
            worker.without_claims()
        } else {
            worker
        };
        loops.spawn(repeat("domains", idle, move || {
            let worker = worker.clone();
            async move { worker.run_once().await }
        }));
    }
    let worker = node.domains.clone();
    loops.spawn(repeat("block_during_move", idle, move || {
        let worker = worker.clone();
        async move { worker.block_moving_once().await }
    }));
    let worker = node.domains.clone();
    loops.spawn(repeat("mail_server_rules", idle * 30, move || {
        let worker = worker.clone();
        async move { worker.rules_once().await }
    }));
    let worker = node.mailboxes.clone();
    loops.spawn(repeat("mailbox_key", idle * 30, move || {
        let worker = worker.clone();
        async move { worker.check_key().await }
    }));
    let worker = node.absences.clone();
    loops.spawn(repeat("absences", idle, move || {
        let worker = worker.clone();
        async move { worker.run_once().await }
    }));
    let worker = node.absences.clone();
    let name = node.name.clone();
    loops.spawn(repeat("absence_exchange", idle * 60, move || {
        let (worker, name) = (worker.clone(), name.clone());
        async move {
            // Without an answer the last one counts. That the server is down is another alarm.
            if let Some(closed) = worker.is_closed().await {
                EXCHANGE.set(&[&name], if closed { 0.0 } else { 1.0 });
            }
            Ok::<_, Infallible>(false)
        }
    }));
    for lane in MAILBOXES {
        let worker = node.mailboxes.clone();
        loops.spawn(repeat(lane.name(), idle, move || {
            let worker = worker.clone();
            async move { worker.run_once(lane).await }
        }));
    }
}
