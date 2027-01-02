//! Mailboxes that write only to people of their company, and get mail only from them.
//!
//! The mail server refuses what strangers write to them. But a list or a forwarding address
//! that strangers can write to passes mail on in its own name, and the server would refuse it
//! there, where nobody learns why one person gets nothing. So the two exclude each other.

use resellermail_rbac::ScopedTx;
use uuid::Uuid;

use super::{fits, provide};
use crate::{MailboxError, address::lock_customer};

/// The message names so many addresses.
const NAMED: usize = 3;

/// A list or forwarding address that strangers can write to, and a mailbox for the inside that
/// gets its mail.
struct Open {
    list: String,
    mailbox: String,
}

/// With an ID only those of this mailbox. `list`: only those of this list or forwarding address.
async fn open_ways(
    tx: &mut ScopedTx,
    customer: Uuid,
    mailbox: Option<Uuid>,
    list: Option<Uuid>,
) -> Result<Vec<Open>, sqlx::Error> {
    sqlx::query_as!(
        Open,
        r#"SELECT f.local_part || '@' || d.name AS "list!", m.local_part || '@' || md.name AS "mailbox!"
           FROM mail.mailboxes m JOIN mail.domains md ON md.id = m.domain_id
           JOIN mail.mail_forwarders f ON f.customer_id = m.customer_id AND f.status = 'active'
               -- postmaster@ goes to somebody else by itself, see `mail.wrong_contacts`.
               AND NOT f.internal_only AND NOT f.automatic
           JOIN mail.domains d ON d.id = f.domain_id
           WHERE m.customer_id = $1 AND m.status <> 'deleted'
             AND ($2::uuid IS NULL AND m.inside_only OR m.id = $2)
             AND ($3::uuid IS NULL OR f.id = $3)
             AND (f.kind = 'list' AND f.domain_id = m.domain_id AND (f.everyone AND m.kind = 'person'
                      OR NOT f.everyone AND EXISTS (SELECT 1 FROM mail.list_members l
                                                    WHERE l.forwarder_id = f.id AND l.mailbox_id = m.id))
                  -- Every name of a mailbox also exists in the second domains.
                  OR EXISTS (
                      SELECT 1 FROM unnest(f.destinations) destination, mail.addresses a, mail.domains ad
                      WHERE a.mailbox_id = m.id AND (ad.id = a.domain_id OR ad.main_domain_id = a.domain_id)
                        AND ad.status <> 'deleted'
                        AND regexp_replace(destination, '\+[^@]*@', '@') = a.local_part || '@' || ad.name))
           ORDER BY 1, 2"#,
        customer,
        mailbox,
        list
    )
    .fetch_all(tx.conn())
    .await
}

fn named(mut addresses: Vec<String>) -> String {
    addresses.dedup();
    let more = addresses.len().saturating_sub(NAMED);
    addresses.truncate(NAMED);
    if more > 0 {
        addresses.push(format!("{more} more"));
    }
    let last = addresses.pop().unwrap_or_default();
    if addresses.is_empty() {
        last
    } else {
        format!("{} and {last}", addresses.join(", "))
    }
}

/// Needs the lock on the customer, or a list could change meanwhile.
pub(crate) async fn set(
    tx: &mut ScopedTx,
    customer: Uuid,
    mailbox: Uuid,
    inside_only: bool,
) -> Result<(), MailboxError> {
    if inside_only {
        let ways = open_ways(tx, customer, Some(mailbox), None).await?;
        if !ways.is_empty() {
            let lists = named(ways.into_iter().map(|way| way.list).collect());
            return Err(MailboxError::InTheWay(format!(
                "Strangers can write to {lists}, and this mailbox gets that mail. Take it out \
                 there first, or let only people of the company write to the list."
            )));
        }
        let supervises = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM mail.rule_copies
                              WHERE to_mailbox_id = $1 AND customer_id = $2 AND incoming) AS "so!""#,
            mailbox,
            customer
        )
        .fetch_one(tx.conn())
        .await?;
        if supervises {
            return Err(MailboxError::Conflict(
                "This mailbox gets copies of what strangers write to a colleague. End these \
                 copies first.",
            ));
        }
    }
    provide(tx, customer).await?;
    sqlx::query!(
        "UPDATE mail.mailboxes SET inside_only = $3 WHERE id = $1 AND customer_id = $2",
        mailbox,
        customer,
        inside_only
    )
    .execute(tx.conn())
    .await?;
    super::touch(tx, customer).await?;
    fits(tx, customer).await
}

/// After a change of a list or a forwarding address, before it is stored for good.
pub(crate) async fn check_way(
    tx: &mut ScopedTx,
    customer: Uuid,
    list: Uuid,
) -> Result<(), MailboxError> {
    // Nobody sets a mailbox to the inside meanwhile. Most callers have the lock already.
    lock_customer(tx, customer).await?;
    let ways = open_ways(tx, customer, None, Some(list)).await?;
    if ways.is_empty() {
        return Ok(());
    }
    let mut mailboxes: Vec<String> = ways.into_iter().map(|way| way.mailbox).collect();
    mailboxes.dedup();
    let one = mailboxes.len() == 1;
    let mailboxes = named(mailboxes);
    let (gets, it) = if one { ("gets", "it") } else { ("get", "them") };
    Err(MailboxError::InTheWay(format!(
        "{mailboxes} {gets} mail only from inside the company, and strangers could write to this \
         address. Leave {it} out, or let only people of the company write to it."
    )))
}

#[cfg(test)]
mod tests {
    use super::named;

    #[test]
    fn a_few_addresses_are_named() {
        let of = |names: &[&str]| named(names.iter().map(|&name| name.into()).collect());
        assert_eq!(of(&["a"]), "a");
        assert_eq!(of(&["a", "a", "b"]), "a and b");
        assert_eq!(of(&["a", "b", "c"]), "a, b and c");
        assert_eq!(of(&["a", "b", "c", "d", "e"]), "a, b, c and 2 more");
    }
}
