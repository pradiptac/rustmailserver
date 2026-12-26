use std::collections::BTreeMap;

use uuid::Uuid;

use crate::{ImportError, Imports, password_context};

/// What a run changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Renewed {
    pub renewed: u64,
    /// No key opens these.
    pub unreadable: u64,
}

impl Imports {
    /// Seals the passwords of old mailboxes with the newest key. Can run at any time, again
    /// and side by side: a value that somebody changes meanwhile has the newest key already.
    pub async fn renew_encryption(&self) -> Result<Renewed, ImportError> {
        let mut result = Renewed::default();
        let Ok(setup) = self.setup() else {
            return Ok(result);
        };
        let newest = setup.sealer.marks().into_iter().next().unwrap_or_default();
        let mut after = Uuid::nil();
        loop {
            let mut tx = self.auth.db().begin_system().await?;
            let rows = sqlx::query!(
                r#"SELECT id, password_sealed AS "sealed!" FROM imports.mailboxes
                   WHERE id > $1 AND password_sealed IS NOT NULL
                     AND substring(password_sealed FROM 1 FOR length($2::bytea)) <> $2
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
                let context = password_context(row.id);
                let Ok(password) = setup.sealer.open(&context, &row.sealed) else {
                    result.unreadable += 1;
                    continue;
                };
                let updated = sqlx::query!(
                    "UPDATE imports.mailboxes SET password_sealed = $3
                     WHERE id = $1 AND password_sealed = $2",
                    row.id,
                    row.sealed,
                    setup.sealer.seal(&context, &password)?
                )
                .execute(tx.conn())
                .await?;
                result.renewed += updated.rows_affected();
            }
            tx.commit().await?;
        }
    }

    /// After a restore: how many passwords no key opens, by the name of the key they need.
    pub async fn missing_keys(&self) -> Result<BTreeMap<Option<String>, u64>, ImportError> {
        let mut missing = BTreeMap::new();
        let setup = self.setup().ok();
        let mut after = Uuid::nil();
        loop {
            let mut tx = self.auth.db().begin_system().await?;
            let rows = sqlx::query!(
                r#"SELECT id, password_sealed AS "sealed!" FROM imports.mailboxes
                   WHERE id > $1 AND password_sealed IS NOT NULL ORDER BY id LIMIT 500"#,
                after
            )
            .fetch_all(tx.conn())
            .await?;
            let Some(last) = rows.last() else {
                return Ok(missing);
            };
            after = last.id;
            for row in &rows {
                let opened = setup.is_some_and(|setup| {
                    let context = password_context(row.id);
                    setup.sealer.open(&context, &row.sealed).is_ok()
                });
                if !opened {
                    let id = resellermail_crypto::key_id(&row.sealed).map(str::to_owned);
                    *missing.entry(id).or_default() += 1;
                }
            }
        }
    }
}
