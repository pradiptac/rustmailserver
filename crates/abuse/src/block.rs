//! Stopping a mailbox from sending, and allowing it again.
//!
//! The database only says what has to be true. The provisioning worker takes the right to
//! send away on the mail server, ends app passwords and cancels the waiting mail.

use resellermail_audit::{Action, Event};
use resellermail_config::Portals;
use resellermail_core::{Client, CustomerId, UserId};
use resellermail_crypto::Sealer;
use resellermail_rbac::{Identity, Tenant};
use serde_json::json;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{AbuseError, emails, judge::Signs};

/// Everybody on the side of the reseller who has the permission can end the block.
pub(crate) const RESELLER_SIDE: i16 = 60;
/// Only the platform can.
pub(crate) const PLATFORM: i16 = 90;
/// Within 30 days, this one included.
const LAST_BLOCK_OF_A_RESELLER: i64 = 2;

/// How to tell people about a block.
#[derive(Clone, Copy)]
pub(crate) struct Outbox<'a> {
    pub sealer: &'a Sealer,
    pub portals: &'a Portals,
}

/// A person who does it. `None` where this is asked for: the platform by itself.
#[derive(Clone, Copy)]
pub(crate) struct Actor<'a> {
    pub identity: &'a Identity,
    pub client: &'a Client,
}

pub(crate) struct Target {
    pub id: Uuid,
    pub customer: Uuid,
    /// None: a customer of the platform itself.
    pub reseller: Option<Uuid>,
    pub address: String,
    /// It has no password: whoever got in did so as one of its members.
    pub shared: bool,
    pub blocked_at: Option<OffsetDateTime>,
    pub rank: Option<i16>,
    pub password_changed: bool,
    /// The worker has not cancelled the waiting mail yet.
    pub cancelling: bool,
}

/// Finds and locks a mailbox within the scope of the transaction.
pub(crate) async fn lock(conn: &mut PgConnection, id: Uuid) -> Result<Target, AbuseError> {
    sqlx::query_as!(
        Target,
        r#"SELECT m.id, m.customer_id AS customer, c.reseller_id AS reseller,
               m.local_part || '@' || d.name AS "address!", m.kind = 'shared' AS "shared!",
               m.sending_blocked_at AS blocked_at,
               m.sending_block_rank AS rank,
               coalesce(m.password_changed_at > m.sending_blocked_at, false) AS "password_changed!",
               m.cancel_mail_requested_at IS NOT NULL AS "cancelling!"
           FROM mail.mailboxes m
           JOIN mail.domains d ON d.id = m.domain_id
           JOIN customer.customers c ON c.id = m.customer_id
           WHERE m.id = $1 AND m.status <> 'deleted' FOR UPDATE OF m"#,
        id
    )
    .fetch_optional(conn)
    .await?
    .ok_or(AbuseError::NotFound)
}

/// A mailbox that was destroyed and created again is still blocked. Its case follows it.
pub(crate) async fn follow_recreated(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE abuse.cases k SET mailbox_id = new.id
         FROM mail.mailboxes old JOIN mail.domains od ON od.id = old.domain_id,
              mail.mailboxes new JOIN mail.domains nd ON nd.id = new.domain_id
         WHERE k.state = 'blocked' AND old.id = k.mailbox_id AND old.status = 'deleted'
           AND new.customer_id = old.customer_id AND new.local_part = old.local_part
           AND nd.name = od.name AND new.status <> 'deleted'
           -- Otherwise the address went to somebody else.
           AND old.address_free_at IS NULL
           AND new.sending_blocked_at IS NOT NULL
           AND NOT EXISTS (SELECT 1 FROM abuse.cases other
                           WHERE other.mailbox_id = new.id AND other.kind = 'sending'
                             AND other.state <> 'closed')"
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub(crate) struct Entry<'a> {
    pub case: Uuid,
    pub customer: Uuid,
    pub kind: &'static str,
    pub actor: Option<UserId>,
    pub text: Option<&'a str>,
    pub signs: Option<&'a serde_json::Value>,
}

