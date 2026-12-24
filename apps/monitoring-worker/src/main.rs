//! Monitoring worker: health of the mail servers, and protection against abuse.

use std::{collections::BTreeMap, sync::Arc};

use anyhow::Context;
use resellermail_abuse::Detector;
use resellermail_crypto::Sealer;
use resellermail_dns::{DnsSettings, Resolver};
use resellermail_mail_engine::{MailQueue, MailReports, StalwartQueue, StalwartReports};
use resellermail_monitoring_worker::{Pace, abuse, hooks, work};
use resellermail_nodes::Node;
use resellermail_rbac::Db;
use resellermail_runtime::Parts;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    resellermail_runtime::run_worker("monitoring-worker", |settings, pool| {
        let db = Db::new(pool);
        let mut nodes = Vec::new();
        let mut secrets = BTreeMap::new();
        let mut reports = Vec::new();
        for (name, mail) in settings.mail_nodes()? {
            let ca = resellermail_runtime::mail_ca(mail)?;
            let queue = StalwartQueue::new(&mail.base_url, mail.api_key.clone(), ca.as_deref())?;
            let node = Node {
                name: name.clone(),
                hostname: mail.hostname()?,
            };
            nodes.push((node, Arc::new(queue) as Arc<dyn MailQueue>));
            if let Some(secret) = &mail.event_secret {
                secrets.insert(name.clone(), secret.clone());
            } else {
                tracing::warn!(node = name, "no event_secret: what it sends is not counted");
            }
            if let Some(key) = &mail.reports_key {
                let found = StalwartReports::new(&mail.base_url, key.clone(), ca.as_deref())?;
                reports.push((name.clone(), Arc::new(found) as Arc<dyn MailReports>));
            }
        }
        let emails = settings
            .emails
            .as_ref()
            .context("the worker needs emails.encryption_keys")?;
        let resolver = Resolver::new(&DnsSettings {
            endpoints: settings.dns.resolver_urls()?,
            ..DnsSettings::default()
        })?;
        let watch = abuse::Watch {
            db: db.clone(),
            detector: Detector::new(
                db.clone(),
                Sealer::new(&emails.encryption_keys)?,
                settings.portals()?,
                settings.abuse.clone(),
            ),
            reports,
            lookup: Arc::new(resolver),
            lists: settings.abuse.blocklists(),
        };
        let routes = hooks::mail_events::router(&db, secrets);
        let checks = work(db, nodes, Pace::default());
        Ok(Parts {
            routes,
            ..Parts::jobs(async move {
                tokio::select! {
                    ended = checks => ended,
                    ended = abuse::work(watch) => ended,
                }
            })
        })
    })
    .await
}
