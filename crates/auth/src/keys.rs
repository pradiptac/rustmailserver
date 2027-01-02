//! API keys. A key acts for the person who created it.
//!
//! Its secret is shown once and stored as a hash, which is also how it is found:
//! no comparison takes longer for a nearly right key.

use std::net::IpAddr;

use ipnetwork::IpNetwork;
use resellermail_audit::{Action, Event};
use resellermail_core::{ApiKeyId, Client, Page, PageRequest, UserId};
use resellermail_crypto::{OpaqueToken, sha256};
use resellermail_rbac::{Identity, Permission, RbacError, Role, ScopedTx, Tenant};
use secrecy::{ExposeSecret, SecretString};
use serde::Serialize;
use serde_json::json;
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::{Auth, AuthError, Notice, sessions};

pub const API_KEY_PREFIX: &str = "rm_live_";
/// Characters of the secret that stay visible, out of 43.
const VISIBLE: usize = 6;
const MAX_USABLE: i64 = 20;
const MAX_NETWORKS: usize = 20;
/// So that "the same day next year" also works in a leap year.
const MAX_DAYS: i64 = 366;

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct ApiKey {
    pub id: Uuid,
    /// Whom the key acts for.
    pub user_id: Uuid,
    pub name: String,
    /// Start of the key, to recognise it.
    pub prefix: String,
    /// The key can do what is listed here and what its user may do at the
    /// time.
    pub permissions: Vec<Permission>,
    /// Empty: usable from everywhere.
    pub networks: Vec<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
    /// Accurate to a minute.
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_used_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub revoked_at: Option<OffsetDateTime>,
    /// It works and ends within 30 days. Its owner got an email.
    pub ends_soon: bool,
}

struct Row {
    id: Uuid,
    user_id: Uuid,
    name: String,
    prefix: String,
    permissions: Vec<String>,
    networks: Vec<IpNetwork>,
    created_at: OffsetDateTime,
    expires_at: OffsetDateTime,
    last_used_at: Option<OffsetDateTime>,
    revoked_at: Option<OffsetDateTime>,
}

impl TryFrom<Row> for ApiKey {
    type Error = AuthError;
    fn try_from(row: Row) -> Result<Self, AuthError> {
        Ok(Self {
            id: row.id,
            user_id: row.user_id,
            name: row.name,
            prefix: row.prefix,
            permissions: row
                .permissions
                .iter()
                .map(|p| Permission::parse(p).ok_or(RbacError::Data("permission")))
                .collect::<Result<_, _>>()?,
            networks: row.networks.iter().map(ToString::to_string).collect(),
            created_at: row.created_at,
            expires_at: row.expires_at,
            last_used_at: row.last_used_at,
            revoked_at: row.revoked_at,
            ends_soon: row.revoked_at.is_none() && ends_soon(row.expires_at),
        })
    }
}

pub struct NewApiKey {
    pub name: String,
    pub permissions: Vec<Permission>,
    /// Networks or single addresses. Empty: from everywhere.
    pub networks: Vec<String>,
    pub expires_at: OffsetDateTime,
    pub password: SecretString,
    /// Needed if two-step sign-in is on.
    pub code: Option<String>,
}

const fn invalid(field: &'static str, message: &'static str) -> AuthError {
    AuthError::Invalid { field, message }
}

fn valid_name(name: &str) -> Result<&str, AuthError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 || name.chars().any(char::is_control) {
        return Err(invalid("name", "Enter a name of up to 100 characters."));
    }
    Ok(name)
}

fn valid_permissions(
    identity: &Identity,
    wanted: &[Permission],
) -> Result<Vec<&'static str>, AuthError> {
    if wanted.is_empty() {
        return Err(invalid("permissions", "Choose at least one permission."));
    }
    if !wanted.iter().all(|p| p.for_api_keys()) {
        return Err(invalid(
            "permissions",
            "API keys cannot manage users, other keys, money or the mail queue.",
        ));
    }
    if !wanted.iter().all(|p| identity.has(*p)) {
        return Err(AuthError::NotAllowed(
            "You can only give permissions that you have yourself.",
        ));
    }
    let mut permissions: Vec<_> = wanted.iter().map(|p| p.as_str()).collect();
    permissions.sort_unstable();
    permissions.dedup();
    Ok(permissions)
}

