//! Emails about mailboxes to the people who manage them, in the transaction of what they are
//! about.

use resellermail_auth::{AccountEmails, Auth};
use resellermail_core::UserId;
use resellermail_notifications::{Envelope, Job, enqueue};
use resellermail_rbac::{Identity, Tenant};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::MailboxError;

/// Who acted, in words for the customer. `None`: a user of the customer.
pub(crate) const fn outsider(actor: &Identity) -> Option<&'static str> {
    match actor.tenant {
        Tenant::Customer(_) => None,
        Tenant::Master(_) | Tenant::Reseller(_) => Some("your provider"),
        Tenant::Platform => Some("the operator of the platform"),
    }
}

/// One email for each administrator of the customer. `path` is a page of the portal, such as
/// `/mailboxes/ID`, or empty.
pub(crate) async fn tell_administrators(
    conn: &mut PgConnection,
    auth: &Auth,
    customer: Uuid,
    subject: &str,
    text: &str,
    path: &str,
) -> Result<(), MailboxError> {
    tell_administrators_by(conn, auth.emails(), customer, subject, text, path).await
}

/// The same for a worker, which signs nobody in.
pub(crate) async fn tell_administrators_by(
    conn: &mut PgConnection,
    emails: &AccountEmails,
    customer: Uuid,
    subject: &str,
    text: &str,
    path: &str,
) -> Result<(), MailboxError> {
    let admins = sqlx::query!(
        "SELECT u.id, u.email FROM identity.users u
         JOIN identity.user_roles r ON r.user_id = u.id
         WHERE u.status = 'active' AND u.customer_id = $1 AND r.role = 'CUSTOMER_ADMIN'
         ORDER BY u.id",
        customer
    )
    .fetch_all(&mut *conn)
    .await?;
    for admin in admins {
        let user = UserId::from_uuid(admin.id);
        let envelope = Envelope::of(conn, emails.portals(), user).await?;
        let text = format!("{text}\n{}{path}\n", envelope.portal);
        let job = Job::Message(envelope.message(&admin.email, subject, text));
        enqueue(conn, emails.sealer(), Some(user), &job).await?;
    }
    Ok(())
}
