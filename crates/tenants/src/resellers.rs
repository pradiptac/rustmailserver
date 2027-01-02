use resellermail_audit::Action;
use resellermail_core::{Client, Page, PageRequest, ResellerId};
use resellermail_rbac::{Identity, Permission, ScopedTx, Tenant, TenantKind};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::{
    Changes, Current, Entry, SuspensionReason, TenantError, TenantStatus, Tenants, active_parent,
    free_external_id, is_taken, may_use_external_ids, open_parent, page_of, resolve_reseller,
    valid_name,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ResellerKind {
    /// May have resellers below it.
    Master,
    Reseller,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Reseller {
    pub id: Uuid,
    /// Number of another portal. Only the platform sees it.
    pub external_id: Option<String>,
    pub kind: ResellerKind,
    /// Master reseller above. Absent if there is none in your scope.
    pub parent: Option<Uuid>,
    pub parent_name: Option<String>,
    pub name: String,
    pub contact_email: Option<String>,
    pub contact_phone: Option<String>,
    /// Customers directly under it that are not closed.
    pub customers: i64,
    /// What is in its wallet. Absent if you may not see bills, or if it is not
    /// directly below you.
    pub balance_minor: Option<i64>,
    /// Since then it can give away nothing more of its total, because something is not paid. Its
    /// customers go on. Absent if you may not see bills.
    #[serde(with = "time::serde::rfc3339::option")]
    pub billing_blocked_at: Option<time::OffsetDateTime>,
    pub status: TenantStatus,
    pub suspension_reason: Option<SuspensionReason>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: time::OffsetDateTime,
}

struct Row {
    id: Uuid,
    kind: String,
    parent_id: Option<Uuid>,
    parent_name: Option<String>,
    customers: i64,
    balance_minor: Option<i64>,
    billing_blocked_at: Option<time::OffsetDateTime>,
    external_id: Option<String>,
    name: String,
    contact_email: Option<String>,
    contact_phone: Option<String>,
    status: String,
    suspension_reason: Option<String>,
    created_at: time::OffsetDateTime,
}

impl TryFrom<Row> for Reseller {
    type Error = TenantError;
    fn try_from(row: Row) -> Result<Self, TenantError> {
        Ok(Self {
            id: row.id,
            external_id: row.external_id,
            billing_blocked_at: row.billing_blocked_at,
            kind: match row.kind.as_str() {
                "master" => ResellerKind::Master,
                "reseller" => ResellerKind::Reseller,
                _ => return Err(TenantError::Data("reseller kind")),
            },
            parent: row.parent_id,
            parent_name: row.parent_name,
            customers: row.customers,
            balance_minor: row.balance_minor,
            name: row.name,
            contact_email: row.contact_email,
            contact_phone: row.contact_phone,
            status: TenantStatus::parse(&row.status)?,
            suspension_reason: row
                .suspension_reason
                .as_deref()
                .filter(|_| row.status == "suspended")
                .map(SuspensionReason::parse)
                .transpose()?,
            created_at: row.created_at,
        })
    }
}

pub struct NewReseller {
    pub kind: ResellerKind,
    /// For a master reseller the caller's own tenant if absent.
    pub parent: Option<Uuid>,
    pub name: String,
    pub contact_email: Option<String>,
    pub contact_phone: Option<String>,
    /// Number of another portal. Only the platform gives one.
    pub external_id: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ResellerFilter {
    pub status: Option<TenantStatus>,
    pub parent: Option<Uuid>,
    /// Part of the name.
    pub search: Option<String>,
    /// Exactly this number of another portal. Only for the platform.
    pub external_id: Option<String>,
}

/// Newest first. `id` narrows the result to one reseller.
async fn select(
    tx: &mut ScopedTx,
    actor: &Identity,
    id: Option<Uuid>,
    filter: &ResellerFilter,
    page: PageRequest,
) -> Result<Vec<Row>, sqlx::Error> {
    let scope = tx.scope().filter();
    sqlx::query_as!(
        Row,
        r#"
        SELECT r.id, r.kind,
               CASE WHEN $2::uuid IS DISTINCT FROM r.id THEN r.parent_id END AS parent_id,
               (SELECT p.name FROM reseller.resellers p
                WHERE p.id = r.parent_id AND $2::uuid IS DISTINCT FROM r.id) AS parent_name,
               (SELECT count(*) FROM customer.customers c
                WHERE c.reseller_id = r.id AND c.status <> 'closed') AS "customers!",
               (SELECT w.balance_minor FROM reseller.reseller_wallets w
                WHERE w.reseller_id = r.id AND $9 AND ($1 OR $2 IN (r.id, r.parent_id)))
                   AS balance_minor,
               (SELECT t.blocked_at FROM billing.reseller_totals t
                WHERE t.reseller_id = r.id AND $10) AS billing_blocked_at,
               CASE WHEN $1 THEN r.external_id END AS external_id,
               r.name, r.contact_email, r.contact_phone, r.status, r.suspension_reason, r.created_at
        FROM reseller.resellers r
        WHERE ($1 OR r.id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                              WHERE ancestor_id = $2))
          AND ($3::uuid IS NULL OR r.id = $3)
          AND ($4::text IS NULL OR r.status = $4)
          AND ($5::uuid IS NULL OR r.parent_id = $5)
          AND ($6::text IS NULL OR strpos(lower(r.name), lower($6)) > 0)
          AND ($7::uuid IS NULL OR r.id < $7)
          AND ($11::text IS NULL OR r.external_id = $11)
        ORDER BY r.id DESC LIMIT $8
        "#,
        scope.all,
        scope.reseller,
        id,
        filter.status.map(TenantStatus::as_str),
        filter.parent,
        filter.search.as_deref(),
        page.before,
        page.limit + 1,
        actor.has(Permission::BillingRead),
        actor.has(Permission::BillingRead) || actor.has(Permission::PlansAssign),
        filter.external_id.as_deref(),
    )
    .fetch_all(tx.conn())
    .await
}

async fn find(tx: &mut ScopedTx, actor: &Identity, id: Uuid) -> Result<Reseller, TenantError> {
    let one = PageRequest {
        limit: 1,
        before: None,
    };
    select(tx, actor, Some(id), &ResellerFilter::default(), one)
        .await?
        .pop()
        .ok_or(TenantError::NotFound)?
        .try_into()
}

/// Finds and locks a reseller below the caller.
async fn target(
    tx: &mut ScopedTx,
    actor: &Identity,
    id: ResellerId,
) -> Result<(Reseller, Current, Tenant), TenantError> {
    let id = id.as_uuid();
    // Lock first: what is read afterwards is then current. Row-level security
    // already limits this statement to the scope.
    let row = sqlx::query!(
        "SELECT status, status_rank, suspension_reason FROM reseller.resellers
         WHERE id = $1 FOR UPDATE",
        id
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(TenantError::NotFound)?;
    let tenant = resolve_reseller(tx, id).await?;
    if actor.tenant.reseller_id() == Some(id) {
        return Err(TenantError::Forbidden(
            "You cannot change your own organization here. Ask whoever is above it.",
        ));
    }
    let current = Current::read(
        &row.status,
        row.status_rank,
        row.suspension_reason.as_deref(),
    )?;
    Ok((find(tx, actor, id).await?, current, tenant))
}

impl Tenants {
    pub async fn resellers(
        &self,
        actor: &Identity,
        filter: &ResellerFilter,
        page: PageRequest,
    ) -> Result<Page<Reseller>, TenantError> {
        let mut tx = self.begin(actor, Permission::ResellersRead).await?;
        if let Some(parent) = filter.parent {
            resolve_reseller(&mut tx, parent).await?;
        }
        if filter.external_id.is_some() {
            may_use_external_ids(actor)?;
        }
        let rows = select(&mut tx, actor, None, filter, page).await?;
        tx.commit().await?;
        page_of(Page::from_rows(rows, page.limit, |row| row.id))
    }

    pub async fn reseller(
        &self,
        actor: &Identity,
        id: ResellerId,
    ) -> Result<Reseller, TenantError> {
        let mut tx = self.begin(actor, Permission::ResellersRead).await?;
        let reseller = find(&mut tx, actor, id.as_uuid()).await?;
        tx.commit().await?;
        Ok(reseller)
    }

    /// For who gives plans, and may know nothing else about resellers.
    pub async fn reseller_with_total(
        &self,
        actor: &Identity,
        id: ResellerId,
    ) -> Result<Reseller, TenantError> {
        let mut tx = self.begin(actor, Permission::PlansAssign).await?;
        let reseller = find(&mut tx, actor, id.as_uuid()).await?;
        tx.commit().await?;
        Ok(reseller)
    }

    pub async fn create_reseller(
        &self,
        actor: &Identity,
        new: NewReseller,
        client: &Client,
    ) -> Result<Reseller, TenantError> {
        let mut tx = self.begin(actor, Permission::ResellersManage).await?;
        let external_id =
            free_external_id(&mut tx, actor, TenantKind::Reseller, new.external_id).await?;
        let platform = actor.tenant == Tenant::Platform;
        let parent = match (new.kind, new.parent.or(actor.tenant.reseller_id())) {
            (ResellerKind::Master, _) if !platform => {
                return Err(TenantError::Forbidden(
                    "Only the platform creates master resellers.",
                ));
            }
            (ResellerKind::Master, Some(_)) => {
                return Err(TenantError::Invalid {
                    field: "parent",
                    message: "A master reseller has nobody above it but the platform.",
                });
            }
            (_, None) => None,
            (ResellerKind::Reseller, Some(id)) => match active_parent(&mut tx, id).await? {
                Tenant::Master(_) => Some(id),
                _ => {
                    return Err(TenantError::Invalid {
                        field: "parent",
                        message: "Only a master reseller can have resellers.",
                    });
                }
            },
        };
        let name = valid_name(&new.name)?;
        let contact = Changes {
            name: None,
            contact_email: new.contact_email,
            contact_phone: new.contact_phone,
            external_id: None,
        }
        .validate()?;
        let id = ResellerId::new();
        let (kind, tenant) = match new.kind {
            ResellerKind::Master => ("master", Tenant::Master(id)),
            ResellerKind::Reseller => ("reseller", Tenant::Reseller(id)),
        };
        let id = id.as_uuid();
        let added = sqlx::query!(
            "INSERT INTO reseller.resellers
                 (id, kind, parent_id, name, contact_email, contact_phone, external_id)
             VALUES ($1, $2, $3, $4, nullif($5, ''), nullif($6, ''), $7)",
            id,
            kind,
            parent,
            name,
            contact.contact_email,
            contact.contact_phone,
            external_id
        )
        .execute(tx.conn())
        .await;
        if let Err(error) = added {
            if !is_taken(&error) {
                return Err(error.into());
            }
            drop(tx);
            let (of, id) = (TenantKind::Reseller, external_id.as_deref());
            return Err(self.owner_of_external_id(actor, of, id).await?);
        }
        let entry = Entry {
            actor,
            resource: ("reseller", id),
            tenant,
            client,
        };
        entry
            .record(&mut tx, Action::ResellerCreated, json!({"name": name}))
            .await?;
        let reseller = find(&mut tx, actor, id).await?;
        tx.commit().await?;
        Ok(reseller)
    }

    pub async fn change_reseller(
        &self,
        actor: &Identity,
        id: ResellerId,
        changes: Changes,
        client: &Client,
    ) -> Result<Reseller, TenantError> {
        let mut tx = self.begin(actor, Permission::ResellersManage).await?;
        let (before, _, tenant) = target(&mut tx, actor, id).await?;
        if changes.external_id.is_some() {
            may_use_external_ids(actor)?;
        }
        let changes = changes.validate()?;
        let external_id = changes.external_id.as_ref().and_then(Option::as_deref);
        let id = id.as_uuid();
        let changed = sqlx::query!(
            "UPDATE reseller.resellers SET
                 name = coalesce($2, name),
                 contact_email = nullif(coalesce($3, contact_email), ''),
                 contact_phone = nullif(coalesce($4, contact_phone), ''),
                 external_id = CASE WHEN $5 THEN $6 ELSE external_id END,
                 updated_at = now()
             WHERE id = $1",
            id,
            changes.name,
            changes.contact_email,
            changes.contact_phone,
            changes.external_id.is_some(),
            external_id
        )
        .execute(tx.conn())
        .await;
        if let Err(error) = changed {
            if !is_taken(&error) {
                return Err(error.into());
            }
            drop(tx);
            let of = TenantKind::Reseller;
            return Err(self.owner_of_external_id(actor, of, external_id).await?);
        }
        let after = find(&mut tx, actor, id).await?;
        let entry = Entry {
            actor,
            resource: ("reseller", id),
            tenant,
            client,
        };
        let mut detail = json!({
            "from": {"name": before.name, "contact_email": before.contact_email,
                     "contact_phone": before.contact_phone},
            "to": {"name": after.name, "contact_email": after.contact_email,
                   "contact_phone": after.contact_phone},
        });
        // Without the number: others read this entry as well.
        if before.external_id != after.external_id {
            detail["external_id_changed"] = json!(true);
        }
        entry
            .record(&mut tx, Action::ResellerChanged, detail)
            .await?;
        tx.commit().await?;
        Ok(after)
    }

    /// Stops sign-in for everyone in and below the reseller. Suspending again
    /// replaces the reason, except abuse, and, if the caller stands higher, who can lift it.
    pub async fn suspend_reseller(
        &self,
        actor: &Identity,
        id: ResellerId,
        reason: SuspensionReason,
        client: &Client,
    ) -> Result<Reseller, TenantError> {
        let mut tx = self.begin(actor, Permission::ResellersManage).await?;
        let (_, current, tenant) = target(&mut tx, actor, id).await?;
        current.may_suspend(actor, reason)?;
        let status = (TenantStatus::Suspended, Some(reason));
        let entry = Entry {
            actor,
            resource: ("reseller", id.as_uuid()),
            tenant,
            client,
        };
        let detail = json!({"reason": reason});
        let (tx, reseller) =
            set_status(tx, &entry, status, Action::ResellerSuspended, detail).await?;
        tx.commit().await?;
        Ok(reseller)
    }

    pub async fn restore_reseller(
        &self,
        actor: &Identity,
        id: ResellerId,
        client: &Client,
    ) -> Result<Reseller, TenantError> {
        let mut tx = self.begin(actor, Permission::ResellersManage).await?;
        let (reseller, current, tenant) = target(&mut tx, actor, id).await?;
        if current.status == TenantStatus::Active {
            return Ok(reseller);
        }
        current.may_restore(actor)?;
        if let Some(parent) = reseller.parent {
            open_parent(&mut tx, parent).await?;
        }
        let entry = Entry {
            actor,
            resource: ("reseller", id.as_uuid()),
            tenant,
            client,
        };
        let status = (TenantStatus::Active, None);
        let detail = json!({"from": current.status});
        let (tx, reseller) =
            set_status(tx, &entry, status, Action::ResellerRestored, detail).await?;
        tx.commit().await?;
        Ok(reseller)
    }

    /// Needs all customers and resellers below to be closed or moved first, and
    /// an empty wallet.
    pub async fn close_reseller(
        &self,
        actor: &Identity,
        id: ResellerId,
        client: &Client,
    ) -> Result<Reseller, TenantError> {
        let mut tx = self.begin(actor, Permission::ResellersManage).await?;
        let (reseller, current, tenant) = target(&mut tx, actor, id).await?;
        self.may_close(actor)?;
        current.may_change(actor)?;
        // Whoever puts something below this reseller locks its row, so nothing
        // can be added between this check and the end of the transaction.
        let open = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM customer.customers
                              WHERE reseller_id = $1 AND status <> 'closed')
                   OR EXISTS (SELECT 1 FROM reseller.resellers
                              WHERE parent_id = $1 AND status <> 'closed') AS "open!""#,
            id.as_uuid()
        )
        .fetch_one(tx.conn())
        .await?;
        if open {
            return Err(TenantError::Conflict(
                "This reseller still has open customers or resellers. Move or close them first.",
            ));
        }
        if current.status == TenantStatus::Closed && current.rank == Some(actor.authority()) {
            return Ok(reseller);
        }
        let entry = Entry {
            actor,
            resource: ("reseller", id.as_uuid()),
            tenant,
            client,
        };
        let status = (TenantStatus::Closed, None);
        let (tx, reseller) =
            set_status(tx, &entry, status, Action::ResellerClosed, json!({})).await?;
        let mut tx = tx.into_system().await?;
        self.billing
            .reseller_closed(tx.conn(), id.as_uuid())
            .await?;
        tx.commit().await?;
        Ok(reseller)
    }
}

/// Stores the status with its audit entry. Closing keeps the reason of a
/// suspension, as with customers.
async fn set_status(
    mut tx: ScopedTx,
    entry: &Entry<'_>,
    (status, reason): (TenantStatus, Option<SuspensionReason>),
    action: Action,
    detail: serde_json::Value,
) -> Result<(ScopedTx, Reseller), TenantError> {
    let id = entry.resource.1;
    let rank = (status != TenantStatus::Active).then(|| entry.actor.authority());
    sqlx::query!(
        "UPDATE reseller.resellers
         SET status = $2, status_rank = $4, updated_at = now(),
             suspension_reason = CASE WHEN $2 = 'closed' THEN suspension_reason ELSE $3 END
         WHERE id = $1",
        id,
        status.as_str(),
        reason.map(SuspensionReason::as_str),
        rank
    )
    .execute(tx.conn())
    .await?;
    entry.record(&mut tx, action, detail).await?;
    let reseller = find(&mut tx, entry.actor, id).await?;
    Ok((tx, reseller))
}
