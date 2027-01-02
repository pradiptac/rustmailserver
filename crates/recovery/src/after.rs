//! What has to be done after a database went back in time, before anything works again.
//!
//! The platform and each mail server have databases of their own. If one goes back, they
//! contradict each other, and the workers would make the newer one like the older one:
//! destroy mailboxes that were kept, or open those that were closed. So this compares
//! them first. When in doubt it changes nothing and says so. It destroys nothing.
//!
//! Without `apply` it does the same in transactions that are rolled back, and asks the
//! mail servers for nothing but lists. With `apply` each step is stored together with
//! its report, so that it goes on where it was stopped. The new state of the databases
//! comes last: only that lets the workers and the API work again.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use resellermail_audit::{Action, Event};
use resellermail_mail_engine::{MailEngine, Movers};
use resellermail_rbac::{Db, SystemTx, Tenant};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{Gone, RecoveryError, plans};

pub(crate) const PLATFORM: &str = "platform";
/// Recorded by the billing worker, which alone has the key of the payment provider.
const PAYMENTS: &str = "payments";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteKind {
    /// Stays as it is until a person decides.
    Decide,
    /// A person has to look at it.
    Check,
    Changed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub kind: NoteKind,
    pub text: String,
}

impl std::fmt::Display for Note {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = match self.kind {
            NoteKind::Decide => "DECIDE",
            NoteKind::Check => "check ",
            NoteKind::Changed => "change",
        };
        write!(f, "{kind}  {}", self.text)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub step: String,
    pub notes: Vec<Note>,
}

/// Domains that a mail server passes on to another one, by server.
pub type Redirected = BTreeMap<String, BTreeSet<String>>;

#[derive(Clone, Debug)]
pub struct Options {
    pub apply: bool,
    /// The last change that came back, for servers that do not say it themselves.
    pub since: BTreeMap<String, OffsetDateTime>,
    /// `None`: nobody has looked.
    pub redirected: Option<Redirected>,
    /// Restored mail servers whose accounts have new numbers for IMAP.
    pub renumbered: BTreeSet<String>,
    /// Customers that the platform must not have any more. `None`: there is no list.
    pub gone: Option<Gone>,
    /// So many numbers of each series of documents are left out.
    pub series_jump: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing was restored.
    Nothing,
    /// Only looked.
    Looked,
    /// The rest needs these first.
    Waits(Vec<String>),
    Finished,
}

pub struct AfterRestore {
    pub(crate) db: Db,
    pub(crate) engines: BTreeMap<String, Arc<dyn MailEngine>>,
    /// Only the move worker has them.
    pub(crate) movers: Option<Arc<dyn Movers>>,
}

/// Which of the two knows more, for one mail server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Server {
    /// The platform went back further.
    Newer,
    /// The server went back to this time, further than the platform.
    Older(OffsetDateTime),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Restored {
    server: String,
    timeline: String,
    restore_id: Option<Uuid>,
    #[serde(with = "time::serde::rfc3339")]
    until: OffsetDateTime,
}

pub(crate) struct Situation {
    restored: Vec<Restored>,
    /// Mail servers in use.
    pub nodes: Vec<String>,
}

impl Situation {
    pub fn until(&self, server: &str) -> Option<OffsetDateTime> {
        let found = self.restored.iter().find(|r| r.server == server);
        found.map(|restored| restored.until)
    }
    /// How often the platform went back until now. Every restore gives its database the next
    /// timeline that its backups do not know, so this counts those after the moment, too.
    pub fn times_back(&self) -> i32 {
        let platform = self.restored.iter().find(|r| r.server == PLATFORM);
        let timeline = platform.and_then(|r| i32::from_str_radix(&r.timeline, 16).ok());
        timeline.map_or(1, |timeline| (timeline - 1).max(1))
    }
    pub fn platform(&self) -> Option<OffsetDateTime> {
        self.until(PLATFORM)
    }
    /// `None`: both are as they were.
    pub fn compare(&self, node: &str) -> Option<Server> {
        match (self.platform(), self.until(node)) {
            (None, None) => None,
            (Some(_), None) => Some(Server::Newer),
            (Some(platform), Some(node)) if node > platform => Some(Server::Newer),
            (_, Some(node)) => Some(Server::Older(node)),
        }
    }
}

