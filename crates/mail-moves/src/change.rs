//! The three transactions that close a domain, open it on the other server, or
//! take a move back. Locks go from the customer down to the mailboxes, as
//! everywhere, and end with the move.

use resellermail_audit::{Action, Event};
use resellermail_config::Portals;
use resellermail_core::{Client, UserId};
use resellermail_crypto::Sealer;
use resellermail_notifications::QueueError;
use resellermail_rbac::Tenant;
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    KEEP_DAYS,
    emails::{Notice, tell},
};

/// Locks the domain of a move after its customer.
pub(crate) async fn lock(conn: &mut PgConnection, move_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "SELECT c.id FROM customer.customers c
         WHERE c.id = (SELECT d.customer_id FROM infrastructure.mail_moves m
                       JOIN mail.domains d ON d.id = m.domain_id WHERE m.id = $1)
         FOR NO KEY UPDATE",
        move_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    sqlx::query!(
        "SELECT d.id FROM mail.domains d
         WHERE d.id = (SELECT domain_id FROM infrastructure.mail_moves WHERE id = $1) FOR UPDATE",
        move_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    Ok(())
}

/// The customer publishes the permanent names. Otherwise its records would lead to
/// the old server after the move.
pub(crate) async fn names_in_use(
    conn: &mut PgConnection,
    domain: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT coalesce(mail.uses_permanent_name($1, zone), false) AS "ready!"
           FROM infrastructure.mail_zone"#,
        domain
    )
    .fetch_one(conn)
    .await
}

/// Lists and shared mailboxes cannot move yet: the copy would know neither who can open the
/// mailbox nor who gets the mail of the list. Asked when a move is planned, and once more before
/// the domain is closed, because they may be made in between.
pub(crate) async fn has_groups(conn: &mut PgConnection, domain: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM mail.mailboxes
                          WHERE domain_id = $1 AND kind = 'shared' AND status <> 'deleted')
               OR EXISTS (SELECT 1 FROM mail.mail_forwarders
                          WHERE domain_id = $1 AND kind = 'list' AND status <> 'deleted')
                  AS "found!""#,
        domain
    )
    .fetch_one(conn)
    .await
}

/// The provisioning workers have to visit everything in the domain.
async fn visit_all(conn: &mut PgConnection, domain: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE mail.mailboxes
         SET revision = revision + 1, urgent = true, next_run_at = now(), failures = 0,
             last_error = NULL
         WHERE domain_id = $1 AND status <> 'deleted'",
        domain
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE mail.mail_forwarders
         SET revision = revision + 1, next_run_at = now(), failures = 0, last_error = NULL
         WHERE domain_id = $1 AND status <> 'deleted'",
        domain
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Whether a provisioning worker works on something in the domain or, with
/// `waiting`, has to. Or old mail comes into it at this moment.
pub(crate) async fn busy(
    conn: &mut PgConnection,
    domain: Uuid,
    waiting: bool,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM mail.domains WHERE id = $1
                          AND (leased_until > now() OR ($2 AND server_work)))
               OR EXISTS (SELECT 1 FROM mail.mailboxes
                          WHERE domain_id = $1 AND status <> 'deleted'
                            AND (leased_until > now() OR ($2 AND (server_work OR status <> 'active'))))
               OR EXISTS (SELECT 1 FROM mail.mail_forwarders
                          WHERE domain_id = $1 AND status <> 'deleted'
                            AND (leased_until > now() OR ($2 AND server_work)))
               OR EXISTS (SELECT 1 FROM imports.mailboxes i JOIN mail.mailboxes m ON m.id = i.mailbox_id
                          WHERE m.domain_id = $1 AND i.leased_until > now()) AS "busy!""#,
        domain,
        waiting
    )
    .fetch_one(conn)
    .await
}

/// So that no worker and no request changes one of them until the end of the
/// transaction.
async fn lock_all(conn: &mut PgConnection, domain: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "SELECT id FROM mail.mailboxes WHERE domain_id = $1 AND status <> 'deleted'
         ORDER BY id FOR UPDATE",
        domain
    )
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query!(
        "SELECT id FROM mail.mail_forwarders WHERE domain_id = $1 AND status <> 'deleted'
         ORDER BY id FOR UPDATE",
        domain
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(())
}

