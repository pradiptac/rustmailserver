use resellermail_audit::Action;
use resellermail_core::{Client, Page, PageRequest, SessionId, UserId};
use resellermail_rbac::{Identity, Stage};
use secrecy::{ExposeSecret, SecretString};
use serde::Serialize;
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{Auth, AuthError, Notice, Tokens, UserRow, keys, login, record_own};

/// Answer to an API key where someone has to be signed in.
pub const NEEDS_SESSION: &str = "This cannot be done with an API key. Sign in instead.";

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct SessionInfo {
    pub id: Uuid,
    pub ip: String,
    /// Two letters. Absent if it is not known.
    pub country: Option<String>,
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
    /// Two letters. Absent if it is not known.
    pub country: Option<String>,
    pub user_agent: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: time::OffsetDateTime,
}

/// Everything that changes sessions locks the user first. Blocking a user does
/// the same, so the two wait for each other instead of deadlocking.
pub(crate) async fn lock_user(conn: &mut PgConnection, user: UserId) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "SELECT id FROM identity.users WHERE id = $1 FOR KEY SHARE",
        user.as_uuid()
    )
    .fetch_optional(conn)
    .await?;
    Ok(())
}

/// The session of the caller. With an API key there is none, and nothing about
/// the own account can be changed.
pub(crate) fn of(identity: &Identity) -> Result<SessionId, AuthError> {
    identity
        .session()
        .ok_or(AuthError::NotAllowed(NEEDS_SESSION))
}

