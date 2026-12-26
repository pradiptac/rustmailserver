//! Old mail that customers bring along from another provider: the workflow, and what
//! customers are told. How the old mailbox is read is in `resellermail_mail_source`, and what
//! our mail server is asked for is behind [`resellermail_mail_engine::Importer`].
//!
//! Nothing here deletes or changes mail, neither there nor here.

mod emails;
mod look_after;
mod notes;
mod place;
mod turn;
mod work;

pub use emails::{Notice, Unhappy, tell};
pub use work::{Pace, Parts, Tokens, Worker};

use uuid::Uuid;

/// An import goes on for so long after our MX was seen: other servers can still know the old one.
pub const DAYS_AFTER_SWITCH: i32 = 14;
/// A password that the old provider refused is deleted after this time.
pub const DAYS_AFTER_REFUSAL: i32 = 7;
/// No password is kept longer than this.
pub const DAYS_OF_PASSWORD: i32 = 60;
/// Without a sign of life for this long, the worker counts as stopped.
pub const SILENCE_SECONDS: f64 = 120.0;

/// Goes into the seal of the password, so that one copied to another row cannot be opened.
pub fn password_context(import_mailbox: Uuid) -> String {
    format!("import-mailbox:{import_mailbox}")
}
