//! Outgoing account emails: a queue in PostgreSQL and SMTP delivery.
//!
//! Payloads contain links that sign a person in, so they are encrypted and
//! erased as soon as they are handled.
//!
//! While the email provider is away, emails wait and are tried again for a day. One whose
//! link no longer works is dropped. See [`fail`] for what counts as a wrong address.

mod envelope;
mod mailer;
pub mod webhooks;

pub use envelope::{Envelope, PRODUCT};
pub use mailer::{Mailer, Unsent, WrongSettings};

use std::net::IpAddr;

use resellermail_core::{CustomerId, UserId};
use resellermail_crypto::{CryptoError, Sealer, key_id};
use resellermail_rbac::{Db, SystemTx};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;

/// An email that nobody takes is given up after so many tries and so many hours, whichever is
/// later: also after a worker that did not run for days, each gets its chance.
const LEAST_ATTEMPTS: i16 = 8;
const PATIENCE_HOURS: i32 = 24;
/// 10 s, 20 s, 40 s, ... and at most this.
const LONGEST_PAUSE_SECONDS: f64 = 900.0;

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
    /// Someone wants to replace the forgotten password of this mailbox, which may not exist.
    MailboxCode {
        address: String,
        /// The random value in the cookie of the browser that asked. The code works only there.
        browser: String,
        ip: IpAddr,
    },
    /// Someone wants to add a private address to this mailbox, which may not exist.
    MailboxAddress {
        address: String,
        ip: IpAddr,
    },
}

/// How long an email is of use.
#[derive(Clone, Copy)]
pub struct Validity {
    pub minutes: i32,
    /// `token_hash` of the link in it.
    pub link: Option<[u8; 32]>,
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
    enqueue_valid(conn, sealer, user, job, None).await
}

/// The same for an email that is of use for some time only.
pub async fn enqueue_valid(
    conn: &mut PgConnection,
    sealer: &Sealer,
    user: Option<UserId>,
    job: &Job,
    validity: Option<Validity>,
) -> Result<(), QueueError> {
    insert(conn, sealer, user.map(UserId::as_uuid), None, job, validity).await?;
    Ok(())
}

/// For somebody who has a mailbox of this customer, but no account in a portal. The email goes
/// when the customer is erased. Returns its ID in the queue.
pub async fn enqueue_for_customer(
    conn: &mut PgConnection,
    sealer: &Sealer,
    customer: CustomerId,
    job: &Job,
    validity: Option<Validity>,
) -> Result<Uuid, QueueError> {
    insert(conn, sealer, None, Some(customer.as_uuid()), job, validity).await
}

async fn insert(
    conn: &mut PgConnection,
    sealer: &Sealer,
    user: Option<Uuid>,
    customer: Option<Uuid>,
    job: &Job,
    validity: Option<Validity>,
) -> Result<Uuid, QueueError> {
    let id = Uuid::now_v7();
    let payload = sealer.seal(&context(id), &serde_json::to_vec(job)?)?;
    let kind = match job {
        Job::Message(_) => "message",
        Job::ResetRequest { .. } => "reset_request",
        Job::MailboxCode { .. } | Job::MailboxAddress { .. } => "mailbox_request",
    };
    let link = validity.and_then(|validity| validity.link);
    sqlx::query!(
        "INSERT INTO identity.outgoing_emails
             (id, kind, user_id, customer_id, payload, valid_until, link_hash)
         VALUES ($1, $2, $3, $4, $5, now() + make_interval(mins => $6), $7)",
        id,
        kind,
        user,
        customer,
        payload,
        validity.map(|validity| validity.minutes),
        link.as_ref().map(|link| &link[..]),
    )
    .execute(conn)
    .await?;
    Ok(id)
}

