//! How the portals look to the customers of a reseller, and whom they ask for
//! help.
//!
//! Which brand applies is looked up each time and never stored with a customer.
//! So a move to another reseller changes everything at once.

mod color;
mod logo;
mod names;
mod support;

use std::sync::Arc;

pub use color::{Colors, Rgb, Tone};
pub use logo::{Logo, LogoError, LogoType, MAX_BYTES as MAX_LOGO_BYTES};
pub use names::Reserved;
pub use support::{Contact, Seller};

use resellermail_audit::{Action, Event, record};
use resellermail_auth::Auth;
use resellermail_config::{Place, Portals};
use resellermail_core::{Client, CustomerId};
use resellermail_crypto::sha256;
use resellermail_notifications::PRODUCT;
use resellermail_rbac::{Db, Identity, Permission, RbacError, ScopedTx, Tenant};
use resellermail_tenants::{TenantError, resolve_reseller};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

/// Addresses a reseller can ever have. None is given back.
pub const MAX_SUBDOMAINS: i64 = 5;
/// While the platform has not chosen a colour.
const PLATFORM_COLOR: &str = "#0f766e";
/// Any number, the same for all who take or change names.
const NAMES_LOCK: i64 = 0x6272_616e_6473;

#[derive(Debug, thiserror::Error)]
pub enum BrandError {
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
    Logo(#[from] LogoError),
    #[error(transparent)]
    Rbac(#[from] RbacError),
    #[error("tenant: {0}")]
    Tenant(TenantError),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("unexpected value in the database: {0}")]
    Data(&'static str),
}

impl From<TenantError> for BrandError {
    fn from(error: TenantError) -> Self {
        match error {
            TenantError::NotFound => Self::NotFound,
            TenantError::Database(error) => Self::Database(error),
            other => Self::Tenant(other),
        }
    }
}

const fn invalid(field: &'static str, message: &'static str) -> BrandError {
    BrandError::Invalid { field, message }
}

/// A brand as the portals show it.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Look {
    pub name: String,
    pub colors: Colors,
    /// Path of the logo at the API. It changes with the logo.
    pub logo_url: Option<String>,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Subdomain {
    pub name: String,
    pub url: String,
    /// The one in use. The others lead to the same brand.
    pub current: bool,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct BrandBlock {
    pub reason: String,
    #[serde(with = "time::serde::rfc3339")]
    pub blocked_at: OffsetDateTime,
}

/// What a reseller, or the platform, has set.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct BrandSettings {
    /// `null` for the platform.
    pub reseller_id: Option<Uuid>,
    /// `null` until something was chosen.
    pub own: Option<Look>,
    /// What customers see now: the own brand, else that of the level above.
    pub applies: Look,
    /// Set if the platform switched the own brand off.
    pub blocked: Option<BrandBlock>,
    /// All addresses that were ever chosen.
    pub subdomains: Vec<Subdomain>,
    pub max_subdomains: i64,
}

#[derive(Clone, Debug)]
pub struct NewLook {
    pub name: String,
    pub color: String,
    pub subdomain: Option<String>,
}

/// For a page that nobody is signed in to.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct PublicBrand {
    #[serde(flatten)]
    pub look: Look,
    /// Whether the host belongs to a brand. If not, this is the platform's look.
    pub is_brand: bool,
    /// Where the portal of this brand is now. Go there if it is another address.
    /// `null` if the host is unknown.
    pub portal_url: Option<String>,
}

/// For somebody who is signed in.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct MyBrand {
    #[serde(flatten)]
    pub look: Look,
    /// The portal where this account belongs.
    pub portal_url: String,
    /// Webmail under this brand.
    pub webmail_url: String,
}