/// Whoever has such a key can give plans and block customers, so it works only from the servers
/// of the portal that sells.
fn few_addresses(networks: &[IpNetwork]) -> Result<(), AuthError> {
    let narrow = |network: &IpNetwork| match network {
        IpNetwork::V4(network) => network.prefix() >= 24,
        IpNetwork::V6(network) => network.prefix() >= 64,
    };
    if networks.is_empty() || !networks.iter().all(narrow) {
        return Err(invalid(
            "networks",
            "A key that gives plans needs the addresses of the servers that use it. A network may \
             be at most /24 wide, or /64 for IPv6.",
        ));
    }
    Ok(())
}

/// In one form, each once. A field `networks` is what an error names.
pub fn valid_networks(networks: &[String]) -> Result<Vec<IpNetwork>, AuthError> {
    if networks.len() > MAX_NETWORKS {
        return Err(invalid("networks", "Enter at most 20 networks."));
    }
    let mut valid = networks
        .iter()
        .map(|text| network(text.trim()))
        .collect::<Option<Vec<_>>>()
        .ok_or(invalid(
            "networks",
            "Enter addresses or networks, for example 192.0.2.7 or 2001:db8::/32.",
        ))?;
    valid.sort_unstable();
    valid.dedup();
    Ok(valid)
}

/// An address alone means that host.
fn network(text: &str) -> Option<IpNetwork> {
    let network: IpNetwork = text.parse().ok()?;
    // Callers are compared in their IPv4 form, so this would never match.
    if matches!(network.ip(), IpAddr::V6(ip) if ip.to_ipv4_mapped().is_some()) {
        return None;
    }
    IpNetwork::new(network.network(), network.prefix()).ok()
}

fn ends_soon(expires_at: OffsetDateTime) -> bool {
    let now = OffsetDateTime::now_utc();
    expires_at > now && expires_at <= now + Duration::days(30)
}

fn valid_expiry(expires_at: OffsetDateTime) -> Result<(), AuthError> {
    let now = OffsetDateTime::now_utc();
    if expires_at <= now || expires_at > now + Duration::days(MAX_DAYS) {
        return Err(invalid(
            "expires_at",
            "Enter a time in the future, at most one year from now.",
        ));
    }
    Ok(())
}

/// The tenant of a user whose keys `actor` may see and revoke: themselves, or
/// whom they may also change as a user.
async fn owner(tx: &mut ScopedTx, actor: &Identity, user: Uuid) -> Result<Tenant, AuthError> {
    if user == actor.user_id.as_uuid() {
        return Ok(actor.tenant);
    }
    let scope = tx.scope().filter();
    let row = sqlx::query!(
        "SELECT u.tenant_kind, u.reseller_id, u.customer_id, ur.role
         FROM identity.users u JOIN identity.user_roles ur ON ur.user_id = u.id
         WHERE u.id = $4 AND ($1 OR u.customer_id = $3
                OR u.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                     WHERE ancestor_id = $2)
                OR u.customer_id IN (SELECT c.id FROM customer.customers c
                                     JOIN reseller.reseller_hierarchy h ON h.descendant_id = c.reseller_id
                                     WHERE h.ancestor_id = $2))",
        scope.all,
        scope.reseller,
        scope.customer,
        user
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(AuthError::NotFound)?;
    let role = Role::parse(&row.role).ok_or(RbacError::Data("role"))?;
    if !actor.has(Permission::UsersManage) || !actor.outranks(role) {
        return Err(AuthError::NotFound);
    }
    let tenant = Tenant::from_columns(&row.tenant_kind, row.reseller_id, row.customer_id);
    Ok(tenant.ok_or(RbacError::Data("tenant"))?)
}

/// Revokes every key of a user, where the account may have been in the hands of
/// someone else. The caller has locked the user. Returns how many.
pub async fn revoke_all(conn: &mut PgConnection, user: UserId) -> Result<u64, sqlx::Error> {
    let revoked = sqlx::query!(
        "UPDATE identity.api_keys SET revoked_at = now()
         WHERE user_id = $1 AND revoked_at IS NULL AND expires_at > now()",
        user.as_uuid()
    )
    .execute(conn)
    .await?;
    Ok(revoked.rows_affected())
}

async fn usable(conn: &mut PgConnection, user: UserId) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT count(*) AS "usable!" FROM identity.api_keys
           WHERE user_id = $1 AND revoked_at IS NULL AND expires_at > now()"#,
        user.as_uuid()
    )
    .fetch_one(conn)
    .await
}

