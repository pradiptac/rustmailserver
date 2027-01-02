//! Provisioning worker: brings the mail servers into the state that the database
//! asks for, and keeps our own DNS entries. The only process that always has keys to
//! change domains and mailboxes. Its commands set everything right after a database was
//! restored, see `after_restore`.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use resellermail_crypto::Sealer;
use resellermail_dns::{Cloudflare, DnsSettings, Resolver};
use resellermail_domains::{Names, Pace, Worker};
use resellermail_mail_engine::{Absences, MailEngine, StalwartAbsences, StalwartEngine};
use resellermail_mailboxes::{AbsenceWorker, RuleWorker};
use resellermail_provisioning_worker::{
    Workers, after_restore::Command, work, work_on_contacts, work_on_names, work_on_rules,
};
use resellermail_rbac::Db;
use resellermail_runtime::Parts;

const SECRETS: [&str; 4] = [
    "mail_nodes.api_key",
    "mail_names.cloudflare_token",
    "absence_nodes",
    "mailboxes.encryption_keys",
];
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
            command.run(Db::new(pool), engines, arguments).await
        })
        .await;
    }
    resellermail_runtime::run_worker("provisioning-worker", &SECRETS, |settings, pool| {
        let db = Db::new(pool);
        let resolver = Resolver::new(&DnsSettings {
            endpoints: settings.dns.resolver_urls()?,
            ..DnsSettings::default()
        })?;
        if settings.mailboxes.is_none() {
            tracing::warn!(
                "no mailboxes.encryption_keys: owners cannot set up two-step sign-in (docs/10)"
            );
        }
        let mut nodes = Vec::new();
        let mut engines: BTreeMap<String, Arc<dyn MailEngine>> = BTreeMap::new();
        for (name, mail) in settings.mail_nodes()? {
            let ca = resellermail_runtime::mail_ca(mail)?;
            let engine = StalwartEngine::new(&mail.base_url, mail.api_key.clone(), ca.as_deref())?;
            let engine = Arc::new(engine);
            engines.insert(name.to_owned(), engine.clone());
            let replies = match settings.absence_nodes.get(name) {
                Some(node) => {
                    let key = node.api_key.clone();
                    let replies = StalwartAbsences::new(&mail.base_url, key, ca.as_deref())?;
                    Some(Arc::new(replies) as Arc<dyn Absences>)
                }
                None => {
                    tracing::warn!(mail_node = name, "no key for automatic replies (docs/10)");
                    None
                }
            };
            let mut mailboxes =
                resellermail_mailboxes::Worker::new(db.clone(), engine.clone(), name)
                    .with_phones(settings.phones.offered());
            if let Some(own) = &settings.mailboxes {
                mailboxes = mailboxes.with_sealer(Sealer::new(&own.encryption_keys)?);
            }
            nodes.push(Workers {
                absences: AbsenceWorker::new(db.clone(), engine.clone(), replies, name),
                name: name.to_owned(),
                domains: Worker::new(
                    db.clone(),
                    engine.clone(),
                    resolver.clone(),
                    name,
                    Pace::default(),
                ),
                mailboxes,
            });
        }
        let rules = RuleWorker::new(db.clone(), engines);
        let own = &settings.mail_names;
        let cloudflare = match own.cloudflare_token.clone() {
            Some(token) => Some((Cloudflare::new(&settings.dns.cloudflare_url)?, token)),
            None => None,
        };
        let names = Names::new(db.clone(), resolver, own.zone.clone(), cloudflare);
        Ok(Parts::jobs(async move {
            resellermail_mailboxes::look_at_phones_again(&db).await?;
            tokio::select! {
                ended = work(nodes, IDLE) => ended,
                () = work_on_names(&names, IDLE) => Ok(()),
                () = work_on_contacts(&db) => Ok(()),
                () = work_on_rules(&rules, IDLE) => Ok(()),
            }
        }))
    })
    .await
}