/// Locks the user and checks that the session still counts and, if given, that
/// the password is still the one that was verified. Hashing takes long enough
/// for a reset or a block to happen in between.
pub(crate) async fn recheck(
    conn: &mut PgConnection,
    identity: &Identity,
    verified_hash: Option<&str>,
) -> Result<(), AuthError> {
    let user = sqlx::query_scalar!(
        "SELECT 1 FROM identity.users
         WHERE id = $1 AND status = 'active' AND ($2::text IS NULL OR password_hash = $2)
         FOR UPDATE",
        identity.user_id.as_uuid(),
        verified_hash
    )
    .fetch_optional(&mut *conn)
    .await?;
    // A separate statement sees what was committed during the wait above.
    let session = sqlx::query_scalar!(
        "SELECT 1 FROM identity.user_sessions
         WHERE id = $1 AND revoked_at IS NULL AND expires_at > now()",
        of(identity)?.as_uuid()
    )
    .fetch_optional(&mut *conn)
    .await?;
    if user.is_some() && session.is_some() {
        Ok(())
    } else {
        Err(AuthError::SessionEnded)
    }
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
    fn country(&self, address: &str) -> Option<String> {
        let address = address.parse().ok()?;
        self.countries.of(address).map(str::to_owned)
    }

    /// Ends every session and continues in a new one. Keeping the current one
    /// would also keep whoever copied its refresh token.
    pub(crate) async fn replace_sessions(
        &self,
        conn: &mut PgConnection,
        identity: &Identity,
        reason: &str,
    ) -> Result<(Tokens, u64), AuthError> {
        let session = SessionId::new();
        sqlx::query!(
            "INSERT INTO identity.user_sessions (id, user_id, stage, ip, user_agent, expires_at)
             SELECT $1, user_id, 'active', ip, user_agent, expires_at
             FROM identity.user_sessions WHERE id = $2",
            session.as_uuid(),
            of(identity)?.as_uuid()
        )
        .execute(&mut *conn)
        .await?;
        let ended = end_all(&mut *conn, identity.user_id, Some(session), reason).await?;
        let refresh = login::new_refresh_token(conn, session).await?;
        let tokens = Tokens {
            access: self.jwt.issue(identity.user_id, session)?,
            refresh: Some(refresh),
        };
        // The replaced session does not count as an ended one.
        Ok((tokens, ended.saturating_sub(1)))
    }

    pub async fn logout(&self, identity: &Identity, client: &Client) -> Result<(), AuthError> {
        let mut tx = self.db.begin_system().await?;
        lock_user(tx.conn(), identity.user_id).await?;
        sqlx::query!(
            "UPDATE identity.user_sessions SET revoked_at = now(), revoke_reason = 'signed_out'
             WHERE id = $1 AND revoked_at IS NULL",
            of(identity)?.as_uuid()
        )
        .execute(tx.conn())
        .await?;
        record_own(
            tx.conn(),
            Action::SignedOut,
            &UserRow::from(identity),
            Some(client),
            json!({"session_id": of(identity)?}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn sessions(&self, identity: &Identity) -> Result<Vec<SessionInfo>, AuthError> {
        let mut tx = self.db.begin(identity.scope()).await?;
        let mut sessions = sqlx::query_as!(
            SessionInfo,
            r#"SELECT id, host(ip) AS "ip!", NULL::text AS country, user_agent, created_at, last_seen_at,
                      id = $2 AS "current!"
               FROM identity.user_sessions
               WHERE user_id = $1 AND stage = 'active' AND revoked_at IS NULL AND expires_at > now()
               ORDER BY last_seen_at DESC"#,
            identity.user_id.as_uuid(),
            of(identity)?.as_uuid()
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        for session in &mut sessions {
            session.country = self.country(&session.ip);
        }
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
        lock_user(tx.conn(), identity.user_id).await?;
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

    /// Ends every session of the user. With `stay`, returns tokens of a new
    /// session that takes the place of the current one.
    pub async fn end_own_sessions(
        &self,
        identity: &Identity,
        stay: bool,
        client: &Client,
    ) -> Result<(u64, Option<Tokens>), AuthError> {
        let mut tx = self.db.begin(identity.scope()).await?;
        recheck(tx.conn(), identity, None).await?;
        let (count, tokens) = if stay {
            let (tokens, count) = self
                .replace_sessions(tx.conn(), identity, "ended_by_user")
                .await?;
            (count, Some(tokens))
        } else {
            let count = end_all(tx.conn(), identity.user_id, None, "ended_by_user").await?;
            (count, None)
        };
        record_own(
            tx.conn(),
            Action::SessionEnded,
            &UserRow::from(identity),
            Some(client),
            json!({"count": count}),
        )
        .await?;
        tx.commit().await?;
        Ok((count, tokens))
    }

    pub async fn login_history(
        &self,
        identity: &Identity,
        page: PageRequest,
    ) -> Result<Page<LoginRecord>, AuthError> {
        let mut tx = self.db.begin(identity.scope()).await?;
        let mut rows = sqlx::query_as!(
            LoginRecord,
            r#"SELECT id, outcome, host(ip) AS "ip!", NULL::text AS country, user_agent, created_at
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
        for row in &mut rows {
            row.country = self.country(&row.ip);
        }
        Ok(Page::from_rows(rows, page.limit, |row| row.id))
    }

    /// Ends all sessions, revokes all API keys and returns tokens of a new
    /// session.
    pub async fn change_password(
        &self,
        identity: &Identity,
        current: &SecretString,
        new: &SecretString,
        client: &Client,
    ) -> Result<(Tokens, u64), AuthError> {
        if identity.stage != Stage::Active {
            return Err(AuthError::NotAllowed("Finish signing in first."));
        }
        let verified = self.confirm_password(identity.user_id, current).await?;
        if current.expose_secret() == new.expose_secret() {
            return Err(AuthError::WeakPassword("This is your current password."));
        }
        self.hasher
            .check_policy(
                new,
                vec![identity.email.clone(), identity.display_name.clone()],
            )
            .await?;
        let hash = self.hasher.hash(new).await?;
        let user = UserRow::from(identity);
        let mut tx = self.db.begin(identity.scope()).await?;
        recheck(tx.conn(), identity, Some(&verified)).await?;
        crate::links::store_password(tx.conn(), user.id, &hash).await?;
        let keys = keys::revoke_all(tx.conn(), user.id).await?;
        let (tokens, _) = self
            .replace_sessions(tx.conn(), identity, "password_changed")
            .await?;
        record_own(
            tx.conn(),
            Action::PasswordChanged,
            &user,
            Some(client),
            json!({"api_keys_revoked": keys}),
        )
        .await?;
        self.notify(
            tx.conn(),
            user.id,
            &user.email,
            Notice::PasswordChanged { keys },
        )
        .await?;
        tx.commit().await?;
        Ok((tokens, keys))
    }
}
