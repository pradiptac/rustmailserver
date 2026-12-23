//! Outgoing account emails: a queue in PostgreSQL and SMTP delivery.
//!
//! Payloads contain links that sign a person in, so they are encrypted and
//! erased as soon as they are handled.

mod envelope;
mod mailer;

pub use envelope::{Envelope, PRODUCT};
pub use mailer::{Mailer, MailerError};

use resellermail_core::UserId;
use resellermail_crypto::{CryptoError, Sealer};
use resellermail_rbac::{Db, SystemTx};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

const MAX_ATTEMPTS: i16 = 8;

#[derive(Debug, thiserror::Error)]
pub enum QueueError {
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Crypto(#[from] CryptoError),
    #[error("malformed payload")]
    Payload(#[from] serde_json::Error),
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Message {
    pub to: String,
    pub subject: String,
    pub text: String,
    /// Shown as the sender instead of the configured name. The address stays.
    #[serde(default)]
    pub from_name: Option<String>,
}

/// Work for the notification worker.
#[derive(Serialize, Deserialize)]
pub enum Job {
    Message(Message),
    /// Someone asked for a password reset for this address, which may not exist.
    ResetRequest {
        email: String,
    },
}

pub struct Claimed {
    pub id: Uuid,
    /// 1 for the first try.
    pub attempt: i16,
    pub job: Result<Job, QueueError>,
}

fn context(id: Uuid) -> String {
    format!("outgoing_email:{id}")
}

/// Queues a job in the caller's transaction.
pub async fn enqueue(
    conn: &mut PgConnection,
    sealer: &Sealer,
    user: Option<UserId>,
    job: &Job,
) -> Result<(), QueueError> {
    let id = Uuid::now_v7();
    let payload = sealer.seal(&context(id), &serde_json::to_vec(job)?)?;
    let kind = match job {
        Job::Message(_) => "message",
        Job::ResetRequest { .. } => "reset_request",
    };
    sqlx::query!(
        "INSERT INTO identity.outgoing_emails (id, kind, user_id, payload) VALUES ($1, $2, $3, $4)",
        id,
        kind,
        user.map(UserId::as_uuid),
        payload,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Takes the next due job and hides it for two minutes. If the worker dies,
/// the job becomes due again.
pub async fn claim(db: &Db, sealer: &Sealer) -> Result<Option<Claimed>, QueueError> {
    let mut tx = db.begin_system().await?;
    let row = sqlx::query!(
        r#"
        UPDATE identity.outgoing_emails SET
            attempts = attempts + 1,
            next_attempt_at = now() + interval '2 minutes'
        WHERE id = (SELECT id FROM identity.outgoing_emails
                    WHERE status = 'queued' AND next_attempt_at <= now()
                    ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED)
        RETURNING id, attempts, payload AS "payload!"
        "#
    )
    .fetch_optional(tx.conn())
    .await?;
    tx.commit().await?;
    Ok(row.map(|row| Claimed {
        id: row.id,
        attempt: row.attempts,
        job: sealer
            .open(&context(row.id), &row.payload)
            .map_err(QueueError::from)
            .and_then(|payload| Ok(serde_json::from_slice(&payload)?)),
    }))
}

/// Marks a job as done and erases its content.
pub async fn finish(tx: &mut SystemTx, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE identity.outgoing_emails
         SET status = 'done', payload = NULL, finished_at = now(), last_error = NULL
         WHERE id = $1 AND status = 'queued'",
        id
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// Schedules another try, or gives up. `error` must not contain the message.
pub async fn fail(
    db: &Db,
    claimed: &Claimed,
    error: &str,
    permanent: bool,
) -> Result<(), sqlx::Error> {
    let mut tx = db.begin_system().await?;
    if permanent || claimed.attempt >= MAX_ATTEMPTS {
        sqlx::query!(
            "UPDATE identity.outgoing_emails
             SET status = 'failed', payload = NULL, finished_at = now(), last_error = $2
             WHERE id = $1 AND status = 'queued'",
            claimed.id,
            error
        )
        .execute(tx.conn())
        .await?;
    } else {
        // 10 s, 20 s, 40 s, ... about 20 minutes in total.
        let delay = 10.0 * f64::from(1_u32 << (claimed.attempt.clamp(1, 8) - 1));
        sqlx::query!(
            "UPDATE identity.outgoing_emails
             SET next_attempt_at = now() + make_interval(secs => $2), last_error = $3
             WHERE id = $1 AND status = 'queued'",
            claimed.id,
            delay,
            error
        )
        .execute(tx.conn())
        .await?;
    }
    tx.commit().await
}
