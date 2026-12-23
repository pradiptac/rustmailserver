//! Changing the own sign-in address: a link to the new one, news to the old one.

use resellermail_audit::Action;
use resellermail_core::{Client, SessionId};
use resellermail_crypto::sha256;
use resellermail_rbac::{Identity, Stage};
use secrecy::{ExposeSecret, SecretString};
use serde_json::json;

use crate::{
    Auth, AuthError, Notice, UserRow,
    links::{end_links, insert_token},
    normalize_email, record_own, sessions,
};

const PURPOSE: &str = "email_change";
const HOURS: i32 = 24;

impl Auth {
    /// Sends a link to the new address. The answer is the same if the address
    /// belongs to someone else; only its owner is told.
    pub async fn request_email_change(
        &self,
        identity: &Identity,
        new: &str,
        password: &SecretString,
        client: &Client,
    ) -> Result<(), AuthError> {
        if identity.stage != Stage::Active {
            return Err(AuthError::NotAllowed("Finish signing in first."));
        }
        let session = sessions::of(identity)?;
        let invalid = |message| AuthError::Invalid {
            field: "email",
            message,
        };
        let new = normalize_email(new).ok_or(invalid("Enter a valid email address."))?;
        if new == identity.email {
            return Err(invalid("This is already your address."));
        }
        let verified = self.confirm_password(identity.user_id, password).await?;
        let user = UserRow::from(identity);
        let mut tx = self.db.begin(identity.scope()).await?;
        sessions::recheck(tx.conn(), identity, Some(&verified)).await?;
        end_links(tx.conn(), user.id, Some(PURPOSE)).await?;
        let token = insert_token(tx.conn(), user.id, PURPOSE, HOURS * 60, Some(&new)).await?;
        sqlx::query!(
            "UPDATE identity.user_tokens SET session_id = $2 WHERE token_hash = $1",
            &sha256(token.expose_secret().as_bytes())[..],
            session.as_uuid()
        )
        .execute(tx.conn())
        .await?;
        record_own(
            tx.conn(),
            Action::UserEmailChangeRequested,
            &user,
            Some(client),
            json!({"to": new}),
        )
        .await?;
        let notice = Notice::EmailChangeRequested { new: &new };
        self.notify(tx.conn(), user.id, &user.email, notice).await?;
        // Other tenants are out of the caller's sight.
        let mut tx = tx.into_system().await?;
        let taken = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM identity.users WHERE email = $1) AS "taken!""#,
            new
        )
        .fetch_one(tx.conn())
        .await?;
        let notice = if taken {
            Notice::EmailTaken
        } else {
            Notice::ConfirmEmail {
                token: token.expose_secret(),
                hours: HOURS,
            }
        };
        self.notify(tx.conn(), user.id, &new, notice).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Changes the address and ends all sessions but the one that asked for it.
    pub async fn confirm_email_change(
        &self,
        token: &str,
        client: &Client,
    ) -> Result<(), AuthError> {
        let mut tx = self.db.begin_system().await?;
        let user = self.use_link(&mut tx, token, PURPOSE, "active").await?;
        let link = sqlx::query!(
            r#"SELECT new_email AS "new_email!", session_id FROM identity.user_tokens
               WHERE token_hash = $1"#,
            &sha256(token.as_bytes())[..]
        )
        .fetch_one(tx.conn())
        .await?;
        let changed = sqlx::query!(
            "UPDATE identity.users SET email = $2, updated_at = now() WHERE id = $1",
            user.id.as_uuid(),
            link.new_email
        )
        .execute(tx.conn())
        .await;
        match changed {
            Ok(_) => {}
            // Someone else has it by now, which stays between us.
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                return Err(AuthError::InvalidLink);
            }
            Err(error) => return Err(error.into()),
        }
        // A link to reset the password may still lie at the old address.
        end_links(tx.conn(), user.id, None).await?;
        let keep = link.session_id.map(SessionId::from_uuid);
        sessions::end_all(tx.conn(), user.id, keep, "email_changed").await?;
        record_own(
            tx.conn(),
            Action::UserEmailChanged,
            &user,
            Some(client),
            json!({"from": user.email, "to": link.new_email}),
        )
        .await?;
        for to in [&user.email, &link.new_email] {
            let notice = Notice::EmailChanged {
                new: &link.new_email,
            };
            self.notify(tx.conn(), user.id, to, notice).await?;
        }
        tx.commit().await?;
        Ok(())
    }
}