/// Adds to the history of a case.
pub(crate) async fn note(conn: &mut PgConnection, entry: Entry<'_>) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO abuse.case_events (id, case_id, customer_id, kind, actor_id, text, signs)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
        Uuid::now_v7(),
        entry.case,
        entry.customer,
        entry.kind,
        entry.actor.map(UserId::as_uuid),
        entry.text,
        entry.signs
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub(crate) async fn audit(
    conn: &mut PgConnection,
    action: Action,
    actor: Option<Actor<'_>>,
    resource: (&'static str, Uuid),
    customer: Uuid,
    detail: serde_json::Value,
) -> Result<(), sqlx::Error> {
    let event = Event {
        action,
        actor: actor.map(|actor| actor.identity.user_id),
        resource,
        tenant: Tenant::Customer(CustomerId::from_uuid(customer)),
        client: actor.map(|actor| actor.client),
        detail,
    };
    resellermail_audit::record(conn, event).await
}

pub(crate) struct Block<'a> {
    pub actor: Option<Actor<'a>>,
    pub reason: Option<&'a str>,
    pub signs: Signs,
    pub platform_only: bool,
}

struct Case {
    id: Uuid,
    platform_only: bool,
}

/// The case is new, or the one that is already open.
async fn open(
    conn: &mut PgConnection,
    mailbox: Uuid,
    customer: Uuid,
    signs: &serde_json::Value,
    platform_only: bool,
) -> Result<Case, sqlx::Error> {
    sqlx::query_as!(
        Case,
        "INSERT INTO abuse.cases AS k (id, customer_id, mailbox_id, kind, severity, state, signs,
             platform_only)
         VALUES ($1, $2, $3, 'sending', 'high', 'blocked', $4, $5)
         ON CONFLICT (mailbox_id, kind) WHERE state <> 'closed' DO UPDATE
             SET severity = 'high', state = 'blocked', updated_at = now(),
                 signs = k.signs || excluded.signs,
                 platform_only = k.platform_only OR excluded.platform_only
         RETURNING id, platform_only",
        Uuid::now_v7(),
        customer,
        mailbox,
        signs,
        platform_only
    )
    .fetch_one(conn)
    .await
}

