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
        let engine = Arc::new(StalwartEngine::new(
            &mail.base_url,
            mail.api_key.clone(),
            ca.as_deref(),
        )?);
        let db = Db::new(pool);
        let resolver = Resolver::new(&DnsSettings {
            endpoints: settings.dns.resolver_urls()?,
            ..DnsSettings::default()
        })?;
        let domains = Worker::new(
            db.clone(),
            engine.clone(),
            resolver,
            &mail.node_name,
            Pace::default(),
        );
        let mailboxes = resellermail_mailboxes::Worker::new(db, engine, &mail.node_name);
        Ok(work(domains, mailboxes, IDLE))
    })
    .await
}
