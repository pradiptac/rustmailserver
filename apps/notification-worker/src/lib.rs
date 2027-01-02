//! The work of the notification worker.

use std::time::Duration;

use anyhow::Context;
use resellermail_auth::{AccountEmails, tell_new_countries, warn_of_ending_keys};
use resellermail_mailboxes::{
    address_requested, code_requested, remind_owners_of_two_step, tell_administrators_of_full,
    tell_administrators_of_two_step, tell_lost_passwords, tell_recovered_passwords,
    warn_about_sign_ins, warn_full,
};
use resellermail_notifications::{
    Claimed, Job, Mailer, Unsent, claim, fail, finish, webhooks::Sender,
};
use resellermail_runtime::repeat;
use resellermail_users::remind_of_two_step;

const IDLE: Duration = Duration::from_secs(2);
const TELL_EVERY: Duration = Duration::from_secs(60);

/// Each has a loop of its own: a selling portal that hangs holds up no email.
pub async fn work(emails: AccountEmails, mailer: Mailer, selling: Sender) -> anyhow::Result<()> {
    tokio::select! {
        ended = send(&emails, &mailer) => ended,
        ended = repeat("selling_portal", IDLE, || selling.send_due()) => ended,
        ended = repeat("ending_api_keys", TELL_EVERY, || warn_of_ending_keys(&emails)) => ended,
        ended = repeat("lost_passwords", TELL_EVERY, || tell_lost_passwords(&emails)) => ended,
        ended = repeat("full_mailboxes", TELL_EVERY, || warn_full(&emails)) => ended,
        ended = repeat("full_mailboxes_told", TELL_EVERY, || tell_administrators_of_full(&emails)) => ended,
        ended = repeat("new_countries", TELL_EVERY, || tell_new_countries(&emails)) => ended,
        ended = repeat("sign_in_warnings", TELL_EVERY, || warn_about_sign_ins(&emails)) => ended,
        ended = repeat("recovered_passwords", TELL_EVERY, || tell_recovered_passwords(&emails)) => ended,
        ended = repeat("two_step_reminders", TELL_EVERY, || remind_owners_of_two_step(&emails)) => ended,
        ended = repeat("two_step_told", TELL_EVERY, || tell_administrators_of_two_step(&emails)) => ended,
        ended = repeat("portal_two_step_reminders", TELL_EVERY, || remind_of_two_step(&emails)) => ended,
    }
}

async fn send(emails: &AccountEmails, mailer: &Mailer) -> anyhow::Result<()> {
    repeat("emails", IDLE, || send_next(emails, mailer)).await
}

/// `false`: nothing is due.
pub async fn send_next(emails: &AccountEmails, mailer: &Mailer) -> anyhow::Result<bool> {
    let claimed = claim(emails.db(), emails.sealer()).await;
    let Some(claimed) = claimed.context("cannot read the email queue")? else {
        return Ok(false);
    };
    let handled = handle(emails, mailer, claimed).await;
    handled.context("cannot update the email queue")?;
    Ok(true)
}

/// `Err` means that the outcome could not be stored; the job comes back.
async fn handle(emails: &AccountEmails, mailer: &Mailer, claimed: Claimed) -> anyhow::Result<()> {
    let id = claimed.id;
    let unsent = match &claimed.job {
        Ok(Job::Message(message)) => match mailer.send(id, message.clone()).await {
            Ok(()) => {
                let mut tx = emails.db().begin_system().await?;
                finish(&mut tx, id).await?;
                tx.commit().await?;
                tracing::info!(email_id = %id, "email sent");
                return Ok(());
            }
            Err(unsent) => unsent,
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
                Err(error) => Unsent::Later(error.to_string()),
            }
        }
        // The same for owners of mailboxes.
        Ok(Job::MailboxCode {
            address,
            browser,
            ip,
        }) => {
            let mut tx = emails.db().begin_system().await?;
            match code_requested(emails, &mut tx, address, browser, *ip).await {
                Ok(()) => {
                    finish(&mut tx, id).await?;
                    tx.commit().await?;
                    return Ok(());
                }
                Err(error) => Unsent::Later(error.to_string()),
            }
        }
        Ok(Job::MailboxAddress { address, ip }) => {
            let mut tx = emails.db().begin_system().await?;
            match address_requested(emails, &mut tx, address, *ip).await {
                Ok(()) => {
                    finish(&mut tx, id).await?;
                    tx.commit().await?;
                    return Ok(());
                }
                Err(error) => Unsent::Later(error.to_string()),
            }
        }
        // Damaged. One with a key that we do not have is never claimed.
        Err(error) => Unsent::Later(error.to_string()),
    };
    let given_up = fail(emails.db(), &claimed, &unsent).await?;
    tracing::warn!(email_id = %id, attempt = claimed.attempt, given_up, %unsent, "email not sent");
    Ok(())
}
