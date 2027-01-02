//! The catalogue of the platform, and what each seller asks for it.

use std::collections::BTreeMap;

use resellermail_audit::Action;
use resellermail_core::{Client, Page, PageRequest};
use resellermail_rbac::{Identity, Permission, ScopeFilter, Tenant, TenantKind};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    Billing, BillingError, NOT_FOR_SALE,
    charge::{Buyer, Link},
    period::Interval,
};

const MIN_STORAGE: i64 = 10 * 1024 * 1024;
const MAX_STORAGE: i64 = 1024 * 1024 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum PlanStatus {
    Active,
    /// No new subscriptions. Running ones go on.
    Retired,
}

impl PlanStatus {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Retired => "retired",
        }
    }
    fn parse(text: &str) -> Result<Self, BillingError> {
        match text {
            "active" => Ok(Self::Active),
            "retired" => Ok(Self::Retired),
            _ => Err(BillingError::Data("plan status")),
        }
    }
}

/// What a plan includes. Never changes, so nobody loses what they paid for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Contents {
    pub mailboxes: i32,
    /// Per mailbox.
    pub storage_bytes: i64,
    pub domains: i32,
    /// Forwarding addresses per domain.
    pub forwarders: i32,
    /// Per mailbox.
    pub aliases: i32,
    pub api_access: bool,
    /// Shared mailboxes that come with it. Each further one counts as a mailbox.
    #[serde(default = "five")]
    pub shared_mailboxes: i32,
}

/// For programs from before there were shared mailboxes.
const fn five() -> i32 {
    5
}

impl Contents {
    fn validate(&self) -> Result<(), BillingError> {
        let checks = [
            (
                (1..=10_000).contains(&self.mailboxes),
                "mailboxes",
                "Enter between 1 and 10000.",
            ),
            (
                (MIN_STORAGE..=MAX_STORAGE).contains(&self.storage_bytes),
                "storage_bytes",
                "A mailbox can have between 10 MB (0.01 GB) and 1 TB (1024 GB).",
            ),
            (
                (1..=1000).contains(&self.domains),
                "domains",
                "Enter between 1 and 1000.",
            ),
            (
                (0..=1000).contains(&self.forwarders),
                "forwarders",
                "Enter between 0 and 1000.",
            ),
            (
                (0..=100).contains(&self.aliases),
                "aliases",
                "Enter between 0 and 100.",
            ),
            (
                (0..=1000).contains(&self.shared_mailboxes),
                "shared_mailboxes",
                "Enter between 0 and 1000.",
            ),
        ];
        match checks.into_iter().find(|(valid, ..)| !valid) {
            Some((_, field, message)) => Err(BillingError::Invalid { field, message }),
            None => Ok(()),
        }
    }
}

/// What your own seller asks from you, without tax.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Offer {
    pub interval: Interval,
    pub base_minor: i64,
    /// For each mailbox beyond the included ones. Absent if there are none for
    /// sale.
    pub extra_mailbox_minor: Option<i64>,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Plan {
    pub id: Uuid,
    /// As your seller calls it.
    pub name: String,
    /// Absent if your seller gave the plan another name.
    pub description: Option<String>,
    pub status: PlanStatus,
    #[serde(flatten)]
    pub contents: Contents,
    /// Empty for the platform. A seller's own prices are under `/prices`.
    pub offers: Vec<Offer>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Clone, Debug, Default)]
pub struct PlanFilter {
    pub status: Option<PlanStatus>,
    /// Part of the name.
    pub search: Option<String>,
}

pub struct NewPlan {
    pub name: String,
    pub description: Option<String>,
    pub contents: Contents,
}

struct PlanRow {
    id: Uuid,
    name: String,
    description: Option<String>,
    status: String,
    mailboxes: i32,
    storage_bytes: i64,
    domains: i32,
    forwarders: i32,
    aliases: i32,
    api_access: bool,
    shared_mailboxes: i32,
    created_at: OffsetDateTime,
}

fn valid_name(name: &str, field: &'static str) -> Result<String, BillingError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 || name.chars().any(char::is_control) {
        return Err(BillingError::Invalid {
            field,
            message: "Enter a name of up to 100 characters.",
        });
    }
    Ok(name.to_owned())
}

