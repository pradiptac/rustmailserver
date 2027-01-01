use std::net::IpAddr;

use resellermail_core::{ApiKeyId, SessionId, UserId};
use sqlx::{
    PgConnection,
    types::{ipnetwork::IpNetwork, time::OffsetDateTime},
};

use crate::{Db, ForSupport, Permission, RbacError, Role, Scope, Tenant, whom_to_ask};

/// How far the sign-in of a session has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Password accepted, second factor missing.
    MfaPending,
    /// The user needs a second factor and has none yet.
    MfaSetup,
    Active,
}

/// How the caller proved who they are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Credential {
    Session(SessionId),
    ApiKey(ApiKeyId),
}

impl Credential {
    const fn session(self) -> Option<SessionId> {
        match self {
            Self::Session(id) => Some(id),
            Self::ApiKey(_) => None,
        }
    }
    const fn api_key(self) -> Option<ApiKeyId> {
        match self {
            Self::ApiKey(id) => Some(id),
            Self::Session(_) => None,
        }
    }
}

/// Two-step sign-in is mandatory for some roles, for everyone who was given permissions of
/// their own, and if the company asks for it.
pub const fn mfa_required(role: Role, personal_permissions: bool, company: bool) -> bool {
    role.mfa_required() || personal_permissions || company
}

/// How much of their tenant a user reaches in this request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// All of it, as far as the permissions go.
    Full,
    /// Names of resellers and customers. Support staff always start with this.
    Names,
    /// One customer, opened with a reason, without changing anything.
    Opened,
}

/// The user behind a valid session or API key, as the database knows them right
/// now.
#[derive(Clone, Debug)]
pub struct Identity {
    pub user_id: UserId,
    pub credential: Credential,
    /// Falls back to [`Stage::MfaSetup`] while a required second factor is
    /// missing, also long after the sign-in.
    pub stage: Stage,
    /// Whether this session ever passed the sign-in, whatever `stage` is now.
    pub sign_in_complete: bool,
    pub email: String,
    pub display_name: String,
    pub role: Role,
    /// With an API key, only what the key may do as well.
    pub permissions: Vec<Permission>,
    /// Some of `permissions` were given to this user, not to the role.
    pub personal_permissions: bool,
    pub tenant: Tenant,
    /// Absent for the platform.
    pub tenant_name: Option<String>,
    /// Whether the tenant buys from the platform and not from a reseller.
    /// Absent for the platform.
    pub direct: Option<bool>,
    pub mfa_enabled: bool,
    /// From when on the company asks its people for two-step sign-in.
    pub company_two_step_from: Option<OffsetDateTime>,
    /// Whether that time has come, by the clock of the database.
    pub company_requires_mfa: bool,
    pub access: Access,
}

impl Identity {
    /// Reads session, user, role and tenant. `None` if the session ended or
    /// the user or any tenant above them is blocked. Runs on every request, so
    /// all of these take effect at once. [`RbacError::NetworkNotAllowed`] if the company does
    /// not allow this address. Without an address nobody asks where the request is from: only
    /// for signing out.
    pub async fn load(
        db: &Db,
        user: UserId,
        session: SessionId,
        ip: Option<IpAddr>,
    ) -> Result<Option<Self>, RbacError> {
        let mut tx = db.begin_system().await?;
        let identity = Self::read(tx.conn(), user, Credential::Session(session), ip).await?;
        tx.commit().await?;
        Ok(identity)
    }

