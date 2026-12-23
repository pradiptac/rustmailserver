//! User management inside a tenant scope.
//!
//! Every operation checks the permission first, then finds the user through
//! the caller's scope. A user outside it is "not found", never "forbidden".

mod admin;

use std::sync::Arc;

pub use admin::{AdminCommandError, create_admin, reset_admin_mfa};

use resellermail_audit::{Action, Event};
use resellermail_auth::{Auth, AuthError, Notice, end_all_sessions, normalize_email, remove_mfa};
use resellermail_core::{Client, CustomerId, Page, PageRequest, ResellerId, UserId};
use resellermail_rbac::{Identity, Permission, RbacError, Role, ScopedTx, Tenant, TenantKind};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum UserError {
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    Forbidden(&'static str),
    #[error("{0}")]
    Conflict(&'static str),
    #[error("{message}")]
    Invalid {
        field: &'static str,
        message: &'static str,
    },
    #[error(transparent)]
    Auth(#[from] AuthError),
    #[error(transparent)]
    Rbac(#[from] RbacError),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("unexpected value in the database: {0}")]
    Data(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum UserStatus {
    Invited,
    Active,
    Blocked,
}

impl UserStatus {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Invited => "invited",
            Self::Active => "active",
            Self::Blocked => "blocked",
        }
    }
    fn parse(text: &str) -> Option<Self> {
        [Self::Invited, Self::Active, Self::Blocked]
            .into_iter()
            .find(|status| status.as_str() == text)
    }
}

/// Names a tenant. In a request it says where to act; whether the caller may
/// act there is decided by their scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct TenantRef {
    pub kind: TenantKind,
    /// Reseller or customer ID; absent for the platform.
    pub id: Option<Uuid>,
}

impl From<Tenant> for TenantRef {
    fn from(tenant: Tenant) -> Self {
        Self {
            kind: tenant.kind(),
            id: tenant.reseller_id().or(tenant.customer_id()),
        }
    }
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct User {
    pub id: Uuid,
    pub email: String,
    pub display_name: String,
    pub status: UserStatus,
    pub role: Role,
    pub tenant: TenantRef,
    pub mfa_enabled: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: time::OffsetDateTime,
}

struct Row {
    id: Uuid,
    email: String,
    display_name: String,
    status: String,
    role: String,
    tenant_kind: String,
    reseller_id: Option<Uuid>,
    customer_id: Option<Uuid>,
    mfa_enabled: bool,
    created_at: time::OffsetDateTime,
}

impl Row {
    fn tenant(&self) -> Result<Tenant, UserError> {
        Tenant::from_columns(&self.tenant_kind, self.reseller_id, self.customer_id)
            .ok_or(UserError::Data("tenant"))
    }
}

impl TryFrom<Row> for User {
    type Error = UserError;
    fn try_from(row: Row) -> Result<Self, UserError> {
        Ok(Self {
            tenant: row.tenant()?.into(),
            id: row.id,
            status: UserStatus::parse(&row.status).ok_or(UserError::Data("status"))?,
            role: Role::parse(&row.role).ok_or(UserError::Data("role"))?,
            email: row.email,
            display_name: row.display_name,
            mfa_enabled: row.mfa_enabled,
            created_at: row.created_at,
        })
    }
}

/// A user found through the caller's scope and locked for a change.
struct Target {
    user: User,
    tenant: Tenant,
}

/// One user, if the scope contains them.
async fn find(tx: &mut ScopedTx, id: Uuid) -> Result<Option<Row>, sqlx::Error> {
    let scope = tx.scope().filter();
    sqlx::query_as!(
        Row,
        r#"
        SELECT u.id AS "id!", u.email AS "email!", u.display_name AS "display_name!",
               u.status AS "status!", ur.role AS "role!", u.tenant_kind AS "tenant_kind!",
               u.reseller_id AS "reseller_id?", u.customer_id AS "customer_id?",
               u.created_at AS "created_at!",
               EXISTS (SELECT 1 FROM identity.mfa_settings m
                       WHERE m.user_id = u.id AND m.confirmed_at IS NOT NULL) AS "mfa_enabled!"
        FROM identity.users u JOIN identity.user_roles ur ON ur.user_id = u.id
        WHERE u.id = $4 AND ($1 OR u.customer_id = $3
               OR u.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                    WHERE ancestor_id = $2)
               OR u.customer_id IN (SELECT c.id FROM customer.customers c
                                    JOIN reseller.reseller_hierarchy h ON h.descendant_id = c.reseller_id
                                    WHERE h.ancestor_id = $2))
        "#,
        scope.all,
        scope.reseller,
        scope.customer,
        id,
    )
    .fetch_optional(tx.conn())
    .await
}

/// Newest first. Reads each visible tenant through its index, because one
/// condition over all tenants would read the users of the whole platform.
async fn select(
    tx: &mut ScopedTx,
    status: Option<UserStatus>,
    page: PageRequest,
) -> Result<Vec<Row>, sqlx::Error> {
    let scope = tx.scope().filter();
    let status = status.map(UserStatus::as_str);
    if scope.all {
        return sqlx::query_as!(
            Row,
            r#"
        SELECT u.id AS "id!", u.email AS "email!", u.display_name AS "display_name!",
               u.status AS "status!", ur.role AS "role!", u.tenant_kind AS "tenant_kind!",
               u.reseller_id AS "reseller_id?", u.customer_id AS "customer_id?",
               u.created_at AS "created_at!",
               EXISTS (SELECT 1 FROM identity.mfa_settings m
                       WHERE m.user_id = u.id AND m.confirmed_at IS NOT NULL) AS "mfa_enabled!"
        FROM identity.users u JOIN identity.user_roles ur ON ur.user_id = u.id
        WHERE ($1::text IS NULL OR u.status = $1) AND ($2::uuid IS NULL OR u.id < $2)
        ORDER BY u.id DESC LIMIT $3
        "#,
            status,
            page.before,
            page.limit + 1,
        )
        .fetch_all(tx.conn())
        .await;
    }
    sqlx::query_as!(
        Row,
        r#"
        WITH resellers AS MATERIALIZED (
            SELECT descendant_id AS id FROM reseller.reseller_hierarchy WHERE ancestor_id = $1
        ), customers AS MATERIALIZED (
            SELECT id FROM customer.customers
            WHERE id = $2 OR reseller_id IN (SELECT id FROM resellers)
        ), users AS (
            SELECT u.* FROM resellers t CROSS JOIN LATERAL (
                SELECT * FROM identity.users u WHERE u.reseller_id = t.id
                  AND ($3::text IS NULL OR u.status = $3) AND ($4::uuid IS NULL OR u.id < $4)
                ORDER BY u.id DESC LIMIT $5) u
            UNION ALL
            SELECT u.* FROM customers t CROSS JOIN LATERAL (
                SELECT * FROM identity.users u WHERE u.customer_id = t.id
                  AND ($3::text IS NULL OR u.status = $3) AND ($4::uuid IS NULL OR u.id < $4)
                ORDER BY u.id DESC LIMIT $5) u
        ), newest AS (
            SELECT * FROM users ORDER BY id DESC LIMIT $5
        )
        SELECT u.id AS "id!", u.email AS "email!", u.display_name AS "display_name!",
               u.status AS "status!", ur.role AS "role!", u.tenant_kind AS "tenant_kind!",
               u.reseller_id AS "reseller_id?", u.customer_id AS "customer_id?",
               u.created_at AS "created_at!",
               EXISTS (SELECT 1 FROM identity.mfa_settings m
                       WHERE m.user_id = u.id AND m.confirmed_at IS NOT NULL) AS "mfa_enabled!"
        FROM newest u JOIN identity.user_roles ur ON ur.user_id = u.id
        ORDER BY u.id DESC LIMIT $5
        "#,
        scope.reseller,
        scope.customer,
        status,
        page.before,
        page.limit + 1,
    )
    .fetch_all(tx.conn())
    .await
}

/// Finds and locks a user that `actor` may change.
async fn target(tx: &mut ScopedTx, actor: &Identity, id: UserId) -> Result<Target, UserError> {
    // Lock first: the row read afterwards is then the current one. Row-level
    // security already limits this statement to the scope.
    sqlx::query!(
        "SELECT id FROM identity.users WHERE id = $1 FOR UPDATE",
        id.as_uuid()
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(UserError::NotFound)?;
    let row = find(tx, id.as_uuid()).await?.ok_or(UserError::NotFound)?;
    let tenant = row.tenant()?;
    let user = User::try_from(row)?;
    if id == actor.user_id {
        return Err(UserError::Forbidden(
            "Use your own account settings for this, or ask another administrator.",
        ));
    }
    if !actor.outranks(user.role) {
        return Err(UserError::Forbidden("This user's role is above yours."));
    }
    Ok(Target { user, tenant })
}

/// Refuses a change that would leave the platform without an administrator.
/// Needs [`one_at_a_time`], otherwise two changes at once could both pass.
async fn keep_one_super_admin(conn: &mut PgConnection, leaving: &User) -> Result<(), UserError> {
    if leaving.role != Role::SuperAdmin || leaving.status != UserStatus::Active {
        return Ok(());
    }
    let another = sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT 1 FROM identity.users u JOIN identity.user_roles ur ON ur.user_id = u.id
               WHERE ur.role = 'SUPER_ADMIN' AND u.status = 'active' AND u.id <> $1
           ) AS "another!""#,
        leaving.id
    )
    .fetch_one(conn)
    .await?;
    if another {
        Ok(())
    } else {
        Err(UserError::Conflict(
            "This is the last active super administrator.",
        ))
    }
}

/// Runs changes made by super administrators one after the other. Taken before
/// any row lock, so that two of them cannot block each other.
async fn one_at_a_time(tx: &mut ScopedTx, actor: &Identity) -> Result<(), sqlx::Error> {
    const SUPER_ADMIN_CHANGES: i64 = 0x5355_5045_5241_444d;
    if actor.role == Role::SuperAdmin {
        sqlx::query!("SELECT pg_advisory_xact_lock($1)", SUPER_ADMIN_CHANGES)
            .execute(tx.conn())
            .await?;
    }
    Ok(())
}

fn valid_name(name: &str) -> Result<String, UserError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 200 || name.chars().any(char::is_control) {
        return Err(UserError::Invalid {
            field: "display_name",
            message: "Enter a name of up to 200 characters.",
        });
    }
    Ok(name.to_owned())
}

pub struct Invitation {
    pub email: String,
    pub display_name: String,
    pub role: Role,
    /// The caller's own tenant if absent.
    pub tenant: Option<TenantRef>,
}

#[derive(Clone)]
pub struct Users {
    auth: Arc<Auth>,
}

impl Users {
    pub const fn new(auth: Arc<Auth>) -> Self {
        Self { auth }
    }

    async fn begin(&self, actor: &Identity, needs: Permission) -> Result<ScopedTx, UserError> {
        actor.require(needs)?;
        Ok(self.auth.db().begin(actor.scope()).await?)
    }

    pub async fn list(
        &self,
        actor: &Identity,
        status: Option<UserStatus>,
        page: PageRequest,
    ) -> Result<Page<User>, UserError> {
        let mut tx = self.begin(actor, Permission::UsersRead).await?;
        let rows = select(&mut tx, status, page).await?;
        tx.commit().await?;
        let Page { items, next } = Page::from_rows(rows, page.limit, |row| row.id);
        Ok(Page {
            items: items
                .into_iter()
                .map(User::try_from)
                .collect::<Result<_, _>>()?,
            next,
        })
    }

    pub async fn get(&self, actor: &Identity, id: UserId) -> Result<User, UserError> {
        let mut tx = self.begin(actor, Permission::UsersRead).await?;
        let row = find(&mut tx, id.as_uuid()).await?;
        tx.commit().await?;
        row.ok_or(UserError::NotFound)?.try_into()
    }

    /// Checks that a tenant named in a request exists inside the scope.
    async fn resolve_tenant(tx: &mut ScopedTx, wanted: TenantRef) -> Result<Tenant, UserError> {
        let scope = tx.scope().filter();
        match (wanted.kind, wanted.id) {
            (TenantKind::Platform, None) if scope.all => Ok(Tenant::Platform),
            (TenantKind::Platform, _) => Err(UserError::NotFound),
            (_, None) => Err(UserError::Invalid {
                field: "tenant",
                message: "The tenant ID is missing.",
            }),
            (TenantKind::Customer, Some(id)) => sqlx::query_scalar!(
                "SELECT c.id FROM customer.customers c
                 WHERE c.id = $4 AND c.deleted_at IS NULL AND ($1 OR c.id = $3
                     OR c.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                          WHERE ancestor_id = $2))",
                scope.all,
                scope.reseller,
                scope.customer,
                id
            )
            .fetch_optional(tx.conn())
            .await?
            .map(|id| Tenant::Customer(CustomerId::from_uuid(id)))
            .ok_or(UserError::NotFound),
            (kind @ (TenantKind::Master | TenantKind::Reseller), Some(id)) => sqlx::query_scalar!(
                "SELECT r.id FROM reseller.resellers r
                     WHERE r.id = $3 AND r.kind = $4 AND r.deleted_at IS NULL AND ($1
                         OR r.id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                     WHERE ancestor_id = $2))",
                scope.all,
                scope.reseller,
                id,
                kind.as_str()
            )
            .fetch_optional(tx.conn())
            .await?
            .map(|id| {
                let id = ResellerId::from_uuid(id);
                if kind == TenantKind::Master {
                    Tenant::Master(id)
                } else {
                    Tenant::Reseller(id)
                }
            })
            .ok_or(UserError::NotFound),
        }
    }

    pub async fn invite(
        &self,
        actor: &Identity,
        invitation: Invitation,
        client: &Client,
    ) -> Result<User, UserError> {
        let mut tx = self.begin(actor, Permission::UsersManage).await?;
        let email = normalize_email(&invitation.email).ok_or(UserError::Invalid {
            field: "email",
            message: "Enter a valid email address.",
        })?;
        let name = valid_name(&invitation.display_name)?;
        let tenant = match invitation.tenant {
            Some(wanted) => Self::resolve_tenant(&mut tx, wanted).await?,
            None => actor.tenant,
        };
        check_role(actor, invitation.role, tenant)?;
        let id = insert_user(
            tx.conn(),
            &email,
            &name,
            invitation.role,
            tenant,
            Some(actor.user_id),
        )
        .await?;
        self.auth.send_invitation(tx.conn(), id, &email).await?;
        record(
            &mut tx,
            Action::UserInvited,
            actor,
            (id, tenant),
            client,
            json!({"email": email, "role": invitation.role}),
        )
        .await?;
        let row = find(&mut tx, id.as_uuid()).await?;
        tx.commit().await?;
        row.ok_or(UserError::Data("new user"))?.try_into()
    }

    /// Sends a new invitation link; the old one stops working.
    pub async fn invite_again(
        &self,
        actor: &Identity,
        id: UserId,
        client: &Client,
    ) -> Result<(), UserError> {
        let mut tx = self.begin(actor, Permission::UsersManage).await?;
        let target = target(&mut tx, actor, id).await?;
        if target.user.status != UserStatus::Invited {
            return Err(UserError::Conflict("This user has already accepted."));
        }
        self.auth
            .send_invitation(tx.conn(), id, &target.user.email)
            .await?;
        record(
            &mut tx,
            Action::UserInvited,
            actor,
            (id, target.tenant),
            client,
            json!({"again": true}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn rename(
        &self,
        actor: &Identity,
        id: UserId,
        name: &str,
        client: &Client,
    ) -> Result<User, UserError> {
        let mut tx = self.begin(actor, Permission::UsersManage).await?;
        let mut target = target(&mut tx, actor, id).await?;
        let name = valid_name(name)?;
        sqlx::query!(
            "UPDATE identity.users SET display_name = $2, updated_at = now() WHERE id = $1",
            id.as_uuid(),
            name
        )
        .execute(tx.conn())
        .await?;
        let detail = json!({"from": target.user.display_name, "to": name});
        record(
            &mut tx,
            Action::UserRenamed,
            actor,
            (id, target.tenant),
            client,
            detail,
        )
        .await?;
        tx.commit().await?;
        target.user.display_name = name;
        Ok(target.user)
    }

    /// Changes the role and ends the user's sessions, because the new role may
    /// require a second factor.
    pub async fn set_role(
        &self,
        actor: &Identity,
        id: UserId,
        role: Role,
        client: &Client,
    ) -> Result<User, UserError> {
        let mut tx = self.begin(actor, Permission::UsersManage).await?;
        one_at_a_time(&mut tx, actor).await?;
        let mut target = target(&mut tx, actor, id).await?;
        check_role(actor, role, target.tenant)?;
        if role == target.user.role {
            return Ok(target.user);
        }
        keep_one_super_admin(tx.conn(), &target.user).await?;
        sqlx::query!(
            "UPDATE identity.user_roles SET role = $2, granted_by = $3, granted_at = now()
             WHERE user_id = $1",
            id.as_uuid(),
            role.as_str(),
            actor.user_id.as_uuid()
        )
        .execute(tx.conn())
        .await?;
        end_all_sessions(tx.conn(), id, None, "role_changed").await?;
        let detail = json!({"from": target.user.role, "to": role});
        record(
            &mut tx,
            Action::UserRoleChanged,
            actor,
            (id, target.tenant),
            client,
            detail,
        )
        .await?;
        tx.commit().await?;
        target.user.role = role;
        Ok(target.user)
    }

    pub async fn block(
        &self,
        actor: &Identity,
        id: UserId,
        client: &Client,
    ) -> Result<User, UserError> {
        let mut tx = self.begin(actor, Permission::UsersManage).await?;
        one_at_a_time(&mut tx, actor).await?;
        let mut target = target(&mut tx, actor, id).await?;
        if target.user.status == UserStatus::Blocked {
            return Ok(target.user);
        }
        keep_one_super_admin(tx.conn(), &target.user).await?;
        set_status(tx.conn(), id, UserStatus::Blocked, Some(actor.role)).await?;
        end_all_sessions(tx.conn(), id, None, "user_blocked").await?;
        // Open links must not work again after a later restore.
        sqlx::query!(
            "UPDATE identity.user_tokens SET used_at = now() WHERE user_id = $1 AND used_at IS NULL",
            id.as_uuid()
        )
        .execute(tx.conn())
        .await?;
        record(
            &mut tx,
            Action::UserBlocked,
            actor,
            (id, target.tenant),
            client,
            json!({}),
        )
        .await?;
        tx.commit().await?;
        target.user.status = UserStatus::Blocked;
        Ok(target.user)
    }

    pub async fn restore(
        &self,
        actor: &Identity,
        id: UserId,
        client: &Client,
    ) -> Result<User, UserError> {
        let mut tx = self.begin(actor, Permission::UsersManage).await?;
        let mut target = target(&mut tx, actor, id).await?;
        if target.user.status != UserStatus::Blocked {
            return Ok(target.user);
        }
        let row = sqlx::query!(
            r#"SELECT password_hash IS NOT NULL AS "has_password!", blocked_rank
               FROM identity.users WHERE id = $1"#,
            id.as_uuid()
        )
        .fetch_one(tx.conn())
        .await?;
        if row
            .blocked_rank
            .is_some_and(|rank| rank > actor.role.rank())
        {
            return Err(UserError::Forbidden(
                "This user was blocked by someone above you. Ask them to restore the user.",
            ));
        }
        let status = if row.has_password {
            UserStatus::Active
        } else {
            UserStatus::Invited
        };
        set_status(tx.conn(), id, status, None).await?;
        record(
            &mut tx,
            Action::UserRestored,
            actor,
            (id, target.tenant),
            client,
            json!({}),
        )
        .await?;
        tx.commit().await?;
        target.user.status = status;
        Ok(target.user)
    }

    /// For a lost phone. Also ends all sessions and tells the user.
    pub async fn reset_mfa(
        &self,
        actor: &Identity,
        id: UserId,
        client: &Client,
    ) -> Result<(), UserError> {
        let mut tx = self.begin(actor, Permission::UsersSupport).await?;
        let target = target(&mut tx, actor, id).await?;
        remove_mfa(tx.conn(), id).await?;
        end_all_sessions(tx.conn(), id, None, "mfa_reset").await?;
        self.auth
            .notify(tx.conn(), id, &target.user.email, Notice::MfaReset)
            .await?;
        record(
            &mut tx,
            Action::UserMfaReset,
            actor,
            (id, target.tenant),
            client,
            json!({}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn end_sessions(
        &self,
        actor: &Identity,
        id: UserId,
        client: &Client,
    ) -> Result<u64, UserError> {
        let mut tx = self.begin(actor, Permission::UsersSupport).await?;
        let target = target(&mut tx, actor, id).await?;
        let count = end_all_sessions(tx.conn(), id, None, "ended_by_admin").await?;
        record(
            &mut tx,
            Action::UserSessionsEnded,
            actor,
            (id, target.tenant),
            client,
            json!({"count": count}),
        )
        .await?;
        tx.commit().await?;
        Ok(count)
    }
}

/// May `actor` give `role` to someone in `tenant`?
fn check_role(actor: &Identity, role: Role, tenant: Tenant) -> Result<(), UserError> {
    if !role.fits(tenant.kind()) {
        return Err(UserError::Invalid {
            field: "role",
            message: "This role does not exist in that kind of tenant.",
        });
    }
    if !actor.outranks(role) {
        return Err(UserError::Forbidden(
            "You cannot grant a role above your own.",
        ));
    }
    Ok(())
}

async fn insert_user(
    conn: &mut PgConnection,
    email: &str,
    name: &str,
    role: Role,
    tenant: Tenant,
    granted_by: Option<UserId>,
) -> Result<UserId, UserError> {
    let id = UserId::new();
    sqlx::query!(
        "INSERT INTO identity.users
             (id, tenant_kind, reseller_id, customer_id, email, display_name, status)
         VALUES ($1, $2, $3, $4, $5, $6, 'invited')",
        id.as_uuid(),
        tenant.kind().as_str(),
        tenant.reseller_id(),
        tenant.customer_id(),
        email,
        name
    )
    .execute(&mut *conn)
    .await
    .map_err(|error| match error.as_database_error() {
        Some(e) if e.constraint() == Some("users_email_key") => {
            UserError::Conflict("This address cannot be invited because it is already in use.")
        }
        _ => error.into(),
    })?;
    sqlx::query!(
        "INSERT INTO identity.user_roles (user_id, tenant_kind, role, granted_by)
         VALUES ($1, $2, $3, $4)",
        id.as_uuid(),
        tenant.kind().as_str(),
        role.as_str(),
        granted_by.map(UserId::as_uuid)
    )
    .execute(&mut *conn)
    .await?;
    Ok(id)
}

/// `blocked_by`: role of whoever blocks the user.
async fn set_status(
    conn: &mut PgConnection,
    id: UserId,
    status: UserStatus,
    blocked_by: Option<Role>,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE identity.users SET status = $2, blocked_rank = $3, updated_at = now() WHERE id = $1",
        id.as_uuid(),
        status.as_str(),
        blocked_by.map(Role::rank)
    )
    .execute(conn)
    .await?;
    Ok(())
}

async fn record(
    tx: &mut ScopedTx,
    action: Action,
    actor: &Identity,
    (user, tenant): (UserId, Tenant),
    client: &Client,
    detail: serde_json::Value,
) -> Result<(), sqlx::Error> {
    resellermail_audit::record(
        tx.conn(),
        Event {
            action,
            actor: Some(actor.user_id),
            resource: ("user", user.as_uuid()),
            tenant,
            client: Some(client),
            detail,
        },
    )
    .await
}
