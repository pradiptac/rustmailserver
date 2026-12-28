//! Which account of a mail server is which mailbox of the platform.
//!
//! An address can have had several mailboxes, and a mailbox several addresses. Whoever pairs
//! them by the address of today would give somebody the mail of somebody else. So this is
//! decided once, here, and afterwards everybody asks for `account.mailbox`.

use std::collections::BTreeSet;

use resellermail_mail_engine::{EngineAccount, closed_name};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    RecoveryError,
    after::{NoteKind, Step},
    mail::{Domain, add_alias, local_part, make_room},
};

/// Says of every account whose it is, as far as that is certain:
/// 1. its permanent mark. An account that has one is never anybody else's.
/// 2. for an account from before there were marks, its number together with a name that the
///    mailbox has or had
/// 3. its address, if a mailbox has that today. The caller compares the ages.
///
/// What stays without a mailbox is unknown. Returns the accounts for which it is certain, so
/// all but those of the third kind.
pub(crate) async fn pair(
    conn: &mut PgConnection,
    domain: Uuid,
    accounts: &mut [EngineAccount],
) -> Result<BTreeSet<String>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT m.id, m.local_part, m.engine_id, m.release_requested_at IS NOT NULL AS "released!",
               ARRAY(SELECT n.local_part FROM mail.former_names n
                     WHERE n.mailbox_id = m.id AND NOT n.alias) AS "former!"
           FROM mail.mailboxes m WHERE m.domain_id = $1 AND m.status <> 'deleted' ORDER BY m.id"#,
        domain
    )
    .fetch_all(conn)
    .await?;
    let mut taken: BTreeSet<Uuid> = accounts.iter().filter_map(|a| a.account.mailbox).collect();
    let mut certain: BTreeSet<String> = accounts
        .iter()
        .filter(|a| a.account.mailbox.is_some())
        .map(|a| a.account.id.clone())
        .collect();
    for by_number in [true, false] {
        for one in accounts.iter_mut().filter(|a| a.account.mailbox.is_none()) {
            let name = local_part(&one.account.address);
            let row = rows
                .iter()
                .filter(|row| !taken.contains(&row.id))
                .find(|row| {
                    let closed = name == closed_name(row.id);
                    let known = name == row.local_part || row.former.iter().any(|n| n == name);
                    if by_number {
                        closed || (known && row.engine_id.as_ref() == Some(&one.account.id))
                    } else {
                        name == row.local_part && !row.released
                    }
                });
            if let Some(row) = row {
                taken.insert(row.id);
                if by_number {
                    certain.insert(one.account.id.clone());
                }
                one.account.mailbox = Some(row.id);
            }
        }
    }
    Ok(certain)
}

/// Whether the account is this mailbox, or stands in its place: an older one of the same name
/// that belongs to nobody.
pub(crate) fn stands_for(account: &EngineAccount, mailbox: Uuid, name: Option<&str>) -> bool {
    match account.account.mailbox {
        Some(id) => id == mailbox,
        None => name == Some(local_part(&account.account.address)),
    }
}

/// The accounts as IDs of mailboxes, and as names for those that belong to nobody.
pub(crate) fn split<'a>(
    accounts: impl Iterator<Item = &'a EngineAccount>,
) -> (Vec<Uuid>, Vec<String>) {
    let (mut ids, mut names) = (Vec::new(), Vec::new());
    for one in accounts {
        match one.account.mailbox {
            Some(id) => ids.push(id),
            None => names.push(local_part(&one.account.address).to_owned()),
        }
    }
    (ids, names)
}

