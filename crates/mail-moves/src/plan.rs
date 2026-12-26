use std::collections::BTreeMap;

use resellermail_audit::Action;
use resellermail_core::Client;
use resellermail_rbac::{Identity, Permission, ScopedTx};
use serde::Serialize;
use serde_json::json;
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::{
    MoveDetail, MoveError, Moves,
    change::{self, Cancel, names_in_use},
    conflict,
    emails::{Notice, tell},
    view::find,
};

const NOTICE: Duration = Duration::hours(24);
/// Time enough for the first copy of a large domain, and not longer than needed
/// with everything on two servers.
const COPY_BEFORE: Duration = Duration::days(2);
/// Domains planned by one request. Its emails have to fit into its time.
const AT_ONCE: usize = 200;

#[derive(Clone, Debug)]
pub struct NewMove {
    pub domain: Uuid,
    /// Where it goes.
    pub mail_node: Uuid,
    pub close_at: OffsetDateTime,
    /// The customer agreed to less than a day of notice.
    pub short_notice: bool,
}

/// Empties a server.
#[derive(Clone, Debug)]
pub struct Drain {
    /// Where the domains go, wherever there is room.
    pub mail_nodes: Vec<Uuid>,
    /// Of the first domains; the next ones follow a day later, and so on.
    pub close_at: OffsetDateTime,
    pub per_day: u32,
    pub short_notice: bool,
}

#[derive(Clone, Debug, Default, Serialize, utoipa::ToSchema)]
#[schema(as = MailNodeDrained)]
pub struct Drained {
    /// How many domains this request planned.
    pub planned: usize,
    /// Domains that cannot move for now.
    pub left: Vec<Left>,
    /// There are more domains: send the request again.
    pub more: bool,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailNodeDrainLeft)]
pub struct Left {
    pub domain: Uuid,
    pub name: String,
    pub reason: String,
}

fn check_time(close_at: OffsetDateTime, short_notice: bool) -> Result<(), MoveError> {
    let left = close_at - OffsetDateTime::now_utc();
    if left <= Duration::ZERO {
        return Err(conflict("This time is in the past."));
    }
    if left < NOTICE && !short_notice {
        return Err(conflict(
            "Customers are told at least 24 hours before. Choose a later time, or confirm that the \
             customer agreed to less.",
        ));
    }
    Ok(())
}

/// One of `nodes` that is in use and has room for this domain as well, the
/// emptiest first. Counts what is on its way there. The domain must be locked
/// already: whoever puts one on a server locks it before the servers.
async fn room(
    conn: &mut PgConnection,
    nodes: &[Uuid],
    domain: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    // The lock of `resellermail_nodes::choose_node`: nobody else takes the last place.
    sqlx::query!("SELECT id FROM infrastructure.mail_nodes ORDER BY id FOR NO KEY UPDATE")
        .fetch_all(&mut *conn)
        .await?;
    sqlx::query_scalar!(
        "WITH size AS (
             SELECT d.id, d.mail_node_id,
                    (SELECT v.target_node_id FROM infrastructure.mail_moves v
                     WHERE v.domain_id = d.id AND v.ended_at IS NULL) AS going_to,
                    count(m.id) AS mailboxes, coalesce(sum(m.used_bytes), 0) AS bytes
             FROM mail.domains d
             LEFT JOIN mail.mailboxes m ON m.domain_id = d.id AND m.status <> 'deleted'
             WHERE d.status <> 'deleted' GROUP BY d.id
         )
         SELECT n.id FROM infrastructure.mail_nodes n
         JOIN infrastructure.mail_node_usage u ON u.id = n.id
         CROSS JOIN LATERAL (
             SELECT count(*) AS domains, sum(s.mailboxes) AS mailboxes, sum(s.bytes) AS bytes
             FROM size s WHERE n.id IN (s.mail_node_id, s.going_to) OR s.id = $2) then_there
         WHERE n.id = ANY($1) AND n.status = 'active' AND u.has_room
           -- With the size of this domain, which the view does not know yet.
           AND coalesce(then_there.domains <= n.max_domains, true)
           AND coalesce(then_there.mailboxes <= n.max_mailboxes, true)
           AND coalesce(then_there.bytes <= n.storage_bytes, true)
         ORDER BY u.failing, then_there.domains, n.name LIMIT 1",
        nodes,
        domain
    )
    .fetch_optional(conn)
    .await
}

