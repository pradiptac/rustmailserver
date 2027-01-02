//! Customers who have more after a restore than they were given.
//!
//! Nothing that holds mail is refused or made smaller because of that: see `docs/15-monitoring-and-recovery.md`.
//! It is only said, and until it fits again nothing can be added for them.

use resellermail_core::storage_words;
use uuid::Uuid;

use crate::{RecoveryError, after::Step};

/// `only`: this customer, or all of them.
pub(crate) async fn beyond(step: &mut Step, only: Option<Uuid>) -> Result<(), RecoveryError> {
    let found = sqlx::query!(
        r#"SELECT c.id, c.name, g.mailboxes, g.storage_bytes, n.mailboxes AS "has!",
                  n.booked AS "booked!"
           FROM billing.given_plans g JOIN customer.customers c ON c.id = g.customer_id
           CROSS JOIN LATERAL (
               SELECT mail.counted_mailboxes(c.id, billing.shared_mailboxes(c.id)) AS mailboxes,
                      (SELECT coalesce(sum(quota_bytes), 0)::bigint FROM mail.mailboxes
                       WHERE customer_id = c.id AND status <> 'deleted') AS booked) n
           WHERE ($1::uuid IS NULL OR c.id = $1)
             AND (n.mailboxes > g.mailboxes OR n.booked > g.storage_bytes)
           ORDER BY c.id"#,
        only
    )
    .fetch_all(step.conn())
    .await?;
    for customer in found {
        let mut more = Vec::new();
        if customer.has > customer.mailboxes {
            more.push(format!(
                "{} mailboxes instead of {}",
                customer.has, customer.mailboxes
            ));
        }
        if let Some(most) = customer
            .storage_bytes
            .filter(|most| customer.booked > *most)
        {
            more.push(format!(
                "{} of storage instead of {}",
                storage_words(customer.booked),
                storage_words(most)
            ));
        }
        step.check(format!(
            "{} ({}): has more than its plan allows: {}. All mail was kept. Nothing can be added \
             until that fits again: give it more, or delete what it does not need.",
            customer.name,
            customer.id,
            more.join(" and ")
        ));
    }
    Ok(())
}
