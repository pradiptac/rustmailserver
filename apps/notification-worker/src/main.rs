//! Sends queued account emails and answers password reset requests.

use anyhow::Context;
use resellermail_auth::AccountEmails;
use resellermail_notification_worker::work;
use resellermail_notifications::Mailer;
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
        let emails = AccountEmails::new(Db::new(pool), settings.emails()?, settings.portals()?)?;
        Ok(Parts::jobs(work(emails, mailer)))
    })
    .await
}
