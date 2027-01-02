//! Another address for a mailbox, and an address that is given away.
//!
//! The mail server knows a mailbox by its permanent mark, so its address can change. Whoever gets
//! an address next must never get anything of the mailbox before: neither its mail, nor its
//! sign-in, nor mail that still waits. So an address stays taken until the mail server has
//! confirmed that nothing there has it any more ([`crate::Worker`]).

use resellermail_audit::Action;
use resellermail_core::{Client, MailboxId, Refusal, RefusalKind};
use resellermail_rbac::{Identity, Permission, ScopedTx, SystemTx};
use resellermail_tenants::{SuspensionReason, refuse_while_moving};
use serde_json::json;
use uuid::Uuid;

use crate::{
    Mailbox, MailboxError, Mailboxes,
    address::{Address, Owner, Place, lock_customer, reserve},
    holder::{holder_of, taken},
    invalid,
    limits::Limits,
    manage::{find, has_alias, not_deleted, target, touch},
};

/// New addresses of a mailbox in 30 days. Each one stays its own, so somebody could collect them.
const RENAMES: i64 = 3;

/// What happens to mail from other servers that waits for the address, for example because the
/// mailbox was full. Whoever has the address at the next attempt gets it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WaitingMail {
    /// It goes back to its senders before anybody can have the address. Mail that the mailbox has
    /// sent and that still waits is cancelled, because an error about it would come back to the
    /// address.
    RunsOut,
    /// Whoever takes over the work of this mailbox gets it, and errors about its sent mail.
    GoesToNewHolder,
}

/// Gives the address of the mailbox and all its aliases away, in the transaction of the caller.
/// He has locked the customer, the domain ([`lock_domain`]) and then the mailbox, and has asked
/// [`Mailboxes::refuse_before_move`].
///
/// The mail server closes the mailbox: no sign-in, no sending, no receiving. Then the worker
/// removes the addresses from `mail.addresses` and sets `address_free_at` in one transaction.
pub(crate) async fn release_address(
    tx: &mut ScopedTx,
    mailbox: MailboxId,
    mail: WaitingMail,
) -> Result<(), MailboxError> {
    sqlx::query!(
        "UPDATE mail.mailboxes
         SET release_requested_at = now(), release_waits_for_mail = $2,
             cancel_mail_requested_at = CASE WHEN $2 THEN now()
                                             ELSE cancel_mail_requested_at END
         WHERE id = $1 AND release_requested_at IS NULL",
        mailbox.as_uuid(),
        mail == WaitingMail::RunsOut
    )
    .execute(tx.conn())
    .await?;
    touch(tx, mailbox, true).await?;
    Ok(())
}

/// Whoever gets the address could ask for a new password of the portal, or gets the invitation to
/// it. People of other tenants count as well, so this needs a connection that sees them. The
/// portals have domains in another alphabet as they were typed, and we have them as "xn--...".
/// The same name before the @ is enough then.
pub(crate) async fn refuse_portal_address(
    tx: &mut SystemTx,
    mailbox: Uuid,
) -> Result<(), MailboxError> {
    let names = sqlx::query_scalar!(
        "SELECT DISTINCT local_part FROM mail.addresses WHERE mailbox_id = $1",
        mailbox
    )
    .fetch_all(tx.conn())
    .await?;
    refuse_portal_names(tx, mailbox, &names).await
}

/// The same for names that this mailbox had until this transaction, also in second domains.
pub(crate) async fn refuse_portal_names(
    tx: &mut SystemTx,
    mailbox: Uuid,
    names: &[String],
) -> Result<(), MailboxError> {
    let signs_in = sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT 1 FROM mail.mailboxes m
               JOIN mail.domains d
                   ON m.domain_id IN (d.id, d.main_domain_id) AND d.status <> 'deleted'
               JOIN identity.users u
                   ON split_part(split_part(u.email, '@', 1), '+', 1) = ANY ($2)
                   AND (split_part(u.email, '@', 2) = d.name
                        OR d.name LIKE '%xn--%'
                           AND octet_length(split_part(u.email, '@', 2))
                               <> char_length(split_part(u.email, '@', 2)))
               WHERE m.id = $1 AND u.status <> 'blocked') AS "signs_in!""#,
        mailbox,
        names
    )
    .fetch_one(tx.conn())
    .await?;
    if signs_in {
        return Err(MailboxError::Conflict(
            "Somebody signs in to a portal with this address or one of its aliases. Whoever gets \
             the address could take over that sign-in. Block that person in the portal first, or \
             let them change their sign-in address.",
        ));
    }
    Ok(())
}

