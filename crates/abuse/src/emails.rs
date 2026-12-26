//! What the administrators of the customer and of its reseller are told.

use resellermail_core::UserId;
use resellermail_notifications::{Envelope, Job, QueueError};
use resellermail_rbac::Role;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::block::{Outbox, Target, Whole};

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

fn shared_for_customer(address: &str) -> String {
    format!(
        "Nobody can send mail as the shared mailbox {address} any more, because somebody else may \
         be using it. Messages that were waiting to be sent have been cancelled. Mail still \
         arrives and can be read.\n\n\
         What to do now:\n\
         1. A shared mailbox has no password of its own. Set a new password for each person who \
         can open it.\n\
         2. Check the computers and phones on which these people read their mail.\n\
         3. Then ask your provider to allow the shared mailbox to send again."
    )
}

fn for_reseller(address: &str, customer: &str, shared: bool, can_lift: bool) -> String {
    let told = if shared {
        "to set new passwords for the people who can open this shared mailbox"
    } else {
        "to set a new password"
    };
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
         Your customer was told {told}. {end}"
    )
}

fn all_for_customer() -> String {
    "None of your mailboxes can send mail at the moment, and your forwarding addresses do not pass \
     mail on, because several of your mailboxes look as if somebody else uses them. Mail still \
     arrives in all mailboxes, and everybody can sign in and read.\n\n\
     What to do now:\n\
     1. Set new passwords for the mailboxes that were stopped. You got an email about each of \
     them.\n\
     2. Look for the reason: the same password in several places, a virus on a computer, or an \
     email that asked for passwords.\n\
     3. Then contact your provider. Only the operator of the platform can allow sending again."
        .to_owned()
}

fn all_for_reseller(customer: &str) -> String {
    format!(
        "None of the mailboxes of your customer {customer} can send mail at the moment, and its \
         forwarding addresses do not pass mail on, because several of its mailboxes look as if \
         somebody else uses them. Mail still arrives and can be read.\n\n\
         Your customer was told to set new passwords and to look for the reason. Please help with \
         that, then contact us: only we can allow this customer to send again."
    )
}

struct Admin {
    id: Uuid,
    email: String,
    of_customer: bool,
    role: String,
    customer: String,
}

/// Of the customer, and of the reseller that sells to it.
async fn admins(
    conn: &mut PgConnection,
    customer: Uuid,
    reseller: Option<Uuid>,
) -> Result<Vec<Admin>, sqlx::Error> {
    sqlx::query_as!(
        Admin,
        r#"SELECT u.id, u.email, u.customer_id IS NOT NULL AS "of_customer!", r.role,
               (SELECT name FROM customer.customers WHERE id = $1) AS "customer!"
           FROM identity.users u JOIN identity.user_roles r ON r.user_id = u.id
           WHERE u.status = 'active'
             AND ((u.customer_id = $1 AND r.role = 'CUSTOMER_ADMIN')
               OR (u.reseller_id = $2 AND r.role IN ('RESELLER_ADMIN', 'MASTER_RESELLER')))
           ORDER BY u.id"#,
        customer,
        reseller
    )
    .fetch_all(conn)
    .await
}

async fn send(
    conn: &mut PgConnection,
    outbox: Outbox<'_>,
    admin: &Admin,
    subject: &str,
    text: &str,
) -> Result<(), QueueError> {
    let user = UserId::from_uuid(admin.id);
    let envelope = Envelope::of(conn, outbox.portals, user).await?;
    let text = format!("{text}\n\n{}\n", envelope.portal);
    let job = Job::Message(envelope.message(&admin.email, subject, text));
    resellermail_notifications::enqueue(conn, outbox.sealer, Some(user), &job).await
}

/// Queued in the transaction of the block of a whole customer.
pub(crate) async fn all_blocked(
    conn: &mut PgConnection,
    outbox: Outbox<'_>,
    customer: &Whole,
) -> Result<(), QueueError> {
    for admin in admins(conn, customer.id, customer.reseller).await? {
        let mut subject = "Sending stopped for all mailboxes".to_owned();
        let text = if admin.of_customer {
            all_for_customer()
        } else {
            subject = format!("{subject} of {}", admin.customer);
            all_for_reseller(&admin.customer)
        };
        send(conn, outbox, &admin, &subject, &text).await?;
    }
    Ok(())
}

/// Queued in the transaction of the block. `rank` is what it takes to end it.
pub(crate) async fn blocked(
    conn: &mut PgConnection,
    outbox: Outbox<'_>,
    mailbox: &Target,
    rank: i16,
) -> Result<(), QueueError> {
    let admins = admins(conn, mailbox.customer, mailbox.reseller).await?;
    let address = &mailbox.address;
    let subject = format!("Sending stopped: {address}");
    for admin in admins {
        let text = if admin.of_customer {
            if mailbox.shared {
                shared_for_customer(address)
            } else {
                for_customer(address)
            }
        } else {
            let can_lift = Role::parse(&admin.role).is_some_and(|role| role.rank() >= rank);
            for_reseller(address, &admin.customer, mailbox.shared, can_lift)
        };
        send(conn, outbox, &admin, &subject, &text).await?;
    }
    Ok(())
}