/// An empty description is none.
fn valid_description(text: &str) -> Result<String, BillingError> {
    let text = text.trim();
    if text.chars().count() > 1000 || text.contains('\0') {
        return Err(BillingError::Invalid {
            field: "description",
            message: "Enter up to 1000 characters.",
        });
    }
    Ok(text.to_owned())
}

/// The sale through which the tenant of this scope buys. `None` for the platform.
pub(crate) async fn own_link(
    conn: &mut PgConnection,
    scope: ScopeFilter,
) -> Result<Option<Link>, sqlx::Error> {
    let (buyer, seller) = match (scope.reseller, scope.customer) {
        (Some(id), _) => (
            Buyer::Reseller(id),
            sqlx::query_scalar!("SELECT parent_id FROM reseller.resellers WHERE id = $1", id)
                .fetch_one(conn)
                .await?,
        ),
        (None, Some(id)) => (
            Buyer::Customer(id),
            sqlx::query_scalar!(
                "SELECT reseller_id FROM customer.customers WHERE id = $1",
                id
            )
            .fetch_one(conn)
            .await?,
        ),
        (None, None) => return Ok(None),
    };
    Ok(Some(Link { seller, buyer }))
}

/// Everybody but the platform sees only what is offered to them now.
async fn select(
    conn: &mut PgConnection,
    link: Option<&Link>,
    id: Option<Uuid>,
    filter: &PlanFilter,
    page: PageRequest,
) -> Result<Vec<PlanRow>, sqlx::Error> {
    sqlx::query_as!(
        PlanRow,
        r#"SELECT p.id, p.name, p.description, p.status, p.mailboxes, p.storage_bytes, p.domains,
                p.forwarders, p.aliases, p.api_access, p.shared_mailboxes, p.created_at
         FROM billing.plans p
         WHERE ($1::uuid IS NULL OR p.id = $1) AND ($2::text IS NULL OR p.status = $2)
           AND ($3::uuid IS NULL OR p.id < $3)
           AND ($5 OR (p.status = 'active' AND EXISTS (
               SELECT 1 FROM billing.prices s
               WHERE s.plan_id = p.id AND s.ended_at IS NULL
                 AND s.seller_id IS NOT DISTINCT FROM $6
                 AND (s.buyer_reseller_id IS NULL OR s.buyer_reseller_id = $7)
                 AND (s.buyer_customer_id IS NULL OR s.buyer_customer_id = $8))))
           -- In the name that `with_offers` shows. A hit in another one would
           -- tell how somebody above calls the plan.
           AND ($9::text IS NULL OR strpos(lower(coalesce((
               SELECT o.plan_name FROM (
                   SELECT DISTINCT ON (s.interval) s.interval, s.plan_name FROM billing.prices s
                   WHERE NOT $5 AND s.plan_id = p.id AND s.ended_at IS NULL
                     AND s.seller_id IS NOT DISTINCT FROM $6
                     AND (s.buyer_reseller_id IS NULL OR s.buyer_reseller_id = $7)
                     AND (s.buyer_customer_id IS NULL OR s.buyer_customer_id = $8)
                   ORDER BY s.interval, num_nonnulls(s.buyer_reseller_id, s.buyer_customer_id) DESC
               ) o WHERE o.plan_name IS NOT NULL ORDER BY o.interval LIMIT 1), p.name)), lower($9)) > 0)
         ORDER BY p.id DESC LIMIT $4"#,
        id,
        filter.status.map(PlanStatus::as_str),
        page.before,
        page.limit + 1,
        link.is_none(),
        link.and_then(|link| link.seller),
        link.and_then(|link| link.buyer.reseller()),
        link.and_then(|link| link.buyer.customer()),
        filter.search.as_deref(),
    )
    .fetch_all(conn)
    .await
}

