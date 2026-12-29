//! Somebody signs in to a portal from a country that is new for this person.

use std::{collections::BTreeSet, net::IpAddr};

use resellermail_core::UserId;
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};

use crate::{AccountEmails, Auth, AuthError, Notice};

/// From the first sign-in on. Nobody is warned before: at the beginning everything is new.
const LEARNING: Duration = Duration::days(14);
/// People that one run writes to.
const AT_ONCE: usize = 20;

impl Auth {
    /// The country of this sign-in, if the person has signed in for two weeks and never from
    /// there. Call it before the sign-in is in the history.
    pub(crate) async fn new_country(
        &self,
        conn: &mut PgConnection,
        user: UserId,
        address: IpAddr,
    ) -> Result<Option<&str>, sqlx::Error> {
        let Some(country) = self.countries.of(address) else {
            return Ok(None);
        };
        let before = sqlx::query!(
            r#"SELECT ip AS "ip!", min(created_at) AS "first!" FROM identity.login_history
               WHERE user_id = $1 AND outcome = 'success' GROUP BY ip"#,
            user.as_uuid()
        )
        .fetch_all(conn)
        .await?;
        let of = |row: &IpAddr| self.countries.of(*row);
        let seen = before.iter().any(|row| of(&row.ip.ip()) == Some(country));
        // Only what has a country teaches anything.
        let known = before.iter().filter(|row| of(&row.ip.ip()).is_some());
        let first = known.map(|row| row.first).min();
        let learned = first.is_some_and(|first| first <= OffsetDateTime::now_utc() - LEARNING);
        Ok((learned && !seen).then_some(country))
    }
}

/// Emails to people who signed in from a new country, at most one a day for each. The time of
/// the last one is stored together with the email, so neither a second worker nor one that is
/// killed sends another. `true`: there may be more.
pub async fn tell_new_countries(emails: &AccountEmails) -> Result<bool, AuthError> {
    for _ in 0..AT_ONCE {
        if !tell_one(emails).await? {
            return Ok(false);
        }
    }
    Ok(true)
}

async fn tell_one(emails: &AccountEmails) -> Result<bool, AuthError> {
    let mut tx = emails.db().begin_system().await?;
    // The switch of a company holds for its people too. The last minute waits: a sign-in that is
    // being stored at this moment has a time from before, and must not be passed over.
    let user = sqlx::query!(
        "SELECT u.id, u.email, u.countries_told_at FROM identity.users u
         WHERE u.status = 'active'
           AND EXISTS (SELECT 1 FROM identity.login_history h
                       WHERE h.user_id = u.id AND h.new_country IS NOT NULL
                         AND h.created_at <= now() - interval '1 minute'
                         AND h.created_at > greatest(now() - interval '7 days', u.countries_told_at))
           AND (u.countries_told_at IS NULL OR u.countries_told_at <= now() - interval '1 day')
           AND NOT EXISTS (SELECT 1 FROM customer.sign_in_rules r
                           WHERE r.customer_id = u.customer_id AND NOT r.country_warnings)
           AND infrastructure.time_is_sure()
         LIMIT 1 FOR NO KEY UPDATE OF u SKIP LOCKED"
    )
    .fetch_optional(tx.conn())
    .await?;
    let Some(user) = user else {
        return Ok(false);
    };
    let id = UserId::from_uuid(user.id);
    let rows = sqlx::query!(
        r#"SELECT new_country AS "country!", created_at FROM identity.login_history
           WHERE user_id = $1 AND new_country IS NOT NULL AND created_at <= now() - interval '1 minute'
             AND created_at > greatest(now() - interval '7 days', $2)
           ORDER BY created_at DESC"#,
        user.id,
        user.countries_told_at
    )
    .fetch_all(tx.conn())
    .await?;
    if let Some(last) = rows.first() {
        let countries: BTreeSet<&str> = rows
            .iter()
            .map(|row| resellermail_countries::name(&row.country))
            .collect();
        let countries: Vec<&str> = countries.into_iter().collect();
        let notice = Notice::NewCountry {
            countries: &countries.join(", "),
            at: last.created_at,
        };
        emails.notify(tx.conn(), id, &user.email, notice).await?;
    }
    sqlx::query!(
        "UPDATE identity.users SET countries_told_at = now() - interval '1 minute' WHERE id = $1",
        user.id
    )
    .execute(tx.conn())
    .await?;
    tx.commit().await?;
    tracing::info!(user_id = %id, "told about a sign-in from a new country");
    Ok(true)
}