/// Takes the next due job and hides it for two minutes. If the worker dies,
/// the job becomes due again. A job that is sealed with a key we do not have waits, until we
/// get that key or [`reseal`] has replaced it. Drops those whose link no longer works. While
/// the clock may be wrong nobody knows that, and they wait.
pub async fn claim(db: &Db, sealer: &Sealer) -> Result<Option<Claimed>, QueueError> {
    loop {
        let mut tx = db.begin_system().await?;
        let row = sqlx::query!(
            r#"
            UPDATE identity.outgoing_emails e SET
                attempts = attempts + 1,
                next_attempt_at = now() + interval '2 minutes'
            WHERE id = (SELECT id FROM identity.outgoing_emails
                        WHERE status = 'queued' AND next_attempt_at <= now()
                          AND (valid_until IS NULL OR valid_until > now()
                               OR (SELECT infrastructure.time_is_sure()))
                          AND EXISTS (SELECT 1 FROM unnest($1::bytea[]) mark
                                      WHERE substring(payload FROM 1 FOR length(mark)) = mark)
                        ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED)
            RETURNING id, attempts, payload AS "payload!",
                coalesce(valid_until <= now(), false) AS "outdated!",
                (link_hash IS NOT NULL AND NOT EXISTS (
                    SELECT 1 FROM identity.user_tokens t
                    WHERE t.token_hash = e.link_hash AND t.used_at IS NULL)
                 AND NOT EXISTS (
                    SELECT 1 FROM mail.mailbox_links l
                    WHERE l.token_hash = e.link_hash AND l.used_at IS NULL)) AS "replaced!"
            "#,
            &sealer.marks()
        )
        .fetch_optional(tx.conn())
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        if row.outdated || row.replaced {
            let why = if row.replaced { "replaced" } else { "outdated" };
            give_up(&mut tx, row.id, why, "its link no longer works").await?;
            tx.commit().await?;
            tracing::warn!(email_id = %row.id, why, "email dropped, its link no longer works");
            continue;
        }
        tx.commit().await?;
        return Ok(Some(Claimed {
            id: row.id,
            attempt: row.attempts,
            job: sealer
                .open(&context(row.id), &row.payload)
                .map_err(QueueError::from)
                .and_then(|payload| Ok(serde_json::from_slice(&payload)?)),
        }));
    }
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

/// The keys of waiting jobs that none of ours opens, one for each job.
pub async fn unopened_emails(
    db: &Db,
    sealer: &Sealer,
    former: &Sealer,
) -> Result<Vec<Option<String>>, QueueError> {
    let mut unopened = Vec::new();
    let mut after = Uuid::nil();
    loop {
        let mut tx = db.begin_system().await?;
        let rows = sqlx::query!(
            r#"SELECT id, payload AS "payload!" FROM identity.outgoing_emails
               WHERE status = 'queued' AND id > $1 ORDER BY id LIMIT 100"#,
            after
        )
        .fetch_all(tx.conn())
        .await?;
        let Some(last) = rows.last() else {
            return Ok(unopened);
        };
        after = last.id;
        for row in &rows {
            let context = context(row.id);
            let opens = |keys: &Sealer| keys.open(&context, &row.payload).is_ok();
            if !opens(sealer) && !opens(former) {
                unopened.push(key_id(&row.payload).map(str::to_owned));
            }
        }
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

async fn give_up(tx: &mut SystemTx, id: Uuid, why: &str, error: &str) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE identity.outgoing_emails
         SET status = 'failed', payload = NULL, finished_at = now(), given_up = $2, last_error = $3
         WHERE id = $1 AND status = 'queued'",
        id,
        why,
        error
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// Schedules another try, or gives up and says so. The text in `unsent` must not contain the
/// message.
///
/// A provider that has blocked our account may refuse every email as if its address were
/// wrong. So a refusal that does not name the address counts as final only if the provider
/// took another email since, or if this is the only one that it has refused for a minute.
pub async fn fail(db: &Db, claimed: &Claimed, unsent: &Unsent) -> Result<bool, sqlx::Error> {
    let mut tx = db.begin_system().await?;
    let (error, refused) = match unsent {
        Unsent::Address(error) => {
            give_up(&mut tx, claimed.id, "address", error).await?;
            tx.commit().await?;
            return Ok(true);
        }
        Unsent::Refused(error) => (error, true),
        Unsent::Later(error) => (error, false),
    };
    let exponent = i32::from(claimed.attempt.clamp(1, 16)) - 1;
    let state = sqlx::query!(
        r#"
        WITH accepted AS (
            SELECT max(finished_at) AS last FROM identity.outgoing_emails
            WHERE status = 'done' AND kind = 'message')
        UPDATE identity.outgoing_emails e SET
            next_attempt_at = now() + make_interval(secs => $2),
            last_error = $3,
            refused_since = CASE WHEN $4 THEN coalesce(refused_since, now()) ELSE refused_since END
        FROM accepted
        WHERE e.id = $1 AND e.status = 'queued'
        RETURNING
            (attempts >= $5 AND created_at < now() - make_interval(hours => $6)
                AND (SELECT infrastructure.time_is_sure())) AS "old!",
            coalesce(accepted.last > refused_since, false) AS "others_accepted!",
            (refused_since <= now() - interval '1 minute') IS TRUE AS "long_refused!",
            EXISTS (SELECT 1 FROM identity.outgoing_emails o
                    WHERE o.id <> e.id AND o.refused_since > now() - interval '1 day'
                      AND o.refused_since > coalesce(accepted.last, '-infinity')) AS "others_refused!"
        "#,
        claimed.id,
        (10.0 * 2_f64.powi(exponent)).min(LONGEST_PAUSE_SECONDS),
        error,
        refused,
        LEAST_ATTEMPTS,
        PATIENCE_HOURS
    )
    .fetch_optional(tx.conn())
    .await?;
    let why = state.and_then(|state| {
        let alone = state.long_refused && !state.others_refused;
        if refused && (state.others_accepted || alone) {
            Some("address")
        } else {
            state.old.then_some("provider")
        }
    });
    if let Some(why) = why {
        give_up(&mut tx, claimed.id, why, error).await?;
    }
    tx.commit().await?;
    Ok(why.is_some())
}