/// Adds what the buyer pays, and the names that its seller uses.
async fn with_offers(
    conn: &mut PgConnection,
    link: Option<&Link>,
    rows: Vec<PlanRow>,
) -> Result<Vec<Plan>, BillingError> {
    let mut offers: BTreeMap<Uuid, (Option<String>, Vec<Offer>)> = BTreeMap::new();
    if let Some(link) = link {
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        let prices = sqlx::query!(
            "SELECT DISTINCT ON (plan_id, interval) plan_id, interval, base_minor,
                    extra_mailbox_minor, plan_name
             FROM billing.prices
             WHERE plan_id = ANY($1) AND ended_at IS NULL
               AND seller_id IS NOT DISTINCT FROM $2
               AND (buyer_reseller_id IS NULL OR buyer_reseller_id = $3)
               AND (buyer_customer_id IS NULL OR buyer_customer_id = $4)
             ORDER BY plan_id, interval, num_nonnulls(buyer_reseller_id, buyer_customer_id) DESC",
            &ids,
            link.seller,
            link.buyer.reseller(),
            link.buyer.customer()
        )
        .fetch_all(conn)
        .await?;
        for price in prices {
            let entry = offers.entry(price.plan_id).or_default();
            entry.0 = entry.0.take().or(price.plan_name);
            entry.1.push(Offer {
                interval: Interval::parse(&price.interval)?,
                base_minor: price.base_minor,
                extra_mailbox_minor: price.extra_mailbox_minor,
            });
        }
    }
    rows.into_iter()
        .map(|row| {
            let (name, offers) = offers.remove(&row.id).unwrap_or_default();
            Ok(Plan {
                id: row.id,
                // The platform's own text might contain its name for the plan.
                description: row.description.filter(|_| name.is_none()),
                name: name.unwrap_or(row.name),
                status: PlanStatus::parse(&row.status)?,
                contents: Contents {
                    mailboxes: row.mailboxes,
                    storage_bytes: row.storage_bytes,
                    domains: row.domains,
                    forwarders: row.forwarders,
                    aliases: row.aliases,
                    api_access: row.api_access,
                    shared_mailboxes: row.shared_mailboxes,
                },
                offers,
                created_at: row.created_at,
            })
        })
        .collect()
}

async fn find(conn: &mut PgConnection, scope: ScopeFilter, id: Uuid) -> Result<Plan, BillingError> {
    let link = own_link(conn, scope).await?;
    let page = PageRequest {
        limit: 1,
        before: None,
    };
    let rows = select(conn, link.as_ref(), Some(id), &PlanFilter::default(), page).await?;
    with_offers(conn, link.as_ref(), rows)
        .await?
        .pop()
        .ok_or(BillingError::NotFound)
}

fn only_platform(actor: &Identity) -> Result<(), BillingError> {
    actor.require(Permission::PlansManage)?;
    if actor.tenant == Tenant::Platform {
        Ok(())
    } else {
        Err(BillingError::Forbidden(
            "Only the platform can do this. You can set your own prices for its plans.",
        ))
    }
}

const SAME_NAME: BillingError =
    BillingError::Conflict("Another plan already has this name. Retire it first.");

impl Billing {
    pub async fn plans(
        &self,
        actor: &Identity,
        filter: &PlanFilter,
        page: PageRequest,
    ) -> Result<Page<Plan>, BillingError> {
        let mut tx = self.begin(actor, Permission::BillingRead).await?;
        let scope = tx.scope().filter();
        let link = own_link(tx.conn(), scope).await?;
        let rows = select(tx.conn(), link.as_ref(), None, filter, page).await?;
        let rows = Page::from_rows(rows, page.limit, |row| row.id);
        let items = with_offers(tx.conn(), link.as_ref(), rows.items).await?;
        tx.commit().await?;
        Ok(Page {
            items,
            next: rows.next,
        })
    }

    pub async fn plan(&self, actor: &Identity, id: Uuid) -> Result<Plan, BillingError> {
        let mut tx = self.begin(actor, Permission::BillingRead).await?;
        let scope = tx.scope().filter();
        let plan = find(tx.conn(), scope, id).await?;
        tx.commit().await?;
        Ok(plan)
    }

