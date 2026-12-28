//! Tells a customer that somebody else set the password of one of its mailboxes. Whoever does
//! that can read the mail.

use resellermail_auth::Auth;
use resellermail_rbac::Identity;
use sqlx::PgConnection;

use crate::{
    Mailbox, MailboxError,
    told::{outsider, tell_administrators},
};

/// One email for each administrator of the customer, in the caller's transaction. None if a
/// user of the customer did it.
pub(crate) async fn tell_customer(
    conn: &mut PgConnection,
    auth: &Auth,
    actor: &Identity,
    mailbox: &Mailbox,
    two_step_removed: bool,
) -> Result<(), MailboxError> {
    let Some(who) = outsider(actor) else {
        return Ok(());
    };
    let address = &mailbox.address;
    let two_step = if two_step_removed {
        " Two-step sign-in of the mailbox was removed as well."
    } else {
        ""
    };
    let text = format!(
        "Somebody at {who} set a new password for the mailbox {address}.{two_step}\n\n\
         The old password and all app passwords stopped working. Whoever knows the new \
         password can read the mail in this mailbox.\n\n\
         If you asked for this, set a password of your own now, so that only you know it. If \
         you did not ask for it, do the same and then ask {who} for the reason.\n\n\
         You find it in your audit log as well:"
    );
    let subject = format!("New password for {address}");
    tell_administrators(conn, auth, mailbox.customer, &subject, &text, "").await
}
