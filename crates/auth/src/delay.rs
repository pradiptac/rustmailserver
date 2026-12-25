//! Growing delay after failed attempts.
//!
//! The attempt is counted *before* the password is checked and committed at
//! once, so parallel guesses cannot slip through. Keys are hashes, and unknown
//! addresses are counted like known ones.

use resellermail_crypto::sha256;
use resellermail_rbac::Db;

use crate::AuthError;

#[derive(Clone, Copy)]
pub(crate) struct Policy {
    /// Attempts without any delay.
    free: i32,
    max_seconds: f64,
}

/// Capped at a minute, so that nobody can lock someone else out for long.
pub(crate) const PASSWORD: Policy = Policy {
    free: 5,
    max_seconds: 60.0,
};
/// Six digits are easier to guess, and only someone with the password gets here.
pub(crate) const CODE: Policy = Policy {
    free: 5,
    max_seconds: 900.0,
};

pub(crate) fn key(parts: &[&str]) -> [u8; 32] {
    sha256(parts.join("\0").as_bytes())
}

pub(crate) async fn begin(db: &Db, key: &[u8; 32], policy: Policy) -> Result<(), AuthError> {
    let mut tx = db.begin_system().await?;
    // Forget old failures, a few at a time.
    sqlx::query!(
        "DELETE FROM identity.attempt_delays WHERE key IN
            (SELECT key FROM identity.attempt_delays
             WHERE updated_at < now() - interval '1 day' LIMIT 20 FOR UPDATE SKIP LOCKED)"
    )
    .execute(tx.conn())
    .await?;
    // The first `free` attempts cost nothing; then 2, 4, 8, ... seconds.
    // `now()` is the start of a transaction: another attempt may have begun later
    // and be counted first, so the comparison needs the clock. What would last longer than
    // any delay comes from a clock that was ahead.
    let counted = sqlx::query!(
        "INSERT INTO identity.attempt_delays AS d (key, failures, blocked_until)
         VALUES ($1, 1, now())
         ON CONFLICT (key) DO UPDATE SET
             failures = d.failures + 1,
             blocked_until = now() + make_interval(secs => CASE
                 WHEN d.failures + 1 < $2 THEN 0
                 ELSE least($3, power(2, least(d.failures + 2 - $2, 12)))
             END),
             updated_at = now()
         WHERE d.blocked_until <= clock_timestamp()
            OR d.blocked_until > clock_timestamp() + interval '1 hour'
         RETURNING failures",
        key,
        policy.free,
        policy.max_seconds,
    )
    .fetch_optional(tx.conn())
    .await?;
    let result = if counted.is_some() {
        Ok(())
    } else {
        let wait = sqlx::query_scalar!(
            r#"SELECT ceil(extract(epoch FROM blocked_until - now()))::bigint AS "wait!"
               FROM identity.attempt_delays WHERE key = $1"#,
            key
        )
        .fetch_optional(tx.conn())
        .await?;
        Err(AuthError::Delayed {
            retry_after: wait.and_then(|w| u64::try_from(w).ok()).unwrap_or(0).max(1),
        })
    };
    tx.commit().await?;
    result
}

pub(crate) async fn succeeded(db: &Db, key: &[u8; 32]) -> Result<(), AuthError> {
    let mut tx = db.begin_system().await?;
    sqlx::query!("DELETE FROM identity.attempt_delays WHERE key = $1", key)
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(())
}
