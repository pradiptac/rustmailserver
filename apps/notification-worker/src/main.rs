//! Sends queued account emails, answers password reset requests, and tells the selling portal
//! what happened here.

use anyhow::Context;
use resellermail_auth::AccountEmails;
use resellermail_notification_worker::work;
use resellermail_crypto::Sealer;
use resellermail_notifications::{
    Mailer,
    webhooks::{self, Sender},
};
use resellermail_rbac::Db;
use resellermail_runtime::Parts;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let secrets = ["emails.encryption_keys", "smtp"];
    resellermail_runtime::run_worker("notification-worker", &secrets, |settings, pool| {
        let smtp = settings
            .smtp
            .as_ref()
            .context("the worker needs smtp settings")?;
        let mailer = Mailer::new(smtp)?;
        let db = Db::new(pool);
        let selling = Sender::new(
            db.clone(),
            Sealer::new(&settings.emails()?.encryption_keys).context("emails.encryption_keys")?,
            settings.portals()?,
            webhooks::Settings {
                allowed_networks: settings.selling.allowed_networks()?,
                authority: resellermail_runtime::ca(settings.selling.extra_ca_path.as_deref())?,
                timeout: None,
            },
        )?;
        let emails = AccountEmails::new(db, settings.emails()?, settings.portals()?)?;
        Ok(Parts::jobs(work(emails, mailer, selling)))
    })
    .await
}
