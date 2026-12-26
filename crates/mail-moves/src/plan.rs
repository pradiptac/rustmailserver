use std::collections::BTreeMap;

use resellermail_audit::Action;
use resellermail_core::Client;
use resellermail_mail_engine::RULES;
use resellermail_rbac::{Identity, Permission, ScopedTx};
use serde::Serialize;
use serde_json::json;
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::{
    MoveDetail, MoveError, Moves,
    change::{self, Cancel, Followed, names_in_use},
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

/// One of `nodes` that is in use and has room for these domains as well, the
/// emptiest first. Counts what is on its way there. The domains must be locked
/// already: whoever puts one on a server locks it before the servers.
async fn room(
    conn: &mut PgConnection,
    nodes: &[Uuid],
    domains: &[Uuid],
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
             FROM size s WHERE n.id IN (s.mail_node_id, s.going_to) OR s.id = ANY($2)) then_there
         WHERE n.id = ANY($1) AND n.status = 'active' AND u.has_room
           -- With the size of these domains, which the view does not know yet.
           AND coalesce(then_there.domains <= n.max_domains, true)
           AND coalesce(then_there.mailboxes <= n.max_mailboxes, true)
           AND coalesce(then_there.bytes <= n.storage_bytes, true)
         ORDER BY u.failing, then_there.domains, n.name LIMIT 1",
        nodes,
        domains
    )
    .fetch_optional(conn)
    .await
}

struct Locked {
    id: Uuid,
    name: String,
    customer_id: Uuid,
    status: String,
    mail_node_id: Option<Uuid>,
    engine_id: Option<String>,
    main_name: Option<String>,
    /// For a move, or since a restore.
    closed: bool,
    /// `true`: it has a move. `false`: the copy of a cancelled one is still there.
    earlier: Option<bool>,
}

/// Locks the domain with its second domains, in the order of everybody else, and returns it
/// first.
async fn lock_domains(conn: &mut PgConnection, domain: Uuid) -> Result<Vec<Locked>, sqlx::Error> {
    change::lock_customer(conn, domain).await?;
    sqlx::query!(
        "SELECT id FROM mail.domains WHERE id = $1 OR main_domain_id = $1 ORDER BY id FOR UPDATE",
        domain
    )
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query_as!(
        Locked,
        r#"SELECT d.id, d.name, d.customer_id, d.status, d.mail_node_id, d.engine_id,
               main.name AS "main_name?",
               d.moving_since IS NOT NULL AS "closed!",
               (SELECT ended_at IS NULL FROM infrastructure.mail_moves
                WHERE domain_id = d.id AND (ended_at IS NULL OR
                      (status = 'cancelled' AND clean_at IS NOT NULL))
                ORDER BY ended_at NULLS FIRST LIMIT 1) AS earlier
           FROM mail.domains d LEFT JOIN mail.domains main ON main.id = d.main_domain_id
           WHERE d.status <> 'deleted' AND (d.id = $1 OR d.main_domain_id = $1)
           ORDER BY d.id <> $1, d.name"#,
        domain
    )
    .fetch_all(conn)
    .await
}

