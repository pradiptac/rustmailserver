//! Monitoring worker: health of the mail servers.

use std::sync::Arc;

use resellermail_mail_engine::{MailQueue, StalwartQueue};
use resellermail_monitoring_worker::{Pace, work};
use resellermail_nodes::Node;
use resellermail_rbac::Db;
use resellermail_runtime::Parts;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    resellermail_runtime::run_worker("monitoring-worker", |settings, pool| {
        let mut nodes = Vec::new();
        for (name, mail) in settings.mail_nodes()? {
            let ca = resellermail_runtime::mail_ca(mail)?;
            let queue = StalwartQueue::new(&mail.base_url, mail.api_key.clone(), ca.as_deref())?;
            let node = Node {
                name: name.clone(),
                hostname: mail.hostname()?,
            };
            nodes.push((node, Arc::new(queue) as Arc<dyn MailQueue>));
        }
        Ok(Parts::jobs(work(Db::new(pool), nodes, Pace::default())))
    })
    .await
}
