//! Provisioning worker: brings the mail servers into the state that the database
//! asks for. The only process that always has keys to change domains and mailboxes.

use std::{sync::Arc, time::Duration};

use resellermail_dns::{DnsSettings, Resolver};
use resellermail_domains::{Pace, Worker};
use resellermail_mail_engine::StalwartEngine;
use resellermail_provisioning_worker::{Workers, work};
use resellermail_rbac::Db;

const IDLE: Duration = Duration::from_secs(2);

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    resellermail_runtime::run_worker_with("provisioning-worker", |settings, pool| {
        let db = Db::new(pool);
        let resolver = Resolver::new(&DnsSettings {
            endpoints: settings.dns.resolver_urls()?,
            ..DnsSettings::default()
        })?;
        let mut nodes = Vec::new();
        for (name, mail) in settings.mail_nodes()? {
            let ca = resellermail_runtime::mail_ca(mail)?;
            let engine = StalwartEngine::new(&mail.base_url, mail.api_key.clone(), ca.as_deref())?;
            let engine = Arc::new(engine);
            nodes.push(Workers {
                domains: Worker::new(
                    db.clone(),
                    engine.clone(),
                    resolver.clone(),
                    name,
                    Pace::default(),
                ),
                mailboxes: resellermail_mailboxes::Worker::new(db.clone(), engine, name),
            });
        }
        Ok(work(nodes, IDLE))
    })
    .await
}
