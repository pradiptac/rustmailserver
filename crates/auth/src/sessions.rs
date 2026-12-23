use resellermail_audit::Action;
use resellermail_core::{Client, Page, PageRequest, SessionId, UserId};
use resellermail_rbac::{Identity, Stage};
use secrecy::SecretString;
use serde::Serialize;
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{Auth, AuthError, Notice, UserRow, record_own};

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct SessionInfo {
    pub id: Uuid,
    pub ip: String,
    pub user_agent: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: time::OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub last_seen_at: time::OffsetDateTime,
    /// The session that made this request.
    pub current: bool,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct LoginRecord {
    pub id: Uuid,
    pub outcome: String,
    pub ip: String,
    pub user_agent: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: time::OffsetDateTime,
}

/// Ends all sessions of a user except `keep`. Returns how many.
pub async fn end_all(
    conn: &mut PgConnection,
    user: UserId,
    keep: Option<SessionId>,
    reason: &str,
) -> Result<u64, sqlx::Error> {
    let ended = sqlx::query!(
        "UPDATE identity.user_sessions SET revoked_at = now(), revoke_reason = $3
         WHERE user_id = $1 AND revoked_at IS NULL AND ($2::uuid IS NULL OR id <> $2)",
        user.as_uuid(),
        keep.map(SessionId::as_uuid),
        reason
    )
    .execute(conn)
    .await?;
    Ok(ended.rows_affected())
}

impl Auth {
    pub async fn logout(&self, identity: &Identity, client: &Client) -> Result<(), AuthError> {
        let mut tx = self.db.begin_system().await?;
        sqlx::query!(
            "UPDATE identity.user_sessions SET revoked_at = now(), revoke_reason = 'signed_out'
             WHERE id = $1 AND revoked_at IS NULL",
            identity.session_id.as_uuid()
        )
        .execute(tx.conn())
        .await?;
        record_own(
            tx.conn(),
            Action::SignedOut,
            &UserRow::from(identity),
            Some(client),
            json!({"session_id": identity.session_id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn sessions(&self, identity: &Identity) -> Result<Vec<SessionInfo>, AuthError> {
        let mut tx = self.db.begin(identity.scope()).await?;
        let sessions = sqlx::query_as!(
            SessionInfo,
            r#"SELECT id, host(ip) AS "ip!", user_agent, created_at, last_seen_at,
                      id = $2 AS "current!"
               FROM identity.user_sessions
               WHERE user_id = $1 AND stage = 'active' AND revoked_at IS NULL AND expires_at > now()
               ORDER BY last_seen_at DESC"#,
            identity.user_id.as_uuid(),
            identity.session_id.as_uuid()
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(sessions)
    }

    /// Ends one of the user's own sessions.
    pub async fn end_session(
        &self,
        identity: &Identity,
        session: SessionId,
        client: &Client,
    ) -> Result<(), AuthError> {
        let mut tx = self.db.begin(identity.scope()).await?;
        let ended = sqlx::query!(
            "UPDATE identity.user_sessions SET revoked_at = now(), revoke_reason = 'ended_by_user'
             WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL",
            session.as_uuid(),
            identity.user_id.as_uuid()
        )
        .execute(tx.conn())
        .await?;
        if ended.rows_affected() == 0 {
            return Err(AuthError::NotFound);
        }
        record_own(
            tx.conn(),
            Action::SessionEnded,
            &UserRow::from(identity),
            Some(client),
            json!({"session_id": session}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Ends every session of the user, or all but the current one.
    pub async fn end_own_sessions(
        &self,
        identity: &Identity,
        keep_current: bool,
        client: &Client,
    ) -> Result<u64, AuthError> {
        let mut tx = self.db.begin(identity.scope()).await?;
        let keep = keep_current.then_some(identity.session_id);
        let count = end_all(tx.conn(), identity.user_id, keep, "ended_by_user").await?;
        record_own(
            tx.conn(),
            Action::SessionEnded,
            &UserRow::from(identity),
            Some(client),
            json!({"count": count}),
        )
        .await?;
        tx.commit().await?;
        Ok(count)
    }

    pub async fn login_history(
        &self,
        identity: &Identity,
        page: PageRequest,
    ) -> Result<Page<LoginRecord>, AuthError> {
        let mut tx = self.db.begin(identity.scope()).await?;
        let rows = sqlx::query_as!(
            LoginRecord,
            r#"SELECT id, outcome, host(ip) AS "ip!", user_agent, created_at
               FROM identity.login_history
               WHERE user_id = $1 AND ($2::uuid IS NULL OR id < $2)
               ORDER BY id DESC LIMIT $3"#,
            identity.user_id.as_uuid(),
            page.before,
            page.limit + 1
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(Page::from_rows(rows, page.limit, |row| row.id))
    }

    pub async fn change_password(
        &self,
        identity: &Identity,
        current: &SecretString,
        new: &SecretString,
        client: &Client,
    ) -> Result<(), AuthError> {
        if identity.stage != Stage::Active {
            return Err(AuthError::NotAllowed("Finish signing in first."));
        }
        self.confirm_password(identity.user_id, current).await?;
        self.hasher
            .check_policy(
                new,
                vec![identity.email.clone(), identity.display_name.clone()],
            )
            .await?;
        let hash = self.hasher.hash(new).await?;
        let user = UserRow::from(identity);
        let mut tx = self.db.begin(identity.scope()).await?;
        crate::links::store_password(tx.conn(), user.id, &hash).await?;
        end_all(
            tx.conn(),
            user.id,
            Some(identity.session_id),
            "password_changed",
        )
        .await?;
        record_own(
            tx.conn(),
            Action::PasswordChanged,
            &user,
            Some(client),
            json!({}),
        )
        .await?;
        self.notify(tx.conn(), user.id, &user.email, Notice::PasswordChanged)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}