/// Everything another program needs to show a brand.
#[derive(Clone, Debug)]
pub struct LiveBrand {
    /// `None` for the platform.
    pub reseller_id: Option<Uuid>,
    pub name: String,
    pub colors: Colors,
    pub logo: Option<LiveLogo>,
    /// The part before the domain that is in use.
    pub subdomain: Option<String>,
    /// Those from before, which still work.
    pub old_subdomains: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct LiveLogo {
    /// `image/png`, `image/jpeg` or `image/webp`.
    pub kind: String,
    /// SHA-256 in hex. Changes with the bytes.
    pub hash: String,
    pub bytes: Vec<u8>,
}

/// All brands that are switched on, the platform's first, for workers.
pub async fn live(db: &Db) -> Result<Vec<LiveBrand>, BrandError> {
    let mut tx = db.begin_system().await?;
    let rows = sqlx::query!(
        r#"SELECT b.reseller_id, b.name, b.color, b.logo, b.logo_type, b.logo_hash,
                  (SELECT s.name FROM reseller.subdomains s
                   WHERE s.reseller_id = b.reseller_id AND s.current) AS subdomain,
                  ARRAY(SELECT s.name FROM reseller.subdomains s
                        WHERE s.reseller_id = b.reseller_id AND NOT s.current
                        ORDER BY s.name) AS "old_subdomains!"
           FROM reseller.brands b
           WHERE NOT EXISTS (
               SELECT 1 FROM reseller.brand_blocks x WHERE x.reseller_id = b.reseller_id)
           ORDER BY b.reseller_id NULLS FIRST"#
    )
    .fetch_all(tx.conn())
    .await?;
    tx.commit().await?;
    rows.into_iter()
        .map(|row| {
            let logo = row.logo.zip(row.logo_type).zip(row.logo_hash);
            Ok(LiveBrand {
                reseller_id: row.reseller_id,
                colors: Rgb::parse(&row.color)
                    .and_then(Rgb::colors)
                    .ok_or(BrandError::Data("color"))?,
                name: row.name,
                logo: logo.map(|((bytes, kind), hash)| LiveLogo {
                    kind,
                    hash: hex(&hash),
                    bytes,
                }),
                subdomain: row.subdomain,
                old_subdomains: row.old_subdomains,
            })
        })
        .collect()
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Availability {
    pub free: bool,
    /// Why not.
    pub reason: Option<String>,
    /// The address it would be.
    pub url: Option<String>,
}

struct Row {
    name: String,
    color: String,
    logo_hash: Option<Vec<u8>>,
    subdomain: Option<String>,
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut text, byte| {
        // Writing to a string cannot fail.
        let _ = write!(text, "{byte:02x}");
        text
    })
}

fn look(name: &str, color: &str, logo_hash: Option<&[u8]>) -> Result<Look, BrandError> {
    Ok(Look {
        name: name.to_owned(),
        colors: Rgb::parse(color)
            .and_then(Rgb::colors)
            .ok_or(BrandError::Data("color"))?,
        logo_url: logo_hash.map(|hash| format!("/api/v1/brand/logo/{}", hex(hash))),
    })
}

fn shown(row: Option<&Row>) -> Result<Look, BrandError> {
    match row {
        Some(row) => look(&row.name, &row.color, row.logo_hash.as_deref()),
        None => look(PRODUCT, PLATFORM_COLOR, None),
    }
}

async fn applicable(conn: &mut PgConnection, of: Tenant) -> Result<Option<Row>, sqlx::Error> {
    sqlx::query_as!(
        Row,
        r#"SELECT name AS "name!", color AS "color!", logo_hash, subdomain
           FROM reseller.applicable_brand($1, $2)"#,
        of.customer_id(),
        of.reseller_id()
    )
    .fetch_optional(conn)
    .await
}

/// The reseller a request names, `None` for the platform, if it is in the scope.
async fn owner(tx: &mut ScopedTx, wanted: Option<Uuid>) -> Result<Tenant, BrandError> {
    match wanted {
        Some(id) => Ok(resolve_reseller(tx, id).await?),
        None if tx.scope().filter().all => Ok(Tenant::Platform),
        None => Err(BrandError::NotFound),
    }
}

/// Only for one's own, except for the platform. The row policies say the same.
fn may_change(actor: &Identity, owner: Tenant) -> Result<(), BrandError> {
    if actor.tenant == Tenant::Platform || actor.tenant == owner {
        Ok(())
    } else {
        Err(BrandError::Forbidden(
            "Only this reseller itself or the platform can change this.",
        ))
    }
}

/// One change at a time for each reseller, and for the platform's own.
async fn lock(conn: &mut PgConnection, owner: Tenant) -> Result<(), BrandError> {
    if let Some(id) = owner.reseller_id() {
        sqlx::query_scalar!(
            "SELECT id FROM reseller.resellers WHERE id = $1 FOR NO KEY UPDATE",
            id
        )
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(BrandError::NotFound)?;
    } else {
        sqlx::query!("SELECT pg_advisory_xact_lock($1, 0)", 0x6272_616e)
            .execute(conn)
            .await?;
    }
    Ok(())
}

async fn log(
    tx: &mut ScopedTx,
    actor: &Identity,
    owner: Tenant,
    client: &Client,
    action: Action,
    detail: Value,
) -> Result<(), sqlx::Error> {
    record(
        tx.conn(),
        Event {
            action,
            actor: Some(actor.user_id),
            resource: ("brand", owner.reseller_id().unwrap_or_default()),
            tenant: owner,
            client: Some(client),
            detail,
        },
    )
    .await
}

#[derive(Clone)]
pub struct Brands {
    auth: Arc<Auth>,
    reserved: Reserved,
}

impl Brands {
    pub const fn new(auth: Arc<Auth>, reserved: Reserved) -> Self {
        Self { auth, reserved }
    }

