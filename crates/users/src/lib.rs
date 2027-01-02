//! User management inside a tenant scope.
//!
//! Every operation checks the permission first, then finds the user through
//! the caller's scope. A user outside it is "not found", never "forbidden".

mod admin;
mod portal_rules;

use std::sync::Arc;

pub use admin::{AdminCommandError, create_admin, mfa_setup_code, reset_admin_mfa};
pub use portal_rules::{NewPortalRules, PortalRules, RulesOf, TwoStep, remind_of_two_step};

use resellermail_audit::{Action, Event};
use resellermail_auth::{
    Auth, AuthError, Notice, end_all_sessions, normalize_email, remove_mfa, revoke_all_api_keys,
};
use resellermail_core::{Client, Page, PageRequest, Refusal, UserId};
use resellermail_rbac::{Identity, Permission, RbacError, Role, ScopedTx, Tenant};
use resellermail_tenants::{TenantError, TenantRef, resolve, resolve_customer, resolve_reseller};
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
    /// A limit, with an error code of its own.
    #[error(transparent)]
    Limit(#[from] Refusal),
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

impl From<TenantError> for UserError {
    fn from(error: TenantError) -> Self {
        match error {
            TenantError::NotFound => Self::NotFound,
            TenantError::Forbidden(message) => Self::Forbidden(message),
            TenantError::Conflict(message) => Self::Conflict(message),
            TenantError::Limit(refusal) => Self::Limit(refusal),
            TenantError::Moving(_) => Self::Conflict(
                "A domain of this customer is being moved to another server. Try again in an hour.",
            ),
            TenantError::Invalid { field, message } => Self::Invalid { field, message },
            TenantError::Rbac(error) => Self::Rbac(error),
            TenantError::Database(error) => Self::Database(error),
            // Only creating or changing a tenant ends like this.
            TenantError::ExternalIdTaken(_) => Self::Data("external ID of a tenant"),
            TenantError::Data(what) => Self::Data(what),
        }
    }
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

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct User {
    pub id: Uuid,
    pub email: String,
    pub display_name: String,
    pub status: UserStatus,
    pub role: Role,
    /// Added for this person, on top of what the role includes.
    pub permissions: Vec<Permission>,
    pub tenant: TenantRef,
    /// Absent for the platform.
    pub tenant_name: Option<String>,
    pub mfa_enabled: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: time::OffsetDateTime,
    /// The last complete sign-in to a portal. Absent if there was none.
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_sign_in_at: Option<time::OffsetDateTime>,
}

struct Row {
    id: Uuid,
    email: String,
    display_name: String,
    status: String,
    role: String,
    permissions: Vec<String>,
    tenant_kind: String,
    reseller_id: Option<Uuid>,
    customer_id: Option<Uuid>,
    tenant_name: Option<String>,
    mfa_enabled: bool,
    created_at: time::OffsetDateTime,
    last_sign_in_at: Option<time::OffsetDateTime>,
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
            permissions: row
                .permissions
                .iter()
                .map(|p| Permission::parse(p).ok_or(UserError::Data("permission")))
                .collect::<Result<_, _>>()?,
            email: row.email,
            display_name: row.display_name,
            tenant_name: row.tenant_name,
            mfa_enabled: row.mfa_enabled,
            created_at: row.created_at,
            last_sign_in_at: row.last_sign_in_at,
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
               u.created_at AS "created_at!", u.last_sign_in_at AS "last_sign_in_at?",
               EXISTS (SELECT 1 FROM identity.mfa_settings m
                       WHERE m.user_id = u.id AND m.confirmed_at IS NOT NULL) AS "mfa_enabled!",
               ARRAY(SELECT p.permission FROM identity.user_permissions p
                     WHERE p.user_id = u.id ORDER BY 1) AS "permissions!",
               coalesce((SELECT r.name FROM reseller.resellers r WHERE r.id = u.reseller_id),
                        (SELECT c.name FROM customer.customers c WHERE c.id = u.customer_id))
                   AS tenant_name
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
    filter: &UserFilter,
    tenant: Option<Tenant>,
    page: PageRequest,
) -> Result<Vec<Row>, sqlx::Error> {
    let scope = tx.scope().filter();
    let status = filter.status.map(UserStatus::as_str);
    let role = filter.role.map(Role::as_str);
    let search = filter.search.as_deref();
    let (in_reseller, in_customer) = (
        tenant.and_then(Tenant::reseller_id),
        tenant.and_then(Tenant::customer_id),
    );
    if scope.all {
        return sqlx::query_as!(
            Row,
            r#"
        SELECT u.id AS "id!", u.email AS "email!", u.display_name AS "display_name!",
               u.status AS "status!", ur.role AS "role!", u.tenant_kind AS "tenant_kind!",
               u.reseller_id AS "reseller_id?", u.customer_id AS "customer_id?",
               u.created_at AS "created_at!", u.last_sign_in_at AS "last_sign_in_at?",
               EXISTS (SELECT 1 FROM identity.mfa_settings m
                       WHERE m.user_id = u.id AND m.confirmed_at IS NOT NULL) AS "mfa_enabled!",
               ARRAY(SELECT p.permission FROM identity.user_permissions p
                     WHERE p.user_id = u.id ORDER BY 1) AS "permissions!",
               coalesce((SELECT r.name FROM reseller.resellers r WHERE r.id = u.reseller_id),
                        (SELECT c.name FROM customer.customers c WHERE c.id = u.customer_id))
                   AS tenant_name
        FROM identity.users u JOIN identity.user_roles ur ON ur.user_id = u.id
        WHERE ($1::text IS NULL OR u.status = $1) AND ($2::uuid IS NULL OR u.id < $2)
          AND ($4::uuid IS NULL OR u.reseller_id = $4)
          AND ($5::uuid IS NULL OR u.customer_id = $5)
          AND ($6::text IS NULL OR ur.role = $6)
          AND ($7::text IS NULL OR strpos(u.email, lower($7)) > 0
               OR strpos(lower(u.display_name), lower($7)) > 0)
        ORDER BY u.id DESC LIMIT $3
        "#,
            status,
            page.before,
            page.limit + 1,
            in_reseller,
            in_customer,
            role,
            search,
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
            WHERE (id = $2 OR reseller_id IN (SELECT id FROM resellers))
              AND $6::uuid IS NULL AND ($7::uuid IS NULL OR id = $7)
        ), chosen AS MATERIALIZED (
            SELECT id FROM resellers WHERE $7::uuid IS NULL AND ($6::uuid IS NULL OR id = $6)
        ), users AS (
            SELECT u.* FROM chosen t CROSS JOIN LATERAL (
                SELECT * FROM identity.users u WHERE u.reseller_id = t.id
                  AND ($3::text IS NULL OR u.status = $3) AND ($4::uuid IS NULL OR u.id < $4)
                  AND ($8::text IS NULL OR EXISTS (SELECT 1 FROM identity.user_roles x
                                                   WHERE x.user_id = u.id AND x.role = $8))
                  AND ($9::text IS NULL OR strpos(u.email, lower($9)) > 0
                       OR strpos(lower(u.display_name), lower($9)) > 0)
                ORDER BY u.id DESC LIMIT $5) u
            UNION ALL
            SELECT u.* FROM customers t CROSS JOIN LATERAL (
                SELECT * FROM identity.users u WHERE u.customer_id = t.id
                  AND ($3::text IS NULL OR u.status = $3) AND ($4::uuid IS NULL OR u.id < $4)
                  AND ($8::text IS NULL OR EXISTS (SELECT 1 FROM identity.user_roles x
                                                   WHERE x.user_id = u.id AND x.role = $8))
                  AND ($9::text IS NULL OR strpos(u.email, lower($9)) > 0
                       OR strpos(lower(u.display_name), lower($9)) > 0)
                ORDER BY u.id DESC LIMIT $5) u
        ), newest AS (
            SELECT * FROM users ORDER BY id DESC LIMIT $5
        )
        SELECT u.id AS "id!", u.email AS "email!", u.display_name AS "display_name!",
               u.status AS "status!", ur.role AS "role!", u.tenant_kind AS "tenant_kind!",
               u.reseller_id AS "reseller_id?", u.customer_id AS "customer_id?",
               u.created_at AS "created_at!", u.last_sign_in_at AS "last_sign_in_at?",
               EXISTS (SELECT 1 FROM identity.mfa_settings m
                       WHERE m.user_id = u.id AND m.confirmed_at IS NOT NULL) AS "mfa_enabled!",
               ARRAY(SELECT p.permission FROM identity.user_permissions p
                     WHERE p.user_id = u.id ORDER BY 1) AS "permissions!",
               coalesce((SELECT r.name FROM reseller.resellers r WHERE r.id = u.reseller_id),
                        (SELECT c.name FROM customer.customers c WHERE c.id = u.customer_id))
                   AS tenant_name
        FROM newest u JOIN identity.user_roles ur ON ur.user_id = u.id
        ORDER BY u.id DESC LIMIT $5
        "#,
        scope.reseller,
        scope.customer,
        status,
        page.before,
        page.limit + 1,
        in_reseller,
        in_customer,
        role,
        search,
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
        return Err(UserError::Forbidden(
            "You cannot change users with this role.",
        ));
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

const BLOCKED_ABOVE: &str = "This user was blocked by someone above you. Ask them to do this.";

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

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct UserPermissions {
    /// What this person has on top of the role.
    pub granted: Vec<Permission>,
    /// All that you can choose from when you replace them.
    pub grantable: Vec<Permission>,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct GrantableRole {
    pub role: Role,
    /// What you can give to a person with this role on top of it.
    pub permissions: Vec<Permission>,
}

#[derive(Clone, Debug, Default)]
pub struct UserFilter {
    pub status: Option<UserStatus>,
    pub role: Option<Role>,
    /// Only users of this reseller, without those of its customers.
    pub reseller: Option<Uuid>,
    pub customer: Option<Uuid>,
    /// Part of the address or name.
    pub search: Option<String>,
}

/// Of whom the first administrator is invited. A reseller may be a master.
#[derive(Clone, Copy, Debug)]
pub enum NewTenant {
    Customer(Uuid),
    Reseller(Uuid),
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
        filter: &UserFilter,
        page: PageRequest,
    ) -> Result<Page<User>, UserError> {
        let mut tx = self.begin(actor, Permission::UsersRead).await?;
        let tenant = named(&mut tx, filter.reseller, filter.customer).await?;
        let rows = select(&mut tx, filter, tenant, page).await?;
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

    /// What the caller could give to a user with [`Users::set_permissions`].
    /// Nothing if the caller may not change that user at all.
    pub async fn permissions(
        &self,
        actor: &Identity,
        id: UserId,
    ) -> Result<UserPermissions, UserError> {
        let mut tx = self.begin(actor, Permission::UsersRead).await?;
        let row = find(&mut tx, id.as_uuid())
            .await?
            .ok_or(UserError::NotFound)?;
        tx.commit().await?;
        let kind = row.tenant()?.kind();
        let user = User::try_from(row)?;
        let may_change =
            actor.has(Permission::UsersManage) && id != actor.user_id && actor.outranks(user.role);
        let grantable = Permission::ALL
            .iter()
            .copied()
            .filter(|p| may_change && p.grantable(user.role, kind))
            // What the user already has may stay.
            .filter(|p| actor.has(*p) || user.permissions.contains(p))
            .collect();
        Ok(UserPermissions {
            granted: user.permissions,
            grantable,
        })
    }

    /// The roles that the caller could give to somebody in a tenant, or in its
    /// own one.
    pub async fn roles(
        &self,
        actor: &Identity,
        (reseller, customer): (Option<Uuid>, Option<Uuid>),
    ) -> Result<Vec<GrantableRole>, UserError> {
        let mut tx = self.begin(actor, Permission::UsersManage).await?;
        let tenant = named(&mut tx, reseller, customer)
            .await?
            .unwrap_or(actor.tenant);
        tx.commit().await?;
        Ok(Role::ALL
            .iter()
            .copied()
            .filter(|role| check_role(actor, *role, tenant).is_ok())
            .map(|role| GrantableRole {
                role,
                permissions: Permission::ALL
                    .iter()
                    .copied()
                    .filter(|p| p.grantable(role, tenant.kind()) && actor.has(*p))
                    .collect(),
            })
            .collect())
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
            Some(wanted) => resolve(&mut tx, wanted).await?,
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

    /// Invites the one who will administer a new customer or reseller, or invites them again.
    /// Another portal does it with an API key, which can otherwise do nothing with users. So it
    /// is only possible while nobody administers the tenant: a stolen key cannot put somebody
    /// into a company that is at work. `true` if the person is new.
    pub async fn first_administrator(
        &self,
        actor: &Identity,
        of: NewTenant,
        email: &str,
        display_name: Option<&str>,
        client: &Client,
    ) -> Result<(User, bool), UserError> {
        const CLOSED: UserError = UserError::Conflict("This is closed. Restore it first.");
        let mut tx = self.begin(actor, Permission::PlansAssign).await?;
        let tenant = match of {
            NewTenant::Customer(id) => Tenant::Customer(resolve_customer(&mut tx, id).await?),
            NewTenant::Reseller(id) => resolve_reseller(&mut tx, id).await?,
        };
        // One at a time, so that two requests at once do not invite two.
        let closed = if let Some(customer) = tenant.customer_id() {
            sqlx::query_scalar!(
                r#"SELECT status = 'closed' OR erase_requested_at IS NOT NULL AS "closed!"
                   FROM customer.customers WHERE id = $1 FOR NO KEY UPDATE"#,
                customer
            )
            .fetch_one(tx.conn())
            .await?
        } else {
            sqlx::query_scalar!(
                r#"SELECT status = 'closed' AS "closed!"
                   FROM reseller.resellers WHERE id = $1 FOR NO KEY UPDATE"#,
                tenant.reseller_id()
            )
            .fetch_one(tx.conn())
            .await?
        };
        if closed {
            return Err(CLOSED);
        }
        let email = normalize_email(email).ok_or(UserError::Invalid {
            field: "email",
            message: "Enter a valid email address.",
        })?;
        let name = display_name.map(valid_name).transpose()?;
        let role = match tenant {
            Tenant::Master(_) => Role::MasterReseller,
            Tenant::Reseller(_) => Role::ResellerAdmin,
            Tenant::Customer(_) => Role::CustomerAdmin,
            Tenant::Platform => return Err(UserError::NotFound),
        };
        check_role(actor, role, tenant)?;
        // Locked, so nobody accepts an invitation between this and its end.
        let administrators = sqlx::query!(
            r#"SELECT u.id, u.email, u.status = 'invited' AND u.password_hash IS NULL AS "open!"
               FROM identity.users u JOIN identity.user_roles r ON r.user_id = u.id
               WHERE (u.customer_id = $1 OR u.reseller_id = $2) AND r.role = $3
               ORDER BY u.id FOR UPDATE OF u"#,
            tenant.customer_id(),
            tenant.reseller_id(),
            role.as_str()
        )
        .fetch_all(tx.conn())
        .await?;
        // One that somebody blocked counts as well: a program must not go around that.
        if administrators.iter().any(|one| !one.open) {
            return Err(UserError::Conflict(
                "There is an administrator already, who can invite others.",
            ));
        }
        let known = administrators.iter().find(|one| one.email == email);
        let (id, detail) = if let Some(known) = known {
            if let Some(name) = name {
                sqlx::query!(
                    "UPDATE identity.users SET display_name = $2, updated_at = now() WHERE id = $1",
                    known.id,
                    name
                )
                .execute(tx.conn())
                .await?;
            }
            (UserId::from_uuid(known.id), json!({"again": true}))
        } else {
            for old in &administrators {
                sqlx::query!("DELETE FROM identity.users WHERE id = $1", old.id)
                    .execute(tx.conn())
                    .await?;
                let action = Action::UserInvitationCancelled;
                let user = (UserId::from_uuid(old.id), tenant);
                let detail = json!({"email": old.email});
                record(&mut tx, action, actor, user, client, detail).await?;
            }
            let before_at = email.split('@').next().unwrap_or(&email).to_owned();
            let name = name.unwrap_or(before_at);
            let by = Some(actor.user_id);
            let id = insert_user(tx.conn(), &email, &name, role, tenant, by).await?;
            (id, json!({"email": email, "role": role}))
        };
        self.auth.send_invitation(tx.conn(), id, &email).await?;
        let user = (id, tenant);
        record(&mut tx, Action::UserInvited, actor, user, client, detail).await?;
        let row = find(&mut tx, id.as_uuid()).await?;
        tx.commit().await?;
        let user = row.ok_or(UserError::Data("new user"))?.try_into()?;
        Ok((user, known.is_none()))
    }

    /// Deletes a user who never accepted, which frees the address.
    pub async fn cancel_invitation(
        &self,
        actor: &Identity,
        id: UserId,
        client: &Client,
    ) -> Result<(), UserError> {
        let mut tx = self.begin(actor, Permission::UsersManage).await?;
        let target = target(&mut tx, actor, id).await?;
        if has_password(tx.conn(), id).await? {
            return Err(UserError::Conflict(
                "This user has already accepted. Block them instead.",
            ));
        }
        if blocked_rank(tx.conn(), id).await? > Some(actor.authority()) {
            return Err(UserError::Forbidden(BLOCKED_ABOVE));
        }
        sqlx::query!(
            "DELETE FROM identity.users WHERE id = $1 AND password_hash IS NULL",
            id.as_uuid()
        )
        .execute(tx.conn())
        .await?;
        record(
            &mut tx,
            Action::UserInvitationCancelled,
            actor,
            (id, target.tenant),
            client,
            json!({"email": target.user.email}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Replaces the permissions of a staff member. Works at once.
    pub async fn set_permissions(
        &self,
        actor: &Identity,
        id: UserId,
        permissions: &[Permission],
        client: &Client,
    ) -> Result<User, UserError> {
        let mut tx = self.begin(actor, Permission::UsersManage).await?;
        let mut target = target(&mut tx, actor, id).await?;
        // `target` already refuses staff who want to change colleagues.
        let mut wanted = permissions.to_vec();
        wanted.sort_by_key(|p| p.as_str());
        wanted.dedup();
        if !wanted
            .iter()
            .all(|p| p.grantable(target.user.role, target.tenant.kind()))
        {
            return Err(UserError::Invalid {
                field: "permissions",
                message: "This permission cannot be given to a user with this role.",
            });
        }
        let new = |p: &&Permission| !target.user.permissions.contains(p);
        if !wanted.iter().filter(new).all(|p| actor.has(*p)) {
            return Err(UserError::Forbidden(
                "You can only give permissions that you have yourself.",
            ));
        }
        if wanted == target.user.permissions {
            return Ok(target.user);
        }
        clear_permissions(tx.conn(), id).await?;
        for permission in &wanted {
            sqlx::query!(
                "INSERT INTO identity.user_permissions
                     (user_id, role, tenant_kind, permission, granted_by)
                 VALUES ($1, $2, $3, $4, $5)",
                id.as_uuid(),
                target.user.role.as_str(),
                target.tenant.kind().as_str(),
                permission.as_str(),
                actor.user_id.as_uuid()
            )
            .execute(tx.conn())
            .await?;
        }
        let detail = json!({"from": target.user.permissions, "to": wanted});
        record(
            &mut tx,
            Action::UserPermissionsChanged,
            actor,
            (id, target.tenant),
            client,
            detail,
        )
        .await?;
        tx.commit().await?;
        target.user.permissions = wanted;
        Ok(target.user)
    }

    /// The caller's own name. Returns it as it is stored.
    pub async fn rename_own(
        &self,
        actor: &Identity,
        name: &str,
        client: &Client,
    ) -> Result<String, UserError> {
        let name = valid_name(name)?;
        let mut tx = self.auth.db().begin(actor.scope()).await?;
        let before = sqlx::query_scalar!(
            r#"UPDATE identity.users SET display_name = $2, updated_at = now() WHERE id = $1
               RETURNING old.display_name AS "before!""#,
            actor.user_id.as_uuid(),
            name
        )
        .fetch_one(tx.conn())
        .await?;
        record(
            &mut tx,
            Action::UserRenamed,
            actor,
            (actor.user_id, actor.tenant),
            client,
            json!({"from": before, "to": name}),
        )
        .await?;
        tx.commit().await?;
        Ok(name)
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
        // Permissions of one person belong to the old role.
        clear_permissions(tx.conn(), id).await?;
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
        target.user.permissions.clear();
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
        // Blocking again matters if the caller stands higher: nobody below them
        // can lift the block afterwards.
        if target.user.status == UserStatus::Blocked
            && blocked_rank(tx.conn(), id).await? >= Some(actor.authority())
        {
            return Ok(target.user);
        }
        keep_one_super_admin(tx.conn(), &target.user).await?;
        set_status(tx.conn(), id, UserStatus::Blocked, Some(actor.authority())).await?;
        end_all_sessions(tx.conn(), id, None, "user_blocked").await?;
        let keys = revoke_all_api_keys(tx.conn(), id).await?;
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
            json!({"api_keys_revoked": keys}),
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
        if blocked_rank(tx.conn(), id).await? > Some(actor.authority()) {
            return Err(UserError::Forbidden(BLOCKED_ABOVE));
        }
        let status = if has_password(tx.conn(), id).await? {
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

    /// For a lost phone. Also ends all sessions, revokes all API keys and tells
    /// the user.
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
        let keys = revoke_all_api_keys(tx.conn(), id).await?;
        self.auth
            .notify(tx.conn(), id, &target.user.email, Notice::MfaReset)
            .await?;
        record(
            &mut tx,
            Action::UserMfaReset,
            actor,
            (id, target.tenant),
            client,
            json!({"api_keys_revoked": keys}),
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
/// The tenant that a request names, if any.
async fn named(
    tx: &mut ScopedTx,
    reseller: Option<Uuid>,
    customer: Option<Uuid>,
) -> Result<Option<Tenant>, UserError> {
    Ok(match (reseller, customer) {
        (None, None) => None,
        (Some(id), None) => Some(resolve_reseller(tx, id).await?),
        (None, Some(id)) => Some(Tenant::Customer(resolve_customer(tx, id).await?)),
        (Some(_), Some(_)) => {
            return Err(UserError::Invalid {
                field: "customer",
                message: "Name a reseller or a customer, not both.",
            });
        }
    })
}

fn check_role(actor: &Identity, role: Role, tenant: Tenant) -> Result<(), UserError> {
    if !role.fits(tenant.kind()) {
        return Err(UserError::Invalid {
            field: "role",
            message: "This role does not exist in that kind of tenant.",
        });
    }
    if !actor.outranks(role) {
        return Err(UserError::Forbidden("You cannot grant this role."));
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

async fn blocked_rank(conn: &mut PgConnection, id: UserId) -> Result<Option<i16>, sqlx::Error> {
    sqlx::query_scalar!(
        "SELECT blocked_rank FROM identity.users WHERE id = $1",
        id.as_uuid()
    )
    .fetch_one(conn)
    .await
}

/// Whether the user ever accepted the invitation.
async fn has_password(conn: &mut PgConnection, id: UserId) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT password_hash IS NOT NULL AS "has!" FROM identity.users WHERE id = $1"#,
        id.as_uuid()
    )
    .fetch_one(conn)
    .await
}

async fn clear_permissions(conn: &mut PgConnection, id: UserId) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "DELETE FROM identity.user_permissions WHERE user_id = $1",
        id.as_uuid()
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// `blocked_rank`: authority of whoever blocks the user.
async fn set_status(
    conn: &mut PgConnection,
    id: UserId,
    status: UserStatus,
    blocked_rank: Option<i16>,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE identity.users SET status = $2, blocked_rank = $3, updated_at = now() WHERE id = $1",
        id.as_uuid(),
        status.as_str(),
        blocked_rank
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
