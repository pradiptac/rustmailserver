//! Mailboxes that were handed over to colleagues.

use uuid::Uuid;

use crate::{
    RecoveryError,
    after::{Server, Step},
};

/// After the mailboxes of the domain have followed. The copy of old mail compares what is there,
/// so doing it once more makes nothing double.
pub(crate) async fn follow(
    step: &mut Step,
    domain: Uuid,
    name: &str,
    server: Server,
) -> Result<(), RecoveryError> {
    // The person has the address again: that was after the platform's last backup.
    sqlx::query!(
        "DELETE FROM mail.handovers h USING mail.mailboxes m
         WHERE m.id = h.mailbox_id AND h.domain_id = $1 AND m.release_requested_at IS NULL",
        domain
    )
    .execute(step.conn())
    .await?;
    sqlx::query!(
        "UPDATE mail.handovers SET leased_until = NULL, next_run_at = now(), failures = 0,
             last_error = NULL
         WHERE domain_id = $1",
        domain
    )
    .execute(step.conn())
    .await?;
    let Server::Older(until) = server else {
        return Ok(());
    };
    // What was copied after that is gone.
    let again = sqlx::query!(
        r#"UPDATE mail.handovers h
           SET old_mail = 'waiting', problem = NULL, reached_at = NULL, copied = 0, refused = 0,
               total = NULL, unreadable = NULL, finished_at = NULL
           FROM mail.mailboxes m
           WHERE m.id = h.mailbox_id AND h.domain_id = $1 AND h.undone_at IS NULL
             AND h.old_mail <> 'none'
             AND (h.finished_at IS NULL OR h.finished_at > $2::timestamptz - interval '10 minutes')
           RETURNING h.mailbox_id, m.local_part"#,
        domain,
        until
    )
    .fetch_all(step.conn())
    .await?;
    for mailbox in again {
        let address = format!("{}@{name}", mailbox.local_part);
        let text = format!(
            "{address}: was handed over to colleagues. The copy of its old mail is made once more, \
             without what is still there."
        );
        let subject = ("mailbox", mailbox.mailbox_id);
        step.changed("old_mail_copied_again", subject, &address, text)
            .await?;
    }
    Ok(())
}