impl Auth {
    /// How many keys of the caller end if the own password changes.
    pub async fn usable_keys(&self, identity: &Identity) -> Result<i64, AuthError> {
        let mut tx = self.db.begin(identity.scope()).await?;
        let usable = usable(tx.conn(), identity.user_id).await?;
        tx.commit().await?;
        Ok(usable)
    }

    /// The user behind an API key. `None` if there is no such key; without an
    /// identity if it cannot be used, or not from this address.
    pub async fn authenticate_key(
        &self,
        key: &str,
        ip: IpAddr,
    ) -> Result<Option<(ApiKeyId, Option<Identity>)>, AuthError> {
        let Some(secret) = key.strip_prefix(API_KEY_PREFIX) else {
            return Ok(None);
        };
        Ok(Identity::load_by_key(&self.db, &sha256(secret.as_bytes()), ip).await?)
    }

    /// Creates a key for the caller and returns it with its secret, which cannot
    /// be read again.
    pub async fn create_api_key(
        &self,
        identity: &Identity,
        new: &NewApiKey,
        client: &Client,
    ) -> Result<(ApiKey, SecretString), AuthError> {
        identity.require(Permission::ApiKeysManage)?;
        let name = valid_name(&new.name)?;
        let permissions = valid_permissions(identity, &new.permissions)?;
        let networks = valid_networks(&new.networks)?;
        if new.permissions.contains(&Permission::PlansAssign) {
            few_addresses(&networks)?;
        }
        valid_expiry(new.expires_at)?;
        let verified = self
            .confirm_user(identity, Some(&new.password), new.code.as_deref(), client)
            .await?;

        let mut tx = self.db.begin(identity.scope()).await?;
        // Locks the user, so that keys are counted one after the other and none
        // appears while all are revoked.
        sessions::recheck(tx.conn(), identity, Some(&verified)).await?;
        if let Some(customer) = identity.tenant.customer_id() {
            let included = sqlx::query_scalar!(
                r#"SELECT api_access AS "included!" FROM billing.limits($1)"#,
                customer
            )
            .fetch_optional(tx.conn())
            .await?;
            if included != Some(true) {
                return Err(AuthError::NotAllowed(
                    "Your plan does not include API keys.",
                ));
            }
        }
        let usable = usable(tx.conn(), identity.user_id).await?;
        if usable >= MAX_USABLE {
            return Err(AuthError::Conflict(
                "You already have 20 API keys. Revoke one that you no longer need.",
            ));
        }
        let secret = OpaqueToken::generate()?;
        let visible: String = secret.token.expose_secret().chars().take(VISIBLE).collect();
        let row = sqlx::query_as!(
            Row,
            r#"INSERT INTO identity.api_keys
                   (id, user_id, name, prefix, secret_hash, permissions, networks, expires_at)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
               RETURNING id, user_id, name, prefix, permissions,
                   networks AS "networks: Vec<IpNetwork>", created_at, expires_at, last_used_at,
                   revoked_at"#,
            ApiKeyId::new().as_uuid(),
            identity.user_id.as_uuid(),
            name,
            format!("{API_KEY_PREFIX}{visible}"),
            &secret.hash[..],
            &permissions as &[&str],
            &networks,
            new.expires_at
        )
        .fetch_one(tx.conn())
        .await?;
        let key = ApiKey::try_from(row)?;
        resellermail_audit::record(
            tx.conn(),
            Event {
                action: Action::ApiKeyCreated,
                actor: Some(identity.user_id),
                resource: ("api_key", key.id),
                tenant: identity.tenant,
                client: Some(client),
                detail: json!({
                    "user_id": key.user_id, "name": key.name, "permissions": key.permissions,
                    "networks": key.networks,
                    "expires_at": key.expires_at.format(&Rfc3339).ok(),
                }),
            },
        )
        .await?;
        self.notify(
            tx.conn(),
            identity.user_id,
            &identity.email,
            Notice::ApiKeyCreated { name: &key.name },
        )
        .await?;
        tx.commit().await?;
        let secret = format!("{API_KEY_PREFIX}{}", secret.token.expose_secret());
        Ok((key, secret.into()))
    }

