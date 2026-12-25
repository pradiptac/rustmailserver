//! Replaces the keys of what is stored encrypted, so that an old one can be destroyed.

use resellermail_core::UserId;
use resellermail_notifications::{Resealed, reseal};
use uuid::Uuid;

use crate::{Auth, AuthError, mfa};

/// What [`Auth::renew_encryption`] has done.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Renewed {
    pub two_step: Resealed,
    pub emails: Resealed,
}

impl Auth {
    /// Seals all secrets of two-step sign-in and all waiting emails with the newest keys.
    /// Can run at any time, again and side by side: a value that somebody changes meanwhile
    /// is left alone, and has the newest key already.
    pub async fn renew_encryption(&self) -> Result<Renewed, AuthError> {
        Ok(Renewed {
            two_step: self.renew_two_step().await?,
            // Until version 0.9 the keys of two-step sign-in sealed emails as well.
            emails: reseal(&self.db, self.email_sealer(), &self.sealer).await?,
        })
    }

    async fn renew_two_step(&self) -> Result<Resealed, AuthError> {
        let newest = self.sealer.marks().into_iter().next().unwrap_or_default();
        let mut result = Resealed::default();
        let mut after = Uuid::nil();
        loop {
            let mut tx = self.db.begin_system().await?;
            // `coalesce`, because either of the two can be absent.
            let rows = sqlx::query!(
                "SELECT user_id, secret, pending_secret FROM identity.mfa_settings
                 WHERE user_id > $1
                   AND (coalesce(substring(secret FROM 1 FOR length($2::bytea)), $2) <> $2
                     OR coalesce(substring(pending_secret FROM 1 FOR length($2)), $2) <> $2)
                 ORDER BY user_id LIMIT 100",
                after,
                newest
            )
            .fetch_all(tx.conn())
            .await?;
            let Some(last) = rows.last() else {
                return Ok(result);
            };
            after = last.user_id;
            for row in rows {
                let context = mfa::context(UserId::from_uuid(row.user_id));
                for sealed in [&row.secret, &row.pending_secret].into_iter().flatten() {
                    if sealed.starts_with(&newest) {
                        continue;
                    }
                    let Ok(secret) = self.sealer.open(&context, sealed) else {
                        result.unreadable += 1;
                        continue;
                    };
                    // Wherever it is now: a pending one may just have become the right one.
                    let updated = sqlx::query!(
                        "UPDATE identity.mfa_settings SET
                             secret = CASE WHEN secret = $2 THEN $3 ELSE secret END,
                             pending_secret = CASE WHEN pending_secret = $2 THEN $3
                                                   ELSE pending_secret END
                         WHERE user_id = $1 AND (secret = $2 OR pending_secret = $2)",
                        row.user_id,
                        sealed,
                        self.sealer.seal(&context, &secret)?
                    )
                    .execute(tx.conn())
                    .await?;
                    result.renewed += updated.rows_affected();
                }
            }
            tx.commit().await?;
        }
    }
}