    /// Reads an API key by the hash of its secret, with its user as they are
    /// now. `None` if there is no such key; without an identity if it must not
    /// be used, or not from this address.
    pub async fn load_by_key(
        db: &Db,
        secret_hash: &[u8; 32],
        ip: IpAddr,
    ) -> Result<Option<(ApiKeyId, Option<Self>)>, RbacError> {
        let mut tx = db.begin_system().await?;
        let key = sqlx::query!(
            r#"
            SELECT k.id, k.user_id, k.permissions,
                   k.revoked_at IS NULL AND k.expires_at > now()
                       AND (cardinality(k.networks) = 0 OR $2 <<= ANY(k.networks))
                       AND (u.customer_id IS NULL
                            OR (SELECT l.api_access FROM billing.limits(u.customer_id) l))
                       AS "usable!",
                   coalesce(k.last_used_at < now() - interval '1 minute', true) AS "note_use!"
            FROM identity.api_keys k JOIN identity.users u ON u.id = k.user_id
            WHERE k.secret_hash = $1
            "#,
            &secret_hash[..],
            IpNetwork::from(ip)
        )
        .fetch_optional(tx.conn())
        .await?;
        let Some(key) = key else { return Ok(None) };
        let id = ApiKeyId::from_uuid(key.id);
        if !key.usable {
            return Ok(Some((id, None)));
        }
        let user = UserId::from_uuid(key.user_id);
        let credential = Credential::ApiKey(id);
        // Also refuses a user who still has to set up a second factor, and one
        // who could not revoke the key any more.
        let identity = match Self::read(tx.conn(), user, credential, Some(ip)).await {
            Err(RbacError::NetworkNotAllowed { .. }) => None,
            read => read?.filter(|identity| identity.has(Permission::ApiKeysManage)),
        };
        let Some(mut identity) = identity else {
            return Ok(Some((id, None)));
        };
        identity.permissions.retain(|permission| {
            permission.for_api_keys() && key.permissions.iter().any(|p| p == permission.as_str())
        });
        if key.note_use {
            // Checked again, because many requests may arrive at the same time.
            sqlx::query!(
                "UPDATE identity.api_keys SET last_used_at = now()
                 WHERE id = $1 AND coalesce(last_used_at < now() - interval '1 minute', true)",
                key.id
            )
            .execute(tx.conn())
            .await?;
        }
        tx.commit().await?;
        Ok(Some((id, Some(identity))))
    }

