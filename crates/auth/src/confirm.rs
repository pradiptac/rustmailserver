//! The own password once more, before something that a stolen session must not do.
//!
//! The session remembers it for a while, so that nobody enters it for each of twenty
//! mailboxes. A new session begins without it.

use resellermail_core::Client;
use resellermail_rbac::{Identity, Stage};
use secrecy::SecretString;
use serde::Deserialize;

use crate::{Auth, AuthError, sessions};

/// For so long a session needs no further confirmation.
pub const CONFIRMED_MINUTES: i32 = 10;

/// Who is signed in proves it again.
#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Confirm {
    /// Your own password.
    #[schema(value_type = String, format = Password)]
    pub password: SecretString,
    /// Six digits from your app, or a recovery code. Needed if you have two-step sign-in.
    pub code: Option<String>,
}

const ENTER_PASSWORD: &str = "Enter your own password.";
const ENTER_CODE: &str = "Enter a current code from your app.";

const fn needed(password: Option<&'static str>, code: Option<&'static str>) -> AuthError {
    AuthError::ConfirmationNeeded { password, code }
}

impl Auth {
    /// Whether this session was confirmed in the last ten minutes. A time ahead of the clock
    /// was written while that was wrong, and does not count.
    pub async fn confirmed(&self, actor: &Identity) -> Result<bool, AuthError> {
        let session = sessions::of(actor)?;
        let mut tx = self.db.begin_system().await?;
        let confirmed = sqlx::query_scalar!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM identity.user_sessions
                   WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL
                     AND confirmed_at BETWEEN now() - make_interval(mins => $3) AND now()
               ) AS "confirmed!""#,
            session.as_uuid(),
            actor.user_id.as_uuid(),
            CONFIRMED_MINUTES
        )
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(confirmed)
    }

    /// Checks the password, and the code if two-step sign-in is on, and remembers it on the
    /// session. Opens transactions of its own, so call it before one that locks a user. The
    /// caller asks [`Auth::confirmed`] first and limits how often this runs: each check of a
    /// password is expensive.
    pub async fn confirm(
        &self,
        actor: &Identity,
        given: Option<&Confirm>,
        client: &Client,
    ) -> Result<(), AuthError> {
        let session = sessions::of(actor)?;
        if actor.stage != Stage::Active {
            return Err(AuthError::NotAllowed("Finish signing in first."));
        }
        let enter_code = actor.mfa_enabled.then_some(ENTER_CODE);
        let given = given.ok_or(needed(Some(ENTER_PASSWORD), enter_code))?;
        // Before the password, which would be checked for nothing.
        if actor.mfa_enabled && given.code.is_none() {
            return Err(needed(None, enter_code));
        }
        let checked = self
            .confirm_user(actor, Some(&given.password), given.code.as_deref(), client)
            .await;
        let verified = checked.map_err(|error| match error {
            AuthError::InvalidCredentials => needed(Some("This is not your password."), None),
            AuthError::InvalidCode => needed(None, Some("This code is wrong or was already used.")),
            other => other,
        })?;
        let mut tx = self.db.begin_system().await?;
        sessions::recheck(tx.conn(), actor, Some(&verified)).await?;
        sqlx::query!(
            "UPDATE identity.user_sessions SET confirmed_at = now() WHERE id = $1",
            session.as_uuid()
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