    fn db(&self) -> &Db {
        self.auth.db()
    }

    fn portals(&self) -> &Portals {
        self.auth.portals()
    }

    // Without sign-in ---------------------------------------------------------

    /// Whether a browser at this origin shows one of our portals now.
    pub async fn is_portal(&self, place: Place<'_>) -> Result<bool, BrandError> {
        let Place::Brand(subdomain) = place else {
            return Ok(true);
        };
        let mut tx = self.db().begin_system().await?;
        let live = sqlx::query_scalar!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM reseller.subdomains s
                   JOIN reseller.brands b ON b.reseller_id = s.reseller_id
                   WHERE s.name = $1 AND NOT EXISTS (
                       SELECT 1 FROM reseller.brand_blocks x WHERE x.reseller_id = s.reseller_id)
               ) AS "live!""#,
            subdomain
        )
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(live)
    }

    /// The look for a host, whatever the text is.
    pub async fn at(&self, host: &str) -> Result<PublicBrand, BrandError> {
        let host = host.to_ascii_lowercase();
        let place = self.portals().by_host(&host);
        let mut tx = self.db().begin_system().await?;
        if let Some(Place::Brand(subdomain)) = place {
            let row = sqlx::query_as!(
                Row,
                r#"SELECT b.name, b.color, b.logo_hash, c.name AS "subdomain?"
                   FROM reseller.subdomains s
                   JOIN reseller.brands b ON b.reseller_id = s.reseller_id
                   LEFT JOIN reseller.subdomains c ON c.reseller_id = s.reseller_id AND c.current
                   WHERE s.name = $1 AND NOT EXISTS (
                       SELECT 1 FROM reseller.brand_blocks x WHERE x.reseller_id = s.reseller_id)"#,
                subdomain
            )
            .fetch_optional(tx.conn())
            .await?;
            if let Some(row) = row {
                tx.commit().await?;
                let portal = row.subdomain.as_deref();
                return Ok(PublicBrand {
                    look: shown(Some(&row))?,
                    is_brand: true,
                    portal_url: Some(portal.map_or_else(
                        || self.portals().customer(),
                        |subdomain| self.portals().brand(subdomain),
                    )),
                });
            }
        }
        let row = applicable(tx.conn(), Tenant::Platform).await?;
        tx.commit().await?;
        Ok(PublicBrand {
            look: shown(row.as_ref())?,
            is_brand: false,
            portal_url: match place {
                Some(Place::Admin) => Some(self.portals().admin()),
                Some(Place::Reseller) => Some(self.portals().reseller()),
                Some(Place::Customer) => Some(self.portals().customer()),
                Some(Place::Brand(_)) | None => None,
            },
        })
    }

    /// Type and bytes of a logo that some brand uses now.
    pub async fn logo(&self, hash: &str) -> Result<(String, Vec<u8>), BrandError> {
        if hash.len() != 64 || !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(BrandError::NotFound);
        }
        let mut tx = self.db().begin_system().await?;
        let row = sqlx::query!(
            r#"SELECT b.logo_type AS "kind!", b.logo AS "bytes!" FROM reseller.brands b
               WHERE b.logo_hash = decode($1, 'hex') AND NOT EXISTS (
                   SELECT 1 FROM reseller.brand_blocks x WHERE x.reseller_id = b.reseller_id)
               LIMIT 1"#,
            hash
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(BrandError::NotFound)?;
        tx.commit().await?;
        Ok((row.kind, row.bytes))
    }

    // For everybody signed in ---------------------------------------------------

    pub async fn mine(&self, actor: &Identity) -> Result<MyBrand, BrandError> {
        let mut tx = self.db().begin(actor.scope()).await?;
        let row = match actor.tenant {
            // The other two portals always look like the platform's.
            Tenant::Customer(_) => applicable(tx.conn(), actor.tenant).await?,
            _ => applicable(tx.conn(), Tenant::Platform).await?,
        };
        tx.commit().await?;
        let subdomain = row.as_ref().and_then(|row| row.subdomain.as_deref());
        Ok(MyBrand {
            look: shown(row.as_ref())?,
            portal_url: match (actor.tenant, subdomain) {
                (Tenant::Platform, _) => self.portals().admin(),
                (Tenant::Master(_) | Tenant::Reseller(_), _) => self.portals().reseller(),
                (Tenant::Customer(_), Some(subdomain)) => self.portals().brand(subdomain),
                (Tenant::Customer(_), None) => self.portals().customer(),
            },
            webmail_url: subdomain.map_or_else(
                || self.portals().webmail(),
                |subdomain| self.portals().brand_webmail(subdomain),
            ),
        })
    }

    /// Where the people of a customer read their mail. The caller has checked
    /// that the customer may be seen.
    pub async fn webmail_of(&self, customer: CustomerId) -> Result<String, BrandError> {
        let mut tx = self.db().begin_system().await?;
        let row = applicable(tx.conn(), Tenant::Customer(customer)).await?;
        tx.commit().await?;
        Ok(match row.and_then(|row| row.subdomain) {
            Some(subdomain) => self.portals().brand_webmail(&subdomain),
            None => self.portals().webmail(),
        })
    }

    // Settings ------------------------------------------------------------------

    async fn settings(
        &self,
        tx: &mut ScopedTx,
        owner: Tenant,
    ) -> Result<BrandSettings, BrandError> {
        let id = owner.reseller_id();
        let scope = tx.scope().filter();
        let own = sqlx::query!(
            "SELECT name, color, logo_hash FROM reseller.brands
             WHERE reseller_id IS NOT DISTINCT FROM $1
               AND ($2 OR reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                          WHERE ancestor_id = $3))",
            id,
            scope.all,
            scope.reseller
        )
        .fetch_optional(tx.conn())
        .await?;
        let subdomains = sqlx::query!(
            "SELECT name, current FROM reseller.subdomains
             WHERE reseller_id = $1
               AND ($2 OR reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                          WHERE ancestor_id = $3))
             ORDER BY current DESC, name",
            id,
            scope.all,
            scope.reseller
        )
        .fetch_all(tx.conn())
        .await?;
        let blocked = sqlx::query_as!(
            BrandBlock,
            "SELECT reason, blocked_at FROM reseller.brand_blocks
             WHERE reseller_id = $1
               AND ($2 OR reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                          WHERE ancestor_id = $3))",
            id,
            scope.all,
            scope.reseller
        )
        .fetch_optional(tx.conn())
        .await?;
        let applies = applicable(tx.conn(), owner).await?;
        Ok(BrandSettings {
            reseller_id: id,
            own: own
                .map(|own| look(&own.name, &own.color, own.logo_hash.as_deref()))
                .transpose()?,
            applies: shown(applies.as_ref())?,
            blocked,
            subdomains: subdomains
                .into_iter()
                .map(|row| Subdomain {
                    url: self.portals().brand(&row.name),
                    name: row.name,
                    current: row.current,
                })
                .collect(),
            max_subdomains: MAX_SUBDOMAINS,
        })
    }

    /// `None` names the platform.
    pub async fn get(
        &self,
        actor: &Identity,
        of: Option<Uuid>,
    ) -> Result<BrandSettings, BrandError> {
        actor.require(Permission::BrandingManage)?;
        let mut tx = self.db().begin(actor.scope()).await?;
        let owner = owner(&mut tx, of).await?;
        let settings = self.settings(&mut tx, owner).await?;
        tx.commit().await?;
        Ok(settings)
    }

    async fn change(
        &self,
        actor: &Identity,
        of: Option<Uuid>,
    ) -> Result<(ScopedTx, Tenant), BrandError> {
        actor.require(Permission::BrandingManage)?;
        let mut tx = self.db().begin(actor.scope()).await?;
        let owner = owner(&mut tx, of).await?;
        may_change(actor, owner)?;
        lock(tx.conn(), owner).await?;
        Ok((tx, owner))
    }

    pub async fn put(
        &self,
        actor: &Identity,
        of: Option<Uuid>,
        new: NewLook,
        client: &Client,
    ) -> Result<BrandSettings, BrandError> {
        let (mut tx, owner) = self.change(actor, of).await?;
        let name = names::brand_name(&new.name).map_err(|message| invalid("name", message))?;
        let color = Rgb::parse(&new.color)
            .ok_or_else(|| invalid("color", "Enter a colour such as #0f766e."))?;
        if color.colors().is_none() {
            return Err(invalid(
                "color",
                "Neither black nor white text can be read on this colour. Make it a little \
                 lighter or darker.",
            ));
        }
        let subdomain = new.subdomain.filter(|name| !name.is_empty());
        // Two people cannot take names that look alike at the same time.
        sqlx::query!("SELECT pg_advisory_xact_lock($1)", NAMES_LOCK)
            .execute(tx.conn())
            .await?;
        let before = self.settings(&mut tx, owner).await?;
        let key = names::key(&name);
        if let Some(id) = owner.reseller_id() {
            let platform = platform_name(&mut tx).await?;
            if self.reserved.imitates(&name, platform.as_deref()) {
                return Err(invalid(
                    "name",
                    "This name could be taken for the platform. Choose another one.",
                ));
            }
            if let Some(subdomain) = &subdomain {
                self.use_subdomain(&mut tx, id, subdomain, &before, platform.as_deref())
                    .await?;
            } else {
                sqlx::query!(
                    "UPDATE reseller.subdomains SET current = false
                     WHERE reseller_id = $1 AND current",
                    id
                )
                .execute(tx.conn())
                .await?;
            }
        } else if subdomain.is_some() {
            return Err(invalid(
                "subdomain",
                "The platform has the addresses from its settings.",
            ));
        }
        if taken(&mut tx, &key, owner).await? {
            return Err(invalid(
                "name",
                "Another brand has this name or a very similar one.",
            ));
        }
        let updated = sqlx::query!(
            "UPDATE reseller.brands SET name = $2, name_key = $3, color = $4, updated_at = now()
             WHERE reseller_id IS NOT DISTINCT FROM $1",
            owner.reseller_id(),
            name,
            key,
            color.hex()
        )
        .execute(tx.conn())
        .await?;
        if updated.rows_affected() == 0 {
            sqlx::query!(
                "INSERT INTO reseller.brands (reseller_id, name, name_key, color)
                 VALUES ($1, $2, $3, $4)",
                owner.reseller_id(),
                name,
                key,
                color.hex()
            )
            .execute(tx.conn())
            .await?;
        }
        let after = self.settings(&mut tx, owner).await?;
        let summary = |settings: &BrandSettings| {
            json!({
                "name": settings.own.as_ref().map(|own| &own.name),
                "color": settings.own.as_ref().map(|own| &own.colors.color),
                "subdomain": settings.subdomains.iter().find(|s| s.current).map(|s| &s.name),
            })
        };
        let detail = json!({"from": summary(&before), "to": summary(&after)});
        log(&mut tx, actor, owner, client, Action::BrandChanged, detail).await?;
        tx.commit().await?;
        Ok(after)
    }

    async fn use_subdomain(
        &self,
        tx: &mut ScopedTx,
        reseller: Uuid,
        name: &str,
        before: &BrandSettings,
        platform: Option<&str>,
    ) -> Result<(), BrandError> {
        let known = before.subdomains.iter().find(|known| known.name == name);
        if known.is_some_and(|known| known.current) {
            return Ok(());
        }
        if known.is_none() {
            self.reserved
                .subdomain(name, platform)
                .map_err(|message| invalid("subdomain", message))?;
            let owner = Tenant::Reseller(resellermail_core::ResellerId::from_uuid(reseller));
            if taken(tx, &names::key(name), owner).await? {
                return Err(invalid(
                    "subdomain",
                    "This address is taken, or too similar to another one.",
                ));
            }
            if i64::try_from(before.subdomains.len()).is_ok_and(|count| count >= MAX_SUBDOMAINS) {
                return Err(invalid(
                    "subdomain",
                    "You have used all your addresses. Choose one of those you had before.",
                ));
            }
        }
        sqlx::query!(
            "UPDATE reseller.subdomains SET current = false WHERE reseller_id = $1 AND current",
            reseller
        )
        .execute(tx.conn())
        .await?;
        if known.is_some() {
            sqlx::query!(
                "UPDATE reseller.subdomains SET current = true WHERE reseller_id = $1 AND name = $2",
                reseller,
                name
            )
            .execute(tx.conn())
            .await?;
        } else {
            sqlx::query!(
                "INSERT INTO reseller.subdomains (name, name_key, reseller_id, current)
                 VALUES ($1, $2, $3, true)",
                name,
                names::key(name),
                reseller
            )
            .execute(tx.conn())
            .await?;
        }
        Ok(())
    }

    /// Whether the caller's own reseller could take this address. Says neither
    /// who has it nor whether it is still in use.
    pub async fn check_subdomain(
        &self,
        actor: &Identity,
        name: &str,
    ) -> Result<Availability, BrandError> {
        actor.require(Permission::BrandingManage)?;
        let no = |reason: &str| Availability {
            free: false,
            reason: Some(reason.to_owned()),
            url: None,
        };
        let mut tx = self.db().begin(actor.scope()).await?;
        let platform = platform_name(&mut tx).await?;
        let own = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM reseller.subdomains
                              WHERE name = $1 AND reseller_id = $2) AS "own!""#,
            name,
            actor.tenant.reseller_id()
        )
        .fetch_one(tx.conn())
        .await?;
        if !own {
            if let Err(message) = self.reserved.subdomain(name, platform.as_deref()) {
                return Ok(no(message));
            }
            if taken(&mut tx, &names::key(name), actor.tenant).await? {
                return Ok(no("This address is taken, or too similar to another one."));
            }
        }
        tx.commit().await?;
        Ok(Availability {
            free: true,
            reason: None,
            url: Some(self.portals().brand(name)),
        })
    }

    // Logo ------------------------------------------------------------------------

    pub async fn put_logo(
        &self,
        actor: &Identity,
        of: Option<Uuid>,
        bytes: &[u8],
        content_type: Option<&str>,
        client: &Client,
    ) -> Result<BrandSettings, BrandError> {
        let (mut tx, owner) = self.change(actor, of).await?;
        let logo = Logo::read(bytes, content_type)?;
        let hash = sha256(&logo.bytes);
        sqlx::query!(
            "UPDATE reseller.brands
             SET logo = $2, logo_type = $3, logo_hash = $4, updated_at = now()
             WHERE reseller_id IS NOT DISTINCT FROM $1 RETURNING name",
            owner.reseller_id(),
            logo.bytes,
            logo.kind.mime(),
            &hash[..]
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(BrandError::Conflict("Choose a name and a colour first."))?;
        let detail = json!({
            "sha256": hex(&hash), "type": logo.kind.mime(), "bytes": logo.bytes.len(),
            "width": logo.width, "height": logo.height,
        });
        log(
            &mut tx,
            actor,
            owner,
            client,
            Action::BrandLogoChanged,
            detail,
        )
        .await?;
        let settings = self.settings(&mut tx, owner).await?;
        tx.commit().await?;
        Ok(settings)
    }

    /// Nothing happens if there is none.
    pub async fn remove_logo(
        &self,
        actor: &Identity,
        of: Option<Uuid>,
        client: &Client,
    ) -> Result<(), BrandError> {
        let (mut tx, owner) = self.change(actor, of).await?;
        let removed = sqlx::query!(
            "UPDATE reseller.brands
             SET logo = NULL, logo_type = NULL, logo_hash = NULL, updated_at = now()
             WHERE reseller_id IS NOT DISTINCT FROM $1 AND logo IS NOT NULL",
            owner.reseller_id()
        )
        .execute(tx.conn())
        .await?;
        if removed.rows_affected() > 0 {
            log(
                &mut tx,
                actor,
                owner,
                client,
                Action::BrandLogoRemoved,
                json!({}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    // Switching off ------------------------------------------------------------------

    /// Only the platform. Everybody else hears so for every ID alike.
    async fn judge(
        &self,
        actor: &Identity,
        reseller: Uuid,
    ) -> Result<(ScopedTx, Tenant), BrandError> {
        actor.require(Permission::BrandingManage)?;
        if actor.tenant != Tenant::Platform {
            return Err(BrandError::Forbidden(
                "Only the platform can switch a brand on or off.",
            ));
        }
        let mut tx = self.db().begin(actor.scope()).await?;
        let owner = owner(&mut tx, Some(reseller)).await?;
        lock(tx.conn(), owner).await?;
        Ok((tx, owner))
    }

    /// Customers see the brand above from now on. The address stops working.
    pub async fn block(
        &self,
        actor: &Identity,
        reseller: Uuid,
        reason: &str,
        client: &Client,
    ) -> Result<(), BrandError> {
        let (mut tx, owner) = self.judge(actor, reseller).await?;
        let reason = reason.trim();
        if reason.is_empty() || reason.chars().count() > 500 || reason.contains('\0') {
            return Err(invalid("reason", "Enter a reason of up to 500 characters."));
        }
        let added = sqlx::query!(
            "INSERT INTO reseller.brand_blocks (reseller_id, reason, blocked_by)
             VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
            reseller,
            reason,
            actor.user_id.as_uuid()
        )
        .execute(tx.conn())
        .await?;
        if added.rows_affected() == 0 {
            return Err(BrandError::Conflict("This brand is already switched off."));
        }
        let detail = json!({"reason": reason});
        log(&mut tx, actor, owner, client, Action::BrandBlocked, detail).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn unblock(
        &self,
        actor: &Identity,
        reseller: Uuid,
        client: &Client,
    ) -> Result<(), BrandError> {
        let (mut tx, owner) = self.judge(actor, reseller).await?;
        let removed = sqlx::query!(
            "DELETE FROM reseller.brand_blocks WHERE reseller_id = $1",
            reseller
        )
        .execute(tx.conn())
        .await?;
        if removed.rows_affected() == 0 {
            return Err(BrandError::Conflict("This brand is not switched off."));
        }
        log(
            &mut tx,
            actor,
            owner,
            client,
            Action::BrandUnblocked,
            json!({}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

/// The name the platform chose, if it did.
async fn platform_name(tx: &mut ScopedTx) -> Result<Option<String>, sqlx::Error> {
    let row = applicable(tx.conn(), Tenant::Platform).await?;
    Ok(row.map(|row| row.name))
}

async fn taken(tx: &mut ScopedTx, key: &str, by: Tenant) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT reseller.brand_taken($1, $2) AS "taken!""#,
        key,
        by.reseller_id()
    )
    .fetch_one(tx.conn())
    .await
}
