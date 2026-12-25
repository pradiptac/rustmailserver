//! `postmaster@` and `abuse@` of every domain. Strangers write there when something is
//! wrong with its mail, and nobody would notice that the address is missing.
//!
//! They are forwarding addresses like others, only made here: as long as the domain has a
//! mailbox, they lead to the oldest one. Whatever the customer makes of that name wins,
//! and another destination makes the address the customer's own.

use resellermail_audit::Action;
use resellermail_rbac::{Db, ScopedTx, SystemTx};
use uuid::Uuid;

use crate::{address::Place, work::record};

/// They never count towards the limits of a subscription.
pub(crate) const CONTACTS: [&str; 2] = ["postmaster", "abuse"];
/// Domains in one go. A new version finds all of them without their addresses.
const AT_ONCE: i64 = 200;

pub(crate) fn is_contact(local_part: &str) -> bool {
    CONTACTS.contains(&local_part)
}

/// The names now belong to somebody else. Needs the lock on the customer.
pub(crate) async fn give_way(
    tx: &mut ScopedTx,
    place: Place,
    names: &[String],
) -> Result<(), sqlx::Error> {
    if !names.iter().any(|name| is_contact(name)) {
        return Ok(());
    }
    sqlx::query!(
        "WITH freed AS (
             DELETE FROM mail.addresses a USING mail.mail_forwarders f
             WHERE f.id = a.forwarder_id AND f.automatic AND a.domain_id = $1
               AND a.local_part = ANY($2)
             RETURNING f.id)
         UPDATE mail.mail_forwarders SET status = 'deleting', next_run_at = now()
         WHERE id IN (SELECT id FROM freed) AND status = 'active'",
        place.domain,
        names
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// Makes, corrects and removes the automatic ones of some domains. `false`: all are as
/// they should be.
pub async fn provide_contacts(db: &Db) -> Result<bool, sqlx::Error> {
    let mut tx = db.begin_system().await?;
    let wrong = sqlx::query!(
        r#"SELECT DISTINCT customer_id AS "customer!", domain_id AS "domain!"
           FROM mail.wrong_contacts(NULL) LIMIT $1"#,
        AT_ONCE
    )
    .fetch_all(tx.conn())
    .await?;
    tx.commit().await?;
    let any = !wrong.is_empty();
    for row in wrong {
        correct(db, row.customer, row.domain).await?;
    }
    Ok(any)
}

async fn correct(db: &Db, customer: Uuid, domain: Uuid) -> Result<(), sqlx::Error> {
    let mut tx = db.begin_system().await?;
    // The order of everybody who changes addresses. A move closes the domain with the
    // lock on the domain.
    sqlx::query!(
        "SELECT id FROM customer.customers WHERE id = $1 FOR NO KEY UPDATE",
        customer
    )
    .fetch_optional(tx.conn())
    .await?;
    sqlx::query!(
        "SELECT id FROM mail.domains WHERE id = $1 FOR SHARE",
        domain
    )
    .fetch_optional(tx.conn())
    .await?;
    let wrong = sqlx::query!(
        r#"SELECT local_part AS "local_part!", address AS "address!", forwarder, destination
           FROM mail.wrong_contacts($1)"#,
        domain
    )
    .fetch_all(tx.conn())
    .await?;
    for contact in wrong {
        match (contact.forwarder, contact.destination) {
            (None, Some(destination)) => {
                let id = Uuid::now_v7();
                sqlx::query!(
                    "WITH made AS (
                         INSERT INTO mail.mail_forwarders
                             (id, customer_id, domain_id, local_part, destinations, automatic)
                         VALUES ($1, $2, $3, $4, ARRAY[$5::text], true)
                         RETURNING id)
                     INSERT INTO mail.addresses (domain_id, customer_id, local_part, forwarder_id)
                     SELECT $3, $2, $4, id FROM made",
                    id,
                    customer,
                    domain,
                    contact.local_part,
                    destination
                )
                .execute(tx.conn())
                .await?;
                noted(
                    &mut tx,
                    Action::ForwarderCreated,
                    id,
                    customer,
                    &contact.address,
                )
                .await?;
            }
            (Some(id), Some(destination)) => {
                sqlx::query!(
                    "UPDATE mail.mail_forwarders
                     SET destinations = ARRAY[$2::text], revision = revision + 1, next_run_at = now()
                     WHERE id = $1",
                    id,
                    destination
                )
                .execute(tx.conn())
                .await?;
                noted(
                    &mut tx,
                    Action::ForwarderChanged,
                    id,
                    customer,
                    &contact.address,
                )
                .await?;
            }
            // The last mailbox is going, and the domain may follow. The worker notes the
            // end of the address.
            (Some(id), None) => {
                sqlx::query!(
                    "UPDATE mail.mail_forwarders SET status = 'deleting', next_run_at = now()
                     WHERE id = $1",
                    id
                )
                .execute(tx.conn())
                .await?;
            }
            (None, None) => {}
        }
    }
    tx.commit().await
}

async fn noted(
    tx: &mut SystemTx,
    action: Action,
    id: Uuid,
    customer: Uuid,
    address: &str,
) -> Result<(), sqlx::Error> {
    record(tx, action, ("forwarder", id), customer, address).await
}
