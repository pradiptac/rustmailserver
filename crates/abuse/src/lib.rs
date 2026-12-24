//! Protection against abuse: what mailboxes send, mailboxes that look stolen, complaints
//! of others, and blocklists.
//!
//! The monitoring worker takes in the events of the mail servers ([`take`]), looks at the
//! figures ([`Detector`]), reads the reports of others ([`read_reports`]) and asks the
//! blocklists ([`check_blocklists`]). [`Abuse`] is what signed-in users see and do.
//!
//! Neither contents nor subjects are stored, and recipients only as numbers.

mod block;
mod blocklists;
mod cases;
mod clean;
mod detect;
mod emails;
mod events;
mod judge;
mod reports;

pub use block::block_again;
pub use blocklists::{BlocklistEntry, BlocklistState, Lists, Lookup, check_blocklists};
pub use cases::{
    Abuse, Case, CaseChange, CaseCustomer, CaseDetail, CaseEvent, CaseFilter, CaseKind,
    CaseMailbox, CaseState, DmarcDay, NewBlock, Sending, SendingCounts, SendingDay, SendingHour,
    Severity,
};
pub use clean::clean_up;
pub use detect::Detector;
pub use events::{IngestError, Taken, take};
pub use reports::{ReportsError, read_reports};

use resellermail_rbac::RbacError;
use resellermail_tenants::TenantError;

#[derive(Debug, thiserror::Error)]
pub enum AbuseError {
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    Forbidden(&'static str),
    #[error("{0}")]
    Conflict(&'static str),
    #[error("{message}")]
    Invalid {
        field: &'static str,
        message: &'static str,
    },
    #[error(transparent)]
    Rbac(#[from] RbacError),
    #[error(transparent)]
    Tenant(#[from] TenantError),
    #[error(transparent)]
    Queue(#[from] resellermail_notifications::QueueError),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("unexpected value in the database: {0}")]
    Data(&'static str),
}
