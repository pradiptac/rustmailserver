//! The way of the mail of domains that have moved. A server that goes back to before a
//! move no longer passes the domain on: it would refuse its mail, or keep it in its old
//! copy. Only the move worker has keys to change that, so it does this part, as the billing
//! worker compares the payments. `after-restore` waits for it, and the restored server is
//! closed until then: whoever sends mail to it tries again later.

use std::{collections::BTreeSet, sync::Arc};

use resellermail_audit::{Action, Event};
use resellermail_mail_engine::{Movers, PassOn};
use resellermail_rbac::Tenant;
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    AfterRestore, Note, NoteKind, RecoveryError,
    after::{Situation, record_step},
};

/// Whether a held move can go on, if its servers went back to these times.
pub(crate) fn can_go_on(
    status: &str,
    redirected_at: Option<OffsetDateTime>,
    opened_at: Option<OffsetDateTime>,
    source: Option<OffsetDateTime>,
    target: Option<OffsetDateTime>,
) -> bool {
    let after = |until: Option<OffsetDateTime>, step: Option<OffsetDateTime>| {
        until.is_none_or(|until| step.is_some_and(|step| until > step))
    };
    match status {
        // The old copy only waits for its end.
        "opened" => after(target, opened_at),
        // The last copy makes the new server like the old one, which may have less by now.
        "redirecting" => target.is_none() && after(source, redirected_at),
        // Only the copy at the target is taken away.
        "cancelled" => target.is_none(),
        _ => source.is_none() && target.is_none(),
    }
}

/// A domain whose mail a restored server has to pass on again.
struct Due {
    domain: Uuid,
    name: String,
    from: String,
    to: String,
    accepts: bool,
}

impl Due {
    fn step(&self) -> String {
        format!("passed_on:{}:{}", self.domain, self.from)
    }
}

/// Of the open recovery. Not those for which a person has to decide first, and nothing as
/// long as the comparison of the domain is not done.
async fn due(conn: &mut sqlx::PgConnection) -> Result<Vec<Due>, sqlx::Error> {
    sqlx::query_as!(
        Due,
        r#"WITH back AS (
               SELECT r.id AS recovery, s.server FROM infrastructure.recoveries r,
                   jsonb_to_recordset(r.servers) s(server text)
               WHERE r.finished_at IS NULL)
           SELECT DISTINCT d.id AS domain, d.name, s.name AS "from", t.name AS "to",
               NOT mail.domain_refuses_mail(d.id) AS "accepts!"
           FROM back b JOIN infrastructure.mail_nodes s ON s.name = b.server
           JOIN infrastructure.mail_moves m ON m.source_node_id = s.id
           JOIN mail.domains d ON d.id = m.domain_id
           JOIN infrastructure.mail_nodes t
               ON t.id = CASE m.status WHEN 'redirecting' THEN m.target_node_id
                                       ELSE d.mail_node_id END
           WHERE d.status = 'active' AND s.status <> 'removed'
             AND CASE m.status
                 -- The new server has the newest mail already, but the domain opens there later.
                 WHEN 'redirecting' THEN m.redirected_at IS NOT NULL AND d.mail_node_id = s.id
                     AND NOT EXISTS (SELECT 1 FROM back o WHERE o.server IN ('platform', t.name))
                 WHEN 'opened' THEN m.target_node_id = t.id AND d.moving_since IS NULL
                 -- A person ended it with `settle`, and names in the DNS live on.
                 WHEN 'finished' THEN t.id <> s.id AND d.moving_since IS NULL
                     AND m.opened_at > now() - interval '7 days'
                 ELSE false END
             AND (NOT EXISTS (SELECT 1 FROM back o WHERE o.server IN ('platform', t.name))
                  OR EXISTS (SELECT 1 FROM infrastructure.recovery_steps c
                             WHERE c.recovery_id = b.recovery AND c.step = 'domain:' || d.id))
             AND NOT EXISTS (
                 SELECT 1 FROM infrastructure.recovery_steps c WHERE c.recovery_id = b.recovery
                 AND c.step = 'passed_on:' || d.id || ':' || s.name)
           ORDER BY d.name, 3"#
    )
    .fetch_all(conn)
    .await
}

impl AfterRestore {
    /// With the keys of the move worker, which alone can change what a server passes on.
    #[must_use]
    pub fn with_movers(mut self, movers: Arc<dyn Movers>) -> Self {
        self.movers = Some(movers);
        self
    }

    /// What `after-restore` still waits for.
    pub(crate) async fn passing_on(&self) -> Result<Vec<String>, RecoveryError> {
        let mut tx = self.db.begin_system().await?;
        let due = due(tx.conn()).await?;
        Ok(due
            .into_iter()
            .map(|due| {
                format!(
                    "{} has to pass on the mail for {} to {} (the move worker does it, with \
                     the keys in .env.move)",
                    due.from, due.name, due.to
                )
            })
            .collect())
    }

