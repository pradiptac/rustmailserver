//! Tells a customer that somebody else set the password of one of its mailboxes. Whoever does
//! that can read the mail.

use resellermail_auth::Auth;
use resellermail_core::UserId;
use resellermail_notifications::{Envelope, Job, enqueue};
use resellermail_rbac::{Identity, Tenant};
use sqlx::PgConnection;

use crate::{Mailbox, MailboxError};

/// One email for each administrator of the customer, in the caller's transaction. None if a
/// user of the customer did it.
pub(crate) async fn tell_customer(
    conn: &mut PgConnection,
    auth: &Auth,
    actor: &Identity,
    mailbox: &Mailbox,
    two_step_removed: bool,
) -> Result<(), MailboxError> {
    let who = match actor.tenant {
        Tenant::Customer(_) => return Ok(()),
        Tenant::Master(_) | Tenant::Reseller(_) => "your provider",
        Tenant::Platform => "the operator of the platform",
    };
    let admins = sqlx::query!(
        "SELECT u.id, u.email FROM identity.users u
         JOIN identity.user_roles r ON r.user_id = u.id
         WHERE u.status = 'active' AND u.customer_id = $1 AND r.role = 'CUSTOMER_ADMIN'
         ORDER BY u.id",
        mailbox.customer
    )
    .fetch_all(&mut *conn)
    .await?;
    let address = &mailbox.address;
    let two_step = if two_step_removed {
        " Two-step sign-in of the mailbox was removed as well."
    } else {
        ""
    };
    for admin in admins {
        let user = UserId::from_uuid(admin.id);
        let envelope = Envelope::of(conn, auth.portals(), user).await?;
        let text = format!(
            "Somebody at {who} set a new password for the mailbox {address}.{two_step}\n\n\
             The old password and all app passwords stopped working. Whoever knows the new \
             password can read the mail in this mailbox.\n\n\
             If you asked for this, set a password of your own now, so that only you know it. If \
             you did not ask for it, do the same and then ask {who} for the reason.\n\n\
             You find it in your audit log as well:\n{}\n",
            envelope.portal
        );
        let subject = format!("New password for {address}");
        let job = Job::Message(envelope.message(&admin.email, &subject, text));
        enqueue(conn, auth.email_sealer(), Some(user), &job).await?;
    }
    Ok(())
}
