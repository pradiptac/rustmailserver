//! Emails about mailboxes to the people who manage them, in the transaction of what they are
//! about.

use resellermail_auth::{AccountEmails, Auth};
use resellermail_config::Portals;
use resellermail_core::{CustomerId, UserId};
use resellermail_crypto::Sealer;
use resellermail_notifications::{Envelope, Job, Validity, enqueue, enqueue_for_customer};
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

pub(crate) struct Manager {
    pub user: UserId,
    pub email: String,
}

/// Whoever manages the mailboxes: without administrators of its own, the reseller. Needs a
/// connection without tenant limits.
pub(crate) async fn managers(
    conn: &mut PgConnection,
    customer: Uuid,
) -> Result<Vec<Manager>, sqlx::Error> {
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
    .fetch_all(conn)
    .await?;
    Ok(admins
        .into_iter()
        .map(|admin| Manager {
            user: UserId::from_uuid(admin.id),
            email: admin.email,
        })
        .collect())
}

/// Emails to people who have a mailbox of a customer, or a private address for one. In the
/// transaction of what they are about, and without tenant limits.
pub(crate) struct Post<'a> {
    pub envelope: Envelope,
    sealer: &'a Sealer,
    portals: &'a Portals,
    customer: CustomerId,
}

impl<'a> Post<'a> {
    pub async fn of(
        conn: &mut PgConnection,
        emails: &'a AccountEmails,
        customer: Uuid,
    ) -> Result<Self, sqlx::Error> {
        let customer = CustomerId::from_uuid(customer);
        let portals = emails.portals();
        Ok(Self {
            envelope: Envelope::of_customer(conn, portals, customer).await?,
            sealer: emails.sealer(),
            portals,
            customer,
        })
    }

    pub async fn send(
        &self,
        conn: &mut PgConnection,
        to: &str,
        subject: &str,
        text: String,
        validity: Option<Validity>,
    ) -> Result<(), MailboxError> {
        self.queue(conn, to, subject, text, validity).await?;
        Ok(())
    }

    /// The same, for whoever wants to know when it has left.
    pub async fn queue(
        &self,
        conn: &mut PgConnection,
        to: &str,
        subject: &str,
        text: String,
        validity: Option<Validity>,
    ) -> Result<Uuid, MailboxError> {
        let job = Job::Message(self.envelope.message(to, subject, text));
        Ok(enqueue_for_customer(conn, self.sealer, self.customer, &job, validity).await?)
    }

    /// One email for each. `path` is a page of the portal, such as `/mailboxes/ID`.
    pub async fn tell_managers(
        &self,
        conn: &mut PgConnection,
        subject: &str,
        text: &str,
        path: &str,
    ) -> Result<(), MailboxError> {
        for manager in managers(conn, self.customer.as_uuid()).await? {
            let envelope = Envelope::of(conn, self.portals, manager.user).await?;
            let text = format!("{text}\n{}{path}\n", envelope.portal);
            let job = Job::Message(envelope.message(&manager.email, subject, text));
            enqueue(conn, self.sealer, Some(manager.user), &job).await?;
        }
        Ok(())
    }
}
