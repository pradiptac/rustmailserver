use resellermail_config::{EmailSettings, Portals};
use resellermail_core::UserId;
use resellermail_crypto::Sealer;
use resellermail_notifications::{Envelope, Job, enqueue_valid};
use resellermail_rbac::{Db, SystemTx};
use secrecy::ExposeSecret;
use sqlx::PgConnection;

use crate::{
    AuthError, Notice,
    links::{MAX_OPEN_RESETS, RESET_MINUTES, insert_token},
};

/// Emails about accounts. The notification worker has this and not [`crate::Auth`], because
/// it needs neither the key that signs sessions nor that of two-step sign-in.
pub struct AccountEmails {
    db: Db,
    sealer: Sealer,
    portals: Portals,
}

impl AccountEmails {
    pub fn new(db: Db, settings: &EmailSettings, portals: Portals) -> Result<Self, AuthError> {
        Ok(Self {
            db,
            sealer: Sealer::new(&settings.encryption_keys)?,
            portals,
        })
    }

    pub const fn db(&self) -> &Db {
        &self.db
    }

    pub const fn sealer(&self) -> &Sealer {
        &self.sealer
    }

    pub const fn portals(&self) -> &Portals {
        &self.portals
    }

    /// Queues an email about an account in the caller's transaction.
    pub(crate) async fn notify(
        &self,
        conn: &mut PgConnection,
        user: UserId,
        email: &str,
        notice: Notice<'_>,
    ) -> Result<(), AuthError> {
        let envelope = Envelope::of(conn, &self.portals, user).await?;
        let message = notice.message(email, &envelope);
        let job = Job::Message(message);
        enqueue_valid(conn, &self.sealer, Some(user), &job, notice.validity()).await?;
        Ok(())
    }

    /// Worker side of [`crate::Auth::request_password_reset`].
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
}