/// The platform went back further. The server has the last address of every mailbox, and says
/// which ones were given away. Comes before anything else is compared: an address can have a
/// new mailbox by now.
pub(crate) async fn take_over_names(
    step: &mut Step,
    domain: &Domain,
    node: &str,
    accounts: &[EngineAccount],
    // Those with a change that the server did not have, if they are not marked so any more.
    waiting: Option<&BTreeSet<Uuid>>,
) -> Result<(), RecoveryError> {
    let rows = sqlx::query!(
        r#"SELECT m.id, m.local_part, m.release_requested_at IS NOT NULL AS "released!",
               (m.applied_revision IS DISTINCT FROM m.revision OR m.unconfirmed) AS "pending!",
               ARRAY(SELECT n.local_part FROM mail.former_names n
                     WHERE n.mailbox_id = m.id AND NOT n.alias) AS "former!"
           FROM mail.mailboxes m WHERE m.domain_id = $1 AND m.status IN ('provisioning', 'active')
           ORDER BY m.id FOR UPDATE"#,
        domain.id
    )
    .fetch_all(step.conn())
    .await?;
    let mut changed = Vec::new();
    // Until its first settings the server has the name of the creation.
    for account in accounts.iter().filter(|a| a.owner_ref.is_none()) {
        let Some(row) = rows.iter().find(|r| Some(r.id) == account.account.mailbox) else {
            continue;
        };
        let name = local_part(&account.account.address);
        let closed = name == closed_name(row.id);
        let same = if row.released {
            closed
        } else {
            name == row.local_part
        };
        // Asked for on the platform, and the server did not have it at that time.
        let waits = waiting.map_or(row.pending, |all| all.contains(&row.id))
            && !closed
            && (row.released || row.former.iter().any(|former| former == name));
        if !same && !waits {
            changed.push((account, row, closed));
        }
    }
    // Whose new address belongs to something else here keeps what it had.
    loop {
        let ids: Vec<Uuid> = changed.iter().map(|(_, row, _)| row.id).collect();
        let names: Vec<String> = changed
            .iter()
            .filter(|(_, _, closed)| !closed)
            .map(|(account, _, _)| local_part(&account.account.address).to_owned())
            .collect();
        let taken = sqlx::query_scalar!(
            "SELECT local_part FROM mail.addresses
             WHERE domain_id = $1 AND local_part = ANY($2) AND NOT mirrored
               AND (mailbox_id IS NULL OR mailbox_id <> ALL($3))",
            domain.id,
            &names,
            &ids
        )
        .fetch_all(step.conn())
        .await?;
        if taken.is_empty() {
            break;
        }
        for (account, row, _) in &changed {
            let address = &account.account.address;
            if taken.iter().any(|name| name == local_part(address)) {
                step.note(
                    NoteKind::Decide,
                    format!(
                        "{address}: is the address of a mailbox on {node}, but something else has \
                         it on the platform. The mailbox gets its old address {}@{} back.",
                        row.local_part, domain.name
                    ),
                );
            }
        }
        changed.retain(|(account, _, closed)| {
            let name = local_part(&account.account.address);
            *closed || !taken.iter().any(|taken| taken == name)
        });
    }
    let ids: Vec<Uuid> = changed.iter().map(|(_, row, _)| row.id).collect();
    let released: Vec<Uuid> = changed
        .iter()
        .filter(|(_, _, closed)| *closed)
        .map(|(_, row, _)| row.id)
        .collect();
    sqlx::query!(
        "WITH gone AS (
             DELETE FROM mail.addresses WHERE mailbox_id = ANY($1)
             RETURNING mailbox_id, domain_id, customer_id, local_part, alias, mirrored)
         INSERT INTO mail.former_names
             (mailbox_id, domain_id, customer_id, local_part, alias, reason, returns)
         SELECT mailbox_id, domain_id, customer_id, local_part, alias, 'released', true FROM gone
         WHERE NOT mirrored AND mailbox_id = ANY($2)",
        &ids,
        &released
    )
    .execute(step.conn())
    .await?;
    for (account, row, closed) in changed {
        let old = format!("{}@{}", row.local_part, domain.name);
        let subject = ("mailbox", row.id);
        if closed {
            sqlx::query!(
                "UPDATE mail.mailboxes SET release_requested_at = now(), address_free_at = now(),
                     release_waits_for_mail = false,
                     purge_at = coalesce(purge_at, now() + interval '30 days')
                 WHERE id = $1",
                row.id
            )
            .execute(step.conn())
            .await?;
            let text = format!(
                "{old}: closed on {node}, and its address was given away after the platform's last \
                 backup. It stays closed, and is destroyed after 30 days unless somebody takes \
                 that back."
            );
            step.changed("address_given_away", subject, &old, text)
                .await?;
            continue;
        }
        let address = &account.account.address;
        let name = local_part(address);
        sqlx::query!(
            "INSERT INTO mail.former_names (mailbox_id, domain_id, customer_id, local_part, reason)
             SELECT id, domain_id, customer_id, local_part, 'renamed' FROM mail.mailboxes
             WHERE id = $1 AND local_part <> $2",
            row.id,
            name
        )
        .execute(step.conn())
        .await?;
        sqlx::query!(
            "UPDATE mail.mailboxes SET local_part = $2, release_requested_at = NULL,
                 address_free_at = NULL, release_waits_for_mail = false
             WHERE id = $1",
            row.id,
            name
        )
        .execute(step.conn())
        .await?;
        make_room(step, domain.id, name).await?;
        sqlx::query!(
            "INSERT INTO mail.addresses (domain_id, local_part, customer_id, mailbox_id)
             SELECT domain_id, local_part, customer_id, id FROM mail.mailboxes WHERE id = $1",
            row.id
        )
        .execute(step.conn())
        .await?;
        for alias in &account.settings.aliases {
            if !add_alias(step, row.id, alias).await? {
                step.check(format!(
                    "{address}: has the further name {alias} on {node}, but something else has it \
                     on the platform."
                ));
            }
        }
        if name != row.local_part {
            let text = format!(
                "{old}: has the new address {address} on {node} since the platform's last backup. \
                 Taken over."
            );
            step.changed("address_taken_over", subject, address, text)
                .await?;
        }
    }
    Ok(())
}
