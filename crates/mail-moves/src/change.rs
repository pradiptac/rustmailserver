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

/// Locks the domains of a move after their customer: the main one and all its second ones,
/// also those that belong to it since a moment ago or no longer do.
pub(crate) async fn lock(conn: &mut PgConnection, move_id: Uuid) -> Result<(), sqlx::Error> {
    let domain = sqlx::query_scalar!(
        "SELECT domain_id FROM infrastructure.mail_moves WHERE id = $1",
        move_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(domain) = domain else { return Ok(()) };
    lock_customer(conn, domain).await?;
    sqlx::query!(
        "SELECT id FROM mail.domains
         WHERE id = $1 OR main_domain_id = $1
            OR id IN (SELECT domain_id FROM infrastructure.mail_moves
                      WHERE main_move_id = $2 AND ended_at IS NULL)
         ORDER BY id FOR UPDATE",
        domain,
        move_id
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(())
}

pub(crate) async fn lock_customer(
    conn: &mut PgConnection,
    domain: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "SELECT id FROM customer.customers
         WHERE id = (SELECT customer_id FROM mail.domains WHERE id = $1) FOR NO KEY UPDATE",
        domain
    )
    .fetch_optional(conn)
    .await?;
    Ok(())
}

/// The moves of the domains that go together, this one first. Of one that has opened or was
/// cancelled only itself: from then on each old copy is deleted by itself.
pub(crate) async fn together(
    conn: &mut PgConnection,
    move_id: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        "SELECT m.id FROM infrastructure.mail_moves m
         JOIN infrastructure.mail_moves l ON l.id = $1
         WHERE m.id = l.id
            OR (m.main_move_id = l.id AND m.ended_at IS NULL AND l.ended_at IS NULL
                AND l.opened_at IS NULL)
         ORDER BY m.main_move_id NULLS FIRST, m.id",
        move_id
    )
    .fetch_all(conn)
    .await
}

/// What came of [`follow`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Followed {
    Same,
    /// Everything has to be copied once more before the domains can be closed.
    Changed,
    /// Not yet, for this reason.
    Waits(&'static str),
}