/// One step: a transaction, and what it found.
pub(crate) struct Step {
    tx: SystemTx,
    name: String,
    pub apply: bool,
    pub notes: Vec<Note>,
}

impl Step {
    /// Outside of a recovery.
    pub const fn of(tx: SystemTx) -> Self {
        Self {
            tx,
            name: String::new(),
            apply: true,
            notes: Vec::new(),
        }
    }
    pub async fn commit(self) -> Result<(), sqlx::Error> {
        self.tx.commit().await
    }
    pub fn conn(&mut self) -> &mut sqlx::PgConnection {
        self.tx.conn()
    }
    pub fn note(&mut self, kind: NoteKind, text: impl Into<String>) {
        let text = text.into();
        self.notes.push(Note { kind, text });
    }
    pub fn check(&mut self, text: impl Into<String>) {
        self.note(NoteKind::Check, text);
    }
    /// `what` names the change in the audit log, `subject` what was changed. Belongs to
    /// the platform, because it can name mail servers.
    pub async fn changed(
        &mut self,
        what: &str,
        resource: (&'static str, Uuid),
        subject: &str,
        text: impl Into<String>,
    ) -> Result<(), sqlx::Error> {
        self.note(NoteKind::Changed, text);
        self.audit(what, resource, subject).await
    }
    pub async fn audit(
        &mut self,
        what: &str,
        resource: (&'static str, Uuid),
        subject: &str,
    ) -> Result<(), sqlx::Error> {
        let event = Event {
            action: Action::RecoveryChanged,
            actor: None,
            resource,
            tenant: Tenant::Platform,
            client: None,
            detail: json!({"change": what, "subject": subject}),
        };
        resellermail_audit::record(self.tx.conn(), event).await
    }
}

/// Stores the report of a step of the open recovery. `false`: there is none, or the step
/// is done already.
pub(crate) async fn record_step(
    conn: &mut sqlx::PgConnection,
    step: &str,
    notes: &[Note],
) -> Result<bool, sqlx::Error> {
    let stored = sqlx::query!(
        "INSERT INTO infrastructure.recovery_steps (recovery_id, step, report)
         SELECT id, $1, $2 FROM infrastructure.recoveries WHERE finished_at IS NULL
         ON CONFLICT DO NOTHING",
        step,
        sqlx::types::Json(notes) as _
    )
    .execute(conn)
    .await?;
    Ok(stored.rows_affected() > 0)
}

/// What the comparison of the payments has to know.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaymentsDue {
    /// When the platform went back.
    pub since: OffsetDateTime,
    /// `after-restore --apply` was begun, so the result can be stored.
    pub begun: bool,
    pub done: bool,
}

/// `None`: the platform was not restored, or everything is right again.
pub async fn payments_due(db: &Db) -> Result<Option<PaymentsDue>, RecoveryError> {
    let mut tx = db.begin_system().await?;
    let needed = sqlx::query_scalar!(
        r#"SELECT 'platform' = ANY(infrastructure.recovery_needed()) AS "needed!""#
    )
    .fetch_one(tx.conn())
    .await?;
    if !needed {
        return Ok(None);
    }
    let open = sqlx::query!(
        r#"SELECT r.servers, EXISTS (SELECT 1 FROM infrastructure.recovery_steps s
                                     WHERE s.recovery_id = r.id AND s.step = 'payments') AS "done!"
           FROM infrastructure.recoveries r WHERE r.finished_at IS NULL"#
    )
    .fetch_optional(tx.conn())
    .await?;
    if let Some(open) = open {
        let servers: Vec<Restored> = read(open.servers)?;
        if let Some(restored) = servers.into_iter().find(|r| r.server == PLATFORM) {
            return Ok(Some(PaymentsDue {
                since: restored.until,
                begun: true,
                done: open.done,
            }));
        }
    }
    let since = sqlx::query_scalar!(
        r#"SELECT nullif(current_setting('resellermail.restored_to', true), '')::timestamptz
               AS since"#
    )
    .fetch_one(tx.conn())
    .await?;
    Ok(Some(PaymentsDue {
        since: since.ok_or_else(|| RecoveryError::NoTime(PLATFORM.into()))?,
        begun: false,
        done: false,
    }))
}

