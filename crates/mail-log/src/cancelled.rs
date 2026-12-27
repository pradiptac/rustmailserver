//! Mail that we take out of the queue of a mail server. The server does not report that, and
//! without a word from us the log would say "on its way" for ever.
//!
//! It is written down before, and again when the server has done it. After a crash in between,
//! whoever repeats the work finds what was left ([`unfinished`]). If nobody does, the log says
//! after some days that it does not know. A report of the server always counts more.
//!
//! Stopping a stolen mailbox must not wait for the log, so nothing here fails: it is only noted
//! that the log could not be written.

use resellermail_mail_engine::QueuedMessageId;
use resellermail_rbac::{Db, SystemTx};
use uuid::Uuid;

fn keys(messages: &[QueuedMessageId]) -> Vec<Uuid> {
    let numbers = messages.iter().filter_map(QueuedMessageId::number);
    let mut keys: Vec<Uuid> = numbers.map(|id| Uuid::from_u64_pair(id, 0)).collect();
    // In their order, as everybody who writes several rows.
    keys.sort_unstable();
    keys.dedup();
    keys
}

/// Rather no word in the log than a block that waits.
async fn begin(db: &Db) -> Result<SystemTx, sqlx::Error> {
    let mut tx = db.begin_system().await?;
    sqlx::query("SET LOCAL lock_timeout = '3s'")
        .execute(tx.conn())
        .await?;
    Ok(tx)
}

fn noted<T: Default>(result: Result<T, sqlx::Error>) -> T {
    result.unwrap_or_else(|error| {
        tracing::error!(%error, "the mail log does not learn that mail is cancelled");
        T::default()
    })
}

fn ids(messages: Vec<Uuid>) -> Vec<QueuedMessageId> {
    let numbers = messages.into_iter().map(|message| message.as_u64_pair().0);
    numbers.map(QueuedMessageId::from_number).collect()
}

/// These are about to be taken out. `mailbox`: because it must not send any more. The answer are
/// those of an attempt before, of which it is not known whether it was done.
pub async fn cancelling(
    db: &Db,
    node: &str,
    messages: &[QueuedMessageId],
    mailbox: Option<Uuid>,
) -> Vec<QueuedMessageId> {
    if messages.is_empty() {
        return Vec::new();
    }
    let keys = keys(messages);
    let write = async {
        let mut tx = begin(db).await?;
        let left = sqlx::query_scalar!(
            "SELECT c.message FROM trace.cancelled c
             JOIN infrastructure.mail_nodes n ON n.id = c.mail_node_id
             WHERE n.name = $1 AND c.message = ANY($2) AND NOT c.done",
            node,
            &keys
        )
        .fetch_all(tx.conn())
        .await?;
        sqlx::query!(
            "INSERT INTO trace.cancelled (mail_node_id, message, mailbox_id)
             SELECT n.id, message, $3 FROM infrastructure.mail_nodes n, unnest($2::uuid[]) message
             WHERE n.name = $1 ON CONFLICT DO NOTHING",
            node,
            &keys,
            mailbox
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(left)
    };
    ids(noted(write.await))
}

/// Those of a mailbox of which it is not known whether it was done.
pub async fn unfinished(db: &Db, node: &str, mailbox: Uuid) -> Vec<QueuedMessageId> {
    let read = async {
        let mut tx = begin(db).await?;
        let found = sqlx::query_scalar!(
            "SELECT c.message FROM trace.cancelled c
             JOIN infrastructure.mail_nodes n ON n.id = c.mail_node_id
             WHERE n.name = $1 AND c.mailbox_id = $2 AND NOT c.done",
            node,
            mailbox
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(found)
    };
    ids(noted(read.await))
}

/// The server has taken them out.
pub async fn cancelled(db: &Db, node: &str, messages: &[QueuedMessageId]) {
    let write = async {
        let mut tx = begin(db).await?;
        sqlx::query!(
            "UPDATE trace.cancelled c SET done = true FROM infrastructure.mail_nodes n
             WHERE n.name = $1 AND c.mail_node_id = n.id AND c.message = ANY($2)",
            node,
            &keys(messages)
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await
    };
    if !messages.is_empty() {
        noted(write.await);
    }
}

/// They had left the queue before, so the server reports what became of them.
pub async fn not_cancelled(db: &Db, node: &str, messages: &[QueuedMessageId]) {
    let write = async {
        let mut tx = begin(db).await?;
        sqlx::query!(
            "DELETE FROM trace.cancelled c USING infrastructure.mail_nodes n
             WHERE n.name = $1 AND c.mail_node_id = n.id AND c.message = ANY($2) AND NOT c.done",
            node,
            &keys(messages)
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await
    };
    if !messages.is_empty() {
        noted(write.await);
    }
}