    /// The user, unless blocked, and for a session only while it is valid.
    async fn read(
        conn: &mut PgConnection,
        user: UserId,
        credential: Credential,
        ip: Option<IpAddr>,
    ) -> Result<Option<Self>, RbacError> {
        let session = credential.session();
        let row = sqlx::query!(
            r#"
            SELECT coalesce(s.stage, 'active') AS "stage!", u.email, u.display_name,
                   u.tenant_kind, u.reseller_id, u.customer_id, ur.role,
                   ARRAY(SELECT p.permission FROM identity.role_permissions p WHERE p.role = ur.role
                         UNION
                         SELECT p.permission FROM identity.user_permissions p WHERE p.user_id = u.id)
                       AS "permissions!",
                   EXISTS (SELECT 1 FROM identity.user_permissions p WHERE p.user_id = u.id)
                       AS "personal_permissions!",
                   coalesce((SELECT r.name FROM reseller.resellers r WHERE r.id = u.reseller_id),
                            (SELECT c.name FROM customer.customers c WHERE c.id = u.customer_id))
                       AS tenant_name,
                   coalesce((SELECT r.parent_id IS NULL FROM reseller.resellers r
                             WHERE r.id = u.reseller_id),
                            (SELECT c.reseller_id IS NULL FROM customer.customers c
                             WHERE c.id = u.customer_id)) AS direct,
                   EXISTS (SELECT 1 FROM identity.mfa_settings m
                           WHERE m.user_id = u.id AND m.confirmed_at IS NOT NULL) AS "mfa_enabled!",
                   rules.two_step_from AS "two_step_from?",
                   coalesce(rules.two_step_from <= now(), false) AS "company_requires_mfa!",
                   $3::inet IS NULL
                       OR coalesce(cardinality(rules.networks) = 0 OR $3 <<= ANY(rules.networks), true)
                       AS "network_allowed!"
            FROM identity.users u
            JOIN identity.user_roles ur ON ur.user_id = u.id
            LEFT JOIN identity.user_sessions s ON s.id = $1 AND s.user_id = u.id
                AND s.revoked_at IS NULL AND s.expires_at > now()
            LEFT JOIN LATERAL identity.portal_rules(u.reseller_id, u.customer_id) rules ON true
            WHERE u.id = $2 AND ($1::uuid IS NULL OR s.id IS NOT NULL)
              AND u.status = 'active'
              AND identity.tenant_active(u.reseller_id, u.customer_id)
            "#,
            session.map(SessionId::as_uuid),
            user.as_uuid(),
            ip.map(IpNetwork::from)
        )
        .fetch_optional(&mut *conn)
        .await?;
        let Some(row) = row else { return Ok(None) };
        let tenant = Tenant::from_columns(&row.tenant_kind, row.reseller_id, row.customer_id)
            .ok_or(RbacError::Data("tenant"))?;
        if !row.network_allowed {
            let ask = whom_to_ask(conn, tenant).await?;
            return Err(RbacError::NetworkNotAllowed { ask });
        }
        let stage = match row.stage.as_str() {
            "active" => Stage::Active,
            "mfa_setup" => Stage::MfaSetup,
            "mfa_pending" => Stage::MfaPending,
            _ => return Err(RbacError::Data("session stage")),
        };
        let mut identity = Self {
            user_id: user,
            credential,
            stage,
            sign_in_complete: stage == Stage::Active,
            email: row.email,
            display_name: row.display_name,
            role: Role::parse(&row.role).ok_or(RbacError::Data("role"))?,
            permissions: row
                .permissions
                .iter()
                .map(|p| Permission::parse(p).ok_or(RbacError::Data("permission")))
                .collect::<Result<_, _>>()?,
            personal_permissions: row.personal_permissions,
            tenant,
            tenant_name: row.tenant_name,
            direct: row.direct,
            mfa_enabled: row.mfa_enabled,
            company_two_step_from: row.two_step_from,
            company_requires_mfa: row.company_requires_mfa,
            access: Access::Full,
        };
        if identity.role == Role::SupportAgent {
            identity.access = Access::Names;
            identity
                .permissions
                .retain(|p| p.for_support() == ForSupport::Always);
        }
        if stage == Stage::Active && identity.mfa_required() && !identity.mfa_enabled {
            identity.stage = Stage::MfaSetup;
        }
        Ok(Some(identity))
    }

    /// `None` with an API key, which can do nothing that concerns a session.
    pub const fn session(&self) -> Option<SessionId> {
        self.credential.session()
    }

    pub const fn mfa_required(&self) -> bool {
        mfa_required(
            self.role,
            self.personal_permissions,
            self.company_requires_mfa,
        )
    }

    pub const fn scope(&self) -> Scope {
        match (self.access, self.tenant) {
            (Access::Opened, Tenant::Customer(id)) => Scope::opened(id),
            (Access::Full, tenant) => Scope::of(tenant, self.credential.api_key()),
            (Access::Names | Access::Opened, _) => Scope::names(self.user_id),
        }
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
    /// may do so only as administrators: neither support agents nor staff can
    /// touch each other, whatever permissions they have.
    pub fn outranks(&self, role: Role) -> bool {
        role.rank() < self.role.rank()
            || (role.rank() == self.role.rank()
                && !role.is_staff()
                && self.has(Permission::UsersManage))
    }

    /// Weight of a block or suspension: only someone with at least the same can
    /// lift it. Like the rank of the role, except that staff of a master stand
    /// above the resellers below that master.
    pub const fn authority(&self) -> i16 {
        match (self.role, self.tenant) {
            (Role::ResellerStaff, Tenant::Master(_)) => Role::ResellerAdmin.rank() + 5,
            (role, _) => role.rank(),
        }
    }
}