/// What a move cannot bring along yet. The only place that decides it.
async fn not_yet_movable(
    conn: &mut PgConnection,
    domain: Uuid,
) -> Result<Option<&'static str>, sqlx::Error> {
    let found = sqlx::query!(
        r#"SELECT main_domain_id IS NOT NULL OR EXISTS (
                      SELECT 1 FROM mail.domains s
                      WHERE s.main_domain_id = d.id AND s.status <> 'deleted') AS "second!",
                  catch_all_mailbox_id IS NOT NULL AS "catch_all!"
           FROM mail.domains d WHERE id = $1"#,
        domain
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(if change::has_groups(conn, domain).await? {
        Some(
            "This domain has shared mailboxes or lists, and these cannot move to another mail \
             server yet. Leave the domain where it is for now.",
        )
    } else if found.second {
        Some(
            "A domain with a second name, or one that is a second name, cannot move yet. End that \
             first.",
        )
    } else if found.catch_all {
        Some(
            "Mail to unknown names of this domain goes to a mailbox. A move cannot bring that \
             along yet. Switch it off first.",
        )
    } else {
        None
    })
}

impl Moves {
    /// Checks everything that a move needs, stores it and tells the customer.
    pub async fn plan(
        &self,
        actor: &Identity,
        new: NewMove,
        client: &Client,
    ) -> Result<MoveDetail, MoveError> {
        let mut tx = self.begin(actor, Permission::MailNodesManage).await?;
        let id = self.plan_in(&mut tx, actor, &new, client).await?;
        let planned = find(&mut tx, id).await?;
        tx.commit().await?;
        Ok(planned)
    }

    async fn plan_in(
        &self,
        tx: &mut ScopedTx,
        actor: &Identity,
        new: &NewMove,
        client: &Client,
    ) -> Result<Uuid, MoveError> {
        if !tx.scope().filter().all {
            return Err(MoveError::NotFound);
        }
        let domain = sqlx::query!(
            r#"SELECT id, name, customer_id, status, mail_node_id, engine_id,
                   moving_since IS NOT NULL AS "closed!"
             FROM mail.domains WHERE id = $1 AND status <> 'deleted' FOR UPDATE"#,
            new.domain
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(MoveError::NotFound)?;
        check_time(new.close_at, new.short_notice)?;
        let (Some(source), Some(engine_id), "active") = (
            domain.mail_node_id,
            domain.engine_id,
            domain.status.as_str(),
        ) else {
            return Err(conflict("Only an active domain can move."));
        };
        let earlier = sqlx::query_scalar!(
            r#"SELECT ended_at IS NULL AS "open!" FROM infrastructure.mail_moves
               WHERE domain_id = $1 AND (ended_at IS NULL OR
                     (status = 'cancelled' AND clean_at IS NOT NULL))
               ORDER BY ended_at NULLS FIRST LIMIT 1"#,
            new.domain
        )
        .fetch_optional(tx.conn())
        .await?;
        match earlier {
            Some(true) => {
                return Err(conflict(
                    "This domain has a move already. It ends once the old copy is deleted.",
                ));
            }
            Some(false) => {
                return Err(conflict(
                    "The copy of a cancelled move has not been deleted yet. Start the move worker \
                     and try again after that.",
                ));
            }
            None => {}
        }
        if domain.closed {
            return Err(conflict(HELD));
        }
        if let Some(reason) = not_yet_movable(tx.conn(), new.domain).await? {
            return Err(conflict(reason));
        }
        if source == new.mail_node {
            return Err(conflict("The domain is on this mail server already."));
        }
        let target = sqlx::query!(
            r#"SELECT name, status, coalesce(ipv4, ipv6) IS NOT NULL AS "has_address!"
               FROM infrastructure.mail_nodes WHERE id = $1"#,
            new.mail_node
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(MoveError::Invalid {
            field: "mail_node",
            message: "Choose a mail server.",
        })?;
        if target.status != "active" {
            return Err(conflict("The new mail server does not take domains."));
        }
        if !target.has_address {
            return Err(conflict(
                "The new mail server has no address yet. Enter it first, or the permanent mail \
                 name would lead nowhere.",
            ));
        }
        if room(tx.conn(), &[new.mail_node], new.domain)
            .await?
            .is_none()
        {
            return Err(conflict("The new mail server has no room for this domain."));
        }
        let has_keys = sqlx::query_scalar!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM infrastructure.move_worker w, infrastructure.mail_nodes s
                   WHERE s.id = $1 AND ARRAY[s.name, $2] <@ w.nodes) AS "has!""#,
            source,
            target.name
        )
        .fetch_one(tx.conn())
        .await?;
        if !has_keys {
            return Err(conflict(
                "The move worker does not know both mail servers. Add their keys to its settings \
                 and start it once.",
            ));
        }
        let ready = names_in_use(tx.conn(), new.domain).await?;
        if !ready {
            return Err(conflict(
                "The customer has not published the permanent mail names yet. The MX and SPF \
                 records of the domain must show them, or mail would go to the old server after \
                 the move.",
            ));
        }
        let id = Uuid::now_v7();
        sqlx::query!(
            "INSERT INTO infrastructure.mail_moves
                 (id, domain_id, customer_id, source_node_id, target_node_id, source_engine_id,
                  close_at, short_notice, created_by, next_run_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, greatest(now(), $10))",
            id,
            new.domain,
            domain.customer_id,
            source,
            new.mail_node,
            engine_id,
            new.close_at,
            new.short_notice,
            actor.user_id.as_uuid(),
            new.close_at - COPY_BEFORE
        )
        .execute(tx.conn())
        .await?;
        let detail = json!({"close_at": text(new.close_at), "short_notice": new.short_notice});
        let person = Some((actor.user_id, client));
        change::record(tx.conn(), Action::MailMovePlanned, id, person, detail).await?;
        let notice = Notice::Planned {
            close_at: new.close_at,
        };
        self.tell(tx, domain.customer_id, &domain.name, notice)
            .await?;
        Ok(id)
    }

