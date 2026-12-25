//! Sends queued account emails and answers password reset requests.

use std::time::Duration;

use anyhow::Context;
use resellermail_auth::AccountEmails;
use resellermail_mailboxes::tell_lost_passwords;
use resellermail_notifications::{Claimed, Job, Mailer, MailerError, claim, fail, finish};
use resellermail_rbac::Db;
use resellermail_runtime::{Parts, repeat};

const IDLE: Duration = Duration::from_secs(2);
const TELL_EVERY: Duration = Duration::from_secs(60);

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

async fn work(emails: AccountEmails, mailer: Mailer) -> anyhow::Result<()> {
    tokio::select! {
        ended = send(&emails, &mailer) => ended,
        ended = repeat("lost_passwords", TELL_EVERY, || tell_lost_passwords(&emails)) => ended,
    }
}

async fn send(emails: &AccountEmails, mailer: &Mailer) -> anyhow::Result<()> {
    repeat("emails", IDLE, async || -> anyhow::Result<bool> {
        let claimed = claim(emails.db(), emails.sealer()).await;
        let Some(claimed) = claimed.context("cannot read the email queue")? else {
            return Ok(false);
        };
        let handled = handle(emails, mailer, claimed).await;
        handled.context("cannot update the email queue")?;
        Ok(true)
    })
    .await
}

/// `Err` means that the outcome could not be stored; the job comes back.
async fn handle(emails: &AccountEmails, mailer: &Mailer, claimed: Claimed) -> anyhow::Result<()> {
    let id = claimed.id;
    let (error, permanent) = match &claimed.job {
        Ok(Job::Message(message)) => match mailer.send(message.clone()).await {
            Ok(()) => {
                let mut tx = emails.db().begin_system().await?;
                finish(&mut tx, id).await?;
                tx.commit().await?;
                tracing::info!(email_id = %id, "email sent");
                return Ok(());
            }
            Err(error) => {
                let permanent = matches!(error, MailerError::Permanent(_));
                (error.to_string(), permanent)
            }
        },
        // The reset email is queued in the transaction that finishes the request.
        Ok(Job::ResetRequest { email }) => {
            let mut tx = emails.db().begin_system().await?;
            match emails.handle_reset_request(&mut tx, email).await {
                Ok(()) => {
                    finish(&mut tx, id).await?;
                    tx.commit().await?;
                    return Ok(());
                }
                Err(error) => (error.to_string(), false),
            }
        }
        // Damaged. One with a key that we do not have is never claimed.
        Err(error) => (error.to_string(), false),
    };
    tracing::warn!(email_id = %id, attempt = claimed.attempt, permanent, %error, "email not sent");
    fail(emails.db(), &claimed, &error, permanent).await?;
    Ok(())
}