/// Closes the domain, after [`lock`]. `false`: somebody still works on it.
pub(crate) async fn close(
    conn: &mut PgConnection,
    move_id: Uuid,
    domain: Uuid,
) -> Result<bool, sqlx::Error> {
    lock_all(conn, domain).await?;
    if busy(conn, domain, true).await? {
        return Ok(false);
    }
    sqlx::query!(
        "UPDATE mail.domains SET moving_since = now() WHERE id = $1",
        domain
    )
    .execute(&mut *conn)
    .await?;
    visit_all(conn, domain).await?;
    sqlx::query!(
        "UPDATE infrastructure.mail_moves
         SET status = 'closing', closed_at = now(), round_started_at = NULL WHERE id = $1",
        move_id
    )
    .execute(&mut *conn)
    .await?;
    Ok(true)
}

/// What still keeps the domain from opening.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Opening {
    Done,
    /// A provisioning worker is at work on the old server.
    Busy,
    /// The new server refuses mail that it should take, or the other way round:
    /// somebody has just suspended the domain, or lifted that.
    Changed,
    /// Something in the domain was not compared. Must not happen.
    Incomplete,
}

/// The domain belongs to the other server from here on, after [`lock`]. The
/// mailboxes there are still closed: only the provisioning worker of that server
/// opens them, each as the platform wants it then, and none before a suspended
/// domain is switched off there. `infrastructure.lock_target` comes first, before [`lock`].
pub(crate) async fn open(conn: &mut PgConnection, move_id: Uuid) -> Result<Opening, sqlx::Error> {
    let found = sqlx::query!(
        r#"SELECT m.domain_id,
               d.mail_node_id = m.source_node_id AND d.moving_since IS NOT NULL
                   AND d.status = 'active' AND m.target_engine_id IS NOT NULL AS "right!",
               m.target_enabled IS DISTINCT FROM NOT mail.domain_refuses_mail(d.id) AS "changed!"
           FROM infrastructure.mail_moves m JOIN mail.domains d ON d.id = m.domain_id
           WHERE m.id = $1"#,
        move_id
    )
    .fetch_one(&mut *conn)
    .await?;
    if found.changed {
        return Ok(Opening::Changed);
    }
    lock_all(conn, found.domain_id).await?;
    if busy(conn, found.domain_id, false).await? {
        return Ok(Opening::Busy);
    }
    let complete = sqlx::query_scalar!(
        r#"SELECT NOT EXISTS (
               SELECT 1 FROM mail.mailboxes b
               LEFT JOIN infrastructure.mail_move_items i
                   ON i.move_id = $1 AND i.kind = 'mailbox' AND i.item_id = b.id
               WHERE b.domain_id = $2 AND b.status <> 'deleted'
                 AND (i.target_engine_id IS NULL OR i.finished_at IS NULL
                      OR i.source_engine_id IS DISTINCT FROM b.engine_id)) AS "complete!""#,
        move_id,
        found.domain_id
    )
    .fetch_one(&mut *conn)
    .await?;
    if !found.right || !complete {
        return Ok(Opening::Incomplete);
    }
    sqlx::query!(
        "UPDATE mail.mailboxes b
         SET engine_id = i.target_engine_id, leased_until = NULL, missing_since = NULL,
             credentials = '[]'
         FROM infrastructure.mail_move_items i
         WHERE i.move_id = $1 AND i.kind = 'mailbox' AND i.item_id = b.id
           AND b.domain_id = $2 AND b.status <> 'deleted'",
        move_id,
        found.domain_id
    )
    .execute(&mut *conn)
    .await?;
    // A block at the last moment may not have reached the old server, or a new
    // address may be there: whatever it has must be deleted with the domain.
    sqlx::query!(
        "INSERT INTO infrastructure.mail_move_items (move_id, kind, item_id, source_engine_id)
         SELECT $1::uuid, 'forwarder', id, engine_id FROM mail.mail_forwarders
         WHERE domain_id = $2 AND status <> 'deleted' AND engine_id IS NOT NULL
         ON CONFLICT (move_id, kind, item_id) DO UPDATE
             SET source_engine_id = excluded.source_engine_id",
        move_id,
        found.domain_id
    )
    .execute(&mut *conn)
    .await?;
    // One that is refused may exist on the new server or not: its worker looks.
    sqlx::query!(
        "UPDATE mail.mail_forwarders f
         SET engine_id = (SELECT i.target_engine_id FROM infrastructure.mail_move_items i
                          WHERE i.move_id = $1 AND i.kind = 'forwarder' AND i.item_id = f.id),
             on_server = NULL, leased_until = NULL
         WHERE f.domain_id = $2 AND f.status <> 'deleted'",
        move_id,
        found.domain_id
    )
    .execute(&mut *conn)
    .await?;
    visit_all(conn, found.domain_id).await?;
    sqlx::query!(
        "UPDATE mail.domains d
         SET mail_node_id = m.target_node_id, engine_id = m.target_engine_id,
             engine_enabled = m.target_enabled, moving_since = NULL, leased_until = NULL,
             next_run_at = now(), failures = 0, last_error = NULL, mailboxes_compared_at = NULL
         FROM infrastructure.mail_moves m WHERE m.id = $1 AND d.id = m.domain_id",
        move_id
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE infrastructure.mail_moves
         SET status = 'opened', opened_at = now(), clean_at = now() + make_interval(days => $2)
         WHERE id = $1",
        move_id,
        KEEP_DAYS
    )
    .execute(&mut *conn)
    .await?;
    Ok(Opening::Done)
}