    async fn tell(
        &self,
        tx: &mut ScopedTx,
        customer: Uuid,
        domain: &str,
        notice: Notice,
    ) -> Result<(), MoveError> {
        let (sealer, portals) = (self.auth.email_sealer(), self.auth.portals());
        tell(tx.conn(), sealer, portals, customer, domain, notice).await?;
        Ok(())
    }

    /// Another time, as long as the domain is not closed.
    pub async fn change(
        &self,
        actor: &Identity,
        id: Uuid,
        close_at: OffsetDateTime,
        short_notice: bool,
        client: &Client,
    ) -> Result<MoveDetail, MoveError> {
        let mut tx = self.begin(actor, Permission::MailNodesManage).await?;
        let before = lock_move(&mut tx, id).await?;
        if before.held {
            return Err(conflict(HELD));
        }
        if !matches!(before.status.as_str(), "planned" | "copying") {
            return Err(conflict("It is too late to change the time of this move."));
        }
        if before.close_at <= OffsetDateTime::now_utc() {
            return Err(conflict(
                "The time of this move has come. Cancel it and plan a new one.",
            ));
        }
        check_time(close_at, short_notice)?;
        if before.close_at != close_at {
            sqlx::query!(
                "UPDATE infrastructure.mail_moves
                 SET close_at = $2, short_notice = $3,
                     next_run_at = CASE status WHEN 'planned' THEN greatest(now(), $4)
                                               ELSE now() END
                 WHERE id = $1",
                id,
                close_at,
                short_notice,
                close_at - COPY_BEFORE
            )
            .execute(tx.conn())
            .await?;
            let detail = json!({"close_at": {"from": text(before.close_at), "to": text(close_at)},
                                "short_notice": short_notice});
            let person = Some((actor.user_id, client));
            let action = Action::MailMoveChanged;
            let domain = change::record(tx.conn(), action, id, person, detail).await?;
            let notice = Notice::Changed { close_at };
            self.tell(&mut tx, before.customer_id, &domain, notice)
                .await?;
        }
        let changed = find(&mut tx, id).await?;
        tx.commit().await?;
        Ok(changed)
    }

    /// Possible until the old server passes mail on. The mailboxes work again at
    /// once; the copy on the new server is deleted later.
    pub async fn cancel(
        &self,
        actor: &Identity,
        id: Uuid,
        client: &Client,
    ) -> Result<MoveDetail, MoveError> {
        let mut tx = self.begin(actor, Permission::MailNodesManage).await?;
        // Not found, before anything is locked.
        find(&mut tx, id).await?;
        // Taking it back would delete the copy on the new server, and perhaps the
        // domain works there.
        change::lock(tx.conn(), id).await?;
        if lock_move(&mut tx, id).await?.held {
            return Err(conflict(HELD));
        }
        let why = Cancel {
            reason: "person",
            person: Some((actor.user_id, client)),
            sealer: self.auth.email_sealer(),
            portals: self.auth.portals(),
        };
        if !change::cancel(tx.conn(), id, why).await? {
            return Err(conflict(
                "It is too late to cancel this move. It is finished in any case.",
            ));
        }
        let cancelled = find(&mut tx, id).await?;
        tx.commit().await?;
        Ok(cancelled)
    }

