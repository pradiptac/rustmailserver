//! Provisioning worker: brings the mail servers into the state that the database
//! asks for, and keeps our own DNS entries. The only process that always has keys to
//! change domains and mailboxes.

use std::{sync::Arc, time::Duration};

use resellermail_dns::{Cloudflare, DnsSettings, Resolver};
use resellermail_domains::{Names, Pace, Worker};
use resellermail_mail_engine::StalwartEngine;
use resellermail_provisioning_worker::{Workers, work, work_on_names};
use resellermail_rbac::Db;
use resellermail_runtime::Parts;

const IDLE: Duration = Duration::from_secs(2);

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    resellermail_runtime::run_worker("provisioning-worker", |settings, pool| {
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
        let own = &settings.mail_names;
        let cloudflare = match own.cloudflare_token.clone() {
            Some(token) => Some((Cloudflare::new(&settings.dns.cloudflare_url)?, token)),
            None => None,
        };
        let names = Names::new(db, resolver, own.zone.clone(), cloudflare);
        Ok(Parts::jobs(async move {
            tokio::select! {
                ended = work(nodes, IDLE) => ended,
                () = work_on_names(&names, IDLE) => Ok(()),
            }
        }))
    })
    .await
}
