//! Messages to the portal that sells: what happened here, as a kind and IDs. The database
//! writes them in the transaction of what happened (`migrations/0063_selling_webhook.sql`),
//! a person manages the address in [`manage`], and the notification worker delivers them in
//! [`send`].
//!
//! Each arrives at least once. A worker can die between sending one and noting it, and then it
//! goes out again with the same ID.

mod manage;
mod send;

pub use manage::{
    Changed, Delivery, LastProblem, NewSecret, Receiver, Resource, SellingWebhook, State,
    WebhookError, Webhooks,
};
pub use send::{Names, Sender, Settings, SetupError, own_addresses};

use resellermail_crypto::{CryptoError, Sealer, key_id};
use resellermail_rbac::Db;
use uuid::Uuid;

use crate::{QueueError, Resealed};

/// What a receiver can ask for, in the order of the screen.
pub const KINDS: [&str; 23] = [
    "customer.suspended",
    "customer.restored",
    "customer.closed",
    "customer.erased",
    "customer.sending_blocked",
    "customer.sending_allowed",
    "abuse_case.opened",
    "abuse_case.closed",
    "domain.verified",
    "domain.deleted",
    "domain.claim_expired",
    "mailbox.created",
    "mailbox.deleted",
    "reseller.suspended",
    "reseller.restored",
    "reseller.closed",
    "customer.share_given",
    "customer.share_changed",
    "customer.share_ended",
    "reseller.total_given",
    "reseller.total_changed",
    "reseller.total_ended",
    "platform.restored",
];
/// Only when somebody asks for it. Tried once.
const TEST: &str = "test";

/// Bound to the receiver, so that a secret copied from another one does not open.
fn context(receiver: Uuid) -> String {
    format!("selling_webhook:{receiver}")
}

fn open(sealer: &Sealer, receiver: Uuid, sealed: &[u8]) -> Result<String, CryptoError> {
    let secret = sealer.open(&context(receiver), sealed)?;
    String::from_utf8(secret).map_err(|_| CryptoError::Open)
}

/// Seals the secrets with the newest key. Can run at any time and side by side with a change.
pub async fn reseal_webhook(db: &Db, sealer: &Sealer) -> Result<Resealed, QueueError> {
    let newest = sealer.marks().into_iter().next().unwrap_or_default();
    let mut result = Resealed::default();
    let mut tx = db.begin_system().await?;
    let row = sqlx::query!(
        "SELECT id, secret, former_secret FROM infrastructure.webhook_receiver FOR NO KEY UPDATE"
    )
    .fetch_optional(tx.conn())
    .await?;
    let Some(row) = row else {
        return Ok(result);
    };
    let mut renew = |sealed: &[u8]| -> Result<Option<Vec<u8>>, CryptoError> {
        if sealed.starts_with(&newest) {
            return Ok(None);
        }
        let Ok(secret) = open(sealer, row.id, sealed) else {
            result.unreadable += 1;
            return Ok(None);
        };
        result.renewed += 1;
        sealer
            .seal(&context(row.id), secret.as_bytes())
            .map(Some)
    };
    let secret = renew(&row.secret)?;
    let former = row.former_secret.as_deref().map(&mut renew);
    let former = former.transpose()?.flatten();
    if secret.is_some() || former.is_some() {
        sqlx::query!(
            "UPDATE infrastructure.webhook_receiver SET secret = coalesce($1, secret),
                 former_secret = coalesce($2, former_secret)",
            secret,
            former
        )
        .execute(tx.conn())
        .await?;
    }
    tx.commit().await?;
    Ok(result)
}

/// The keys of the secrets that ours do not open.
pub async fn unopened_webhook(
    db: &Db,
    sealer: &Sealer,
) -> Result<Vec<Option<String>>, QueueError> {
    let mut tx = db.begin_system().await?;
    let row = sqlx::query!(
        "SELECT id, secret, former_secret FROM infrastructure.webhook_receiver"
    )
    .fetch_optional(tx.conn())
    .await?;
    let Some(row) = row else {
        return Ok(Vec::new());
    };
    let sealed = [Some(row.secret), row.former_secret];
    Ok(sealed
        .iter()
        .flatten()
        .filter(|sealed| open(sealer, row.id, sealed).is_err())
        .map(|sealed| key_id(sealed).map(str::to_owned))
        .collect())
}