/// Stores the result of the comparison.
pub async fn store_payments(db: &Db, notes: &[Note]) -> Result<bool, RecoveryError> {
    let mut tx = db.begin_system().await?;
    let stored = record_step(tx.conn(), PAYMENTS, notes).await?;
    tx.commit().await?;
    Ok(stored)
}

fn read<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, RecoveryError> {
    serde_json::from_value(value).map_err(|_| RecoveryError::Data("report of a recovery"))
}

impl AfterRestore {
    /// `engines` by the names of the mail servers.
    pub fn new(db: Db, engines: BTreeMap<String, Arc<dyn MailEngine>>) -> Self {
        Self {
            db,
            engines,
            movers: None,
        }
    }

    pub(crate) fn engine(&self, node: &str) -> Result<&dyn MailEngine, RecoveryError> {
        let engine = self.engines.get(node).map(|engine| &**engine);
        engine.ok_or_else(|| RecoveryError::NoKey(node.to_owned()))
    }

    /// Tells every report as soon as it is there.
    pub async fn run(
        &self,
        options: &Options,
        tell: &mut (dyn FnMut(&Report) + Send),
    ) -> Result<Outcome, RecoveryError> {
        let situation = self.situation(options).await?;
        if situation.restored.is_empty() {
            return Ok(Outcome::Nothing);
        }
        let mut run = Run {
            all: self,
            situation: &situation,
            options,
            recovery: None,
            done: BTreeMap::new(),
            tell,
        };
        run.open().await?;
        let mut waits = Vec::new();
        for restored in &situation.restored {
            if restored.server == PLATFORM {
                continue;
            }
            let step = format!("imap:{}", restored.server);
            if options.renumbered.contains(&restored.server) {
                run.step(&step, async |_| Ok(())).await?;
            } else if !run.done.contains_key(&step) {
                waits.push(format!("new numbers for IMAP on {}", restored.server));
            }
        }
        if let Some(since) = situation.platform() {
            run.gone(since).await?;
        }
        let failed = run.mail().await?;
        if situation.platform().is_some() && failed.is_empty() {
            run.mail_of_gone().await?;
        }
        run.imports().await?;
        run.mail_log().await?;
        waits.extend(failed);
        if let Some(since) = situation.platform() {
            run.platform(since).await?;
            match run.done.get(PAYMENTS) {
                Some(notes) => (run.tell)(&Report {
                    step: PAYMENTS.into(),
                    notes: notes.clone(),
                }),
                None => waits.push("the comparison of the payments".into()),
            }
        }
        if !options.apply {
            return Ok(Outcome::Looked);
        }
        waits.extend(self.passing_on().await?);
        if !waits.is_empty() {
            return Ok(Outcome::Waits(waits));
        }
        // Last, when every mailbox is where it belongs.
        run.step("given_plans", async |step| plans::beyond(step, None).await)
            .await?;
        run.finish().await?;
        Ok(Outcome::Finished)
    }