    /// Lets restored servers pass on the mail of domains that have moved away. After
    /// `after-restore --apply` was begun; before that, nothing is known to be due.
    pub async fn pass_on(&self) -> Result<Vec<Note>, RecoveryError> {
        let mut tx = self.db.begin_system().await?;
        let due = due(tx.conn()).await?;
        tx.commit().await?;
        let mut notes = Vec::new();
        for due in due {
            let way = PassOn {
                domain_id: due.domain,
                domain: due.name.clone(),
                to: due.to.clone(),
                accepts: due.accepts,
                from: [due.from.clone()].into(),
                copies: false,
            };
            self.set_way(&way).await?;
            let note = Note {
                kind: NoteKind::Changed,
                text: format!(
                    "{}: {} passes its mail on to {} again.",
                    due.name, due.from, due.to
                ),
            };
            let mut tx = self.db.begin_system().await?;
            if !record_step(tx.conn(), &due.step(), std::slice::from_ref(&note)).await? {
                return Err(RecoveryError::Twice);
            }
            let event = Event {
                action: Action::RecoveryChanged,
                actor: None,
                resource: ("domain", due.domain),
                tenant: Tenant::Platform,
                client: None,
                detail: json!({"change": "domain_passed_on", "subject": due.name,
                    "server": due.from, "to": due.to}),
            };
            resellermail_audit::record(tx.conn(), event).await?;
            tx.commit().await?;
            notes.push(note);
        }
        Ok(notes)
    }

    async fn set_way(&self, way: &PassOn) -> Result<(), RecoveryError> {
        let movers = self.movers.as_ref().ok_or_else(|| {
            RecoveryError::Refused("only the move worker can change what a server passes on".into())
        })?;
        let done = movers.pass_on(way).await;
        done.map_err(|error| RecoveryError::Mail {
            node: way.to.clone(),
            error,
        })
    }

    /// For a domain that a person has settled on `to`. Without the keys of the move worker
    /// the way stays as it is.
    pub(crate) async fn all_to(
        &self,
        conn: &mut sqlx::PgConnection,
        (domain, name): (Uuid, &str),
        to: &str,
        from: BTreeSet<String>,
    ) -> Result<(), RecoveryError> {
        if self.movers.is_none() {
            return Ok(());
        }
        let accepts = sqlx::query_scalar!(
            r#"SELECT NOT mail.domain_refuses_mail($1) AS "accepts!""#,
            domain
        )
        .fetch_one(conn)
        .await?;
        self.set_way(&PassOn {
            domain_id: domain,
            domain: name.to_owned(),
            to: to.to_owned(),
            accepts,
            from,
            copies: true,
        })
        .await
    }
}

/// What the report says about a held move.
pub(crate) struct Held {
    pub name: String,
    pub source: String,
    pub target: String,
    pub status: String,
    pub redirected_at: Option<OffsetDateTime>,
    pub opened_at: Option<OffsetDateTime>,
}

impl Held {
    /// The servers that went back too far for the move to go on.
    pub fn restored<'a>(&'a self, until: &[(&'a str, OffsetDateTime)]) -> Vec<&'a str> {
        let of = |server: &str| {
            let found = until.iter().find(|(name, _)| *name == server);
            found.map(|(_, until)| *until)
        };
        let (source, target) = (of(&self.source), of(&self.target));
        if can_go_on(
            &self.status,
            self.redirected_at,
            self.opened_at,
            source,
            target,
        ) {
            return Vec::new();
        }
        [(&self.source, source), (&self.target, target)]
            .into_iter()
            .filter_map(|(name, until)| until.map(|_| name.as_str()))
            .collect()
    }

    /// Why it cannot go on, and what to do instead.
    pub fn refusal(&self, restored: &[&str]) -> String {
        let (name, source) = (&self.name, &self.source);
        let mut text = format!(
            "The move cannot go on, because {} went back to before what it has done. Say where the \
             domain belongs: scripts/after-restore.sh settle {name} --on SERVER",
            restored.join(" and ")
        );
        if ["planned", "copying", "closing"].contains(&self.status.as_str()) {
            text.push_str(&format!(
                ". With --on {source} it stays where it is, and you can plan the move again"
            ));
        }
        text
    }

    pub fn note(&self, situation: &Situation) -> String {
        let (name, source, target) = (&self.name, &self.source, &self.target);
        let state = match self.status.as_str() {
            "planned" => "was planned",
            "copying" => "was being copied",
            "closing" => "was closed for the last copy, so nobody can sign in",
            "redirecting" => "was on its way, so nobody can sign in",
            "opened" => "works on the new server, and the old copy is still there",
            _ => "was cancelled, and what is left on the new server is still there",
        };
        let times: Vec<(&str, OffsetDateTime)> = [source, target]
            .into_iter()
            .filter_map(|node| Some((node.as_str(), situation.until(node)?)))
            .collect();
        let restored = self.restored(&times);
        let next = if restored.is_empty() {
            format!(
                "It can go on: scripts/after-restore.sh settle {name} --go-on. Or say where the \
                 domain belongs, and the move ends: scripts/after-restore.sh settle {name} \
                 --on SERVER"
            )
        } else {
            self.refusal(&restored)
        };
        format!("{name}: its move from {source} to {target} is held. It {state}. {next}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_move_goes_on_only_with_servers_that_know_of_it() {
        let at = |hour| Some(OffsetDateTime::UNIX_EPOCH + time::Duration::hours(hour));
        // Redirected at 5, opened at 6.
        for (status, source, target, can) in [
            ("planned", None, None, true),
            ("copying", at(9), None, false),
            ("closing", None, at(9), false),
            ("cancelled", at(1), None, true),
            ("cancelled", None, at(1), false),
            ("redirecting", None, None, true),
            ("redirecting", at(4), None, false),
            ("redirecting", at(9), None, true),
            ("redirecting", None, at(9), false),
            ("opened", at(1), None, true),
            ("opened", at(1), at(7), true),
            ("opened", None, at(5), false),
        ] {
            let found = can_go_on(status, at(5), at(6), source, target);
            assert_eq!(found, can, "{status} {source:?} {target:?}");
        }
        // Not redirected yet, so the old server has everything that it had.
        assert!(!can_go_on("redirecting", None, None, at(4), None));
    }
}
