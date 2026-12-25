//! Tells customers that mailboxes need a new password after the restore of a mail server.
//! The restore itself cannot do it: its process has no key for emails.

use resellermail_auth::AccountEmails;
use resellermail_core::UserId;
use resellermail_notifications::{Envelope, Job, enqueue};

use crate::MailboxError;

/// So many are named in one email.
const NAMED: usize = 50;

fn text(addresses: &[String]) -> String {
    let mut list = addresses[..addresses.len().min(NAMED)].join("\n");
    if addresses.len() > NAMED {
        list.push_str(&format!("\nand {} more", addresses.len() - NAMED));
    }
    format!(
        "We had to restore a mail server from its backup. The passwords of these mailboxes were \
         changed after the time of the backup:\n\n{list}\n\n\
         The passwords from before may be known to somebody else, so we do not let them work \
         again. Nobody can sign in to these mailboxes until you set a new password for each of \
         them. Mail still arrives, and nothing else has changed. App passwords have to be \
         created again.\n\n\
         You find the mailboxes in your portal:"
    )
}

/// One email for each administrator of a customer. `false`: there is nobody to tell.
pub async fn tell_lost_passwords(emails: &AccountEmails) -> Result<bool, MailboxError> {
    let mut tx = emails.db().begin_system().await?;
    let customer = sqlx::query_scalar!(
        "SELECT customer_id FROM mail.mailboxes
         WHERE password_lost_at IS NOT NULL AND password_lost_told_at IS NULL
         LIMIT 1 FOR UPDATE SKIP LOCKED"
    )
    .fetch_optional(tx.conn())
    .await?;
    let Some(customer) = customer else {
        return Ok(false);
    };
    let told = sqlx::query!(
        r#"UPDATE mail.mailboxes m SET password_lost_told_at = now()
           FROM mail.domains d
           WHERE d.id = m.domain_id AND m.customer_id = $1 AND m.password_lost_at IS NOT NULL
             AND m.password_lost_told_at IS NULL
           RETURNING m.local_part || '@' || d.name AS "address!",
               m.status <> 'deleted'
                   AND (m.password_changed_at > m.password_lost_at) IS NOT TRUE AS "lost!""#,
        customer
    )
    .fetch_all(tx.conn())
    .await?;
    let mut addresses: Vec<String> = told
        .into_iter()
        .filter_map(|mailbox| mailbox.lost.then_some(mailbox.address))
        .collect();
    addresses.sort();
    if !addresses.is_empty() {
        // Whoever manages the mailboxes: without administrators of its own, the reseller.
        let admins = sqlx::query!(
            r#"WITH admins AS (
                   SELECT u.id, u.email, u.customer_id IS NOT NULL AS own
                   FROM identity.users u JOIN identity.user_roles r ON r.user_id = u.id
                   WHERE u.status = 'active'
                     AND ((u.customer_id = $1 AND r.role = 'CUSTOMER_ADMIN')
                       OR (r.role IN ('RESELLER_ADMIN', 'MASTER_RESELLER') AND u.reseller_id = (
                           SELECT c.reseller_id FROM customer.customers c WHERE c.id = $1))))
               SELECT id AS "id!", email AS "email!" FROM admins
               WHERE own OR NOT EXISTS (SELECT 1 FROM admins a WHERE a.own) ORDER BY id"#,
            customer
        )
        .fetch_all(tx.conn())
        .await?;
        for admin in admins {
            let user = UserId::from_uuid(admin.id);
            let envelope = Envelope::of(tx.conn(), emails.portals(), user).await?;
            let text = format!("{}\n{}\n", text(&addresses), envelope.portal);
            let subject = "Please set new passwords for your mailboxes";
            let job = Job::Message(envelope.message(&admin.email, subject, text));
            enqueue(tx.conn(), emails.sealer(), Some(user), &job).await?;
        }
    }
    tx.commit().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_list_is_cut() {
        let addresses: Vec<String> = (0..60).map(|n| format!("m{n}@example.com")).collect();
        let text = text(&addresses);
        assert!(text.contains("m49@example.com\nand 10 more\n"));
        assert!(!text.contains("m50@"));
    }
}
