//! Provisioning worker: brings the mail server into the state that the database
//! asks for. The only process with a key that can change domains and mailboxes.

use std::{sync::Arc, time::Duration};

use anyhow::Context;
use resellermail_dns::{DnsSettings, Resolver};
use resellermail_domains::{Pace, Worker};
use resellermail_mail_engine::StalwartEngine;
use resellermail_provisioning_worker::work;
use resellermail_rbac::Db;

const IDLE: Duration = Duration::from_secs(2);

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    resellermail_runtime::run_worker_with("provisioning-worker", |settings, pool| {
        let mail = settings
            .mail
            .as_ref()
            .context("the worker needs mail.base_url and mail.api_key")?;
        let ca = resellermail_runtime::mail_ca(mail)?;
        let engine = StalwartEngine::new(&mail.base_url, mail.api_key.clone(), ca.as_deref())?;
        let resolver = Resolver::new(&DnsSettings {
            endpoints: settings.dns.resolver_urls()?,
            ..DnsSettings::default()
        })?;
        let worker = Worker::new(
            Db::new(pool),
            Arc::new(engine),
            resolver,
            &mail.node_name,
            Pace::default(),
        );
        Ok(work(worker, IDLE))
    })
    .await
}