/// Why these domains cannot move now, whatever the new server is.
fn hindrance(domains: &[Locked]) -> Option<String> {
    let main = domains.first()?;
    if let Some(of) = &main.main_name {
        return Some(format!(
            "This domain is a second name of {of} and moves together with it. Choose {of}."
        ));
    }
    let about = |found: &Locked, one: &str, other: &str| {
        Some(if found.id == main.id {
            one.to_owned()
        } else {
            format!("{} moves along as a second name. {other}", found.name)
        })
    };
    for found in domains {
        if found.status != "active" || found.mail_node_id.is_none() || found.engine_id.is_none() {
            return about(
                found,
                "Only an active domain can move.",
                "It is not active. Wait until it is, or end that it is a second name.",
            );
        }
        match found.earlier {
            Some(true) => {
                return about(
                    found,
                    "This domain has a move already. It ends once the old copy is deleted.",
                    "It has a move already. That ends once the old copy is deleted.",
                );
            }
            Some(false) => {
                return about(
                    found,
                    "The copy of a cancelled move has not been deleted yet. Start the move worker \
                     and try again after that.",
                    "Its copy from a cancelled move has not been deleted yet. Start the move \
                     worker and try again after that.",
                );
            }
            None => {}
        }
        if found.closed {
            return Some(HELD.into());
        }
        if found.mail_node_id != main.mail_node_id {
            return about(
                found,
                "",
                "But it is on another mail server. Bring the two together first: end that it is a \
                 second name, and move it.",
            );
        }
    }
    None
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
        let domains = lock_domains(tx.conn(), new.domain).await?;
        let domain = domains
            .first()
            .filter(|domain| domain.id == new.domain)
            .ok_or(MoveError::NotFound)?;
        check_time(new.close_at, new.short_notice)?;
        if let Some(reason) = hindrance(&domains) {
            return Err(conflict(reason));
        }
        let source = domain
            .mail_node_id
            .ok_or(MoveError::Data("server of an active domain"))?;
        let all: Vec<Uuid> = domains.iter().map(|domain| domain.id).collect();
        if source == new.mail_node {
            return Err(conflict("The domain is on this mail server already."));
        }
        let target = sqlx::query!(
            r#"SELECT name, status, coalesce(ipv4, ipv6) IS NOT NULL AS "has_address!",
                   rules_version >= $2 AS "has_rules!"
               FROM infrastructure.mail_nodes WHERE id = $1"#,
            new.mail_node,
            i32::try_from(RULES).unwrap_or(i32::MAX)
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
        if !target.has_rules {
            return Err(conflict(
                "The new mail server was set up by an older version and does not know lists and \
                 second domains. Update its rules first, as described for upgrades.",
            ));
        }
        if room(tx.conn(), &[new.mail_node], &all).await?.is_none() {
            return Err(conflict(if all.len() > 1 {
                "The new mail server has no room for this domain and its second domains."
            } else {
                "The new mail server has no room for this domain."
            }));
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
        for one in &domains {
            if names_in_use(tx.conn(), one.id).await? {
                continue;
            }
            return Err(conflict(if one.id == domain.id {
                "The customer has not published the permanent mail names yet. The MX and SPF \
                 records of the domain must show them, or mail would go to the old server after \
                 the move."
                    .to_owned()
            } else {
                format!(
                    "{} moves along as a second name, and the customer has not published the \
                     permanent mail names for it yet. The MX and SPF records must show them, or \
                     mail would go to the old server after the move.",
                    one.name
                )
            }));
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
            domain.engine_id,
            new.close_at,
            new.short_notice,
            actor.user_id.as_uuid(),
            new.close_at - COPY_BEFORE
        )
        .execute(tx.conn())
        .await?;
        if let Followed::Waits(why) = change::follow(tx.conn(), id).await? {
            tracing::error!(why, "a second domain was checked and cannot move");
            return Err(MoveError::Data("second domain of a new move"));
        }
        let detail = json!({"close_at": text(new.close_at), "short_notice": new.short_notice});
        let person = Some((actor.user_id, client));
        let names = change::record(tx.conn(), Action::MailMovePlanned, id, person, detail).await?;
        let notice = Notice::Planned {
            close_at: new.close_at,
        };
        self.tell(tx, domain.customer_id, &names, notice).await?;
        Ok(id)
    }

    async fn tell(
        &self,
        tx: &mut ScopedTx,
        customer: Uuid,
        domains: &[String],
        notice: Notice,
    ) -> Result<(), MoveError> {
        let (sealer, portals) = (self.auth.email_sealer(), self.auth.portals());
        tell(tx.conn(), sealer, portals, customer, domains, notice).await?;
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
            let names = change::record(tx.conn(), action, id, person, detail).await?;
            let notice = Notice::Changed { close_at };
            self.tell(&mut tx, before.customer_id, &names, notice)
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
                 AND main_move_id IS NULL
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
               -- It goes along with its main domain.
               AND NOT EXISTS (SELECT 1 FROM mail.domains o
                               WHERE o.id = d.main_domain_id AND o.mail_node_id = d.mail_node_id)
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
            let together = lock_domains(tx.conn(), domain.id).await?;
            let together: Vec<Uuid> = together.iter().map(|domain| domain.id).collect();
            let planned = match room(tx.conn(), &drain.mail_nodes, &together).await? {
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
        r#"SELECT held_since IS NOT NULL OR EXISTS (
                      SELECT 1 FROM infrastructure.mail_moves f
                      WHERE f.main_move_id = m.id AND f.ended_at IS NULL
                        AND f.held_since IS NOT NULL) AS "held!",
                  status, close_at, customer_id
         FROM infrastructure.mail_moves m
         WHERE id = $1 AND $2 AND main_move_id IS NULL FOR UPDATE"#,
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