/// After [`lock`], as long as the domains are not closed: every second domain that the main
/// domain has now moves along. One that has left it, or was deleted, stays where it is, and its
/// copy goes.
pub(crate) async fn follow(
    conn: &mut PgConnection,
    move_id: Uuid,
) -> Result<Followed, sqlx::Error> {
    let left = sqlx::query!(
        "UPDATE infrastructure.mail_moves m
         SET status = 'cancelled', ended_at = now(), failures = 0, last_error = NULL,
             cancel_reason = CASE d.status WHEN 'active' THEN 'no_second_domain'
                                           ELSE 'domain_deleted' END,
             -- Only a worker leaves something on a server.
             clean_at = CASE WHEN l.lease_id IS NOT NULL THEN now() END,
             lease_id = CASE WHEN l.lease_id IS NOT NULL THEN gen_random_uuid() END,
             next_run_at = now()
         FROM infrastructure.mail_moves l, mail.domains d
         WHERE l.id = $1 AND m.main_move_id = l.id AND m.ended_at IS NULL AND d.id = m.domain_id
           AND (d.main_domain_id IS DISTINCT FROM l.domain_id OR d.status <> 'active')",
        move_id
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if left > 0 {
        copy_again(conn, move_id).await?;
    }
    let new = sqlx::query!(
        r#"SELECT d.id, coalesce(d.mail_node_id = l.source_node_id, false)
                      AND d.engine_id IS NOT NULL AS "here!",
                  EXISTS (SELECT 1 FROM infrastructure.mail_moves o
                          WHERE o.domain_id = d.id AND (o.ended_at IS NULL
                                OR o.status = 'cancelled' AND o.clean_at IS NOT NULL)) AS "copy!"
           FROM infrastructure.mail_moves l JOIN mail.domains d ON d.main_domain_id = l.domain_id
           WHERE l.id = $1 AND d.status = 'active' AND NOT EXISTS (
               SELECT 1 FROM infrastructure.mail_moves m
               WHERE m.domain_id = d.id AND m.main_move_id = l.id AND m.ended_at IS NULL)
           ORDER BY d.id"#,
        move_id
    )
    .fetch_all(&mut *conn)
    .await?;
    if new.iter().any(|domain| !domain.here) {
        return Ok(Followed::Waits("other_server"));
    }
    if new.iter().any(|domain| domain.copy) {
        return Ok(Followed::Waits("earlier_copy"));
    }
    for domain in &new {
        sqlx::query!(
            "INSERT INTO infrastructure.mail_moves
                 (id, main_move_id, domain_id, customer_id, source_node_id, target_node_id,
                  source_engine_id, status, close_at, short_notice, created_by, next_run_at)
             SELECT $1, l.id, d.id, d.customer_id, l.source_node_id, l.target_node_id, d.engine_id,
                    l.status, l.close_at, l.short_notice, l.created_by, l.next_run_at
             FROM infrastructure.mail_moves l, mail.domains d WHERE l.id = $2 AND d.id = $3",
            Uuid::now_v7(),
            move_id,
            domain.id
        )
        .execute(&mut *conn)
        .await?;
    }
    if !new.is_empty() {
        copy_again(conn, move_id).await?;
    } else if left == 0 {
        return Ok(Followed::Same);
    }
    Ok(Followed::Changed)
}

async fn copy_again(conn: &mut PgConnection, move_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE infrastructure.mail_moves SET copied_at = NULL, round_started_at = NULL
         WHERE id = $1",
        move_id
    )
    .execute(conn)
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

/// The provisioning workers have to visit everything in the domains.
async fn visit_all(conn: &mut PgConnection, domains: &[Uuid]) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE mail.mailboxes
         SET revision = revision + 1, urgent = true, next_run_at = now(), failures = 0,
             last_error = NULL
         WHERE domain_id = ANY($1) AND status <> 'deleted'",
        domains
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE mail.mail_forwarders
         SET revision = revision + 1, next_run_at = now(), failures = 0, last_error = NULL
         WHERE domain_id = ANY($1) AND status <> 'deleted'",
        domains
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Whether a provisioning worker works on something in the domains or, with
/// `waiting`, has to. Or old mail comes into them at this moment.
pub(crate) async fn busy(
    conn: &mut PgConnection,
    domains: &[Uuid],
    waiting: bool,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM mail.domains WHERE id = ANY($1)
                          AND (leased_until > now() OR ($2 AND server_work)))
               OR EXISTS (SELECT 1 FROM mail.mailboxes
                          WHERE domain_id = ANY($1) AND status <> 'deleted'
                            AND (leased_until > now() OR ($2 AND (server_work OR status <> 'active'))))
               OR EXISTS (SELECT 1 FROM mail.mail_forwarders
                          WHERE domain_id = ANY($1) AND status <> 'deleted'
                            AND (leased_until > now() OR ($2 AND server_work)))
               OR EXISTS (SELECT 1 FROM imports.mailboxes i JOIN mail.mailboxes m ON m.id = i.mailbox_id
                          WHERE m.domain_id = ANY($1) AND i.leased_until > now())
               -- Open for the copy of old mail, or a shared mailbox without an address yet.
               OR EXISTS (SELECT 1 FROM mail.handovers
                          WHERE domain_id = ANY($1)
                            AND (leased_until > now() OR open_there
                                 OR ($2 AND address_moved_at IS NULL))) AS "busy!""#,
        domains,
        waiting
    )
    .fetch_one(conn)
    .await
}

/// So that no worker and no request changes one of them until the end of the
/// transaction.
async fn lock_all(conn: &mut PgConnection, domains: &[Uuid]) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "SELECT id FROM mail.mailboxes WHERE domain_id = ANY($1) AND status <> 'deleted'
         ORDER BY id FOR UPDATE",
        domains
    )
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query!(
        "SELECT id FROM mail.mail_forwarders WHERE domain_id = ANY($1) AND status <> 'deleted'
         ORDER BY id FOR UPDATE",
        domains
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(())
}