    pub async fn create_plan(
        &self,
        actor: &Identity,
        new: NewPlan,
        client: &Client,
    ) -> Result<Plan, BillingError> {
        only_platform(actor)?;
        let mut tx = self.begin(actor, Permission::PlansManage).await?;
        let name = valid_name(&new.name, "name")?;
        let description = valid_description(new.description.as_deref().unwrap_or_default())?;
        new.contents.validate()?;
        let id = Uuid::now_v7();
        let contents = &new.contents;
        let added = sqlx::query!(
            "INSERT INTO billing.plans (id, name, description, mailboxes, storage_bytes, domains,
                 forwarders, aliases, api_access, shared_mailboxes)
             VALUES ($1, $2, nullif($3, ''), $4, $5, $6, $7, $8, $9, $10)
             ON CONFLICT (lower(name)) WHERE status = 'active' DO NOTHING",
            id,
            name,
            description,
            contents.mailboxes,
            contents.storage_bytes,
            contents.domains,
            contents.forwarders,
            contents.aliases,
            contents.api_access,
            contents.shared_mailboxes
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
        if added == 0 {
            return Err(SAME_NAME);
        }
        let detail = json!({"name": name, "contents": contents});
        self.record(
            tx.conn(),
            actor,
            Action::PlanCreated,
            ("plan", id),
            client,
            detail,
        )
        .await?;
        let scope = tx.scope().filter();
        let plan = find(tx.conn(), scope, id).await?;
        tx.commit().await?;
        Ok(plan)
    }

    /// Name, description or status. `None` leaves something as it is.
    pub async fn change_plan(
        &self,
        actor: &Identity,
        id: Uuid,
        name: Option<&str>,
        description: Option<&str>,
        status: Option<PlanStatus>,
        client: &Client,
    ) -> Result<Plan, BillingError> {
        only_platform(actor)?;
        let mut tx = self.begin(actor, Permission::PlansManage).await?;
        sqlx::query!(
            "SELECT id FROM billing.plans WHERE id = $1 FOR NO KEY UPDATE",
            id
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(BillingError::NotFound)?;
        let scope = tx.scope().filter();
        let before = find(tx.conn(), scope, id).await?;
        let name = name.map(|name| valid_name(name, "name")).transpose()?;
        let description = description.map(valid_description).transpose()?;
        let changed = sqlx::query!(
            "UPDATE billing.plans
             SET name = coalesce($2, name), status = coalesce($4, status), updated_at = now(),
                 description = nullif(coalesce($3, description), '')
             WHERE id = $1",
            id,
            name,
            description,
            status.map(PlanStatus::as_str)
        )
        .execute(tx.conn())
        .await;
        match changed {
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                return Err(SAME_NAME);
            }
            result => result?,
        };
        let after = find(tx.conn(), scope, id).await?;
        let detail = json!({
            "from": {"name": before.name, "description": before.description, "status": before.status},
            "to": {"name": after.name, "description": after.description, "status": after.status},
        });
        self.record(
            tx.conn(),
            actor,
            Action::PlanChanged,
            ("plan", id),
            client,
            detail,
        )
        .await?;
        tx.commit().await?;
        Ok(after)
    }
}

// Prices ------------------------------------------------------------------------