    async fn situation(&self, options: &Options) -> Result<Situation, RecoveryError> {
        let mut tx = self.db.begin_system().await?;
        let needed =
            sqlx::query_scalar!(r#"SELECT infrastructure.recovery_needed() AS "servers!""#)
                .fetch_one(tx.conn())
                .await?;
        // Such a database may be the right one, and then nothing has to be set right.
        let announced = sqlx::query_scalar!(
            "SELECT server FROM infrastructure.planned_upgrades WHERE ended_at IS NULL
             ORDER BY server LIMIT 1"
        )
        .fetch_optional(tx.conn())
        .await?;
        if let Some(server) = announced {
            return Err(RecoveryError::Announced(server));
        }
        // An old report says nothing about a restore after it.
        let silent = sqlx::query_scalar!(
            "SELECT server FROM infrastructure.backup_servers
             WHERE timeline IS NOT NULL AND reported_at < now() - interval '3 minutes'
               AND server NOT IN (SELECT name FROM infrastructure.mail_nodes WHERE status = 'removed')
             ORDER BY server LIMIT 1"
        )
        .fetch_optional(tx.conn())
        .await?;
        if let Some(server) = silent {
            return Err(RecoveryError::Silent(server));
        }
        let rows = sqlx::query!(
            r#"SELECT server AS "server!", timeline AS "timeline!", restore_id, restored_to FROM (
                   SELECT 'platform' AS server, infrastructure.own_timeline() AS timeline,
                       infrastructure.own_restore_id() AS restore_id,
                       nullif(current_setting('resellermail.restored_to', true), '')::timestamptz
                           AS restored_to
                   UNION ALL
                   SELECT server, timeline, restore_id, restored_to
                   FROM infrastructure.backup_servers WHERE server <> 'platform') s
               WHERE server = ANY($1) ORDER BY 1"#,
            &needed
        )
        .fetch_all(tx.conn())
        .await?;
        // A wrong time decides which side counts as the newer one, so it could open or close
        // everything the wrong way round.
        for (server, since) in &options.since {
            // Of the others nobody needs it. Without a time for a restored one it ends below.
            let Some(row) = rows.iter().find(|row| row.server == *server) else {
                continue;
            };
            let refused = if row.restored_to.is_some() {
                "it says itself how far it went back"
            } else if *since > OffsetDateTime::now_utc() {
                "that time has not come yet"
            } else {
                continue;
            };
            return Err(RecoveryError::Refused(format!(
                "--since {server}: {refused}"
            )));
        }
        let mut restored = Vec::new();
        for row in rows {
            let until = row.restored_to.or(options.since.get(&row.server).copied());
            restored.push(Restored {
                until: until.ok_or_else(|| RecoveryError::NoTime(row.server.clone()))?,
                server: row.server,
                timeline: row.timeline,
                restore_id: row.restore_id,
            });
        }
        let nodes = sqlx::query_scalar!(
            "SELECT name FROM infrastructure.mail_nodes WHERE status <> 'removed' ORDER BY name"
        )
        .fetch_all(tx.conn())
        .await?;
        Ok(Situation { restored, nodes })
    }
}

pub(crate) struct Run<'a> {
    pub all: &'a AfterRestore,
    pub situation: &'a Situation,
    pub options: &'a Options,
    recovery: Option<Uuid>,
    done: BTreeMap<String, Vec<Note>>,
    tell: &'a mut (dyn FnMut(&Report) + Send),
}

/// For whole tables. Nobody waits for this connection: the platform is locked, and a
/// person looks on.
pub async fn unhurried(db: &Db) -> Result<SystemTx, sqlx::Error> {
    let mut tx = db.begin_system().await?;
    sqlx::query!("SET LOCAL statement_timeout = 0")
        .execute(tx.conn())
        .await?;
    Ok(tx)
}

