//! Tells people that one of their API keys ends soon. Programs that use it would stop, and a
//! portal that sells for us could no longer do anything here.

use resellermail_core::UserId;

use crate::{AccountEmails, AuthError, Notice};

/// Emails in one go.
const AT_ONCE: usize = 100;

/// 30 and 7 days before, each once. The note is stored together with the email, so neither a
/// second worker nor one that is killed sends another. `true`: there may be more.
pub async fn warn_of_ending_keys(emails: &AccountEmails) -> Result<bool, AuthError> {
    for _ in 0..AT_ONCE {
        if !warn_one(emails).await? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Not for a key that was made for less time than that: whoever made it has just chosen its end.
/// After a pause of weeks only the later of the two.
async fn warn_one(emails: &AccountEmails) -> Result<bool, AuthError> {
    let mut tx = emails.db().begin_system().await?;
    let key = sqlx::query!(
        r#"SELECT k.id, k.name, k.prefix, k.expires_at, u.id AS user_id, u.email, d.days AS "days!"
           FROM identity.api_keys k JOIN identity.users u ON u.id = k.user_id
           CROSS JOIN LATERAL (
               SELECT CASE WHEN k.expires_at <= now() + interval '7 days' THEN 7 ELSE 30 END AS days
           ) d
           WHERE k.revoked_at IS NULL AND k.expires_at > now()
             AND k.expires_at <= now() + interval '30 days'
             AND (k.warned_days IS NULL OR k.warned_days > d.days)
             AND k.created_at < k.expires_at - make_interval(days => d.days)
             AND u.status = 'active'
             AND NOT EXISTS (SELECT 1 FROM customer.customers c
                             WHERE c.id = u.customer_id AND c.status = 'closed')
             AND NOT EXISTS (SELECT 1 FROM reseller.resellers r
                             WHERE r.id = u.reseller_id AND r.status = 'closed')
             AND infrastructure.time_is_sure()
           ORDER BY k.expires_at LIMIT 1 FOR NO KEY UPDATE OF k SKIP LOCKED"#
    )
    .fetch_optional(tx.conn())
    .await?;
    let Some(key) = key else {
        return Ok(false);
    };
    let notice = Notice::ApiKeyEnds {
        name: &key.name,
        prefix: &key.prefix,
        at: key.expires_at,
    };
    let owner = UserId::from_uuid(key.user_id);
    emails.notify(tx.conn(), owner, &key.email, notice).await?;
    sqlx::query!(
        "UPDATE identity.api_keys SET warned_days = $2::int::smallint WHERE id = $1",
        key.id,
        key.days
    )
    .execute(tx.conn())
    .await?;
    tx.commit().await?;
    tracing::info!(api_key = %key.id, days = key.days, "told its owner that an API key ends");
    Ok(true)
}
