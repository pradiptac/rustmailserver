use resellermail_core::{Page, PageRequest};
use resellermail_rbac::{Db, Identity, Permission, ScopedTx};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::RecoveryError;

macro_rules! words {
    ($(#[$meta:meta])* $name:ident { $($(#[$inner:meta])* $variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($(#[$inner])* $variant),+ }

        impl $name {
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }
            fn parse(text: &str) -> Result<Self, RecoveryError> {
                match text { $($text => Ok(Self::$variant),)+ _ => Err(RecoveryError::Data(stringify!($name))) }
            }
        }
    };
}

words!(BackupKind {
    /// Everything.
    Full = "full",
    /// What has changed since the last full one.
    Differential = "differential",
    /// Whether the log of changes has a gap.
    LogCheck = "log_check",
    /// A backup was restored into an empty server and looked at.
    TestRestore = "test_restore",
    /// Settings, certificates and the data of the webmail.
    Files = "files",
});

words!(BackupResult {
    Ok = "ok",
    Failed = "failed",
});

#[derive(Debug, Serialize, ToSchema)]
pub struct LastJob {
    pub kind: BackupKind,
    pub result: BackupResult,
    #[serde(with = "time::serde::rfc3339")]
    pub finished_at: OffsetDateTime,
    /// Why it failed, in one word.
    pub error: Option<String>,
}

/// The database of the platform or of one mail server, and what could be restored of it.
#[derive(Debug, Serialize, ToSchema)]
pub struct BackupServer {
    /// `platform`, the name of a mail server, or `files` for settings, certificates and
    /// the data of the webmail.
    pub server: String,
    /// The last sign of life of its backup container. Empty: there has never been one,
    /// so there is no backup.
    #[serde(with = "time::serde::rfc3339::option")]
    pub reported_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_backup_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub next_backup_at: Option<OffsetDateTime>,
    /// Everything up to here is in the storage. Never set for `files`.
    #[serde(with = "time::serde::rfc3339::option")]
    pub log_archived_until: Option<OffsetDateTime>,
    pub log_files_waiting: Option<i32>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub oldest_restorable: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub newest_restorable: Option<OffsetDateTime>,
    pub stored_bytes: Option<i64>,
    /// Size of the storage that all servers share, if it is limited.
    pub storage_bytes: Option<i64>,
    /// The latest of each kind that has run.
    pub last_jobs: Vec<LastJob>,
    /// The database went back in time, and `after-restore` has not finished. Until then
    /// nothing in the platform can be changed.
    pub recovery_needed: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BackupJob {
    pub id: Uuid,
    pub server: String,
    pub kind: BackupKind,
    pub result: BackupResult,
    #[serde(with = "time::serde::rfc3339")]
    pub started_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub finished_at: OffsetDateTime,
    /// What the storage held for this server afterwards. Of `files`, the size of the copy.
    pub stored_bytes: Option<i64>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub oldest_restorable: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub newest_restorable: Option<OffsetDateTime>,
    /// Why it failed, in one word.
    pub error: Option<String>,
}

#[derive(Debug, Default)]
pub struct JobFilter {
    pub server: Option<String>,
    pub kind: Option<BackupKind>,
    pub result: Option<BackupResult>,
}

/// What administrators of the platform can see.
#[derive(Clone)]
pub struct Backups {
    db: Db,
}

impl Backups {
    pub const fn new(db: Db) -> Self {
        Self { db }
    }

    async fn begin(&self, actor: &Identity) -> Result<ScopedTx, RecoveryError> {
        actor.require(Permission::BackupsRead)?;
        Ok(self.db.begin(actor.scope()).await?)
    }

