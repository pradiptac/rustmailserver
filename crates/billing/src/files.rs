//! PDF files of documents. The billing worker takes a document, has its file
//! written by a program part of its own, and stores it once. Until then the
//! document counts as any other: no payment waits for a file.

use resellermail_rbac::{Db, Identity, Permission, ScopeFilter};
use uuid::Uuid;

use crate::{
    BillingError,
    documents::{self, DocumentDetail},
    work::Worker,
};

/// A file that is not there after this time is tried again. Longer than writing
/// one may take. Each time twice as long, up to one day.
const FIRST_WAIT_SECONDS: f64 = 120.0;

pub struct DocumentFile {
    /// For example `INV-26-27-000001.pdf`.
    pub name: String,
    pub bytes: Vec<u8>,
}

/// The file of a document inside the scope of the user.
pub async fn get(db: &Db, actor: &Identity, id: Uuid) -> Result<DocumentFile, BillingError> {
    actor.require(Permission::BillingRead)?;
    let scope = actor.scope().filter();
    let mut tx = db.begin(actor.scope()).await?;
    let row = sqlx::query!(
        r#"SELECT d.number, f.bytes AS "bytes?"
           FROM billing.documents d LEFT JOIN billing.document_files f ON f.document_id = d.id
           WHERE d.id = $1 AND ($2 OR d.buyer_customer_id = $4
               OR d.buyer_reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                          WHERE ancestor_id = $3))"#,
        id,
        scope.all,
        scope.reseller,
        scope.customer
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(BillingError::NotFound)?;
    tx.commit().await?;
    Ok(DocumentFile {
        // The database allows only capital letters, digits, `/` and `-`.
        name: format!("{}.pdf", row.number.replace('/', "-")),
        bytes: row.bytes.ok_or(BillingError::NotWritten)?,
    })
}

impl Worker {
    /// The next document without a file, and notes the attempt.
    pub async fn next_file(&self) -> Result<Option<DocumentDetail>, BillingError> {
        let mut tx = self.db().begin_system().await?;
        let id = sqlx::query_scalar!(
            "UPDATE billing.document_file_work SET
                 failures = least(failures + 1, 1000), last_error = 'unfinished',
                 next_run_at = now()
                     + make_interval(secs => least($1 * 2 ^ least(failures, 20), 86400))
             WHERE document_id = (
                 SELECT document_id FROM billing.document_file_work
                 WHERE done_at IS NULL AND next_run_at <= now()
                 ORDER BY next_run_at LIMIT 1 FOR UPDATE SKIP LOCKED)
             RETURNING document_id",
            FIRST_WAIT_SECONDS
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        let Some(id) = id else { return Ok(None) };
        let mut tx = self.db().begin_system().await?;
        let all = ScopeFilter {
            all: true,
            reseller: None,
            customer: None,
        };
        documents::find(tx.conn(), all, id).await.map(Some)
    }

    /// Without effect if another worker was faster.
    pub async fn store_file(&self, document: Uuid, bytes: &[u8]) -> Result<(), sqlx::Error> {
        let mut tx = self.db().begin_system().await?;
        sqlx::query!(
            "INSERT INTO billing.document_files (document_id, bytes) VALUES ($1, $2)
             ON CONFLICT (document_id) DO NOTHING",
            document,
            bytes
        )
        .execute(tx.conn())
        .await?;
        sqlx::query!(
            "UPDATE billing.document_file_work
             SET done_at = coalesce(done_at, now()), last_error = NULL WHERE document_id = $1",
            document
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await
    }

    /// The next attempt is already planned. `why` is one word.
    pub async fn file_failed(&self, document: Uuid, why: &str) -> Result<(), sqlx::Error> {
        let mut tx = self.db().begin_system().await?;
        sqlx::query!(
            "UPDATE billing.document_file_work SET last_error = $2
             WHERE document_id = $1 AND done_at IS NULL",
            document,
            why
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await
    }
}
