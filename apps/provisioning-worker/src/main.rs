//! Provisioning worker: brings the mail servers into the state that the database
//! asks for, and keeps our own DNS entries. The only process that always has keys to
//! change domains and mailboxes. Its commands set everything right after a database was
//! restored, see `after_restore`.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use resellermail_dns::{Cloudflare, DnsSettings, Resolver};
use resellermail_domains::{Names, Pace, Worker};
use resellermail_mail_engine::{MailEngine, StalwartEngine};
use resellermail_provisioning_worker::{
    Workers, after_restore::Command, work, work_on_contacts, work_on_names,
};
use resellermail_rbac::Db;
use resellermail_recovery::{AfterRestore, Upgrades};
use resellermail_runtime::Parts;

const SECRETS: [&str; 2] = ["mail_nodes.api_key", "mail_names.cloudflare_token"];
const IDLE: Duration = Duration::from_secs(2);

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut arguments = std::env::args().skip(1);
    if let Some(name) = arguments.next() {
        let command = Command::parse(&name)?;
        return resellermail_runtime::run_command(&SECRETS, async move |settings, pool| {
            let mut engines: BTreeMap<String, Arc<dyn MailEngine>> = BTreeMap::new();
            for (name, mail) in settings.mail_nodes()? {
                let ca = resellermail_runtime::mail_ca(mail)?;
                let engine =
                    StalwartEngine::new(&mail.base_url, mail.api_key.clone(), ca.as_deref())?;
                engines.insert(name.to_owned(), Arc::new(engine));
            }
            let db = Db::new(pool);
            let all = AfterRestore::new(db.clone(), engines);
            command.run(&all, &Upgrades::new(db), arguments).await
        })
        .await;
    }
    resellermail_runtime::run_worker("provisioning-worker", &SECRETS, |settings, pool| {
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
        let names = Names::new(db.clone(), resolver, own.zone.clone(), cloudflare);
        Ok(Parts::jobs(async move {
            tokio::select! {
                ended = work(nodes, IDLE) => ended,
                () = work_on_names(&names, IDLE) => Ok(()),
                () = work_on_contacts(&db) => Ok(()),
            }
        }))
    })
    .await
}
