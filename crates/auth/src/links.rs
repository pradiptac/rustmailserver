//! Single-use links from emails: invitations and password resets.

use resellermail_audit::Action;
use resellermail_core::{Client, UserId};
use resellermail_crypto::{OpaqueToken, sha256};
use resellermail_notifications::{Envelope, Job};
use resellermail_rbac::{Role, SystemTx, Tenant};
use secrecy::{ExposeSecret, SecretString};
use serde_json::json;
use sqlx::PgConnection;

use crate::{
    Auth, AuthError, Notice, UserRow, emails, keys, normalize_email, record_own, sessions,
};

const INVITATION_DAYS: i32 = 3;
const RESET_MINUTES: i32 = 30;
/// Usable reset links one user can have. Used and expired ones do not count:
/// strangers who ask for links cannot leave the user without one.
const MAX_OPEN_RESETS: i64 = 3;

pub(crate) async fn store_password(
    conn: &mut PgConnection,
    user: UserId,
    hash: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE identity.users
         SET password_hash = $2, password_changed_at = now(), updated_at = now() WHERE id = $1",
        user.as_uuid(),
        hash
    )
    .execute(&mut *conn)
    .await?;
    // Links requested before the change must not undo it.
    end_links(conn, user, None).await
}

/// Uses up the open links of a user, all or those for one purpose.
pub(crate) async fn end_links(
    conn: &mut PgConnection,
    user: UserId,
    purpose: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE identity.user_tokens SET used_at = now()
         WHERE user_id = $1 AND used_at IS NULL AND ($2::text IS NULL OR purpose = $2)",
        user.as_uuid(),
        purpose
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// `new_email` belongs to the purpose `email_change`.
pub(crate) async fn insert_token(
    conn: &mut PgConnection,
    user: UserId,
    purpose: &str,
    minutes: i32,
    new_email: Option<&str>,
) -> Result<SecretString, AuthError> {
    let token = OpaqueToken::generate()?;
    sqlx::query!(
        "INSERT INTO identity.user_tokens (token_hash, user_id, purpose, expires_at, new_email)
         VALUES ($1, $2, $3, now() + make_interval(mins => $4), $5)",
        &token.hash[..],
        user.as_uuid(),
        purpose,
        minutes,
        new_email
    )
    .execute(conn)
    .await?;
    Ok(token.token)
}

impl Auth {
    /// Creates an invitation link; earlier ones stop working.
    async fn new_invitation(
        &self,
        conn: &mut PgConnection,
        user: UserId,
    ) -> Result<SecretString, AuthError> {
        end_links(conn, user, Some("invitation")).await?;
        insert_token(conn, user, "invitation", INVITATION_DAYS * 24 * 60, None).await
    }

    /// Queues an invitation email in the caller's transaction.
    pub async fn send_invitation(
        &self,
        conn: &mut PgConnection,
        user: UserId,
        email: &str,
    ) -> Result<(), AuthError> {
        let token = self.new_invitation(conn, user).await?;
        let notice = Notice::Invitation {
            token: token.expose_secret(),
            days: INVITATION_DAYS,
        };
        self.notify(conn, user, email, notice).await
    }

    /// For the server command, which prints the link instead of sending it.
    pub async fn invitation_link(
        &self,
        conn: &mut PgConnection,
        user: UserId,
    ) -> Result<SecretString, AuthError> {
        let token = self.new_invitation(conn, user).await?;
        let portal = Envelope::of(conn, &self.portals, user).await?.portal;
        Ok(emails::link(&portal, "accept-invitation", token.expose_secret()).into())
    }

    /// Takes a request for a reset email. The worker looks the address up, so
    /// that the caller learns nothing from the answer or its timing.
    pub async fn request_password_reset(&self, email: &str) -> Result<(), AuthError> {
        let email = normalize_email(email).unwrap_or_else(|| "invalid".into());
        let mut tx = self.db.begin_system().await?;
        let job = Job::ResetRequest { email };
        resellermail_notifications::enqueue(tx.conn(), &self.sealer, None, &job).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Worker side of [`Auth::request_password_reset`].
    pub async fn handle_reset_request(
        &self,
        tx: &mut SystemTx,
        email: &str,
    ) -> Result<(), AuthError> {
        let user = sqlx::query!(
            r#"SELECT u.id,
                      (SELECT count(*) FROM identity.user_tokens t
                       WHERE t.user_id = u.id AND t.purpose = 'password_reset'
                         AND t.used_at IS NULL AND t.expires_at > now()) AS "open!"
               FROM identity.users u
               WHERE u.email = $1 AND u.status = 'active' FOR UPDATE"#,
            email
        )
        .fetch_optional(tx.conn())
        .await?;
        let Some(user) = user.filter(|user| user.open < MAX_OPEN_RESETS) else {
            return Ok(());
        };
        let id = UserId::from_uuid(user.id);
        let token = insert_token(tx.conn(), id, "password_reset", RESET_MINUTES, None).await?;
        let notice = Notice::PasswordReset {
            token: token.expose_secret(),
            minutes: RESET_MINUTES,
        };
        self.notify(tx.conn(), id, email, notice).await
    }

    /// Looks at a link without using it, to check the new password first.
    async fn link_owner(&self, token: &str, purpose: &str) -> Result<(String, String), AuthError> {
        let mut tx = self.db.begin_system().await?;
        let row = sqlx::query!(
            "SELECT u.email, u.display_name
             FROM identity.user_tokens t JOIN identity.users u ON u.id = t.user_id
             WHERE t.token_hash = $1 AND t.purpose = $2 AND t.used_at IS NULL
               AND t.expires_at > now()",
            &sha256(token.as_bytes())[..],
            purpose
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        row.map(|row| (row.email, row.display_name))
            .ok_or(AuthError::InvalidLink)
    }

    /// Uses a link up, exactly once, and returns its user in the given status.
    pub(crate) async fn use_link(
        &self,
        tx: &mut SystemTx,
        token: &str,
        purpose: &str,
        status: &str,
    ) -> Result<UserRow, AuthError> {
        // The user first, as everywhere else. Whoever blocks the user or
        // cancels the invitation at the same moment is then either done or waits.
        let hash = sha256(token.as_bytes());
        sqlx::query!(
            "SELECT id FROM identity.users
             WHERE id = (SELECT user_id FROM identity.user_tokens WHERE token_hash = $1)
             FOR UPDATE",
            &hash[..]
        )
        .fetch_optional(tx.conn())
        .await?;
        let row = sqlx::query!(
            r#"
            UPDATE identity.user_tokens t SET used_at = now()
            FROM identity.users u JOIN identity.user_roles ur ON ur.user_id = u.id
            WHERE t.token_hash = $1 AND t.purpose = $2 AND t.used_at IS NULL
              AND t.expires_at > now() AND u.id = t.user_id AND u.status = $3
            RETURNING u.id, u.email, u.tenant_kind, u.reseller_id, u.customer_id, ur.role
            "#,
            &hash[..],
            purpose,
            status
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(AuthError::InvalidLink)?;
        Ok(UserRow {
            id: UserId::from_uuid(row.id),
            email: row.email,
            role: Role::parse(&row.role).ok_or(AuthError::Internal("role"))?,
            tenant: Tenant::from_columns(&row.tenant_kind, row.reseller_id, row.customer_id)
                .ok_or(AuthError::Internal("tenant"))?,
        })
    }

    /// Sets a new password, ends all sessions and revokes all API keys. The
    /// second factor stays.
    pub async fn reset_password(
        &self,
        token: &str,
        password: &SecretString,
        client: &Client,
    ) -> Result<(), AuthError> {
        let (email, name) = self.link_owner(token, "password_reset").await?;
        self.hasher
            .check_policy(password, vec![email, name])
            .await?;
        let hash = self.hasher.hash(password).await?;
        let mut tx = self.db.begin_system().await?;
        let user = self
            .use_link(&mut tx, token, "password_reset", "active")
            .await?;
        store_password(tx.conn(), user.id, &hash).await?;
        sessions::end_all(tx.conn(), user.id, None, "password_reset").await?;
        let keys = keys::revoke_all(tx.conn(), user.id).await?;
        record_own(
            tx.conn(),
            Action::PasswordReset,
            &user,
            Some(client),
            json!({"api_keys_revoked": keys}),
        )
        .await?;
        self.notify(tx.conn(), user.id, &user.email, Notice::PasswordChanged)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Sets the first password; the user can then sign in.
    pub async fn accept_invitation(
        &self,
        token: &str,
        password: &SecretString,
        client: &Client,
    ) -> Result<(), AuthError> {
        let (email, name) = self.link_owner(token, "invitation").await?;
        self.hasher
            .check_policy(password, vec![email, name])
            .await?;
        let hash = self.hasher.hash(password).await?;
        let mut tx = self.db.begin_system().await?;
        let user = self
            .use_link(&mut tx, token, "invitation", "invited")
            .await?;
        store_password(tx.conn(), user.id, &hash).await?;
        sqlx::query!(
            "UPDATE identity.users SET status = 'active' WHERE id = $1",
            user.id.as_uuid()
        )
        .execute(tx.conn())
        .await?;
        record_own(
            tx.conn(),
            Action::InvitationAccepted,
            &user,
            Some(client),
            json!({}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
