//! Sends queued account emails and answers password reset requests.

use std::time::Duration;

use anyhow::Context;
use resellermail_auth::Auth;
use resellermail_notifications::{Claimed, Job, Mailer, MailerError, claim, fail, finish};
use resellermail_rbac::Db;

const IDLE: Duration = Duration::from_secs(2);
const AFTER_ERROR: Duration = Duration::from_secs(10);

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    resellermail_runtime::run_worker_with("notification-worker", |settings, pool| {
        let auth = settings
            .auth
            .as_ref()
            .context("the worker needs auth settings")?;
        let smtp = settings
            .smtp
            .as_ref()
            .context("the worker needs smtp settings")?;
        let mailer = Mailer::new(smtp)?;
        let auth = Auth::new(Db::new(pool), auth, settings.portals()?)?;
        Ok(work(auth, mailer))
    })
    .await
}

async fn work(auth: Auth, mailer: Mailer) -> anyhow::Result<()> {
    loop {
        let pause = match claim(auth.db(), auth.sealer()).await {
            Ok(Some(claimed)) => match handle(&auth, &mailer, claimed).await {
                Ok(()) => continue,
                Err(error) => {
                    tracing::error!(%error, "cannot update the email queue");
                    AFTER_ERROR
                }
            },
            Ok(None) => IDLE,
            Err(error) => {
                tracing::error!(%error, "cannot read the email queue");
                AFTER_ERROR
            }
        };
        tokio::time::sleep(pause).await;
    }
}

/// `Err` means that the outcome could not be stored; the job comes back.
async fn handle(auth: &Auth, mailer: &Mailer, claimed: Claimed) -> anyhow::Result<()> {
    let id = claimed.id;
    let (error, permanent) = match &claimed.job {
        Ok(Job::Message(message)) => match mailer.send(message.clone()).await {
            Ok(()) => {
                let mut tx = auth.db().begin_system().await?;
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
            let mut tx = auth.db().begin_system().await?;
            match auth.handle_reset_request(&mut tx, email).await {
                Ok(()) => {
                    finish(&mut tx, id).await?;
                    tx.commit().await?;
                    return Ok(());
                }
                Err(error) => (error.to_string(), false),
            }
        }
        // For example during a key rotation, while this process does not know the
        // new key yet.
        Err(error) => (error.to_string(), false),
    };
    tracing::warn!(email_id = %id, attempt = claimed.attempt, permanent, %error, "email not sent");
    fail(auth.db(), &claimed, &error, permanent).await?;
    Ok(())
}
