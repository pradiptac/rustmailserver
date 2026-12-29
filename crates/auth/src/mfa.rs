use std::time::{SystemTime, UNIX_EPOCH};

use resellermail_audit::Action;
use resellermail_core::{Client, UserId};
use resellermail_crypto::{random_bytes, sha256};
use resellermail_notifications::{Envelope, PRODUCT};
use resellermail_rbac::{Identity, Stage, SystemTx};
use secrecy::{ExposeSecret, SecretString};
use serde_json::json;
use sqlx::PgConnection;
use totp_rs::{Algorithm, Builder, Secret, Totp};

use crate::{Auth, AuthError, Notice, Tokens, UserRow, delay, record_own, sessions};

const SETUP_MINUTES: i32 = 15;
const RECOVERY_CODES: usize = 10;
const EMAIL_CODE_MINUTES: i32 = 15;
const EMAIL_CODE_TRIES: i16 = 5;
const PERMISSIONS_REQUIRE_MFA: &str =
    "You were given extra permissions, which require two-step sign-in.";

pub struct MfaSetup {
    /// For typing into the app by hand.
    pub secret: SecretString,
    /// `otpauth://` address for the QR code.
    pub url: SecretString,
}

/// The issuer is only shown by the app.
fn totp(secret: &[u8], account: &str, issuer: &str) -> Result<Totp, AuthError> {
    // Colons separate the parts of the otpauth label.
    Builder::new()
        .with_algorithm(Algorithm::SHA1) // the only one every app supports
        .with_digits(6)
        .with_skew(1)
        .with_step_duration(30)
        .with_secret(Secret::from(secret))
        .with_issuer(Some(issuer))
        .with_account_name(account.replace(':', "_"))
        .build()
        .map_err(|_| AuthError::Internal("TOTP parameters"))
}

fn now() -> Result<u64, AuthError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| AuthError::Internal("system clock"))
}

pub(crate) fn context(user: UserId) -> String {
    format!("totp:{user}")
}

/// Lower case without separators, so that codes can be typed freely.
fn normalize_code(code: &str) -> String {
    code.chars()
        .filter(char::is_ascii_alphanumeric)
        .take(64)
        .collect::<String>()
        .to_ascii_lowercase()
}

/// Bound to the address, so that it ends when the address changes.
fn email_code_hash(user: UserId, email: &str, code: &str) -> [u8; 32] {
    sha256(format!("mfa_setup:{user}:{email}:{code}").as_bytes())
}

/// 80 random bits as `xxxx-xxxx-xxxx-xxxx`.
fn recovery_code() -> Result<String, AuthError> {
    const ALPHABET: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let bytes = random_bytes::<16>()?;
    let mut code = String::with_capacity(19);
    for (i, byte) in bytes.iter().enumerate() {
        if i > 0 && i % 4 == 0 {
            code.push('-');
        }
        code.push(char::from(ALPHABET[usize::from(byte % 32)]));
    }
    Ok(code)
}

impl Auth {
    /// Accepts a current code once, or a recovery code once.
    pub(crate) async fn check_code(
        &self,
        user: &UserRow,
        code: &str,
        client: &Client,
    ) -> Result<(), AuthError> {
        let key = delay::key(&["code", &user.id.to_string()]);
        delay::begin(&self.db, &key, delay::CODE).await?;
        let code = normalize_code(code);
        let mut tx = self.db.begin_system().await?;
        let accepted = if code.len() == 6 {
            self.use_totp(&mut tx, user, &code).await?
        } else {
            self.use_recovery_code(&mut tx, user, &code, client).await?
        };
        if !accepted {
            return Err(AuthError::InvalidCode);
        }
        tx.commit().await?;
        delay::succeeded(&self.db, &key).await
    }

