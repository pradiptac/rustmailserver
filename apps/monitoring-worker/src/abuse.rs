//! The jobs that protect against abuse.

use std::{sync::Arc, time::Duration};

use anyhow::Context;
use resellermail_abuse::{Detector, Lists, Lookup, check_blocklists, clean_up, read_reports};
use resellermail_mail_engine::MailReports;
use resellermail_rbac::Db;
use resellermail_runtime::repeat;
use tokio::task::JoinSet;

const DETECT_EVERY: Duration = Duration::from_secs(60);
const REPORTS_EVERY: Duration = Duration::from_secs(300);
const ASK_LISTS_EVERY: Duration = Duration::from_secs(3600);
const CLEAN_UP_EVERY: Duration = Duration::from_secs(3600);

pub struct Watch {
    pub db: Db,
    pub detector: Detector,
    /// Of the mail servers that take reports in, by name.
    pub reports: Vec<(String, Arc<dyn MailReports>)>,
    pub lookup: Arc<dyn Lookup>,
    pub lists: Lists,
}

/// Runs until it is dropped. Each job goes on if another fails.
pub async fn work(watch: Watch) -> anyhow::Result<()> {
    let mut loops = JoinSet::new();
    let Watch {
        db,
        detector,
        reports,
        lookup,
        lists,
    } = watch;
    loops.spawn(repeat("abuse_detection", DETECT_EVERY, move || {
        let detector = detector.clone();
        async move { detector.run_once().await.map(|_| false) }
    }));
    for (node, reports) in reports {
        let db = db.clone();
        loops.spawn(repeat("abuse_reports", REPORTS_EVERY, move || {
            let (db, node, reports) = (db.clone(), node.clone(), Arc::clone(&reports));
            async move { read_reports(&db, &node, &*reports).await }
        }));
    }
    if !lists.is_empty() {
        let db = db.clone();
        loops.spawn(repeat("blocklists", ASK_LISTS_EVERY, move || {
            let (db, lookup, lists) = (db.clone(), Arc::clone(&lookup), lists.clone());
            async move { check_blocklists(&db, &*lookup, &lists).await.map(|_| false) }
        }));
    }
    loops.spawn(repeat("abuse_clean_up", CLEAN_UP_EVERY, move || {
        let db = db.clone();
        async move { clean_up(&db).await.map(|_| false) }
    }));
    // They never end, except by a panic. The process then starts anew.
    loops
        .join_next()
        .await
        .context("no loop")?
        .context("a loop failed")
}
