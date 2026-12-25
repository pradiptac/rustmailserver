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
/// the job becomes due again. A job that is sealed with a key we do not have waits, until we
/// get that key or [`reseal`] has replaced it.
pub async fn claim(db: &Db, sealer: &Sealer) -> Result<Option<Claimed>, QueueError> {
    let mut tx = db.begin_system().await?;
    let row = sqlx::query!(
        r#"
        UPDATE identity.outgoing_emails SET
            attempts = attempts + 1,
            next_attempt_at = now() + interval '2 minutes'
        WHERE id = (SELECT id FROM identity.outgoing_emails
                    WHERE status = 'queued' AND next_attempt_at <= now()
                      AND EXISTS (SELECT 1 FROM unnest($1::bytea[]) mark
                                  WHERE substring(payload FROM 1 FOR length(mark)) = mark)
                    ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED)
        RETURNING id, attempts, payload AS "payload!"
        "#,
        &sealer.marks()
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

/// What became of sealed values that did not have the newest key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Resealed {
    /// Have the newest key now.
    pub renewed: u64,
    /// Can be opened by none of the keys.
    pub unreadable: u64,
}

/// Seals waiting jobs with the newest key. `former` are keys that sealed emails before
/// `sealer` had its own. Can run at any time and side by side with [`claim`].
pub async fn reseal(db: &Db, sealer: &Sealer, former: &Sealer) -> Result<Resealed, QueueError> {
    let newest = sealer.marks().into_iter().next().unwrap_or_default();
    let mut result = Resealed::default();
    let mut after = Uuid::nil();
    loop {
        let mut tx = db.begin_system().await?;
        let rows = sqlx::query!(
            r#"SELECT id, payload AS "payload!" FROM identity.outgoing_emails
               WHERE status = 'queued' AND id > $1
                 AND substring(payload FROM 1 FOR length($2::bytea)) <> $2
               ORDER BY id LIMIT 100"#,
            after,
            newest
        )
        .fetch_all(tx.conn())
        .await?;
        let Some(last) = rows.last() else {
            return Ok(result);
        };
        after = last.id;
        for row in rows {
            let context = context(row.id);
            let opened = sealer.open(&context, &row.payload);
            let Ok(payload) = opened.or_else(|_| former.open(&context, &row.payload)) else {
                result.unreadable += 1;
                continue;
            };
            // Unless it was sent meanwhile.
            let updated = sqlx::query!(
                "UPDATE identity.outgoing_emails SET payload = $3 WHERE id = $1 AND payload = $2",
                row.id,
                row.payload,
                sealer.seal(&context, &payload)?
            )
            .execute(tx.conn())
            .await?;
            result.renewed += updated.rows_affected();
        }
        tx.commit().await?;
    }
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
