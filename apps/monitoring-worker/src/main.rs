//! Monitoring worker: health of the mail servers, states for the alarms, and their history.

use std::sync::Arc;

use resellermail_mail_engine::{MailQueue, StalwartQueue};
use resellermail_monitoring_worker::{
    Pace,
    certificates::{Server, keep_looking},
    hooks, work,
};
use resellermail_nodes::Node;
use resellermail_rbac::Db;
use resellermail_runtime::Parts;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    resellermail_runtime::run_worker("monitoring-worker", |settings, pool| {
        let mut nodes = Vec::new();
        let mut servers = Vec::new();
        for (name, mail) in settings.mail_nodes()? {
            let ca = resellermail_runtime::mail_ca(mail)?;
            let queue = StalwartQueue::new(&mail.base_url, mail.api_key.clone(), ca.as_deref())?;
            let node = Node {
                name: name.clone(),
                hostname: mail.hostname()?,
            };
            let mut names = vec![("server", node.hostname.clone())];
            // Each server has to have it for the permanent names of all domains.
            if let Some(zone) = &settings.mail_names.zone {
                names.push(("customers", format!("any-code.{zone}")));
            }
            servers.push(Server {
                node: name.clone(),
                address: mail
                    .certificate_address
                    .clone()
                    .unwrap_or_else(|| format!("{}:993", node.hostname)),
                names,
            });
            nodes.push((node, Arc::new(queue) as Arc<dyn MailQueue>));
        }
        let db = Db::new(pool);
        let inbox = hooks::alerts::Inbox::new(db.clone());
        let mut parts = Parts::jobs({
            let inbox = inbox.clone();
            async move {
                tokio::select! {
                    ended = work(db.clone(), nodes, Pace::default()) => ended,
                    () = keep_looking(db, servers) => Ok(()),
                    () = inbox.keep_storing() => Ok(()),
                }
            }
        });
        match settings.monitoring.alerts_secret.clone() {
            Some(secret) => parts.routes = hooks::alerts::router(inbox, secret),
            None => {
                tracing::warn!("no secret of the Alertmanager, so there is no history of alarms")
            }
        }
        Ok(parts)
    })
    .await
}
