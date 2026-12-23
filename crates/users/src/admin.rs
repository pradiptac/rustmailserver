//! Commands for whoever runs the server. Having the database credentials is
//! the authorization; every use is audited.

use resellermail_audit::{Action, Event};
use resellermail_auth::{
    Auth, AuthError, Notice, end_all_sessions, normalize_email, remove_mfa, revoke_all_api_keys,
};
use resellermail_core::UserId;
use resellermail_rbac::{Role, Tenant};
use secrecy::SecretString;
use serde_json::json;

use crate::{UserError, insert_user};

#[derive(Debug, thiserror::Error)]
pub enum AdminCommandError {
    #[error("not a valid email address")]
    InvalidEmail,
    #[error("this address belongs to another user or to an administrator who already signed up")]
    Exists,
    #[error("no such super administrator")]
    NoSuchAdmin,
    #[error(transparent)]
    User(#[from] UserError),
    #[error(transparent)]
    Auth(#[from] AuthError),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
}

fn event(action: Action, id: UserId) -> Event<'static> {
    Event {
        action,
        actor: None,
        resource: ("user", id.as_uuid()),
        tenant: Tenant::Platform,
        client: None,
        detail: json!({"source": "server command"}),
    }
}

/// Creates a super administrator and returns the link to set the password.
/// Running it again before the link is used returns a new link.
pub async fn create_admin(auth: &Auth, email: &str) -> Result<SecretString, AdminCommandError> {
    let email = normalize_email(email).ok_or(AdminCommandError::InvalidEmail)?;
    let mut tx = auth.db().begin_system().await?;
    let existing = sqlx::query!(
        "SELECT u.id, u.status, ur.role FROM identity.users u
         JOIN identity.user_roles ur ON ur.user_id = u.id WHERE u.email = $1 FOR UPDATE OF u",
        email
    )
    .fetch_optional(tx.conn())
    .await?;
    let id = match existing {
        Some(user) if user.status == "invited" && user.role == Role::SuperAdmin.as_str() => {
            UserId::from_uuid(user.id)
        }
        Some(_) => return Err(AdminCommandError::Exists),
        None => {
            insert_user(
                tx.conn(),
                &email,
                "Administrator",
                Role::SuperAdmin,
                Tenant::Platform,
                None,
            )
            .await?
        }
    };
    let link = auth.invitation_link(tx.conn(), id).await?;
    resellermail_audit::record(tx.conn(), event(Action::UserInvited, id)).await?;
    tx.commit().await?;
    Ok(link)
}

/// Last resort for a super administrator without phone and recovery codes.
pub async fn reset_admin_mfa(auth: &Auth, email: &str) -> Result<(), AdminCommandError> {
    let email = normalize_email(email).ok_or(AdminCommandError::InvalidEmail)?;
    let mut tx = auth.db().begin_system().await?;
    let id = sqlx::query_scalar!(
        "SELECT u.id FROM identity.users u JOIN identity.user_roles ur ON ur.user_id = u.id
         WHERE u.email = $1 AND ur.role = 'SUPER_ADMIN'",
        email
    )
    .fetch_optional(tx.conn())
    .await?
    .map(UserId::from_uuid)
    .ok_or(AdminCommandError::NoSuchAdmin)?;
    remove_mfa(tx.conn(), id).await?;
    end_all_sessions(tx.conn(), id, None, "mfa_reset").await?;
    revoke_all_api_keys(tx.conn(), id).await?;
    auth.notify(tx.conn(), id, &email, Notice::MfaReset).await?;
    resellermail_audit::record(tx.conn(), event(Action::UserMfaReset, id)).await?;
    tx.commit().await?;
    Ok(())
}
