use std::net::IpAddr;

use ipnetwork::IpNetwork;
use resellermail_audit::Action;
use resellermail_core::{Client, SessionId, UserId};
use resellermail_crypto::{OpaqueToken, sha256};
use resellermail_rbac::{
    Identity, RbacError, Role, Stage, SystemTx, Tenant, mfa_required, whom_to_ask,
};
use secrecy::{ExposeSecret, SecretString};
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    Auth, AuthError, REFRESH_TOKEN_DAYS, SESSION_DAYS, UserRow, delay, normalize_email, record_own,
    sessions,
};

/// Time to finish the second step of a sign-in.
const PENDING_MINUTES: i32 = 10;
/// Wrong codes after which a half-finished sign-in ends.
const MAX_CODE_FAILURES: i32 = 5;
/// Two tabs may refresh at the same moment with the same token.
const REUSE_GRACE_SECONDS: i32 = 10;

pub struct Tokens {
    pub access: String,
    /// Absent while the sign-in is not finished.
    pub refresh: Option<SecretString>,
}

pub struct LoginResult {
    pub tokens: Tokens,
    pub stage: Stage,
}

impl Auth {
    /// First step. The answer is the same for an unknown address, a wrong
    /// password and an account that may not sign in.
    pub async fn login(
        &self,
        email: &str,
        password: &SecretString,
        client: &Client,
    ) -> Result<LoginResult, AuthError> {
        // An impossible address is treated as an unknown one.
        let email = normalize_email(email).unwrap_or_else(|| "invalid".into());
        let ip = IpNetwork::from(client.ip);
        let mut tx = self.db.begin_system().await?;
        let found = sqlx::query!(
            r#"
            SELECT u.id, u.email, u.password_hash, u.tenant_kind, u.reseller_id, u.customer_id,
                   ur.role,
                   u.status = 'active' AND identity.tenant_active(u.reseller_id, u.customer_id)
                       AS "may_sign_in!",
                   EXISTS (SELECT 1 FROM identity.mfa_settings m
                           WHERE m.user_id = u.id AND m.confirmed_at IS NOT NULL) AS "mfa!",
                   EXISTS (SELECT 1 FROM identity.user_permissions p
                           WHERE p.user_id = u.id) AS "personal_permissions!",
                   EXISTS (SELECT 1 FROM identity.login_history h
                           WHERE h.user_id = u.id AND h.ip = $2 AND h.outcome = 'success'
                             AND h.created_at > now() - interval '30 days') AS "known_ip!",
                   coalesce(rules.two_step_from <= now(), false) AS "company_requires_mfa!",
                   coalesce(cardinality(rules.networks) = 0 OR $2 <<= ANY(rules.networks), true)
                       AS "network_allowed!"
            FROM identity.users u JOIN identity.user_roles ur ON ur.user_id = u.id
            LEFT JOIN LATERAL identity.portal_rules(u.reseller_id, u.customer_id) rules ON true
            WHERE u.email = $1
            "#,
            email,
            ip
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;

        // Places the user signed in from before have their own counter, so an
        // attacker elsewhere cannot keep the user out.
        let user_id = found.as_ref().map(|user| user.id);
        let key = match &found {
            Some(user) if user.known_ip => delay::key(&["login", &email, &client.ip.to_string()]),
            _ => delay::key(&["login", &email]),
        };
        if let Err(error) = delay::begin(&self.db, &key, delay::PASSWORD).await {
            self.record_login(user_id, "delayed", client).await?;
            return Err(error);
        }

        let hash = found
            .as_ref()
            .and_then(|user| user.password_hash.as_deref());
        let verified = self.hasher.verify(password, hash).await?;
        let Some(found) = found else {
            self.record_login(None, "unknown_address", client).await?;
            return Err(AuthError::InvalidCredentials);
        };
        if !verified.correct {
            self.record_login(user_id, "wrong_password", client).await?;
            return Err(AuthError::InvalidCredentials);
        }
        delay::succeeded(&self.db, &key).await?;
        if !found.may_sign_in {
            self.record_login(user_id, "not_active", client).await?;
            return Err(AuthError::InvalidCredentials);
        }
        // Only after the right password: nobody else learns that the company has such a rule.
        if !found.network_allowed {
            self.record_login(user_id, "wrong_network", client).await?;
            let tenant =
                Tenant::from_columns(&found.tenant_kind, found.reseller_id, found.customer_id)
                    .ok_or(AuthError::Internal("tenant"))?;
            let mut tx = self.db.begin_system().await?;
            let ask = whom_to_ask(tx.conn(), tenant).await?;
            tx.commit().await?;
            return Err(RbacError::NetworkNotAllowed { ask }.into());
        }
        let new_hash = if verified.outdated {
            Some(self.hasher.hash(password).await?)
        } else {
            None
        };

        let user = UserRow {
            id: UserId::from_uuid(found.id),
            email: found.email,
            role: Role::parse(&found.role).ok_or(AuthError::Internal("role"))?,
            tenant: Tenant::from_columns(&found.tenant_kind, found.reseller_id, found.customer_id)
                .ok_or(AuthError::Internal("tenant"))?,
        };
        let stage = if found.mfa {
            Stage::MfaPending
        } else if mfa_required(
            user.role,
            found.personal_permissions,
            found.company_requires_mfa,
        ) {
            Stage::MfaSetup
        } else {
            Stage::Active
        };

        let mut tx = self.db.begin_system().await?;
        // Hashing took a while: make sure nothing changed, and keep it that
        // way until the session exists. Blocking a user, changing the password
        // or giving permissions waits for this lock and then reaches the new
        // session too.
        let locked = sqlx::query_scalar!(
            "SELECT 1 FROM identity.users
             WHERE id = $1 AND status = 'active' AND password_hash = $2 FOR UPDATE",
            found.id,
            found.password_hash
        )
        .fetch_optional(tx.conn())
        .await?;
        // A separate statement, so that it sees what was committed while the
        // first one waited for the lock.
        let same_rules = sqlx::query_scalar!(
            r#"SELECT ur.role = $2 AND $3 = EXISTS (
                   SELECT 1 FROM identity.mfa_settings m
                   WHERE m.user_id = $1 AND m.confirmed_at IS NOT NULL)
                   AND $4 = EXISTS (
                   SELECT 1 FROM identity.user_permissions p WHERE p.user_id = $1) AS "same!"
               FROM identity.user_roles ur WHERE ur.user_id = $1"#,
            found.id,
            found.role,
            found.mfa,
            found.personal_permissions
        )
        .fetch_one(tx.conn())
        .await?;
        if locked.is_none() || !same_rules {
            return Err(AuthError::InvalidCredentials);
        }
        if let Some(hash) = new_hash {
            sqlx::query!(
                "UPDATE identity.users SET password_hash = $2 WHERE id = $1",
                found.id,
                hash
            )
            .execute(tx.conn())
            .await?;
        }
        let session = SessionId::new();
        sqlx::query!(
            "INSERT INTO identity.user_sessions (id, user_id, stage, ip, user_agent, expires_at)
             VALUES ($1, $2, $3, $4, $5, now() + make_interval(mins => $6))",
            session.as_uuid(),
            found.id,
            match stage {
                Stage::Active => "active",
                Stage::MfaPending => "mfa_pending",
                Stage::MfaSetup => "mfa_setup",
            },
            ip,
            truncated(&client.user_agent),
            PENDING_MINUTES,
        )
        .execute(tx.conn())
        .await?;
        let refresh = if stage == Stage::Active {
            Some(self.activate(&mut tx, session, &user, client).await?)
        } else {
            None
        };
        tx.commit().await?;
        Ok(LoginResult {
            tokens: Tokens {
                access: self.jwt.issue(user.id, session)?,
                refresh,
            },
            stage,
        })
    }