/// What you ask from your buyers, without tax.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = PlanPrice)]
pub struct SalePrice {
    pub id: Uuid,
    pub plan: Uuid,
    pub interval: Interval,
    /// Only for this reseller.
    pub reseller: Option<Uuid>,
    /// Only for this customer. Without either, the price is for everybody
    /// directly below you who has none of its own.
    pub customer: Option<Uuid>,
    /// Of that reseller or customer.
    pub buyer_name: Option<String>,
    /// Your own name for the plan, if you gave it one.
    pub plan_name: Option<String>,
    /// The name that your buyers see: your own, or the one you know it by.
    pub plan_display_name: String,
    pub base_minor: i64,
    pub extra_mailbox_minor: Option<i64>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

pub struct NewPrice {
    pub plan: Uuid,
    pub interval: Interval,
    pub reseller: Option<Uuid>,
    pub customer: Option<Uuid>,
    pub plan_name: Option<String>,
    pub base_minor: i64,
    pub extra_mailbox_minor: Option<i64>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PriceFilter {
    pub plan: Option<Uuid>,
    pub reseller: Option<Uuid>,
    pub customer: Option<Uuid>,
}

struct PriceRow {
    id: Uuid,
    plan_id: Uuid,
    interval: String,
    buyer_reseller_id: Option<Uuid>,
    buyer_customer_id: Option<Uuid>,
    buyer_name: Option<String>,
    plan_name: Option<String>,
    known_as: String,
    base_minor: i64,
    extra_mailbox_minor: Option<i64>,
    created_at: OffsetDateTime,
}

impl TryFrom<PriceRow> for SalePrice {
    type Error = BillingError;
    fn try_from(row: PriceRow) -> Result<Self, BillingError> {
        Ok(Self {
            id: row.id,
            plan: row.plan_id,
            interval: Interval::parse(&row.interval)?,
            reseller: row.buyer_reseller_id,
            customer: row.buyer_customer_id,
            buyer_name: row.buyer_name,
            plan_display_name: row.plan_name.clone().unwrap_or(row.known_as),
            plan_name: row.plan_name,
            base_minor: row.base_minor,
            extra_mailbox_minor: row.extra_mailbox_minor,
            created_at: row.created_at,
        })
    }
}

impl SalePrice {
    /// Only for entries of the seller.
    fn detail(&self) -> serde_json::Value {
        json!({
            "plan": self.plan, "interval": self.interval, "reseller": self.reseller,
            "customer": self.customer, "plan_name": self.plan_name,
            "base_minor": self.base_minor, "extra_mailbox_minor": self.extra_mailbox_minor,
        })
    }
}

/// A customer sells nothing.
fn seller(actor: &Identity) -> Result<Option<Uuid>, BillingError> {
    if actor.tenant.kind() == TenantKind::Customer {
        return Err(BillingError::Forbidden("Only sellers have prices."));
    }
    Ok(actor.tenant.reseller_id())
}

/// Somebody the seller deals with directly. Everybody else is unknown, also
/// customers of a reseller below.
async fn right_below(
    conn: &mut PgConnection,
    seller: Option<Uuid>,
    reseller: Option<Uuid>,
    customer: Option<Uuid>,
) -> Result<(), BillingError> {
    if reseller.is_some() && customer.is_some() {
        return Err(BillingError::Invalid {
            field: "customer",
            message: "Name either a reseller or a customer.",
        });
    }
    let below = sqlx::query_scalar!(
        r#"SELECT ($2::uuid IS NULL OR EXISTS (
                       SELECT 1 FROM reseller.resellers
                       WHERE id = $2 AND parent_id IS NOT DISTINCT FROM $1))
              AND ($3::uuid IS NULL OR EXISTS (
                       SELECT 1 FROM customer.customers
                       WHERE id = $3 AND reseller_id IS NOT DISTINCT FROM $1)) AS "below!""#,
        seller,
        reseller,
        customer
    )
    .fetch_one(conn)
    .await?;
    if below {
        Ok(())
    } else {
        Err(BillingError::NotFound)
    }
}

