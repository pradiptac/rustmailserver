//! An upgrade of PostgreSQL gives a database a new history, like a restore. A person
//! announces it, and what the database holds is counted before and after it. Only one that
//! holds exactly the same is taken; every other one needs the comparison after a restore.

use std::collections::BTreeMap;

use resellermail_audit::{Action, Event};
use resellermail_rbac::{Db, SystemTx, Tenant};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::{RecoveryError, after::PLATFORM};

/// Which database it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// The number that PostgreSQL gave it when it was made.
    pub system: String,
    pub timeline: String,
    pub restore_id: Option<Uuid>,
}

/// By database and table: the number of rows, and a number made of all of them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contents(pub BTreeMap<String, (i64, String)>);

impl Contents {
    /// What is not the same, for a person.
    fn differences(&self, now: &Self) -> Vec<String> {
        let names: std::collections::BTreeSet<_> = self.0.keys().chain(now.0.keys()).collect();
        let mut found = Vec::new();
        for name in names {
            match (self.0.get(name), now.0.get(name)) {
                (Some(then), Some(now)) if then == now => {}
                (Some((then, _)), Some((now, _))) if then == now => {
                    found.push(format!("{name}: {then} rows, but not the same ones"));
                }
                (Some((then, _)), Some((now, _))) => {
                    found.push(format!("{name}: {then} rows before, {now} now"));
                }
                (Some((then, _)), None) => found.push(format!("{name}: {then} rows, now gone")),
                (None, _) => found.push(format!("{name}: was not there")),
            }
        }
        found
    }
}

struct Planned {
    id: Uuid,
    reason: String,
    was: Identity,
    contents: Option<Contents>,
}

/// Commands of a person for one server: `platform`, or the name of a mail server.
pub struct Upgrades(Db);

impl Upgrades {
    pub const fn new(db: Db) -> Self {
        Self(db)
    }