    async fn use_totp(
        &self,
        tx: &mut SystemTx,
        user: &UserRow,
        code: &str,
    ) -> Result<bool, AuthError> {
        let sealed = sqlx::query_scalar!(
            r#"SELECT secret AS "secret!" FROM identity.mfa_settings
               WHERE user_id = $1 AND confirmed_at IS NOT NULL"#,
            user.id.as_uuid()
        )
        .fetch_optional(tx.conn())
        .await?;
        let Some(sealed) = sealed else {
            return Ok(false);
        };
        let secret = self.sealer.open(&context(user.id), &sealed)?;
        let Some(step) = totp(&secret, &user.email, PRODUCT)?.check(code, now()?) else {
            return Ok(false);
        };
        // Atomic: of two requests with the same code only one gets a row. A code can be one
        // step early or late. So a last one further ahead was used with a wrong clock, and
        // must not lock its owner out until then.
        let updated = sqlx::query!(
            "UPDATE identity.mfa_settings SET last_used_step = $2
             WHERE user_id = $1 AND (last_used_step < $2 OR last_used_step > $2 + 2)",
            user.id.as_uuid(),
            i64::try_from(step).map_err(|_| AuthError::Internal("TOTP step"))?
        )
        .execute(tx.conn())
        .await?;
        Ok(updated.rows_affected() == 1)
    }

    async fn use_recovery_code(
        &self,
        tx: &mut SystemTx,
        user: &UserRow,
        code: &str,
        client: &Client,
    ) -> Result<bool, AuthError> {
        let updated = sqlx::query!(
            "UPDATE identity.mfa_recovery_codes SET used_at = now()
             WHERE user_id = $1 AND code_hash = $2 AND used_at IS NULL",
            user.id.as_uuid(),
            &sha256(code.as_bytes())[..]
        )
        .execute(tx.conn())
        .await?;
        if updated.rows_affected() == 0 {
            return Ok(false);
        }
        let left = sqlx::query_scalar!(
            r#"SELECT count(*) AS "left!" FROM identity.mfa_recovery_codes
               WHERE user_id = $1 AND used_at IS NULL"#,
            user.id.as_uuid()
        )
        .fetch_one(tx.conn())
        .await?;
        record_own(
            tx.conn(),
            Action::RecoveryCodeUsed,
            user,
            Some(client),
            json!({"left": left}),
        )
        .await?;
        self.notify(
            tx.conn(),
            user.id,
            &user.email,
            Notice::RecoveryCodeUsed { left },
        )
        .await?;
        Ok(true)
    }

    /// Password, and a code if two-step sign-in is on.
    pub(crate) async fn confirm_user(
        &self,
        identity: &Identity,
        password: Option<&SecretString>,
        code: Option<&str>,
        client: &Client,
    ) -> Result<String, AuthError> {
        let password = password.ok_or(AuthError::NotAllowed("Enter your password."))?;
        let verified = self.confirm_password(identity.user_id, password).await?;
        if identity.mfa_enabled {
            let code = code.ok_or(AuthError::NotAllowed("Enter a current code."))?;
            self.check_code(&UserRow::from(identity), code, client)
                .await?;
        }
        Ok(verified)
    }