impl Run<'_> {
    /// Finds the recovery that was begun, or begins one.
    async fn open(&mut self) -> Result<(), RecoveryError> {
        let mut tx = self.all.db.begin_system().await?;
        // One at a time.
        sqlx::query!("SELECT pg_advisory_xact_lock(hashtextextended('after_restore', 0))")
            .execute(tx.conn())
            .await?;
        let open = sqlx::query!(
            "SELECT id, servers FROM infrastructure.recoveries WHERE finished_at IS NULL"
        )
        .fetch_optional(tx.conn())
        .await?;
        if let Some(open) = open {
            if read::<Vec<Restored>>(open.servers)? == self.situation.restored {
                self.recovery = Some(open.id);
            } else if self.options.apply {
                // Something was restored again: nothing that was done counts.
                sqlx::query!(
                    "UPDATE infrastructure.recoveries SET finished_at = now() WHERE id = $1",
                    open.id
                )
                .execute(tx.conn())
                .await?;
            }
        }
        if self.recovery.is_none() && self.options.apply {
            let id = sqlx::query_scalar!(
                "INSERT INTO infrastructure.recoveries (servers) VALUES ($1) RETURNING id",
                sqlx::types::Json(&self.situation.restored) as _
            )
            .fetch_one(tx.conn())
            .await?;
            self.recovery = Some(id);
        }
        if let Some(id) = self.recovery {
            let steps = sqlx::query!(
                "SELECT step, report FROM infrastructure.recovery_steps WHERE recovery_id = $1",
                id
            )
            .fetch_all(tx.conn())
            .await?;
            for step in steps {
                self.done.insert(step.step, read(step.report)?);
            }
        }
        tx.commit().await?;
        Ok(())
    }

    /// Does one step, unless it was done before, and tells its report.
    pub async fn step(
        &mut self,
        name: &str,
        work: impl AsyncFnOnce(&mut Step) -> Result<(), RecoveryError>,
    ) -> Result<(), RecoveryError> {
        let notes = if let Some(notes) = self.done.get(name) {
            notes.clone()
        } else {
            let mut step = Step {
                tx: unhurried(&self.all.db).await?,
                name: name.to_owned(),
                apply: self.options.apply,
                notes: Vec::new(),
            };
            work(&mut step).await?;
            if step.apply {
                if !record_step(step.tx.conn(), &step.name, &step.notes).await? {
                    return Err(RecoveryError::Twice);
                }
                step.tx.commit().await?;
                self.done.insert(step.name, step.notes.clone());
            }
            step.notes
        };
        if !notes.is_empty() {
            (self.tell)(&Report {
                step: name.to_owned(),
                notes,
            });
        }
        Ok(())
    }

    async fn finish(&mut self) -> Result<(), RecoveryError> {
        let mut tx = self.all.db.begin_system().await?;
        for restored in &self.situation.restored {
            sqlx::query!(
                "INSERT INTO infrastructure.recovery_state (server, timeline, restore_id)
                 VALUES ($1, $2, $3)
                 ON CONFLICT (server) DO UPDATE SET timeline = excluded.timeline,
                     restore_id = excluded.restore_id, known_since = now()",
                restored.server,
                restored.timeline,
                restored.restore_id
            )
            .execute(tx.conn())
            .await?;
        }
        let id = self.recovery.ok_or(RecoveryError::Twice)?;
        let ended = sqlx::query!(
            "UPDATE infrastructure.recoveries SET finished_at = now()
             WHERE id = $1 AND finished_at IS NULL",
            id
        )
        .execute(tx.conn())
        .await?;
        if ended.rows_affected() == 0 {
            return Err(RecoveryError::Twice);
        }
        // One of the two has older rules now than the other. The worker writes them at once, and
        // does not wait for its daily comparison.
        sqlx::query!("INSERT INTO mail.rules_due (customer_id) SELECT customer_id FROM mail.rules")
            .execute(tx.conn())
            .await?;
        sqlx::query!("UPDATE mail.rules SET next_run_at = now()")
            .execute(tx.conn())
            .await?;
        // The database has the alarms that were open at its moment. Their ends were told
        // before, or nobody will tell them: on a new machine the monitoring is new as well.
        // One that is still true is reported again within minutes, and is open again then.
        if self.situation.restored.iter().any(|r| r.server == PLATFORM) {
            sqlx::query!(
                "UPDATE monitoring.service_alerts
                 SET resolved_at = greatest(seen_at, started_at), end_unknown = true
                 WHERE resolved_at IS NULL"
            )
            .execute(tx.conn())
            .await?;
        }
        let event = Event {
            action: Action::RecoveryFinished,
            actor: None,
            resource: ("recovery", id),
            tenant: Tenant::Platform,
            client: None,
            detail: json!({"servers": self.situation.restored}),
        };
        resellermail_audit::record(tx.conn(), event).await?;
        tx.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_restore_of_the_platform_counts() {
        for (timeline, times) in [
            ("00000001", 1),
            ("00000002", 1),
            ("00000003", 2),
            ("0000000B", 10),
        ] {
            let situation = Situation {
                restored: vec![Restored {
                    server: PLATFORM.into(),
                    timeline: timeline.into(),
                    restore_id: None,
                    until: OffsetDateTime::UNIX_EPOCH,
                }],
                nodes: Vec::new(),
            };
            assert_eq!(situation.times_back(), times, "{timeline}");
        }
    }
}
