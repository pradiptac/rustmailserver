use resellermail_core::{SessionId, UserId};

use crate::{Db, Permission, RbacError, Role, Scope, Tenant};

/// How far the sign-in of a session has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Password accepted, second factor missing.
    MfaPending,
    /// The role needs a second factor and the user has none yet.
    MfaSetup,
    Active,
}

/// The user behind a valid session, as the database knows them right now.
#[derive(Clone, Debug)]
pub struct Identity {
    pub user_id: UserId,
    pub session_id: SessionId,
    pub stage: Stage,
    pub email: String,
    pub display_name: String,
    pub role: Role,
    pub permissions: Vec<Permission>,
    pub tenant: Tenant,
    pub mfa_enabled: bool,
}

impl Identity {
    /// Reads session, user, role and tenant. `None` if the session ended or
    /// the user or any tenant above them is blocked. Runs on every request, so
    /// all of these take effect at once.
    pub async fn load(
        db: &Db,
        user: UserId,
        session: SessionId,
    ) -> Result<Option<Self>, RbacError> {
        let mut tx = db.begin_system().await?;
        let row = sqlx::query!(
            r#"
            SELECT s.stage, u.email, u.display_name, u.tenant_kind, u.reseller_id, u.customer_id,
                   ur.role,
                   ARRAY(SELECT permission FROM identity.role_permissions p WHERE p.role = ur.role)
                       AS "permissions!",
                   EXISTS (SELECT 1 FROM identity.mfa_settings m
                           WHERE m.user_id = u.id AND m.confirmed_at IS NOT NULL) AS "mfa_enabled!"
            FROM identity.user_sessions s
            JOIN identity.users u ON u.id = s.user_id
            JOIN identity.user_roles ur ON ur.user_id = u.id
            WHERE s.id = $1 AND u.id = $2
              AND s.revoked_at IS NULL AND s.expires_at > now()
              AND u.status = 'active'
              AND identity.tenant_active(u.reseller_id, u.customer_id)
            "#,
            session.as_uuid(),
            user.as_uuid(),
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;

        let Some(row) = row else { return Ok(None) };
        Ok(Some(Self {
            user_id: user,
            session_id: session,
            stage: match row.stage.as_str() {
                "active" => Stage::Active,
                "mfa_setup" => Stage::MfaSetup,
                "mfa_pending" => Stage::MfaPending,
                _ => return Err(RbacError::Data("session stage")),
            },
            email: row.email,
            display_name: row.display_name,
            role: Role::parse(&row.role).ok_or(RbacError::Data("role"))?,
            permissions: row
                .permissions
                .iter()
                .map(|p| Permission::parse(p).ok_or(RbacError::Data("permission")))
                .collect::<Result<_, _>>()?,
            tenant: Tenant::from_columns(&row.tenant_kind, row.reseller_id, row.customer_id)
                .ok_or(RbacError::Data("tenant"))?,
            mfa_enabled: row.mfa_enabled,
        }))
    }

    pub const fn scope(&self) -> Scope {
        Scope::of(self.tenant)
    }

    pub fn has(&self, permission: Permission) -> bool {
        self.stage == Stage::Active && self.permissions.contains(&permission)
    }

    pub fn require(&self, permission: Permission) -> Result<(), RbacError> {
        if self.has(permission) {
            Ok(())
        } else {
            Err(RbacError::MissingPermission(permission))
        }
    }

    /// Whether this user may act on someone with `role`, or grant it. Equals
    /// may do so only with the right to manage users: support staff cannot
    /// touch each other.
    pub fn outranks(&self, role: Role) -> bool {
        role.rank() < self.role.rank()
            || (role.rank() == self.role.rank() && self.has(Permission::UsersManage))
    }
}
