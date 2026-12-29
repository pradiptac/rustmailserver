//! Monitoring worker: health of the mail servers, states for the alarms and their history,
//! and protection against abuse.

use std::{collections::BTreeMap, sync::Arc};

use resellermail_abuse::Detector;
use resellermail_countries::Countries;
use resellermail_crypto::Sealer;
use resellermail_dns::{DnsSettings, NearResolver, Resolver};
use resellermail_mail_engine::{MailQueue, MailReports, StalwartQueue, StalwartReports};
use resellermail_monitoring_worker::{
    Pace, abuse,
    certificates::{Server, keep_looking},
    hooks, learn_countries,
    portals::{self, Proxy},
    work,
};
use resellermail_nodes::Node;
use resellermail_rbac::Db;
use resellermail_runtime::Parts;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let secrets = [
        "emails.encryption_keys",
        "mail_nodes.api_key",
        "mail_nodes.event_secret",
        "mail_nodes.reports_key",
        "monitoring.alerts_secret",
    ];
    resellermail_runtime::run_worker("monitoring-worker", &secrets, |settings, pool| {
        let db = Db::new(pool);
        let mut nodes = Vec::new();
        let mut secrets = BTreeMap::new();
        let mut reports = Vec::new();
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
        let addresses = settings.portals()?;
        let proxy = settings.monitoring.proxy_address.clone();
        let proxy = proxy.map(|address| Proxy::new(address, &addresses));
        let emails = settings.emails()?;
        let resolver = Resolver::new(&DnsSettings {
            endpoints: settings.dns.resolver_urls()?,
            ..DnsSettings::default()
        })?;
        let watch = abuse::Watch {
            db: db.clone(),
            detector: Detector::new(
                db.clone(),
                Sealer::new(&emails.encryption_keys)?,
                addresses,
                settings.abuse.clone(),
            ),
            reports,
            lookup: match settings.abuse.blocklist_resolver {
                Some(address) => Arc::new(NearResolver::new(address)),
                None => Arc::new(resolver),
            },
            lists: settings.abuse.blocklists(),
        };
        let countries = Countries::load(&settings.countries.directory);
        let inbox = hooks::alerts::Inbox::new(db.clone());
        let mut routes = hooks::mail_log::router(&db, &countries, secrets.clone())
            .merge(hooks::mail_events::router(&db, secrets));
        if let Some(secret) = settings.monitoring.alerts_secret.clone() {
            routes = routes.merge(hooks::alerts::router(inbox.clone(), secret));
        } else {
            tracing::warn!("no secret of the Alertmanager, so there is no history of alarms");
        }
        let known = db.clone();
        Ok(Parts {
            routes,
            ..Parts::jobs(async move {
                tokio::select! {
                    ended = work(db.clone(), nodes, Pace::default()) => ended,
                    ended = abuse::work(watch) => ended,
                    () = keep_looking(db, servers) => Ok(()),
                    () = portals::keep_looking(proxy) => Ok(()),
                    () = inbox.keep_storing() => Ok(()),
                    () = learn_countries(known, countries) => Ok(()),
                }
            })
        })
    })
    .await
}
