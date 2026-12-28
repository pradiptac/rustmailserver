//! Who has an address, for the people who manage the mailboxes of its customer: when they want
//! it for somebody else, and on the page of a mailbox that has given it away.

use std::collections::HashMap;

use resellermail_rbac::ScopedTx;
use serde::Serialize;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{Mailbox, MailboxError, MailboxKind, address::Place, manage::Spec};

/// So many are explained when several aliases are taken.
const EXPLAINED: usize = 3;

/// The mailbox that has the address now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct AddressHolder {
    pub mailbox: Uuid,
    /// Its own. Another one if the address is only an alias of it.
    pub address: String,
    pub display_name: Option<String>,
    pub kind: MailboxKind,
}

/// The mailbox of the person whose address a shared mailbox got.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct CameFrom {
    pub mailbox: Uuid,
    /// What it was.
    pub address: String,
    pub display_name: Option<String>,
    /// When it was handed over.
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
}

struct Holder {
    address: String,
    alias: bool,
    /// Of a mailbox: its address, name and kind.
    mailbox: Option<String>,
    display_name: Option<String>,
    shared: bool,
    list: bool,
    deleted: bool,
    going: bool,
    handing_over: bool,
}

impl Holder {
    fn text(&self) -> String {
        let address = &self.address;
        if self.handing_over {
            return format!(
                "{address} is being handed over to a shared mailbox. Try again in a moment."
            );
        }
        if self.going {
            return format!("{address} is being freed. This usually takes 15 to 30 minutes.");
        }
        let Some(mailbox) = &self.mailbox else {
            return match (self.deleted, self.list) {
                (true, _) => format!("{address} is just being deleted. Try again in a moment."),
                (_, true) => format!("{address} is the address of a mailing list."),
                (_, false) => format!("{address} is a forwarding address."),
            };
        };
        if self.deleted {
            let whose = if self.alias {
                format!("is an alias of the deleted mailbox {mailbox}")
            } else {
                "belongs to a deleted mailbox".to_owned()
            };
            return format!(
                "{address} {whose}. To give it to somebody new, open that mailbox and choose “Use \
                 the address again”."
            );
        }
        match (&self.display_name, self.shared) {
            _ if self.alias => format!("{address} is an alias of {mailbox}."),
            (Some(name), true) => {
                format!("{address} is the address of the shared mailbox {name}.")
            }
            (None, true) => format!("{address} is the address of a shared mailbox."),
            (Some(name), false) => format!("{address} is the address of {name}."),
            (None, false) => format!("{address} belongs to another mailbox."),
        }
    }
}

/// Which of these names are taken, and by whom, in the order of `names`. The actor may manage the
/// mailboxes of the customer in `place`. What the mailbox or forwarding address `own` has does
/// not count.
async fn holders(
    tx: &mut ScopedTx,
    place: Place,
    names: &[String],
    own: Option<Uuid>,
) -> Result<Vec<(String, Holder)>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT n.name AS "name!", n.name || '@' || d.name AS "address!",
                  coalesce(a.alias, false) AS "alias!",
                  CASE WHEN m.id IS NOT NULL THEN m.local_part || '@' || d.name END AS mailbox,
                  m.display_name AS "display_name?", coalesce(m.kind = 'shared', false) AS "shared!",
                  coalesce(f.kind = 'list', false) AS "list!",
                  coalesce(m.purge_at IS NOT NULL OR f.status = 'deleting', false) AS "deleted!",
                  a.local_part IS NULL OR coalesce(m.status = 'purging' OR m.destroy_at_once
                      OR m.purge_at <= now() OR m.release_requested_at IS NOT NULL, false)
                      AS "going!",
                  EXISTS (SELECT 1 FROM mail.handovers h
                          WHERE h.mailbox_id = m.id AND h.address_moved_at IS NULL
                            AND h.undone_at IS NULL) AS "handing_over!"
           FROM unnest($3::text[]) WITH ORDINALITY n (name, position)
           JOIN mail.domains d ON d.id = $1 AND d.customer_id = $2
           LEFT JOIN mail.addresses a
               ON a.domain_id = d.id AND a.customer_id = $2 AND a.local_part = n.name
           LEFT JOIN mail.mailboxes m ON m.id = a.mailbox_id
           LEFT JOIN mail.mail_forwarders f ON f.id = a.forwarder_id
           LEFT JOIN mail.resting_names r
               ON r.domain_id = d.id AND r.customer_id = $2 AND r.local_part = n.name
           WHERE (a.local_part IS NOT NULL OR r.local_part IS NOT NULL)
             AND f.automatic IS NOT TRUE
             AND coalesce(a.mailbox_id, a.forwarder_id, r.mailbox_id) IS DISTINCT FROM $4
           ORDER BY n.position"#,
        place.domain,
        place.customer,
        names,
        own
    )
    .fetch_all(tx.conn())
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let holder = Holder {
                address: row.address,
                alias: row.alias,
                mailbox: row.mailbox,
                display_name: row.display_name,
                shared: row.shared,
                list: row.list,
                deleted: row.deleted,
                going: row.going,
                handing_over: row.handing_over,
            };
            (row.name, holder)
        })
        .collect())
}

/// The same in words, by name.
pub(crate) async fn who_has(
    tx: &mut ScopedTx,
    place: Place,
    names: &[String],
) -> Result<HashMap<String, String>, sqlx::Error> {
    let holders = holders(tx, place, names, None).await?;
    Ok(holders
        .into_iter()
        .map(|(name, holder)| (name, holder.text()))
        .collect())
}

/// Who has the one address that a mailbox wants back.
pub(crate) async fn holder_of(
    tx: &mut ScopedTx,
    place: Place,
    name: &str,
    own: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    let holders = holders(tx, place, &[name.to_owned()], Some(own)).await?;
    Ok(holders.first().map(|(_, holder)| holder.text()))
}