    /// Before the first setup of two-step sign-in: a stolen password alone must not be enough
    /// to register somebody else's phone. A newer code replaces the one before.
    pub async fn send_mfa_setup_code(
        &self,
        identity: &Identity,
        client: &Client,
    ) -> Result<(), AuthError> {
        sessions::of(identity)?;
        if identity.stage == Stage::MfaPending {
            return Err(AuthError::NotAllowed("Finish signing in first."));
        }
        if identity.mfa_enabled {
            return Err(AuthError::NotAllowed(
                "Two-step sign-in is on. Use a code from your app.",
            ));
        }
        let user = UserRow::from(identity);
        let mut tx = self.db.begin_system().await?;
        let code = self.mfa_setup_code(tx.conn(), user.id, &user.email).await?;
        let notice = Notice::MfaSetupCode {
            code: code.expose_secret(),
            minutes: EMAIL_CODE_MINUTES,
        };
        self.notify(tx.conn(), user.id, &user.email, notice).await?;
        record_own(
            tx.conn(),
            Action::MfaSetupCodeSent,
            &user,
            Some(client),
            json!({}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// A new code for the first setup, for whoever delivers it.
    pub async fn mfa_setup_code(
        &self,
        conn: &mut PgConnection,
        user: UserId,
        email: &str,
    ) -> Result<SecretString, AuthError> {
        // The remainder prefers some codes by far less than one in a billion.
        let code = u64::from_le_bytes(random_bytes::<8>()?) % 100_000_000;
        let code = format!("{code:08}");
        sqlx::query!(
            "INSERT INTO identity.mfa_settings (user_id, email_code_hash, email_code_expires_at)
             VALUES ($1, $2, now() + make_interval(mins => $3))
             ON CONFLICT (user_id) DO UPDATE SET email_code_tries = 0,
                 email_code_hash = EXCLUDED.email_code_hash,
                 email_code_expires_at = EXCLUDED.email_code_expires_at",
            user.as_uuid(),
            &email_code_hash(user, email, &code)[..],
            EMAIL_CODE_MINUTES
        )
        .execute(conn)
        .await?;
        Ok(code.into())
    }

    /// Counts the try before it compares, so that many at once are not free.
    async fn check_email_code(
        &self,
        identity: &Identity,
        code: Option<&str>,
    ) -> Result<Vec<u8>, AuthError> {
        let code = code.ok_or(AuthError::NotAllowed("Enter the code from the email."))?;
        let mut tx = self.db.begin_system().await?;
        let wanted = sqlx::query_scalar!(
            r#"UPDATE identity.mfa_settings SET email_code_tries = email_code_tries + 1
               WHERE user_id = $1 AND email_code_expires_at > now() AND email_code_tries < $2
               RETURNING email_code_hash AS "hash!""#,
            identity.user_id.as_uuid(),
            EMAIL_CODE_TRIES
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        let given = email_code_hash(identity.user_id, &identity.email, &normalize_code(code));
        wanted
            .filter(|wanted| *wanted == given)
            .ok_or(AuthError::InvalidCode)
    }

    /// Creates a secret that counts once [`Auth::confirm_mfa_setup`] has seen a
    /// code from it. An existing second factor keeps working until then.
    pub async fn begin_mfa_setup(
        &self,
        identity: &Identity,
        password: Option<&SecretString>,
        code: Option<&str>,
        email_code: Option<&str>,
        client: &Client,
    ) -> Result<MfaSetup, AuthError> {
        sessions::of(identity)?;
        match identity.stage {
            Stage::MfaPending => return Err(AuthError::NotAllowed("Finish signing in first.")),
            // Someone finished the setup in another window.
            Stage::MfaSetup if identity.mfa_enabled => return Err(AuthError::SessionEnded),
            // The password was entered a moment ago.
            Stage::MfaSetup if !identity.sign_in_complete => {}
            // In a session that was open before, it may be someone else.
            Stage::MfaSetup | Stage::Active => {
                self.confirm_user(identity, password, code, client).await?;
            }
        }
        let email_code = match identity.mfa_enabled {
            // The code of the present app was checked.
            true => None,
            false => Some(self.check_email_code(identity, email_code).await?),
        };
        let secret = random_bytes::<20>()?;
        let sealed = self.sealer.seal(&context(identity.user_id), &secret)?;
        let mut tx = self.db.begin_system().await?;
        if let Some(hash) = email_code {
            // Once: of two requests with the same code only one gets a row.
            let used = sqlx::query!(
                "UPDATE identity.mfa_settings SET email_code_hash = NULL,
                     email_code_expires_at = NULL, email_code_tries = 0
                 WHERE user_id = $1 AND email_code_hash = $2",
                identity.user_id.as_uuid(),
                hash
            )
            .execute(tx.conn())
            .await?;
            if used.rows_affected() == 0 {
                return Err(AuthError::InvalidCode);
            }
        }
        let envelope = Envelope::of(tx.conn(), self.portals(), identity.user_id).await?;
        let totp = totp(&secret, &identity.email, &envelope.product)?;
        sqlx::query!(
            "INSERT INTO identity.mfa_settings (user_id, pending_secret, pending_expires_at)
             VALUES ($1, $2, now() + make_interval(mins => $3))
             ON CONFLICT (user_id) DO UPDATE SET
                 pending_secret = EXCLUDED.pending_secret,
                 pending_expires_at = EXCLUDED.pending_expires_at",
            identity.user_id.as_uuid(),
            sealed,
            SETUP_MINUTES
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(MfaSetup {
            secret: Secret::from(&secret[..]).to_base32().into(),
            url: totp
                .to_url()
                .map_err(|_| AuthError::Internal("TOTP address"))?
                .into(),
        })
    }

    /// Turns two-step sign-in on. Ends all sessions and returns
    /// the recovery codes and the tokens of the session that goes on.
    pub async fn confirm_mfa_setup(
        &self,
        identity: &Identity,
        code: &str,
        client: &Client,
    ) -> Result<(Vec<String>, Tokens), AuthError> {
        if identity.stage == Stage::MfaPending {
            return Err(AuthError::NotAllowed("Finish signing in first."));
        }
        let user = UserRow::from(identity);
        let key = delay::key(&["setup", &user.id.to_string()]);
        delay::begin(&self.db, &key, delay::CODE).await?;
        let mut tx = self.db.begin_system().await?;
        // Sign-ins take the same lock: none can finish under the old rules.
        sessions::recheck(tx.conn(), identity, None).await?;
        let pending = sqlx::query_scalar!(
            r#"SELECT pending_secret AS "secret!" FROM identity.mfa_settings
               WHERE user_id = $1 AND pending_expires_at > now() FOR UPDATE"#,
            user.id.as_uuid()
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(AuthError::NotAllowed("Start the setup again."))?;
        let secret = self.sealer.open(&context(user.id), &pending)?;
        let step = totp(&secret, &user.email, PRODUCT)?
            .check(&normalize_code(code), now()?)
            .ok_or(AuthError::InvalidCode)?;
        sqlx::query!(
            "UPDATE identity.mfa_settings SET
                 secret = pending_secret, pending_secret = NULL, pending_expires_at = NULL,
                 confirmed_at = now(), last_used_step = $2
             WHERE user_id = $1",
            user.id.as_uuid(),
            i64::try_from(step).map_err(|_| AuthError::Internal("TOTP step"))?
        )
        .execute(tx.conn())
        .await?;
        let codes = replace_recovery_codes(&mut tx, user.id).await?;
        record_own(
            tx.conn(),
            Action::MfaEnabled,
            &user,
            Some(client),
            json!({}),
        )
        .await?;
        self.notify(tx.conn(), user.id, &user.email, Notice::MfaEnabled)
            .await?;
        let tokens = if !identity.sign_in_complete {
            sessions::end_all(
                tx.conn(),
                user.id,
                Some(sessions::of(identity)?),
                "mfa_changed",
            )
            .await?;
            let refresh = self
                .activate(&mut tx, sessions::of(identity)?, &user, client)
                .await?;
            Tokens {
                access: self.jwt.issue(user.id, sessions::of(identity)?)?,
                refresh: Some(refresh),
            }
        } else {
            self.replace_sessions(tx.conn(), identity, "mfa_changed")
                .await?
                .0
        };
        tx.commit().await?;
        delay::succeeded(&self.db, &key).await?;
        Ok((codes, tokens))
    }

    pub async fn disable_mfa(
        &self,
        identity: &Identity,
        password: &SecretString,
        code: &str,
        client: &Client,
    ) -> Result<(), AuthError> {
        if !identity.mfa_enabled {
            return Err(AuthError::NotAllowed("Two-step sign-in is already off."));
        }
        if identity.mfa_required() {
            return Err(AuthError::NotAllowed(if identity.role.mfa_required() {
                "Your role requires two-step sign-in."
            } else if identity.company_requires_mfa {
                "Your company requires two-step sign-in."
            } else {
                PERMISSIONS_REQUIRE_MFA
            }));
        }
        let verified = self
            .confirm_user(identity, Some(password), Some(code), client)
            .await?;
        let user = UserRow::from(identity);
        let mut tx = self.db.begin_system().await?;
        sessions::recheck(tx.conn(), identity, Some(&verified)).await?;
        // Permissions given in the meantime. A new role ends the session.
        let given = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM identity.user_permissions
                              WHERE user_id = $1) AS "given!""#,
            user.id.as_uuid()
        )
        .fetch_one(tx.conn())
        .await?;
        if given {
            return Err(AuthError::NotAllowed(PERMISSIONS_REQUIRE_MFA));
        }
        remove(tx.conn(), user.id).await?;
        record_own(
            tx.conn(),
            Action::MfaDisabled,
            &user,
            Some(client),
            json!({}),
        )
        .await?;
        self.notify(tx.conn(), user.id, &user.email, Notice::MfaDisabled)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn new_recovery_codes(
        &self,
        identity: &Identity,
        password: &SecretString,
        code: &str,
        client: &Client,
    ) -> Result<Vec<String>, AuthError> {
        if !identity.mfa_enabled {
            return Err(AuthError::NotAllowed("Two-step sign-in is off."));
        }
        let verified = self
            .confirm_user(identity, Some(password), Some(code), client)
            .await?;
        let user = UserRow::from(identity);
        let mut tx = self.db.begin_system().await?;
        sessions::recheck(tx.conn(), identity, Some(&verified)).await?;
        let codes = replace_recovery_codes(&mut tx, user.id).await?;
        record_own(
            tx.conn(),
            Action::RecoveryCodesReplaced,
            &user,
            Some(client),
            json!({}),
        )
        .await?;
        tx.commit().await?;
        Ok(codes)
    }
}

async fn replace_recovery_codes(tx: &mut SystemTx, user: UserId) -> Result<Vec<String>, AuthError> {
    let codes = (0..RECOVERY_CODES)
        .map(|_| recovery_code())
        .collect::<Result<Vec<_>, _>>()?;
    let hashes: Vec<Vec<u8>> = codes
        .iter()
        .map(|code| sha256(normalize_code(code).as_bytes()).to_vec())
        .collect();
    sqlx::query!(
        "DELETE FROM identity.mfa_recovery_codes WHERE user_id = $1",
        user.as_uuid()
    )
    .execute(tx.conn())
    .await?;
    sqlx::query!(
        "INSERT INTO identity.mfa_recovery_codes (user_id, code_hash)
         SELECT $1, unnest($2::bytea[])",
        user.as_uuid(),
        &hashes
    )
    .execute(tx.conn())
    .await?;
    Ok(codes)
}

/// Removes the second factor and its recovery codes.
pub async fn remove(conn: &mut sqlx::PgConnection, user: UserId) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "DELETE FROM identity.mfa_recovery_codes WHERE user_id = $1",
        user.as_uuid()
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "DELETE FROM identity.mfa_settings WHERE user_id = $1",
        user.as_uuid()
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// The code an authenticator app would show. For tests in other crates.
#[doc(hidden)]
pub fn code_for_tests(secret: &SecretString, time: u64) -> Option<String> {
    let secret = Secret::try_from_base32(secret.expose_secret()).ok()?;
    Some(
        totp(secret.as_ref(), "test", PRODUCT)
            .ok()?
            .generate(time)
            .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_rfc_6238_test_vectors() {
        // Appendix B, SHA-1, last six of the eight digits.
        let totp = totp(b"12345678901234567890", "a:b@example.com", PRODUCT).unwrap();
        for (time, code) in [
            (59, "287082"),
            (1_111_111_109, "081804"),
            (20_000_000_000, "353130"),
        ] {
            assert_eq!(totp.generate(time).to_string(), code);
            assert!(totp.check(code, time + 30).is_some());
            assert!(totp.check(code, time + 90).is_none());
        }
    }

    #[test]
    fn recovery_codes_survive_careless_typing() {
        let code = recovery_code().unwrap();
        assert_eq!(code.len(), 19);
        let typed = format!(" {} ", code.to_uppercase().replace('-', " "));
        assert_eq!(normalize_code(&typed), code.replace('-', ""));
    }
}
