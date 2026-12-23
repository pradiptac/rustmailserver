//! Monitoring worker: health of the mail server.

use std::sync::Arc;

use anyhow::Context;
use resellermail_mail_engine::StalwartQueue;
use resellermail_monitoring_worker::{Pace, work};
use resellermail_nodes::Node;
use resellermail_rbac::Db;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    resellermail_runtime::run_worker_with("monitoring-worker", |settings, pool| {
        let mail = settings
            .mail
            .as_ref()
            .context("the worker needs mail.base_url and mail.api_key")?;
        let ca = resellermail_runtime::mail_ca(mail)?;
        let queue = StalwartQueue::new(&mail.base_url, mail.api_key.clone(), ca.as_deref())?;
        let node = Node {
            name: mail.node_name.clone(),
            hostname: mail.hostname()?,
        };
        Ok(work(Db::new(pool), Arc::new(queue), node, Pace::default()))
    })
    .await
}