/// Whether the mail rules of the company still have to be written to a mail server, so that the
/// new one could let pass what it must not. With `at_most`, in seconds, older work does not count.
pub(crate) async fn rules_missing(
    conn: &mut PgConnection,
    move_id: Uuid,
    at_most: Option<f64>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM mail.rules_due r
                          JOIN infrastructure.mail_moves m ON m.customer_id = r.customer_id
                          WHERE m.id = $1 AND ($2::float8 IS NULL
                              OR r.created_at > now() - make_interval(secs => $2))) AS "missing!""#,
        move_id,
        at_most
    )
    .fetch_one(conn)
    .await
}

/// Closes the domains, all or none, after [`lock`]. `false`: somebody still works on one.
pub(crate) async fn close(
    conn: &mut PgConnection,
    move_id: Uuid,
    domains: &[Uuid],
) -> Result<bool, sqlx::Error> {
    lock_all(conn, domains).await?;
    if busy(conn, domains, true).await? {
        return Ok(false);
    }
    sqlx::query!(
        "UPDATE mail.domains SET moving_since = now() WHERE id = ANY($1)",
        domains
    )
    .execute(&mut *conn)
    .await?;
    visit_all(conn, domains).await?;
    // The database does the same with the moves of the second domains.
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

/// The domains belong to the other server from here on, after [`lock`]. The
/// mailboxes there are still closed: only the provisioning worker of that server
/// opens them, each as the platform wants it then, and none before a suspended
/// domain is switched off there. `infrastructure.lock_target` comes first, before [`lock`].
pub(crate) async fn open(conn: &mut PgConnection, move_id: Uuid) -> Result<Opening, sqlx::Error> {
    let moves = together(conn, move_id).await?;
    let found = sqlx::query!(
        r#"SELECT array_agg(m.domain_id) AS "domains!",
               bool_and(d.mail_node_id = m.source_node_id AND d.moving_since IS NOT NULL
                   AND d.status = 'active' AND m.target_engine_id IS NOT NULL) AS "right!",
               bool_or(m.target_enabled IS DISTINCT FROM NOT mail.domain_refuses_mail(d.id))
                   AS "changed!"
           FROM infrastructure.mail_moves m JOIN mail.domains d ON d.id = m.domain_id
           WHERE m.id = ANY($1)"#,
        &moves
    )
    .fetch_one(&mut *conn)
    .await?;
    if found.changed {
        return Ok(Opening::Changed);
    }
    lock_all(conn, &found.domains).await?;
    if busy(conn, &found.domains, false).await? {
        return Ok(Opening::Busy);
    }
    let complete = sqlx::query_scalar!(
        r#"SELECT NOT EXISTS (
               SELECT 1 FROM mail.mailboxes b
               JOIN infrastructure.mail_moves m ON m.domain_id = b.domain_id AND m.id = ANY($1)
               LEFT JOIN infrastructure.mail_move_items i
                   ON i.move_id = m.id AND i.kind = 'mailbox' AND i.item_id = b.id
               WHERE b.status <> 'deleted'
                 AND (i.target_engine_id IS NULL OR i.finished_at IS NULL
                      OR i.source_engine_id IS DISTINCT FROM b.engine_id)) AS "complete!""#,
        &moves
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
         FROM infrastructure.mail_move_items i JOIN infrastructure.mail_moves m ON m.id = i.move_id
         WHERE m.id = ANY($1) AND i.kind = 'mailbox' AND i.item_id = b.id
           AND b.domain_id = m.domain_id AND b.status <> 'deleted'",
        &moves
    )
    .execute(&mut *conn)
    .await?;
    // A block at the last moment may not have reached the old server, or a new
    // address may be there: whatever it has must be deleted with the domain.
    sqlx::query!(
        "INSERT INTO infrastructure.mail_move_items (move_id, kind, item_id, source_engine_id)
         SELECT m.id, 'forwarder', f.id, f.engine_id FROM mail.mail_forwarders f
         JOIN infrastructure.mail_moves m ON m.domain_id = f.domain_id
         WHERE m.id = ANY($1) AND f.status <> 'deleted' AND f.engine_id IS NOT NULL
         ON CONFLICT (move_id, kind, item_id) DO UPDATE
             SET source_engine_id = excluded.source_engine_id",
        &moves
    )
    .execute(&mut *conn)
    .await?;
    // One that is refused may exist on the new server or not: its worker looks.
    sqlx::query!(
        "UPDATE mail.mail_forwarders f
         SET engine_id = (SELECT i.target_engine_id FROM infrastructure.mail_move_items i
                          WHERE i.move_id = m.id AND i.kind = 'forwarder' AND i.item_id = f.id),
             on_server = NULL, leased_until = NULL
         FROM infrastructure.mail_moves m
         WHERE m.id = ANY($1) AND f.domain_id = m.domain_id AND f.status <> 'deleted'",
        &moves
    )
    .execute(&mut *conn)
    .await?;
    visit_all(conn, &found.domains).await?;
    sqlx::query!(
        "UPDATE mail.domains d
         SET mail_node_id = m.target_node_id, engine_id = m.target_engine_id,
             engine_enabled = m.target_enabled, moving_since = NULL, leased_until = NULL,
             next_run_at = now(), failures = 0, last_error = NULL, mailboxes_compared_at = NULL
         FROM infrastructure.mail_moves m WHERE m.id = ANY($1) AND d.id = m.domain_id",
        &moves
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
    let moves = together(conn, move_id).await?;
    let cancelled = sqlx::query!(
        r#"UPDATE infrastructure.mail_moves m
           SET status = 'cancelled', ended_at = now(), cancel_reason = $2,
               cancel_requested_at = CASE WHEN $3 THEN now() END,
               -- Only a worker leaves something on a server.
               clean_at = CASE WHEN lease_id IS NOT NULL THEN now() END,
               lease_id = CASE WHEN lease_id IS NOT NULL THEN gen_random_uuid() END,
               next_run_at = now(), failures = 0, last_error = NULL
           WHERE id = $1 AND status IN ('planned', 'copying', 'closing') AND main_move_id IS NULL
           RETURNING customer_id, closed_at IS NOT NULL AS "closed!""#,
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
        let domains = sqlx::query_scalar!(
            "UPDATE mail.domains SET moving_since = NULL, next_run_at = now()
             WHERE id IN (SELECT domain_id FROM infrastructure.mail_moves WHERE id = ANY($1))
             RETURNING id",
            &moves
        )
        .fetch_all(&mut *conn)
        .await?;
        visit_all(conn, &domains).await?;
    }
    let detail = json!({"reason": why.reason, "closed": cancelled.closed});
    let domains = record(conn, Action::MailMoveCancelled, move_id, why.person, detail).await?;
    if why.reason != "domain_deleted" {
        let hurdles = sqlx::query!(
            r#"SELECT b.local_part || '@' || d.name AS "address!", i.problem AS "problem!"
               FROM infrastructure.mail_move_items i
               JOIN mail.mailboxes b ON b.id = i.item_id
               JOIN mail.domains d ON d.id = b.domain_id
               WHERE i.move_id = ANY($1) AND i.kind = 'mailbox' AND i.problem IS NOT NULL ORDER BY 1"#,
            &moves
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
            &domains,
            notice,
        )
        .await?;
    }
    Ok(true)
}

/// Belongs to the platform, because it names servers. Returns the names of the domains, the
/// main one first.
pub(crate) async fn record(
    conn: &mut PgConnection,
    action: Action,
    move_id: Uuid,
    person: Option<(UserId, &Client)>,
    more: serde_json::Value,
) -> Result<Vec<String>, sqlx::Error> {
    let found = sqlx::query!(
        r#"SELECT d.name AS domain, s.name AS source, t.name AS target,
             infrastructure.moves_along(m.id) AS "second!"
         FROM infrastructure.mail_moves m
         JOIN mail.domains d ON d.id = m.domain_id
         JOIN infrastructure.mail_nodes s ON s.id = m.source_node_id
         JOIN infrastructure.mail_nodes t ON t.id = m.target_node_id
         WHERE m.id = $1"#,
        move_id
    )
    .fetch_one(&mut *conn)
    .await?;
    let mut detail = json!({"domain": found.domain, "from": found.source, "to": found.target});
    if !found.second.is_empty() {
        detail["second_domains"] = json!(found.second);
    }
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
    let mut domains = vec![found.domain];
    domains.extend(found.second);
    Ok(domains)
}