/// Who takes a move back, and why.
pub(crate) struct Cancel<'a> {
    pub reason: &'a str,
    pub person: Option<(UserId, &'a Client)>,
    pub sealer: &'a Sealer,
    pub portals: &'a Portals,
}

/// Everything is as before at once, whatever a worker does at that moment: it
/// loses its lease. `false`: it is too late, or the move has ended.
pub(crate) async fn cancel(
    conn: &mut PgConnection,
    move_id: Uuid,
    why: Cancel<'_>,
) -> Result<bool, QueueError> {
    lock(conn, move_id).await?;
    let cancelled = sqlx::query!(
        r#"UPDATE infrastructure.mail_moves m
           SET status = 'cancelled', ended_at = now(), cancel_reason = $2,
               cancel_requested_at = CASE WHEN $3 THEN now() END,
               -- Only a worker leaves something on a server.
               clean_at = CASE WHEN lease_id IS NOT NULL THEN now() END,
               lease_id = CASE WHEN lease_id IS NOT NULL THEN gen_random_uuid() END,
               next_run_at = now(), failures = 0, last_error = NULL
           WHERE id = $1 AND status IN ('planned', 'copying', 'closing')
           RETURNING domain_id, customer_id, closed_at IS NOT NULL AS "closed!""#,
        move_id,
        why.reason,
        why.person.is_some()
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(cancelled) = cancelled else {
        return Ok(false);
    };
    if cancelled.closed {
        sqlx::query!(
            "UPDATE mail.domains SET moving_since = NULL, next_run_at = now() WHERE id = $1",
            cancelled.domain_id
        )
        .execute(&mut *conn)
        .await?;
        visit_all(conn, cancelled.domain_id).await?;
    }
    let detail = json!({"reason": why.reason, "closed": cancelled.closed});
    let domain = record(conn, Action::MailMoveCancelled, move_id, why.person, detail).await?;
    if why.reason != "domain_deleted" {
        let hurdles = sqlx::query!(
            r#"SELECT b.local_part || '@' || d.name AS "address!", i.problem AS "problem!"
               FROM infrastructure.mail_move_items i
               JOIN mail.mailboxes b ON b.id = i.item_id
               JOIN mail.domains d ON d.id = b.domain_id
               WHERE i.move_id = $1 AND i.kind = 'mailbox' AND i.problem IS NOT NULL ORDER BY 1"#,
            move_id
        )
        .fetch_all(&mut *conn)
        .await?;
        let notice = Notice::Cancelled {
            closed: cancelled.closed,
            hurdles: hurdles
                .into_iter()
                .map(|item| (item.address, item.problem))
                .collect(),
        };
        let (sealer, portals) = (why.sealer, why.portals);
        tell(
            conn,
            sealer,
            portals,
            cancelled.customer_id,
            &domain,
            notice,
        )
        .await?;
    }
    Ok(true)
}

/// Belongs to the platform, because it names servers. Returns the domain.
pub(crate) async fn record(
    conn: &mut PgConnection,
    action: Action,
    move_id: Uuid,
    person: Option<(UserId, &Client)>,
    more: serde_json::Value,
) -> Result<String, sqlx::Error> {
    let found = sqlx::query!(
        "SELECT d.name AS domain, s.name AS source, t.name AS target
         FROM infrastructure.mail_moves m
         JOIN mail.domains d ON d.id = m.domain_id
         JOIN infrastructure.mail_nodes s ON s.id = m.source_node_id
         JOIN infrastructure.mail_nodes t ON t.id = m.target_node_id
         WHERE m.id = $1",
        move_id
    )
    .fetch_one(&mut *conn)
    .await?;
    let mut detail = json!({"domain": found.domain, "from": found.source, "to": found.target});
    if let (Some(detail), serde_json::Value::Object(more)) = (detail.as_object_mut(), more) {
        detail.extend(more);
    }
    let event = Event {
        action,
        actor: person.map(|(user, _)| user),
        resource: ("mail_move", move_id),
        tenant: Tenant::Platform,
        client: person.map(|(_, client)| client),
        detail,
    };
    resellermail_audit::record(conn, event).await?;
    Ok(found.domain)
}