    /// Second step: a code from the app or a recovery code.
    pub async fn verify_mfa(
        &self,
        identity: &Identity,
        code: &str,
        client: &Client,
    ) -> Result<Tokens, AuthError> {
        if identity.stage != Stage::MfaPending {
            return Err(AuthError::NotAllowed("This sign-in needs no code."));
        }
        let user = UserRow::from(identity);
        if let Err(error) = self.check_code(&user, code, client).await {
            if matches!(error, AuthError::InvalidCode) {
                self.count_wrong_code(identity, client).await?;
            }
            return Err(error);
        }
        let mut tx = self.db.begin_system().await?;
        let refresh = self
            .activate(&mut tx, sessions::of(identity)?, &user, client)
            .await?;
        tx.commit().await?;
        Ok(Tokens {
            access: self.jwt.issue(identity.user_id, sessions::of(identity)?)?,
            refresh: Some(refresh),
        })
    }

    async fn count_wrong_code(
        &self,
        identity: &Identity,
        client: &Client,
    ) -> Result<(), AuthError> {
        self.record_login(Some(identity.user_id.as_uuid()), "wrong_code", client)
            .await?;
        let mut tx = self.db.begin_system().await?;
        sessions::lock_user(tx.conn(), identity.user_id).await?;
        let ended = sqlx::query_scalar!(
            r#"UPDATE identity.user_sessions SET
                   mfa_failures = mfa_failures + 1,
                   revoked_at = CASE WHEN mfa_failures + 1 >= $2 THEN now() END,
                   revoke_reason = CASE WHEN mfa_failures + 1 >= $2 THEN 'mfa_guessing' END
               WHERE id = $1 AND revoked_at IS NULL
               RETURNING revoked_at IS NOT NULL AS "ended!""#,
            sessions::of(identity)?.as_uuid(),
            MAX_CODE_FAILURES
        )
        .fetch_optional(tx.conn())
        .await?;
        if ended == Some(true) {
            let user = UserRow::from(identity);
            record_own(
                tx.conn(),
                Action::MfaGuessingStopped,
                &user,
                Some(client),
                json!({}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Finishes a sign-in: the session becomes usable and gets a refresh token.
    pub(crate) async fn activate(
        &self,
        tx: &mut SystemTx,
        session: SessionId,
        user: &UserRow,
        client: &Client,
    ) -> Result<SecretString, AuthError> {
        sessions::lock_user(tx.conn(), user.id).await?;
        let updated = sqlx::query!(
            "UPDATE identity.user_sessions s
             SET stage = 'active', expires_at = now() + make_interval(days => $2),
                 last_seen_at = now()
             FROM identity.users u
             WHERE s.id = $1 AND s.user_id = u.id AND u.status = 'active'
               AND s.revoked_at IS NULL AND s.expires_at > now()",
            session.as_uuid(),
            SESSION_DAYS
        )
        .execute(tx.conn())
        .await?;
        if updated.rows_affected() == 0 {
            return Err(AuthError::SessionEnded);
        }
        sqlx::query!(
            "UPDATE identity.users SET last_sign_in_at = now() WHERE id = $1",
            user.id.as_uuid()
        )
        .execute(tx.conn())
        .await?;
        let refresh = new_refresh_token(tx.conn(), session).await?;
        let new_country = self.new_country(tx.conn(), user.id, client.ip).await?;
        let who = Some(user.id.as_uuid());
        insert_login(tx.conn(), who, "success", client, new_country).await?;
        record_own(
            tx.conn(),
            Action::SignedIn,
            user,
            Some(client),
            json!({"session_id": session}),
        )
        .await?;
        Ok(refresh)
    }

    /// Exchanges a refresh token. Each works once; a second use after the grace
    /// period means that someone copied it, so the whole session ends. The stage
    /// tells whether a second factor became necessary since the sign-in.
    pub async fn refresh(&self, token: &str, client: &Client) -> Result<LoginResult, AuthError> {
        let hash = sha256(token.as_bytes());
        let mut tx = self.db.begin_system().await?;
        let owner = sqlx::query_scalar!(
            "SELECT s.user_id FROM identity.refresh_tokens t
             JOIN identity.user_sessions s ON s.id = t.session_id WHERE t.token_hash = $1",
            &hash[..]
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(AuthError::SessionEnded)?;
        sessions::lock_user(tx.conn(), UserId::from_uuid(owner)).await?;
        let row = sqlx::query!(
            r#"
            SELECT s.id AS session_id, u.id AS user_id, u.email, u.tenant_kind, u.reseller_id,
                   u.customer_id, ur.role,
                   u.status = 'active' AND identity.tenant_active(u.reseller_id, u.customer_id)
                       AS "may_sign_in!",
                   t.used_at IS NOT NULL
                       AND t.used_at < now() - make_interval(secs => $2) AS "reused!",
                   coalesce((SELECT cardinality(r.networks) = 0 OR $3 <<= ANY(r.networks)
                             FROM identity.portal_rules(u.reseller_id, u.customer_id) r), true)
                       AS "network_allowed!"
            FROM identity.refresh_tokens t
            JOIN identity.user_sessions s ON s.id = t.session_id
            JOIN identity.users u ON u.id = s.user_id
            JOIN identity.user_roles ur ON ur.user_id = u.id
            WHERE t.token_hash = $1 AND t.expires_at > now()
              AND s.stage = 'active' AND s.revoked_at IS NULL AND s.expires_at > now()
            FOR UPDATE OF s
            "#,
            &hash[..],
            f64::from(REUSE_GRACE_SECONDS),
            IpNetwork::from(client.ip)
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(AuthError::SessionEnded)?;
        let session = SessionId::from_uuid(row.session_id);
        let user = UserRow {
            id: UserId::from_uuid(row.user_id),
            email: row.email,
            role: Role::parse(&row.role).ok_or(AuthError::Internal("role"))?,
            tenant: Tenant::from_columns(&row.tenant_kind, row.reseller_id, row.customer_id)
                .ok_or(AuthError::Internal("tenant"))?,
        };
        if row.reused {
            sqlx::query!(
                "UPDATE identity.user_sessions
                 SET revoked_at = now(), revoke_reason = 'refresh_token_reused' WHERE id = $1",
                row.session_id
            )
            .execute(tx.conn())
            .await?;
            record_own(
                tx.conn(),
                Action::RefreshTokenReused,
                &user,
                Some(client),
                json!({"session_id": session}),
            )
            .await?;
            tx.commit().await?;
            tracing::warn!(session_id = %session, "refresh token used twice; session ended");
            return Err(AuthError::SessionEnded);
        }
        if !row.may_sign_in {
            return Err(AuthError::SessionEnded);
        }
        // The token stays unused, for when the person is back in an allowed network.
        if !row.network_allowed {
            let ask = whom_to_ask(tx.conn(), user.tenant).await?;
            return Err(RbacError::NetworkNotAllowed { ask }.into());
        }
        sqlx::query!(
            "UPDATE identity.refresh_tokens SET used_at = now()
             WHERE token_hash = $1 AND used_at IS NULL",
            &hash[..]
        )
        .execute(tx.conn())
        .await?;
        sqlx::query!(
            "DELETE FROM identity.refresh_tokens WHERE session_id = $1 AND expires_at < now()",
            row.session_id
        )
        .execute(tx.conn())
        .await?;
        sqlx::query!(
            "UPDATE identity.user_sessions SET last_seen_at = now(), ip = $2, user_agent = $3
             WHERE id = $1",
            row.session_id,
            IpNetwork::from(client.ip),
            truncated(&client.user_agent)
        )
        .execute(tx.conn())
        .await?;
        let refresh = new_refresh_token(tx.conn(), session).await?;
        tx.commit().await?;
        let identity = Identity::load(&self.db, user.id, session, Some(client.ip))
            .await?
            .ok_or(AuthError::SessionEnded)?;
        Ok(LoginResult {
            tokens: Tokens {
                access: self.jwt.issue(user.id, session)?,
                refresh: Some(refresh),
            },
            stage: identity.stage,
        })
    }

    /// The user behind an access token, or `None` if it does not count any more.
    /// `ip` as in [`Identity::load`].
    pub async fn authenticate(
        &self,
        access_token: &str,
        ip: Option<IpAddr>,
    ) -> Result<Option<Identity>, AuthError> {
        let Some((user, session)) = self.jwt.verify(access_token) else {
            return Ok(None);
        };
        Ok(Identity::load(&self.db, user, session, ip).await?)
    }

    pub(crate) async fn record_login(
        &self,
        user: Option<Uuid>,
        outcome: &str,
        client: &Client,
    ) -> Result<(), AuthError> {
        let mut tx = self.db.begin_system().await?;
        insert_login(tx.conn(), user, outcome, client, None).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Asks again for the password of someone who is signed in. Returns the
    /// stored hash, for [`sessions::recheck`] in the transaction that follows.
    pub(crate) async fn confirm_password(
        &self,
        user: UserId,
        password: &SecretString,
    ) -> Result<String, AuthError> {
        let key = delay::key(&["confirm", &user.to_string()]);
        delay::begin(&self.db, &key, delay::PASSWORD).await?;
        let mut tx = self.db.begin_system().await?;
        let hash = sqlx::query_scalar!(
            "SELECT password_hash FROM identity.users WHERE id = $1",
            user.as_uuid()
        )
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        if !self.hasher.verify(password, hash.as_deref()).await?.correct {
            return Err(AuthError::InvalidCredentials);
        }
        delay::succeeded(&self.db, &key).await?;
        hash.ok_or(AuthError::InvalidCredentials)
    }
}

impl From<&Identity> for UserRow {
    fn from(identity: &Identity) -> Self {
        Self {
            id: identity.user_id,
            email: identity.email.clone(),
            role: identity.role,
            tenant: identity.tenant,
        }
    }
}

async fn insert_login(
    conn: &mut PgConnection,
    user: Option<Uuid>,
    outcome: &str,
    client: &Client,
    new_country: Option<&str>,
) -> Result<(), sqlx::Error> {
    // An invited user can be deleted in the meantime; the entry then has none.
    sqlx::query!(
        "INSERT INTO identity.login_history (id, user_id, outcome, ip, user_agent, new_country)
         VALUES ($1, (SELECT id FROM identity.users WHERE id = $2 FOR KEY SHARE), $3, $4, $5, $6)",
        Uuid::now_v7(),
        user,
        outcome,
        IpNetwork::from(client.ip),
        truncated(&client.user_agent),
        new_country
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub(crate) async fn new_refresh_token(
    conn: &mut PgConnection,
    session: SessionId,
) -> Result<SecretString, AuthError> {
    let token = OpaqueToken::generate()?;
    sqlx::query!(
        "INSERT INTO identity.refresh_tokens (token_hash, session_id, expires_at)
         VALUES ($1, $2, now() + make_interval(days => $3))",
        &token.hash[..],
        session.as_uuid(),
        REFRESH_TOKEN_DAYS
    )
    .execute(conn)
    .await?;
    Ok(token.token)
}

fn truncated(user_agent: &str) -> String {
    user_agent.chars().take(400).collect()
}

/// Used by callers that hold a token as `SecretString`.
impl Tokens {
    pub fn refresh_str(&self) -> Option<&str> {
        self.refresh.as_ref().map(ExposeSecret::expose_secret)
    }
}
