use resellermail_audit::Action;
use resellermail_core::{Client, MailboxId};
use resellermail_mail_engine::{AccountCredential, CredentialKind};
use resellermail_rbac::{Identity, Permission};
use resellermail_tenants::refuse_while_moving;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::types::Json;
use time::OffsetDateTime;

use crate::{
    Mailbox, MailboxError, Mailboxes,
    manage::{find, not_deleted, of_a_person, target, touch},
};

/// A list older than this is worth another look at the mail server.
const FRESH_SECONDS: f64 = 60.0;
const MAX_DESCRIPTION: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AppPasswordKind {
    /// For mail programs.
    AppPassword,
    /// For programs that use the interface of the mail server.
    ApiKey,
}

/// Opens the mailbox besides its password. The secret is not known here.
#[derive(Clone, Debug, Serialize, Deserialize, utoipa::ToSchema)]
pub struct AppPassword {
    /// To remove this one.
    #[serde(default)]
    pub id: String,
    pub kind: AppPasswordKind,
    /// As the owner of the mailbox wrote it. May be empty.
    pub description: String,
    #[serde(with = "time::serde::rfc3339::option")]
    pub created_at: Option<OffsetDateTime>,
    /// Absent if it does not expire.
    #[serde(with = "time::serde::rfc3339::option")]
    pub expires_at: Option<OffsetDateTime>,
    /// Made for a phone with ActiveSync ("Exchange"). Others do not work there.
    #[serde(default)]
    pub active_sync: bool,
}

impl From<AccountCredential> for AppPassword {
    fn from(seen: AccountCredential) -> Self {
        Self {
            id: seen.id,
            kind: match seen.kind {
                CredentialKind::AppPassword => AppPasswordKind::AppPassword,
                CredentialKind::ApiKey => AppPasswordKind::ApiKey,
            },
            // The owner chose it. PostgreSQL refuses NUL, and a text that cannot
            // be stored would stop all work on the mailbox, also blocking it.
            description: seen
                .description
                .chars()
                .filter(|c| !c.is_control())
                .take(MAX_DESCRIPTION)
                .collect(),
            created_at: seen.created_at,
            expires_at: seen.expires_at,
            active_sync: seen.active_sync,
        }
    }
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct AppPasswords {
    pub items: Vec<AppPassword>,
    /// Signing in with the password also needs a code from an app. App
    /// passwords work without the code. Absent before the first check.
    pub two_step: Option<bool>,
    /// When the mail server had these. Absent before the first check.
    #[serde(with = "time::serde::rfc3339::option")]
    pub checked_at: Option<OffsetDateTime>,
    /// A newer check is on its way. Ask again in a few seconds.
    pub checking: bool,
    /// All of these are about to be revoked.
    pub revoking: bool,
}

impl Mailboxes {
    pub async fn app_passwords(
        &self,
        actor: &Identity,
        id: MailboxId,
    ) -> Result<AppPasswords, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        of_a_person(&find(&mut tx, id.as_uuid()).await?)?;
        // Failing work keeps its pause. Nothing waits for the mail server here.
        sqlx::query!(
            "UPDATE mail.mailboxes SET next_run_at = now()
             WHERE id = $1 AND status = 'active' AND failures = 0 AND next_run_at > now()
               AND checked_at < now() - make_interval(secs => $2)",
            id.as_uuid(),
            FRESH_SECONDS
        )
        .execute(tx.conn())
        .await?;
        let row = sqlx::query!(
            r#"SELECT credentials AS "credentials: Json<Vec<AppPassword>>", two_step, checked_at,
                   status IN ('provisioning', 'active')
                       AND (server_work OR next_run_at <= now()) AS "checking!",
                   revoke_requested_at IS NOT NULL AS "revoking!"
               FROM mail.mailboxes WHERE id = $1"#,
            id.as_uuid()
        )
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(AppPasswords {
            items: row.credentials.0,
            two_step: row.two_step,
            checked_at: row.checked_at,
            checking: row.checking,
            revoking: row.revoking,
        })
    }

    /// Also those that the last check has not seen.
    pub async fn revoke_app_passwords(
        &self,
        actor: &Identity,
        id: MailboxId,
        client: &Client,
    ) -> Result<Mailbox, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let (before, _) = target(&mut tx, id).await?;
        of_a_person(&before)?;
        not_deleted(&before)?;
        refuse_while_moving(tx.conn(), before.domain).await?;
        sqlx::query!(
            "UPDATE mail.mailboxes SET revoke_requested_at = clock_timestamp() WHERE id = $1",
            id.as_uuid()
        )
        .execute(tx.conn())
        .await?;
        touch(&mut tx, id, true).await?;
        let detail = json!({"address": before.address});
        let action = Action::MailboxAppPasswordsRevoked;
        self.finish(tx, actor, &before, client, action, detail)
            .await
    }
}