    /// From here on the platform is locked. Can be repeated.
    pub async fn announce(
        &self,
        server: &str,
        now: &Identity,
        reason: &str,
    ) -> Result<(), RecoveryError> {
        let reason = reason.trim();
        if !(5..=500).contains(&reason.chars().count()) {
            return Err(RecoveryError::Refused(
                "say in 5 to 500 characters why, with --reason".into(),
            ));
        }
        let mut tx = self.0.begin_system().await?;
        if let Some(open) = planned(&mut tx, server).await? {
            if open.was == *now {
                return Ok(());
            }
            return Err(RecoveryError::Refused(format!(
                "an upgrade of {server} is announced, and this is another database already: \
                 finish it with accept"
            )));
        }
        let needed =
            sqlx::query_scalar!(r#"SELECT infrastructure.recovery_needed() AS "servers!""#)
                .fetch_one(tx.conn())
                .await?;
        if needed.iter().any(|name| name == server) {
            return Err(RecoveryError::Refused(format!(
                "{server} already is another database than the one that the platform knows: \
                 scripts/after-restore.sh"
            )));
        }
        let known = server == PLATFORM
            || sqlx::query_scalar!(
                r#"SELECT EXISTS (SELECT 1 FROM infrastructure.mail_nodes
                                  WHERE name = $1 AND status <> 'removed') AS "known!""#,
                server
            )
            .fetch_one(tx.conn())
            .await?;
        if !known {
            return Err(RecoveryError::Refused(format!(
                "there is no server {server}"
            )));
        }
        let id = sqlx::query_scalar!(
            "INSERT INTO infrastructure.planned_upgrades (server, reason, system, timeline, restore_id)
             VALUES ($1, $2, $3, $4, $5) RETURNING id",
            server,
            reason,
            now.system,
            now.timeline,
            now.restore_id
        )
        .fetch_one(tx.conn())
        .await?;
        audit(
            &mut tx,
            Action::DatabaseUpgradeAnnounced,
            id,
            server,
            reason,
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Stores what it holds, once nothing uses it any more.
    pub async fn count(
        &self,
        server: &str,
        now: &Identity,
        contents: &Contents,
    ) -> Result<(), RecoveryError> {
        let mut tx = self.0.begin_system().await?;
        let open = announced(&mut tx, server).await?;
        // Counting the new one would prove nothing.
        if open.was != *now {
            return Err(RecoveryError::Refused(format!(
                "{server} is another database already, so it is too late to count"
            )));
        }
        if contents.0.is_empty() {
            return Err(RecoveryError::Refused("nothing was counted".into()));
        }
        let contents = serde_json::to_value(contents)
            .map_err(|_| RecoveryError::Data("contents of a database"))?;
        sqlx::query!(
            "UPDATE infrastructure.planned_upgrades SET contents = $2 WHERE id = $1",
            open.id,
            contents
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// The platform goes on with the database as it is now, if it holds the same as before.
    pub async fn accept(
        &self,
        server: &str,
        now: &Identity,
        contents: &Contents,
    ) -> Result<(), RecoveryError> {
        let mut tx = self.0.begin_system().await?;
        let open = announced(&mut tx, server).await?;
        let Some(before) = &open.contents else {
            return Err(RecoveryError::Refused(format!(
                "nobody counted what {server} held before, so nothing can be proven"
            )));
        };
        let mut differences = before.differences(contents);
        if !differences.is_empty() {
            let more = differences.len().saturating_sub(20);
            differences.truncate(20);
            if more > 0 {
                differences.push(format!("and {more} more"));
            }
            return Err(RecoveryError::Refused(format!(
                "{server} does not hold the same as before:\n  {}",
                differences.join("\n  ")
            )));
        }
        // What the platform sees itself, or its last report, must be the database that was
        // counted.
        let seen = sqlx::query!(
            r#"SELECT timeline AS "timeline!", restore_id FROM (
                   SELECT 'platform' AS server, infrastructure.own_timeline() AS timeline,
                       infrastructure.own_restore_id() AS restore_id
                   UNION ALL
                   SELECT server, timeline, restore_id FROM infrastructure.backup_servers
                   WHERE server <> 'platform' AND timeline IS NOT NULL) s
               WHERE server = $1"#,
            server
        )
        .fetch_optional(tx.conn())
        .await?;
        if seen.is_some_and(|seen| {
            (seen.timeline, seen.restore_id) != (now.timeline.clone(), now.restore_id)
        }) {
            return Err(RecoveryError::Refused(format!(
                "the backup container of {server} still reports the old database: start this \
                 again in a minute"
            )));
        }
        know(&mut tx, server, &now.timeline, now.restore_id).await?;
        self.end(
            tx,
            &open,
            server,
            "accepted",
            Action::DatabaseUpgradeAccepted,
        )
        .await
    }

    /// Nothing was upgraded. Only for the same database.
    pub async fn cancel(&self, server: &str, now: &Identity) -> Result<(), RecoveryError> {
        let mut tx = self.0.begin_system().await?;
        let open = announced(&mut tx, server).await?;
        if open.was != *now {
            return Err(RecoveryError::Refused(format!(
                "{server} is another database now: accept it, or say that something is lost"
            )));
        }
        self.end(
            tx,
            &open,
            server,
            "cancelled",
            Action::DatabaseUpgradeCancelled,
        )
        .await
    }

    /// It does not hold what it held. It counts as restored, whatever it says itself, so that
    /// the platform stays locked until both sides are compared.
    pub async fn lost(&self, server: &str) -> Result<(), RecoveryError> {
        let mut tx = self.0.begin_system().await?;
        let open = announced(&mut tx, server).await?;
        // No database has this one.
        know(&mut tx, server, "00000000", None).await?;
        self.end(tx, &open, server, "lost", Action::DatabaseUpgradeLost)
            .await
    }

    async fn end(
        &self,
        mut tx: SystemTx,
        open: &Planned,
        server: &str,
        result: &str,
        action: Action,
    ) -> Result<(), RecoveryError> {
        sqlx::query!(
            "UPDATE infrastructure.planned_upgrades SET ended_at = now(), result = $2
             WHERE id = $1",
            open.id,
            result
        )
        .execute(tx.conn())
        .await?;
        audit(&mut tx, action, open.id, server, &open.reason).await?;
        tx.commit().await?;
        Ok(())
    }
}

/// Which history of the server is the right one from now on.
async fn know(
    tx: &mut SystemTx,
    server: &str,
    timeline: &str,
    restore_id: Option<Uuid>,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO infrastructure.recovery_state (server, timeline, restore_id)
         VALUES ($1, $2, $3)
         ON CONFLICT (server) DO UPDATE SET timeline = excluded.timeline,
             restore_id = excluded.restore_id, known_since = now()",
        server,
        timeline,
        restore_id
    )
    .execute(tx.conn())
    .await
    .map(drop)
}

async fn planned(tx: &mut SystemTx, server: &str) -> Result<Option<Planned>, RecoveryError> {
    let row = sqlx::query!(
        "SELECT id, reason, system, timeline, restore_id, contents
         FROM infrastructure.planned_upgrades WHERE server = $1 AND ended_at IS NULL FOR UPDATE",
        server
    )
    .fetch_optional(tx.conn())
    .await?;
    let Some(row) = row else { return Ok(None) };
    let contents = row.contents.map(serde_json::from_value).transpose();
    Ok(Some(Planned {
        id: row.id,
        reason: row.reason,
        was: Identity {
            system: row.system,
            timeline: row.timeline,
            restore_id: row.restore_id,
        },
        contents: contents.map_err(|_| RecoveryError::Data("contents of a database"))?,
    }))
}

async fn announced(tx: &mut SystemTx, server: &str) -> Result<Planned, RecoveryError> {
    planned(tx, server).await?.ok_or_else(|| {
        // Also when an older copy of the platform came back: that one does not know of it.
        RecoveryError::Refused(format!(
            "no upgrade of {server} was announced. If it already is another database, only \
             scripts/after-restore.sh can compare it"
        ))
    })
}

async fn audit(
    tx: &mut SystemTx,
    action: Action,
    id: Uuid,
    server: &str,
    reason: &str,
) -> Result<(), sqlx::Error> {
    let event = Event {
        action,
        actor: None,
        resource: ("planned_upgrade", id),
        tenant: Tenant::Platform,
        client: None,
        detail: json!({"name": server, "reason": reason}),
    };
    resellermail_audit::record(tx.conn(), event).await
}