async fn stop(conn: &mut PgConnection, mailbox: Uuid, rank: i16) -> Result<(), sqlx::Error> {
    // Ending app passwords also ends the sessions that were opened with them.
    sqlx::query!(
        "UPDATE mail.mailboxes
         SET sending_blocked_at = now(), sending_block_rank = $2, revoke_requested_at = now(),
             cancel_mail_requested_at = now(), revision = revision + 1, urgent = true,
             next_run_at = now()
         WHERE id = $1",
        mailbox,
        rank
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// The mail server has the block, but the platform has lost everything about it with a
/// restore. Only the platform can end it. Nobody is told by email: they were, back then.
pub async fn block_again(
    conn: &mut PgConnection,
    mailbox: Uuid,
    customer: Uuid,
    address: &str,
) -> Result<(), sqlx::Error> {
    let case = open(conn, mailbox, customer, &json!({}), true).await?;
    stop(conn, mailbox, PLATFORM).await?;
    let entry = Entry {
        case: case.id,
        customer,
        kind: "blocked",
        actor: None,
        text: Some(
            "Found after a restore of the platform: this mailbox could no longer send. When and \
             why it was stopped is not known any more.",
        ),
        signs: None,
    };
    note(conn, entry).await?;
    let detail = json!({"address": address, "automatic": true, "platform_only": true});
    let resource = ("mailbox", mailbox);
    let action = Action::MailboxSendingBlocked;
    audit(conn, action, None, resource, customer, detail).await
}

/// Stops the mailbox from sending and tells its administrators. The case is new, or the
/// one that is already open.
pub(crate) async fn block(
    conn: &mut PgConnection,
    outbox: Outbox<'_>,
    mailbox: &Target,
    request: Block<'_>,
) -> Result<Uuid, AbuseError> {
    // The one before counts as well if the mailbox was created again. What counts is the
    // mailbox: its address can have been that of somebody else.
    let before = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM abuse.case_events e
           JOIN abuse.cases k ON k.id = e.case_id
           JOIN mail.mailboxes m ON m.id = k.mailbox_id
           JOIN mail.domains d ON d.id = m.domain_id
           WHERE e.kind = 'blocked' AND e.at > now() - interval '30 days'
             AND k.customer_id = $1 AND (m.id = $3 OR m.status = 'deleted'
                 AND m.address_free_at IS NULL AND m.local_part || '@' || d.name = $2)"#,
        mailbox.customer,
        mailbox.address,
        mailbox.id
    )
    .fetch_one(&mut *conn)
    .await?;
    let signs = json!(request.signs);
    // Nobody below can end what the platform did itself, unless it hands the case back.
    let by_platform = request
        .actor
        .is_some_and(|actor| actor.identity.authority() >= PLATFORM);
    let platform_only = request.platform_only || by_platform || before >= LAST_BLOCK_OF_A_RESELLER;
    let case = open(conn, mailbox.id, mailbox.customer, &signs, platform_only).await?;
    let rank = match request.actor {
        _ if case.platform_only => PLATFORM,
        Some(actor) => actor.identity.authority(),
        None => RESELLER_SIDE,
    };
    stop(conn, mailbox.id, rank).await?;
    let actor = request.actor.map(|actor| actor.identity.user_id);
    let entry = Entry {
        case: case.id,
        customer: mailbox.customer,
        kind: "blocked",
        actor,
        text: request.reason,
        signs: Some(&signs),
    };
    note(conn, entry).await?;
    let detail = json!({
        "address": mailbox.address,
        "automatic": request.actor.is_none(),
        "platform_only": case.platform_only,
    });
    let resource = ("mailbox", mailbox.id);
    let action = Action::MailboxSendingBlocked;
    audit(
        conn,
        action,
        request.actor,
        resource,
        mailbox.customer,
        detail,
    )
    .await?;
    emails::blocked(conn, outbox, mailbox, rank).await?;
    Ok(case.id)
}

/// Allows sending again and closes the case.
pub(crate) async fn lift(
    conn: &mut PgConnection,
    actor: Actor<'_>,
    mailbox: Uuid,
    reason: Option<&str>,
) -> Result<(), AbuseError> {
    let mailbox = lock(conn, mailbox).await?;
    if mailbox.blocked_at.is_none() {
        return Err(AbuseError::Conflict("This mailbox may send."));
    }
    if mailbox
        .rank
        .is_some_and(|rank| rank > actor.identity.authority())
    {
        return Err(AbuseError::Forbidden(
            "Only someone above you can allow this mailbox to send again. Ask them to do it.",
        ));
    }
    if !mailbox.shared && !mailbox.password_changed {
        return Err(AbuseError::Conflict(
            "Somebody else may know the password. Set a new one for this mailbox first.",
        ));
    }
    // Otherwise the mail that waits could still leave.
    if mailbox.cancelling {
        return Err(AbuseError::Conflict(
            "The waiting mail of this mailbox is still being removed. Try again in a few minutes.",
        ));
    }
    sqlx::query!(
        "UPDATE mail.mailboxes
         SET sending_blocked_at = NULL, sending_block_rank = NULL, revision = revision + 1,
             next_run_at = now()
         WHERE id = $1",
        mailbox.id
    )
    .execute(&mut *conn)
    .await?;
    // First, because a case that did not follow yet is not found otherwise.
    follow_recreated(conn).await?;
    let case = sqlx::query_scalar!(
        "UPDATE abuse.cases SET state = 'closed', closed_at = now(), updated_at = now()
         WHERE mailbox_id = $1 AND kind = 'sending' AND state <> 'closed' RETURNING id",
        mailbox.id
    )
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(case) = case {
        let entry = Entry {
            case,
            customer: mailbox.customer,
            kind: "unblocked",
            actor: Some(actor.identity.user_id),
            text: reason,
            signs: None,
        };
        note(conn, entry).await?;
    }
    settle(conn, mailbox.id).await?;
    let detail = json!({"address": mailbox.address});
    let resource = ("mailbox", mailbox.id);
    let action = Action::MailboxSendingAllowed;
    audit(
        conn,
        action,
        Some(actor),
        resource,
        mailbox.customer,
        detail,
    )
    .await?;
    Ok(())
}

/// Somebody has judged what the mailbox did until now, so it does not count again.
pub(crate) async fn settle(conn: &mut PgConnection, mailbox: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE abuse.sending_counts
         SET judged_recipients = recipients, judged_outside = outside, judged_refused = refused,
             judged_unknown = unknown, judged_limited = limited
         WHERE mailbox_id = $1 AND hour > now() - interval '2 days'",
        mailbox
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// A customer as a whole.
pub(crate) struct Whole {
    pub id: Uuid,
    pub reseller: Option<Uuid>,
    pub blocked_at: Option<OffsetDateTime>,
}

/// Finds and locks a customer.
pub(crate) async fn lock_whole(
    conn: &mut PgConnection,
    customer: Uuid,
) -> Result<Whole, AbuseError> {
    sqlx::query_as!(
        Whole,
        "SELECT id, reseller_id AS reseller, sending_blocked_at AS blocked_at
         FROM customer.customers WHERE id = $1 FOR NO KEY UPDATE",
        customer
    )
    .fetch_optional(conn)
    .await?
    .ok_or(AbuseError::NotFound)
}

/// Stops everything that leaves a customer, and tells its administrators. Waiting mail of
/// mailboxes that do not look stolen still leaves.
pub(crate) async fn block_whole(
    conn: &mut PgConnection,
    outbox: Outbox<'_>,
    customer: &Whole,
    actor: Option<Actor<'_>>,
    reason: Option<&str>,
    signs: &Signs,
) -> Result<Uuid, AbuseError> {
    let signs = json!(signs);
    sqlx::query!(
        "UPDATE customer.customers SET sending_blocked_at = now(), updated_at = now()
         WHERE id = $1",
        customer.id
    )
    .execute(&mut *conn)
    .await?;
    let case = sqlx::query_scalar!(
        "INSERT INTO abuse.cases AS k (id, customer_id, kind, severity, state, signs, platform_only)
         VALUES ($1, $2, 'sending', 'high', 'blocked', $3, true)
         ON CONFLICT (customer_id, kind) WHERE state <> 'closed' AND mailbox_id IS NULL DO UPDATE
             SET severity = 'high', state = 'blocked', updated_at = now(), platform_only = true,
                 signs = k.signs || excluded.signs
         RETURNING id",
        Uuid::now_v7(),
        customer.id,
        signs
    )
    .fetch_one(&mut *conn)
    .await?;
    let entry = Entry {
        case,
        customer: customer.id,
        kind: "blocked",
        actor: actor.map(|actor| actor.identity.user_id),
        text: reason,
        signs: Some(&signs),
    };
    note(conn, entry).await?;
    let detail = json!({"automatic": actor.is_none()});
    let resource = ("customer", customer.id);
    let action = Action::CustomerSendingBlocked;
    audit(conn, action, actor, resource, customer.id, detail).await?;
    emails::all_blocked(conn, outbox, customer).await?;
    Ok(case)
}

/// Lets a customer send again and closes the case. Mailboxes with a block of their own
/// stay blocked.
pub(crate) async fn lift_whole(
    conn: &mut PgConnection,
    actor: Actor<'_>,
    customer: Uuid,
    reason: Option<&str>,
) -> Result<(), AbuseError> {
    let customer = lock_whole(conn, customer).await?;
    if customer.blocked_at.is_none() {
        return Err(AbuseError::Conflict("This customer may send."));
    }
    sqlx::query!(
        "UPDATE customer.customers SET sending_blocked_at = NULL, updated_at = now()
         WHERE id = $1",
        customer.id
    )
    .execute(&mut *conn)
    .await?;
    let case = sqlx::query_scalar!(
        "UPDATE abuse.cases SET state = 'closed', closed_at = now(), updated_at = now()
         WHERE customer_id = $1 AND mailbox_id IS NULL AND kind = 'sending' AND state <> 'closed'
         RETURNING id",
        customer.id
    )
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(case) = case {
        let entry = Entry {
            case,
            customer: customer.id,
            kind: "unblocked",
            actor: Some(actor.identity.user_id),
            text: reason,
            signs: None,
        };
        note(conn, entry).await?;
    }
    let resource = ("customer", customer.id);
    let action = Action::CustomerSendingAllowed;
    audit(conn, action, Some(actor), resource, customer.id, json!({})).await?;
    Ok(())
}