impl Billing {
    /// The seller's own current prices, newest first.
    pub async fn prices(
        &self,
        actor: &Identity,
        filter: PriceFilter,
        page: PageRequest,
    ) -> Result<Page<SalePrice>, BillingError> {
        let mut tx = self.begin(actor, Permission::BillingRead).await?;
        let seller = seller(actor)?;
        right_below(tx.conn(), seller, filter.reseller, filter.customer).await?;
        let rows = sqlx::query_as!(
            PriceRow,
            r#"SELECT id, plan_id, interval, buyer_reseller_id, buyer_customer_id, plan_name,
                    base_minor, extra_mailbox_minor, created_at,
                    coalesce((SELECT r.name FROM reseller.resellers r WHERE r.id = buyer_reseller_id),
                              (SELECT c.name FROM customer.customers c WHERE c.id = buyer_customer_id))
                         AS buyer_name, billing.plan_name(plan_id) AS "known_as!"
             FROM billing.prices
             WHERE seller_id IS NOT DISTINCT FROM $1 AND ended_at IS NULL
               AND ($2::uuid IS NULL OR plan_id = $2)
               AND ($3::uuid IS NULL OR buyer_reseller_id = $3)
               AND ($4::uuid IS NULL OR buyer_customer_id = $4)
               AND ($5::uuid IS NULL OR id < $5)
             ORDER BY id DESC LIMIT $6"#,
            seller,
            filter.plan,
            filter.reseller,
            filter.customer,
            page.before,
            page.limit + 1
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        let page = Page::from_rows(rows, page.limit, |row| row.id);
        Ok(Page {
            items: page
                .items
                .into_iter()
                .map(SalePrice::try_from)
                .collect::<Result<_, _>>()?,
            next: page.next,
        })
    }

    /// Replaces the current price for the same buyer. Running subscriptions keep
    /// theirs until they are renewed.
    pub async fn set_price(
        &self,
        actor: &Identity,
        new: NewPrice,
        client: &Client,
    ) -> Result<SalePrice, BillingError> {
        let mut tx = self.begin_sale(actor, Permission::PlansManage).await?;
        let seller = seller(actor)?;
        right_below(tx.conn(), seller, new.reseller, new.customer).await?;
        let plan_name = new
            .plan_name
            .as_deref()
            .map(|name| valid_name(name, "plan_name"))
            .transpose()?;
        if !(0..=100_000_000_000).contains(&new.base_minor) {
            return Err(BillingError::Invalid {
                field: "base_minor",
                message: "Enter an amount from ₹0 to ₹1,00,00,00,000.",
            });
        }
        if new
            .extra_mailbox_minor
            .is_some_and(|amount| !(0..=10_000_000_000).contains(&amount))
        {
            return Err(BillingError::Invalid {
                field: "extra_mailbox_minor",
                message: "Enter an amount from ₹0 to ₹10,00,00,000.",
            });
        }
        // Nobody sells what is not offered to them.
        let scope = tx.scope().filter();
        match find(tx.conn(), scope, new.plan).await {
            Ok(plan) if plan.status == PlanStatus::Active => {}
            Ok(_) | Err(BillingError::NotFound) => return Err(NOT_FOR_SALE),
            Err(error) => return Err(error),
        }
        let id = Uuid::now_v7();
        sqlx::query!(
            "UPDATE billing.prices SET ended_at = now()
             WHERE plan_id = $1 AND interval = $2 AND ended_at IS NULL
               AND seller_id IS NOT DISTINCT FROM $3
               AND buyer_reseller_id IS NOT DISTINCT FROM $4
               AND buyer_customer_id IS NOT DISTINCT FROM $5",
            new.plan,
            new.interval.as_str(),
            seller,
            new.reseller,
            new.customer
        )
        .execute(tx.conn())
        .await?;
        let row = sqlx::query_as!(
            PriceRow,
            r#"INSERT INTO billing.prices (id, plan_id, interval, seller_id, buyer_reseller_id,
                 buyer_customer_id, plan_name, base_minor, extra_mailbox_minor, created_by)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
             ON CONFLICT DO NOTHING
             RETURNING id, plan_id, interval, buyer_reseller_id, buyer_customer_id, plan_name,
                       base_minor, extra_mailbox_minor, created_at,
                       coalesce((SELECT r.name FROM reseller.resellers r WHERE r.id = buyer_reseller_id),
                              (SELECT c.name FROM customer.customers c WHERE c.id = buyer_customer_id))
                         AS buyer_name, billing.plan_name(plan_id) AS "known_as!""#,
            id,
            new.plan,
            new.interval.as_str(),
            seller,
            new.reseller,
            new.customer,
            plan_name,
            new.base_minor,
            new.extra_mailbox_minor,
            actor.user_id.as_uuid()
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(BillingError::Conflict(
            "Somebody else changed this price at the same time. Look at it again.",
        ))?;
        let price = SalePrice::try_from(row)?;
        let (action, detail) = (Action::PriceSet, price.detail());
        self.record(tx.conn(), actor, action, ("price", id), client, detail)
            .await?;
        tx.commit().await?;
        Ok(price)
    }

    /// Running subscriptions go on; they cannot be renewed without a price.
    pub async fn end_price(
        &self,
        actor: &Identity,
        id: Uuid,
        client: &Client,
    ) -> Result<(), BillingError> {
        let mut tx = self.begin_sale(actor, Permission::PlansManage).await?;
        let seller = seller(actor)?;
        let row = sqlx::query_as!(
            PriceRow,
            r#"UPDATE billing.prices SET ended_at = now()
             WHERE id = $1 AND seller_id IS NOT DISTINCT FROM $2 AND ended_at IS NULL
             RETURNING id, plan_id, interval, buyer_reseller_id, buyer_customer_id, plan_name,
                       base_minor, extra_mailbox_minor, created_at,
                       coalesce((SELECT r.name FROM reseller.resellers r WHERE r.id = buyer_reseller_id),
                              (SELECT c.name FROM customer.customers c WHERE c.id = buyer_customer_id))
                         AS buyer_name, billing.plan_name(plan_id) AS "known_as!""#,
            id,
            seller
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(BillingError::NotFound)?;
        let (action, detail) = (Action::PriceEnded, SalePrice::try_from(row)?.detail());
        self.record(tx.conn(), actor, action, ("price", id), client, detail)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}