    /// Keys of the caller or of a user they manage, newest first, also those
    /// that have ended.
    pub async fn api_keys(
        &self,
        identity: &Identity,
        user: Option<Uuid>,
        page: PageRequest,
    ) -> Result<Page<ApiKey>, AuthError> {
        identity.require(Permission::ApiKeysManage)?;
        let mut tx = self.db.begin(identity.scope()).await?;
        let user = user.unwrap_or(identity.user_id.as_uuid());
        owner(&mut tx, identity, user).await?;
        let rows = sqlx::query_as!(
            Row,
            r#"SELECT id, user_id, name, prefix, permissions,
                      networks AS "networks: Vec<IpNetwork>", created_at, expires_at,
                      last_used_at, revoked_at
               FROM identity.api_keys WHERE user_id = $1 AND ($2::uuid IS NULL OR id < $2)
               ORDER BY id DESC LIMIT $3"#,
            user,
            page.before,
            page.limit + 1
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        let Page { items, next } = Page::from_rows(rows, page.limit, |row| row.id);
        let items = items
            .into_iter()
            .map(ApiKey::try_from)
            .collect::<Result<_, _>>()?;
        Ok(Page { items, next })
    }

    /// Ends a key for good. Works at once.
    pub async fn revoke_api_key(
        &self,
        identity: &Identity,
        key: ApiKeyId,
        client: &Client,
    ) -> Result<(), AuthError> {
        identity.require(Permission::ApiKeysManage)?;
        let mut tx = self.db.begin(identity.scope()).await?;
        let user = sqlx::query_scalar!(
            "SELECT user_id FROM identity.api_keys WHERE id = $1",
            key.as_uuid()
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(AuthError::NotFound)?;
        let tenant = owner(&mut tx, identity, user).await?;
        sessions::lock_user(tx.conn(), UserId::from_uuid(user)).await?;
        let name = sqlx::query_scalar!(
            "UPDATE identity.api_keys SET revoked_at = now()
             WHERE id = $1 AND revoked_at IS NULL RETURNING name",
            key.as_uuid()
        )
        .fetch_optional(tx.conn())
        .await?;
        if let Some(name) = name {
            resellermail_audit::record(
                tx.conn(),
                Event {
                    action: Action::ApiKeyRevoked,
                    actor: Some(identity.user_id),
                    resource: ("api_key", key.as_uuid()),
                    tenant,
                    client: Some(client),
                    detail: json!({"user_id": user, "name": name}),
                },
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{few_addresses, network, valid_expiry};
    use time::{Duration, OffsetDateTime};

    #[test]
    fn networks_are_brought_into_one_form() {
        for (text, expected) in [
            ("192.0.2.7", "192.0.2.7/32"),
            ("192.0.2.7/24", "192.0.2.0/24"),
            ("2001:db8::1", "2001:db8::1/128"),
            ("2001:DB8:0:1::9/48", "2001:db8::/48"),
        ] {
            assert_eq!(network(text).unwrap().to_string(), expected);
        }
        for text in [
            "",
            "example.com",
            "192.0.2",
            "192.0.2.0/33",
            "192.0.2.0/24/8",
            "::ffff:192.0.2.7",
            "::1/129",
            "10.0.0.1-10.0.0.9",
        ] {
            assert!(network(text).is_none(), "{text}");
        }
    }

    #[test]
    fn a_key_that_gives_plans_works_from_few_addresses() {
        let few = |texts: &[&str]| {
            let networks: Vec<_> = texts.iter().map(|text| network(text).unwrap()).collect();
            few_addresses(&networks).is_ok()
        };
        assert!(few(&["192.0.2.7", "198.51.100.0/24", "2001:db8::/64"]));
        assert!(!few(&[]));
        assert!(!few(&["192.0.2.7", "198.51.100.0/23"]));
        assert!(!few(&["2001:db8::/63"]));
        assert!(!few(&["0.0.0.0/0"]));
    }

    #[test]
    fn a_key_ends_within_a_year() {
        let now = OffsetDateTime::now_utc();
        assert!(valid_expiry(now + Duration::minutes(1)).is_ok());
        assert!(valid_expiry(now + Duration::days(365)).is_ok());
        assert!(valid_expiry(now + Duration::days(367)).is_err());
        assert!(valid_expiry(now).is_err());
        assert!(valid_expiry(now - Duration::days(1)).is_err());
    }
}
