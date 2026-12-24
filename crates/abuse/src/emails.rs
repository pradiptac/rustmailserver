//! What the administrators of the customer and of its reseller are told.

use resellermail_core::UserId;
use resellermail_notifications::{Envelope, Job, QueueError};
use resellermail_rbac::Role;
use sqlx::PgConnection;

use crate::block::{Outbox, Target};

fn for_customer(address: &str) -> String {
    format!(
        "The mailbox {address} can no longer send mail, because somebody else may be using it. \
         Messages that were waiting to be sent have been cancelled. Mail still arrives and can be \
         read.\n\n\
         What to do now:\n\
         1. Set a new password for the mailbox that is used nowhere else. App passwords no longer \
         work and have to be created again.\n\
         2. Check the computers and phones on which the mailbox was used.\n\
         3. Then ask your provider to allow the mailbox to send again."
    )
}

fn for_reseller(address: &str, customer: &str, can_lift: bool) -> String {
    let end = if !can_lift {
        "After that, only we can allow the mailbox to send again. Please contact us."
    } else {
        "After that, you can allow the mailbox to send again in your portal. The case there shows \
         why it was stopped."
    };
    format!(
        "The mailbox {address} of your customer {customer} can no longer send mail, because \
         somebody else may be using it. Messages that were waiting to be sent have been cancelled. \
         Mail still arrives and can be read.\n\n\
         Your customer was told to set a new password. {end}"
    )
}

/// Queued in the transaction of the block. `rank` is what it takes to end it.
pub(crate) async fn blocked(
    conn: &mut PgConnection,
    outbox: Outbox<'_>,
    mailbox: &Target,
    rank: i16,
) -> Result<(), QueueError> {
    let admins = sqlx::query!(
        r#"SELECT u.id, u.email, u.customer_id IS NOT NULL AS "of_customer!", r.role,
               (SELECT name FROM customer.customers WHERE id = $1) AS "customer!"
           FROM identity.users u JOIN identity.user_roles r ON r.user_id = u.id
           WHERE u.status = 'active'
             AND ((u.customer_id = $1 AND r.role = 'CUSTOMER_ADMIN')
               OR (u.reseller_id = $2 AND r.role IN ('RESELLER_ADMIN', 'MASTER_RESELLER')))
           ORDER BY u.id"#,
        mailbox.customer,
        mailbox.reseller
    )
    .fetch_all(&mut *conn)
    .await?;
    let address = &mailbox.address;
    let subject = format!("Sending stopped: {address}");
    for admin in admins {
        let user = UserId::from_uuid(admin.id);
        let envelope = Envelope::of(conn, outbox.portals, user).await?;
        let text = if admin.of_customer {
            for_customer(address)
        } else {
            let can_lift = Role::parse(&admin.role).is_some_and(|role| role.rank() >= rank);
            for_reseller(address, &admin.customer, can_lift)
        };
        let text = format!("{text}\n\n{}\n", envelope.portal);
        let job = Job::Message(envelope.message(&admin.email, &subject, text));
        resellermail_notifications::enqueue(conn, outbox.sealer, Some(user), &job).await?;
    }
    Ok(())
}