    /// Plans every domain of a server that is to be emptied. Each domain is a
    /// transaction of its own, so the request can be repeated.
    pub async fn drain(
        &self,
        actor: &Identity,
        node: Uuid,
        drain: Drain,
        client: &Client,
    ) -> Result<Drained, MoveError> {
        if drain.per_day == 0 {
            return Err(MoveError::Invalid {
                field: "per_day",
                message: "Enter at least 1.",
            });
        }
        if drain.mail_nodes.is_empty() || drain.mail_nodes.contains(&node) {
            return Err(MoveError::Invalid {
                field: "mail_nodes",
                message: "Choose at least one other mail server.",
            });
        }
        let mut tx = self.begin(actor, Permission::MailNodesManage).await?;
        let status = sqlx::query_scalar!(
            "SELECT status FROM infrastructure.mail_nodes WHERE id = $1",
            node
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(MoveError::NotFound)?;
        if status != "draining" {
            return Err(conflict(
                "Set the mail server to draining first, so that it takes no new domains.",
            ));
        }
        check_time(drain.close_at, drain.short_notice)?;
        let mut days: BTreeMap<i64, u32> = sqlx::query!(
            r#"SELECT floor(extract(epoch FROM close_at - $2) / 86400)::bigint AS "day!",
                   count(*)::int AS "planned!"
               FROM infrastructure.mail_moves WHERE source_node_id = $1 AND status <> 'cancelled'
               GROUP BY 1"#,
            node,
            drain.close_at
        )
        .fetch_all(tx.conn())
        .await?
        .into_iter()
        .map(|row| (row.day, row.planned.unsigned_abs()))
        .collect();
        let domains = sqlx::query!(
            "SELECT id, name FROM mail.domains d
             WHERE mail_node_id = $1 AND status <> 'deleted'
               AND NOT EXISTS (SELECT 1 FROM infrastructure.mail_moves m
                               WHERE m.domain_id = d.id AND m.ended_at IS NULL)
             ORDER BY id",
            node
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;

        let mut result = Drained::default();
        let mut day = 0;
        for domain in domains {
            if result.planned == AT_ONCE {
                result.more = true;
                break;
            }
            while days
                .get(&day)
                .is_some_and(|planned| *planned >= drain.per_day)
            {
                day += 1;
            }
            let mut tx = self.begin(actor, Permission::MailNodesManage).await?;
            sqlx::query!(
                "SELECT id FROM mail.domains WHERE id = $1 FOR UPDATE",
                domain.id
            )
            .fetch_optional(tx.conn())
            .await?;
            let planned = match room(tx.conn(), &drain.mail_nodes, domain.id).await? {
                Some(mail_node) => {
                    let new = NewMove {
                        domain: domain.id,
                        mail_node,
                        close_at: drain.close_at + Duration::days(day),
                        short_notice: drain.short_notice,
                    };
                    self.plan_in(&mut tx, actor, &new, client).await
                }
                None => Err(conflict(
                    "None of the new mail servers has room for this domain.",
                )),
            };
            match planned {
                Ok(_) => {
                    tx.commit().await?;
                    result.planned += 1;
                    *days.entry(day).or_default() += 1;
                }
                Err(MoveError::Conflict(reason)) => result.left.push(Left {
                    domain: domain.id,
                    name: domain.name,
                    reason,
                }),
                Err(error) => return Err(error),
            }
        }
        Ok(result)
    }
}

/// Set by `after-restore` and ended by its `settle`.
const HELD: &str = "This is held because a database was restored. An administrator of the \
                    servers has to say first where the domain belongs.";

struct Before {
    held: bool,
    status: String,
    close_at: OffsetDateTime,
    customer_id: Uuid,
}

async fn lock_move(tx: &mut ScopedTx, id: Uuid) -> Result<Before, MoveError> {
    let all = tx.scope().filter().all;
    sqlx::query_as!(
        Before,
        r#"SELECT held_since IS NOT NULL AS "held!", status, close_at, customer_id
         FROM infrastructure.mail_moves WHERE id = $1 AND $2 FOR UPDATE"#,
        id,
        all
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(MoveError::NotFound)
}

fn text(time: OffsetDateTime) -> String {
    time.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}