fn in_words(holders: &[(String, Holder)]) -> String {
    let texts = holders.iter().take(EXPLAINED);
    let mut words: Vec<String> = texts.map(|(_, holder)| holder.text()).collect();
    match holders.len().saturating_sub(EXPLAINED) {
        0 => {}
        1 => words.push("One more is taken as well.".to_owned()),
        more => words.push(format!("{more} more are taken as well.")),
    }
    words.join(" ")
}

/// The answer to whoever wants `names` and cannot have all of them. `field` is where the form has
/// them. The transaction must not be committed.
pub(crate) async fn taken(
    tx: &mut ScopedTx,
    place: Place,
    field: &'static str,
    names: &[String],
    own: Option<Uuid>,
) -> Result<MailboxError, sqlx::Error> {
    let holders = holders(tx, place, names, own).await?;
    let message = if holders.is_empty() {
        // It went at this moment.
        "This address is already in use.".to_owned()
    } else {
        in_words(&holders)
    };
    Ok(MailboxError::Taken { field, message })
}

/// The same for a new mailbox: about its address, or else about its aliases.
pub(crate) async fn taken_for(
    tx: &mut ScopedTx,
    place: Place,
    spec: &Spec,
    own: Option<Uuid>,
) -> Result<MailboxError, sqlx::Error> {
    let address = std::slice::from_ref(&spec.address.local_part);
    if spec.aliases.is_empty() || !holders(tx, place, address, own).await?.is_empty() {
        return taken(tx, place, "address", address, own).await;
    }
    taken(tx, place, "aliases", &spec.aliases, own).await
}

/// Fills in who has the address of a mailbox now, and from whom a shared one got it. The
/// mailboxes come from the scope.
pub(crate) async fn add_holders(
    tx: &mut ScopedTx,
    mailboxes: &mut [Mailbox],
) -> Result<(), MailboxError> {
    let ids = |of: fn(&Mailbox) -> bool| -> Vec<Uuid> {
        let chosen = mailboxes.iter().filter(|mailbox| of(mailbox));
        chosen.map(|mailbox| mailbox.id).collect()
    };
    let without = ids(|mailbox| mailbox.address_released);
    let shared = ids(|mailbox| mailbox.kind == MailboxKind::Shared);
    let mut holders = HashMap::new();
    if !without.is_empty() {
        let rows = sqlx::query!(
            r#"SELECT m.id, h.id AS "holder?", h.local_part || '@' || d.name AS address,
                      h.display_name AS "display_name?", h.kind AS "kind?"
               FROM mail.mailboxes m
               JOIN mail.domains d ON d.id = m.domain_id
               LEFT JOIN mail.addresses a ON a.domain_id = m.domain_id
                   AND a.customer_id = m.customer_id AND a.local_part = m.local_part
               LEFT JOIN mail.mailboxes h ON h.id = a.mailbox_id
               LEFT JOIN mail.mail_forwarders f ON f.id = a.forwarder_id
               WHERE m.id = ANY ($1) AND f.automatic IS NOT TRUE
                 AND (a.local_part IS NOT NULL OR EXISTS (
                     SELECT 1 FROM mail.resting_names r
                     WHERE r.domain_id = m.domain_id AND r.local_part = m.local_part))"#,
            &without
        )
        .fetch_all(tx.conn())
        .await?;
        for row in rows {
            let holder = match (row.holder, row.address, row.kind) {
                (Some(mailbox), Some(address), Some(kind)) => Some(AddressHolder {
                    mailbox,
                    address,
                    display_name: row.display_name,
                    kind: MailboxKind::parse(&kind)?,
                }),
                _ => None,
            };
            holders.insert(row.id, holder);
        }
    }
    let mut people = HashMap::new();
    if !shared.is_empty() {
        let rows = sqlx::query!(
            r#"SELECT h.shared_id, h.requested_at, p.id, p.local_part || '@' || d.name AS "address!",
                      p.display_name
               FROM mail.handovers h
               JOIN mail.mailboxes p ON p.id = h.mailbox_id
               JOIN mail.domains d ON d.id = p.domain_id
               WHERE h.shared_id = ANY ($1) AND h.undone_at IS NULL
                 -- Otherwise it has to be restored first.
                 AND p.purge_at IS NULL AND p.status NOT IN ('purging', 'deleted')"#,
            &shared
        )
        .fetch_all(tx.conn())
        .await?;
        for row in rows {
            let person = CameFrom {
                mailbox: row.id,
                address: row.address,
                display_name: row.display_name,
                at: row.requested_at,
            };
            people.insert(row.shared_id, person);
        }
    }
    for mailbox in mailboxes {
        if let Some(holder) = holders.remove(&mailbox.id) {
            mailbox.address_taken = true;
            mailbox.address_with = holder;
        }
        mailbox.came_from = people.remove(&mailbox.id);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_are_not_all_explained() {
        let way = |name: &str| {
            let holder = Holder {
                address: format!("{name}@example.com"),
                alias: false,
                mailbox: None,
                display_name: None,
                shared: false,
                list: false,
                deleted: false,
                going: false,
                handing_over: false,
            };
            (name.to_owned(), holder)
        };
        let of = |names: &[&str]| in_words(&names.iter().map(|n| way(n)).collect::<Vec<_>>());
        assert_eq!(of(&["a"]), "a@example.com is a forwarding address.");
        assert!(of(&["a", "b", "c", "d"]).ends_with("address. One more is taken as well."));
        assert!(of(&["a", "b", "c", "d", "e"]).ends_with(" 2 more are taken as well."));
    }
}
