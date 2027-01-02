//! Backups as the platform sees them, and setting everything right after a database
//! was restored. The backups themselves are made by containers that the platform cannot
//! reach: see `infrastructure/backup`.

mod after;
mod backups;
mod clock;
mod decide;
mod gone;
mod groups;
mod handovers;
mod imports;
mod lost_mail;
mod mail;
mod pairing;
mod pass_on;
mod plans;
mod platform;
mod second;
mod upgrade;

pub use after::{
    AfterRestore, Note, NoteKind, Options, Outcome, PaymentsDue, Redirected, Report, payments_due,
    store_payments,
};
pub use backups::{BackupJob, BackupKind, BackupResult, BackupServer, Backups, JobFilter, LastJob};
pub use clock::{Confirmed, confirm_clock};
pub use decide::{Adopted, Place};
pub use gone::Gone;
pub use lost_mail::{LostMail, Place as MailboxPlace, Request};
pub use upgrade::{Contents, Identity, Upgrades};

use resellermail_mail_engine::MailError;
use resellermail_rbac::RbacError;

#[derive(Debug, thiserror::Error)]
pub enum RecoveryError {
    #[error(transparent)]
    Rbac(#[from] RbacError),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("unexpected value in the database: {0}")]
    Data(&'static str),
    #[error("mail server {node}: {error}")]
    Mail { node: String, error: MailError },
    #[error("there are no settings for the mail server {0}")]
    NoKey(String),
    /// Its last report is older than three minutes.
    #[error(
        "the backup container of {0} does not report, so nobody knows whether {0} was restored"
    )]
    Silent(String),
    #[error("{0} was restored, but not by scripts/restore.sh: say until when with --since")]
    NoTime(String),
    #[error(
        "an upgrade of the database of {0} was announced. End it with \
         `scripts/accept-database.sh accept {0}`, with `cancel {0}` if nothing was upgraded, or \
         with `lost {0}` if something is missing or it was restored"
    )]
    Announced(String),
    #[error("another after-restore runs")]
    Twice,
    /// A person asked for something that does not fit.
    #[error("{0}")]
    Refused(String),
}