    /// Every server that should have a backup, also those that never had one.
    pub async fn servers(&self, actor: &Identity) -> Result<Vec<BackupServer>, RecoveryError> {
        let mut tx = self.begin(actor).await?;
        let all = tx.scope().filter().all;
        let rows = sqlx::query!(
            r#"SELECT e.server AS "server!", b.reported_at AS "reported_at?", b.next_backup_at,
                   b.log_archived_until, b.log_files_waiting, b.oldest_restorable,
                   b.newest_restorable, b.stored_bytes, b.storage_bytes,
                   (SELECT max(j.finished_at) FROM infrastructure.backup_jobs j
                    WHERE j.server = e.server AND j.result = 'ok'
                      AND j.kind IN ('full', 'differential', 'files')) AS last_backup_at,
                   e.server = ANY (infrastructure.recovery_needed()) AS "recovery_needed!"
               FROM (SELECT 1 AS place, 'platform' AS server
                     UNION ALL SELECT 2, n.name FROM infrastructure.mail_nodes n
                     WHERE n.status <> 'removed'
                     UNION ALL SELECT 3, 'files') e
               LEFT JOIN infrastructure.backup_servers b USING (server)
               WHERE $1 ORDER BY e.place, e.server"#,
            all
        )
        .fetch_all(tx.conn())
        .await?;
        let jobs = sqlx::query!(
            "SELECT DISTINCT ON (server, kind) server, kind, result, finished_at, error
             FROM infrastructure.backup_jobs WHERE $1 ORDER BY server, kind, finished_at DESC",
            all
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        rows.into_iter()
            .map(|row| {
                let last_jobs = jobs
                    .iter()
                    .filter(|job| job.server == row.server)
                    .map(|job| {
                        Ok(LastJob {
                            kind: BackupKind::parse(&job.kind)?,
                            result: BackupResult::parse(&job.result)?,
                            finished_at: job.finished_at,
                            error: job.error.clone(),
                        })
                    })
                    .collect::<Result<_, RecoveryError>>()?;
                Ok(BackupServer {
                    server: row.server,
                    reported_at: row.reported_at,
                    last_backup_at: row.last_backup_at,
                    next_backup_at: row.next_backup_at,
                    log_archived_until: row.log_archived_until,
                    log_files_waiting: row.log_files_waiting,
                    oldest_restorable: row.oldest_restorable,
                    newest_restorable: row.newest_restorable,
                    stored_bytes: row.stored_bytes,
                    storage_bytes: row.storage_bytes,
                    last_jobs,
                    recovery_needed: row.recovery_needed,
                })
            })
            .collect()
    }

    /// Newest first.
    pub async fn jobs(
        &self,
        actor: &Identity,
        filter: &JobFilter,
        page: PageRequest,
    ) -> Result<Page<BackupJob>, RecoveryError> {
        let mut tx = self.begin(actor).await?;
        let rows = sqlx::query!(
            "SELECT id, server, kind, result, started_at, finished_at, stored_bytes,
                 oldest_restorable, newest_restorable, error
             FROM infrastructure.backup_jobs
             WHERE $1 AND ($2::uuid IS NULL OR id < $2) AND ($3::text IS NULL OR server = $3)
               AND ($4::text IS NULL OR kind = $4) AND ($5::text IS NULL OR result = $5)
             ORDER BY id DESC LIMIT $6",
            tx.scope().filter().all,
            page.before,
            filter.server,
            filter.kind.map(BackupKind::as_str),
            filter.result.map(BackupResult::as_str),
            page.limit + 1
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        let jobs = rows
            .into_iter()
            .map(|row| {
                Ok(BackupJob {
                    id: row.id,
                    server: row.server,
                    kind: BackupKind::parse(&row.kind)?,
                    result: BackupResult::parse(&row.result)?,
                    started_at: row.started_at,
                    finished_at: row.finished_at,
                    stored_bytes: row.stored_bytes,
                    oldest_restorable: row.oldest_restorable,
                    newest_restorable: row.newest_restorable,
                    error: row.error,
                })
            })
            .collect::<Result<Vec<_>, RecoveryError>>()?;
        Ok(Page::from_rows(jobs, page.limit, |job| job.id))
    }
}