/// Notes who had these aliases, for what is reported late. One that was once the address of this
/// mailbox, or of the person who handed it over, rests before others can have it
/// (`mail.resting_names`). Every other one is free at once: it goes from one colleague to another,
/// and the mail that waits for it goes with it.
///
/// They are gone from `mail.addresses`, and the mailbox has its new revision.
pub(crate) async fn aliases_go(
    tx: &mut ScopedTx,
    mailbox: Uuid,
    names: &[String],
) -> Result<(), MailboxError> {
    sqlx::query!(
        "WITH had AS (
             INSERT INTO mail.former_names
                 (mailbox_id, domain_id, customer_id, local_part, alias, reason)
             SELECT m.id, m.domain_id, m.customer_id, name, true, 'released'
             FROM mail.mailboxes m, unnest($2::text[]) name WHERE m.id = $1)
         INSERT INTO mail.resting_names
             (domain_id, local_part, mailbox_id, customer_id, revision)
         SELECT m.domain_id, name, m.id, m.customer_id, m.revision
         FROM mail.mailboxes m, unnest($2::text[]) name
         WHERE m.id = $1 AND EXISTS (
             SELECT 1 FROM mail.former_names n
             WHERE n.domain_id = m.domain_id AND n.local_part = name AND NOT n.alias
               AND (n.mailbox_id = m.id OR n.mailbox_id IN (
                   SELECT h.mailbox_id FROM mail.handovers h WHERE h.shared_id = m.id)))",
        mailbox,
        names
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// Gives the mailbox its old address back, or `address` if somebody else has that by now, and
/// those of its aliases that are free. The locks are those of [`release_address`].
///
/// `mailbox` is as it was read with these locks.
pub(crate) async fn take_address_back(
    tx: &mut ScopedTx,
    mailbox: &Mailbox,
    address: Option<&str>,
) -> Result<(), MailboxError> {
    if !mailbox.address_released {
        // It is still reserved.
        if address.is_some() {
            return Err(invalid(
                "address",
                "This mailbox still has its address. Restore it first, and then change the address.",
            ));
        }
        return end_release(tx, mailbox.id, None).await;
    }
    let domain = mailbox
        .address
        .rsplit_once('@')
        .map_or("", |(_, name)| name);
    let wanted = match address {
        Some(address) => in_domain(address, domain)?,
        // After a restore the platform can have found it on the mail server without knowing what
        // it was called. Then it has only its closed name.
        None => Address::parse(&mailbox.address).map_err(|_| MailboxError::AddressTaken(None))?,
    };
    let place = Place {
        customer: mailbox.customer,
        domain: mailbox.domain,
    };
    let name = std::slice::from_ref(&wanted.local_part);
    if !reserve(tx, place, Owner::Mailbox(mailbox.id), name).await? {
        let holder = holder_of(tx, place, &wanted.local_part, mailbox.id).await?;
        return Err(MailboxError::AddressTaken(holder));
    }
    let aliases = sqlx::query_scalar!(
        "SELECT n.local_part FROM mail.former_names n
         WHERE n.mailbox_id = $1 AND n.alias AND n.returns AND n.local_part <> $2
           AND NOT EXISTS (SELECT 1 FROM mail.addresses a
                           WHERE a.domain_id = n.domain_id AND a.local_part = n.local_part)
         ORDER BY 1",
        mailbox.id,
        wanted.local_part
    )
    .fetch_all(tx.conn())
    .await?;
    // Whoever takes one of them at this moment waits for the lock on the customer.
    if !reserve(tx, place, Owner::Alias(mailbox.id), &aliases).await? {
        return Err(taken(tx, place, "aliases", &aliases, Some(mailbox.id)).await?);
    }
    end_release(tx, mailbox.id, Some(&wanted.local_part)).await
}

async fn end_release(
    tx: &mut ScopedTx,
    mailbox: Uuid,
    local_part: Option<&str>,
) -> Result<(), MailboxError> {
    sqlx::query!(
        "UPDATE mail.mailboxes
         SET local_part = coalesce($2, local_part), release_requested_at = NULL,
             address_free_at = NULL, release_waits_for_mail = false,
             cancel_mail_requested_at = nullif(cancel_mail_requested_at, release_requested_at)
         WHERE id = $1",
        mailbox,
        local_part
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// Comes after the customer and before the mailbox. Nobody plans a move meanwhile.
pub(crate) async fn lock_domain(tx: &mut ScopedTx, domain: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "SELECT id FROM mail.domains WHERE id = $1 FOR SHARE",
        domain
    )
    .fetch_optional(tx.conn())
    .await?;
    Ok(())
}

/// Another address in the same domain.
pub(crate) fn in_domain(address: &str, domain: &str) -> Result<Address, MailboxError> {
    let wanted = Address::parse(address)?;
    if wanted.domain != domain {
        return Err(invalid(
            "address",
            "The new address must be in the same domain as the mailbox.",
        ));
    }
    Ok(wanted)
}

/// Whoever gave the address away would get rid of a block for abuse.
pub(crate) fn not_blocked_for_abuse(mailbox: &Mailbox) -> Result<(), MailboxError> {
    if mailbox.sending_block.is_some()
        || mailbox.customer_sending_blocked_at.is_some()
        || mailbox.suspension_reason == Some(SuspensionReason::Abuse)
    {
        return Err(MailboxError::Conflict(
            "This mailbox is blocked for abuse. Its address cannot be given away before the block \
             ends.",
        ));
    }
    Ok(())
}

impl Mailboxes {
    /// A mailbox is found by its address on the way to another mail server. So nothing changes
    /// that from the moment when a move is planned until the domain is open again. Needs
    /// [`lock_domain`].
    pub(crate) async fn refuse_before_move(
        &self,
        tx: &mut ScopedTx,
        domain: Uuid,
    ) -> Result<(), MailboxError> {
        refuse_while_moving(tx.conn(), domain).await?;
        // Customers do not see moves.
        let mut system = self.auth.db().begin_system().await?;
        let planned = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM infrastructure.mail_moves
                              WHERE domain_id = $1 AND ended_at IS NULL AND opened_at IS NULL)
               AS "planned!""#,
            domain
        )
        .fetch_one(system.conn())
        .await?;
        system.commit().await?;
        if planned {
            return Err(MailboxError::Conflict(
                "This domain is about to be moved to another server. Addresses can change again \
                 after that.",
            ));
        }
        Ok(())
    }

    /// Gives a mailbox another address in its domain. The old one stays as an alias, so mail and
    /// sign-ins with it go on.
    pub async fn rename(
        &self,
        actor: &Identity,
        id: MailboxId,
        address: &str,
        client: &Client,
    ) -> Result<Mailbox, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let found = find(&mut tx, id.as_uuid()).await?;
        lock_customer(&mut tx, found.customer).await?;
        lock_domain(&mut tx, found.domain).await?;
        let (before, _) = target(&mut tx, id).await?;
        not_deleted(&before)?;
        let own = Address::parse(&before.address)?;
        let wanted = in_domain(address, &own.domain)?;
        if wanted == own {
            return Ok(before);
        }
        self.refuse_before_move(&mut tx, before.domain).await?;
        let state = sqlx::query!(
            r#"SELECT engine_id IS NOT NULL AS "on_server!",
                      (SELECT count(*) FROM mail.former_names n
                       WHERE n.mailbox_id = m.id AND n.reason = 'renamed'
                         AND n.until > now() - interval '30 days') AS "renamed!"
               FROM mail.mailboxes m WHERE m.id = $1"#,
            id.as_uuid()
        )
        .fetch_one(tx.conn())
        .await?;
        if !state.on_server {
            // An account whose creation was cut off is found by its address.
            return Err(MailboxError::Conflict(
                "This mailbox is still being created. Try again in a moment.",
            ));
        }
        if state.renamed >= RENAMES {
            return Err(MailboxError::Conflict(
                "This mailbox has had 3 new addresses in the last 30 days. Try again later.",
            ));
        }
        let place = Place {
            customer: before.customer,
            domain: before.domain,
        };
        if has_alias(&before, &wanted.local_part) {
            sqlx::query!(
                "UPDATE mail.addresses SET alias = false
                 WHERE domain_id = $1 AND local_part = $2 AND mailbox_id = $3",
                before.domain,
                wanted.local_part,
                id.as_uuid()
            )
            .execute(tx.conn())
            .await?;
        } else {
            let limits = Limits::of(&mut tx, before.customer).await?;
            // The old address always has room, also in a plan without aliases.
            if !before.aliases.is_empty() && limits.aliases(before.aliases.len() + 1).is_err() {
                return Err(Refusal::new(
                    RefusalKind::LimitReached,
                    "The old address stays as an alias, and the subscription does not allow one \
                     more. Remove an alias first; a larger plan allows more.",
                )
                .field("aliases", format!("Aliases now: {}.", before.aliases.len()))
                .into());
            }
            let name = std::slice::from_ref(&wanted.local_part);
            if !reserve(&mut tx, place, Owner::Mailbox(id.as_uuid()), name).await? {
                return Err(taken(&mut tx, place, "address", name, Some(id.as_uuid())).await?);
            }
        }
        sqlx::query!(
            "UPDATE mail.addresses SET alias = true
             WHERE domain_id = $1 AND local_part = $2 AND mailbox_id = $3",
            before.domain,
            own.local_part,
            id.as_uuid()
        )
        .execute(tx.conn())
        .await?;
        sqlx::query!(
            "INSERT INTO mail.former_names (mailbox_id, domain_id, customer_id, local_part, reason)
             VALUES ($1, $2, $3, $4, 'renamed')",
            id.as_uuid(),
            before.domain,
            before.customer,
            own.local_part
        )
        .execute(tx.conn())
        .await?;
        sqlx::query!(
            "UPDATE mail.mailboxes SET local_part = $2 WHERE id = $1",
            id.as_uuid(),
            wanted.local_part
        )
        .execute(tx.conn())
        .await?;
        touch(&mut tx, id, false).await?;
        let detail = json!({
            "from": {"address": before.address},
            "to": {"address": wanted.to_string()},
        });
        self.finish(tx, actor, &before, client, Action::MailboxRenamed, detail)
            .await
    }
}
