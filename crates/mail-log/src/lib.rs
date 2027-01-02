//! "Where is my email?": what became of each message for each recipient, and who signed in to
//! which mailbox. Neither subjects nor contents.
//!
//! The mail servers report it to a webhook of its own ([`take`]), so that a full or slow log
//! never holds up the reports that find stolen mailboxes. Nothing here decides anything: no
//! bill and no block comes from a log that can have gaps.

mod cancelled;
mod event;
mod fate;
mod intake;
mod people;
mod read;
mod refusal;
mod refused;
mod seen;
mod story;

pub use cancelled::{cancelled, cancelling, not_cancelled, unfinished};
pub use fate::{Reason, State};
pub use intake::{IngestError, Taken, take};
pub use people::{SignInResult, WEBMAIL, Way};
pub use read::{
    Answer, Direction, Gap, Known, LastSignIn, LogError, MailLog, Message, MessagePage, Messages,
    Period, Search, SeenCountry, SignIn, SignIns, UnknownAddress, UnknownAddresses,
};
pub use seen::{YEARS_KEPT, learn};

use resellermail_rbac::Db;

/// Tables for the next days, and nothing that is older than `keep` days. Can be repeated at any
/// time. `true` if there is more to do.
pub async fn turn_days(db: &Db, keep: u16) -> Result<bool, sqlx::Error> {
    make_days(db).await?;
    let mut tx = db.begin_system().await?;
    // Only needed until the reports that follow.
    sqlx::query!(
        "WITH a AS (DELETE FROM trace.batches WHERE at < now() - interval '1 day'
                    AND (SELECT infrastructure.time_is_sure())),
              b AS (DELETE FROM trace.unproven WHERE at < now() - interval '2 days'
                    AND (SELECT infrastructure.time_is_sure())),
              c AS (DELETE FROM trace.lists_written_to WHERE at < now() - interval '2 days'
                    AND (SELECT infrastructure.time_is_sure())),
              d AS (DELETE FROM trace.cancelled WHERE at < now() - make_interval(days => $1)
                    AND (SELECT infrastructure.time_is_sure())),
              -- Of the last hour, only for a warning.
              e AS (DELETE FROM trace.wrong_networks WHERE last_at < now() - interval '7 days'
                    AND (SELECT infrastructure.time_is_sure())),
              f AS (DELETE FROM trace.refused_addresses WHERE hour < now() - interval '2 days'
                    AND (SELECT infrastructure.time_is_sure()))
         DELETE FROM trace.gaps WHERE to_at < now() - make_interval(days => $1)
             AND (SELECT infrastructure.time_is_sure())",
        i32::from(keep)
    )
    .execute(tx.conn())
    .await?;
    tx.commit().await?;
    seen::forget(db).await?;
    let mut tx = db.begin_system().await?;
    let more = sqlx::query_scalar!(r#"SELECT trace.drop_day($1) AS "more!""#, i32::from(keep))
        .fetch_one(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(more)
}

/// Also for the intake, if the worker that does this has been away for a week.
async fn make_days(db: &Db) -> Result<(), sqlx::Error> {
    let mut tx = db.begin_system().await?;
    sqlx::query!("SELECT trace.make_days()")
        .execute(tx.conn())
        .await?;
    tx.commit().await
}
