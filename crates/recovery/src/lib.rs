//! Backups as the platform sees them, and setting everything right after a database
//! was restored. The backups themselves are made by containers that the platform cannot
//! reach: see `infrastructure/backup`.

mod backups;

pub use backups::{BackupJob, BackupKind, BackupResult, BackupServer, Backups, JobFilter, LastJob};

use resellermail_rbac::RbacError;

#[derive(Debug, thiserror::Error)]
pub enum RecoveryError {
    #[error(transparent)]
    Rbac(#[from] RbacError),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("unexpected value in the database: {0}")]
    Data(&'static str),
}
