//! Replaces the keys of what is stored encrypted, so that an old one can be destroyed.

use std::collections::BTreeMap;

use resellermail_core::UserId;
use resellermail_crypto::key_id;
use resellermail_notifications::{
    Resealed, reseal, unopened_emails,
    webhooks::{reseal_webhook, unopened_webhook},
};
use uuid::Uuid;

use crate::{Auth, AuthError, mfa};

/// What [`Auth::renew_encryption`] has done.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Renewed {
    pub two_step: Resealed,
    pub emails: Resealed,
    /// Of the messages to the selling portal, with the keys of emails.
    pub webhook: Resealed,
}

/// A key without which something in the database cannot be opened.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct MissingKey {
    /// `None`: what is stored is damaged, and not even that can be read.
    pub id: Option<String>,
    /// There is a key with this ID, but it is another one.
    pub wrong: bool,
}

/// How much needs each of them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MissingKeys {
    pub two_step: BTreeMap<MissingKey, u64>,
    pub emails: BTreeMap<MissingKey, u64>,
    /// Of these too, `EMAILS_ENCRYPTION_KEYS` has the keys.
    pub webhook: BTreeMap<MissingKey, u64>,
}

impl Auth {
    /// After a restore the database can need keys that were replaced since. Changes nothing.
    pub async fn missing_keys(&self) -> Result<MissingKeys, AuthError> {
        let mut missing = MissingKeys::default();
        let mut after = Uuid::nil();
        loop {
            let mut tx = self.db.begin_system().await?;
            let rows = sqlx::query!(
                "SELECT user_id, secret, pending_secret FROM identity.mfa_settings
                 WHERE user_id > $1 ORDER BY user_id LIMIT 500",
                after
            )
            .fetch_all(tx.conn())
            .await?;
            let Some(last) = rows.last() else {
                break;
            };
            after = last.user_id;
            for row in &rows {
                let context = mfa::context(UserId::from_uuid(row.user_id));
                for sealed in [&row.secret, &row.pending_secret].into_iter().flatten() {
                    if self.sealer.open(&context, sealed).is_err() {
                        let id = key_id(sealed);
                        let key = MissingKey {
                            wrong: id.is_some_and(|id| self.sealer.has_key(id)),
                            id: id.map(str::to_owned),
                        };
                        *missing.two_step.entry(key).or_default() += 1;
                    }
                }
            }
        }
        for id in unopened_emails(&self.db, self.email_sealer(), &self.sealer).await? {
            let known = |id: &str| self.email_sealer().has_key(id) || self.sealer.has_key(id);
            let key = MissingKey {
                wrong: id.as_deref().is_some_and(known),
                id,
            };
            *missing.emails.entry(key).or_default() += 1;
        }
        for id in unopened_webhook(&self.db, self.email_sealer()).await? {
            let key = MissingKey {
                wrong: id
                    .as_deref()
                    .is_some_and(|id| self.email_sealer().has_key(id)),
                id,
            };
            *missing.webhook.entry(key).or_default() += 1;
        }
        Ok(missing)
    }

    /// Seals all secrets of two-step sign-in and all waiting emails with the newest keys.
    /// Can run at any time, again and side by side: a value that somebody changes meanwhile
    /// is left alone, and has the newest key already.
    pub async fn renew_encryption(&self) -> Result<Renewed, AuthError> {
        Ok(Renewed {
            two_step: self.renew_two_step().await?,
            // Until version 0.9 the keys of two-step sign-in sealed emails as well.
            emails: reseal(&self.db, self.email_sealer(), &self.sealer).await?,
            webhook: reseal_webhook(&self.db, self.email_sealer()).await?,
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
