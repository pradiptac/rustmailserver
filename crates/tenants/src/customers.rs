use std::collections::HashMap;

use resellermail_audit::{Action, Event, iso, record};
use resellermail_core::{Client, CsvFile, CustomerId, LINES_AT_ONCE, Page, PageRequest, megabytes};
use resellermail_rbac::{Identity, Permission, ScopedTx, Tenant, TenantKind};
use serde::Serialize;
use serde_json::json;
use uuid::Uuid;

use crate::{
    Changes, Current, Entry, PLATFORM, SuspensionReason, TenantError, TenantStatus, Tenants,
    active_parent, free_external_id, is_taken, may_use_external_ids,
    moving::refuse_while_any_moves, open_parent, page_of, resolve_reseller, valid_name,
};

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Customer {
    pub id: Uuid,
    /// Number of another portal. Only the platform sees it.
    pub external_id: Option<String>,
    /// Reseller or master reseller; absent for a direct customer of the platform.
    pub reseller: Option<Uuid>,
    pub reseller_name: Option<String>,
    pub name: String,
    pub contact_email: Option<String>,
    pub contact_phone: Option<String>,
    pub status: TenantStatus,
    pub suspension_reason: Option<SuspensionReason>,
    /// None of its mailboxes can send and it forwards nothing, because several of its
    /// mailboxes look stolen. Only the platform ends it.
    #[serde(with = "time::serde::rfc3339::option")]
    pub sending_blocked_at: Option<time::OffsetDateTime>,
    /// Since then nothing about it can be changed, and its personal data is being erased.
    #[serde(with = "time::serde::rfc3339::option")]
    pub erase_requested_at: Option<time::OffsetDateTime>,
    /// Name, contact, users and everything else that is personal is gone. Invoices stay.
    #[serde(with = "time::serde::rfc3339::option")]
    pub erased_at: Option<time::OffsetDateTime>,
    /// Since then it is blocked because something is not paid: nobody can use the mailboxes, and
    /// mail that arrives is kept. Absent if you may not see bills.
    #[serde(with = "time::serde::rfc3339::option")]
    pub billing_blocked_at: Option<time::OffsetDateTime>,
    /// Of the plan that another portal gave, or of the subscription that has not ended, as your
    /// seller calls it. Absent, like its state, if there is none or you may not see bills.
    pub plan_name: Option<String>,
    pub subscription_state: Option<SubscriptionState>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: time::OffsetDateTime,
}

/// Of a subscription that has not ended. A plan from another portal is active or blocked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SubscriptionState {
    /// Waits for its first payment.
    Pending,
    Active,
    /// Unpaid, but everything still works.
    Grace,
    /// Unpaid for too long.
    Blocked,
}

impl SubscriptionState {
    pub(crate) fn parse(text: &str) -> Result<Self, TenantError> {
        Ok(match text {
            "pending" => Self::Pending,
            "active" => Self::Active,
            "grace" => Self::Grace,
            "blocked" => Self::Blocked,
            _ => return Err(TenantError::Data("subscription status")),
        })
    }
}

struct Row {
    id: Uuid,
    reseller_id: Option<Uuid>,
    reseller_name: Option<String>,
    plan_name: Option<String>,
    subscription_state: Option<String>,
    billing_blocked_at: Option<time::OffsetDateTime>,
    external_id: Option<String>,
    name: String,
    contact_email: Option<String>,
    contact_phone: Option<String>,
    status: String,
    suspension_reason: Option<String>,
    sending_blocked_at: Option<time::OffsetDateTime>,
    erase_requested_at: Option<time::OffsetDateTime>,
    erased_at: Option<time::OffsetDateTime>,
    created_at: time::OffsetDateTime,
}

impl TryFrom<Row> for Customer {
    type Error = TenantError;
    fn try_from(row: Row) -> Result<Self, TenantError> {
        Ok(Self {
            id: row.id,
            external_id: row.external_id,
            billing_blocked_at: row.billing_blocked_at,
            reseller: row.reseller_id,
            reseller_name: row.reseller_name,
            plan_name: row.plan_name,
            subscription_state: row
                .subscription_state
                .as_deref()
                .map(SubscriptionState::parse)
                .transpose()?,
            name: row.name,
            contact_email: row.contact_email,
            contact_phone: row.contact_phone,
            status: TenantStatus::parse(&row.status)?,
            // A closed one only keeps it for its mail.
            suspension_reason: row
                .suspension_reason
                .as_deref()
                .filter(|_| row.status == "suspended")
                .map(SuspensionReason::parse)
                .transpose()?,
            sending_blocked_at: row.sending_blocked_at,
            erase_requested_at: row.erase_requested_at,
            erased_at: row.erased_at,
            created_at: row.created_at,
        })
    }
}

pub struct NewCustomer {
    /// The caller's own tenant if absent.
    pub reseller: Option<Uuid>,
    pub name: String,
    pub contact_email: Option<String>,
    pub contact_phone: Option<String>,
    /// Number of another portal. Only the platform gives one.
    pub external_id: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct CustomerFilter {
    pub status: Option<TenantStatus>,
    /// Customers directly under this reseller.
    pub reseller: Option<Uuid>,
    /// Part of the name.
    pub search: Option<String>,
    /// Exactly this number of another portal. Only for the platform.
    pub external_id: Option<String>,
}

/// Whoever gives plans also sees them, without the right to see bills.
fn sees_plans(actor: &Identity) -> bool {
    actor.has(Permission::BillingRead) || actor.has(Permission::PlansAssign)
}

async fn find(tx: &mut ScopedTx, actor: &Identity, id: Uuid) -> Result<Customer, TenantError> {
    let scope = tx.scope().filter();
    sqlx::query_as!(
        Row,
        r#"SELECT c.id, c.reseller_id, c.name, c.contact_email, c.contact_phone, c.status,
                c.suspension_reason, c.sending_blocked_at, c.erase_requested_at, c.erased_at, c.created_at,
                (SELECT r.name FROM reseller.resellers r WHERE r.id = c.reseller_id) AS reseller_name,
                billing.plan_name(coalesce(g.plan_id, s.plan_id)) AS plan_name,
                CASE WHEN g.customer_id IS NULL THEN s.status WHEN c.billing_blocked_at IS NULL
                     THEN 'active' ELSE 'blocked' END AS "subscription_state?",
                CASE WHEN $5 THEN c.billing_blocked_at END AS billing_blocked_at,
                CASE WHEN $1 THEN c.external_id END AS external_id
         FROM customer.customers c
         LEFT JOIN billing.given_plans g ON g.customer_id = c.id AND $5
         LEFT JOIN billing.subscriptions s
             ON s.customer_id = c.id AND s.status <> 'ended' AND $5
         WHERE c.id = $4 AND ($1 OR c.id = $3
             OR c.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                  WHERE ancestor_id = $2))"#,
        scope.all,
        scope.reseller,
        scope.customer,
        id,
        sees_plans(actor)
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(TenantError::NotFound)?
    .try_into()
}

/// Domains, mailboxes and used bytes. Row-level security limits them to the scope, and `ids`
/// come from it.
async fn figures(
    tx: &mut ScopedTx,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, (i64, i64, i64)>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT c.id AS "id!", coalesce(d.count, 0) AS "domains!",
                  coalesce(m.count, 0) AS "mailboxes!", coalesce(m.used, 0) AS "used!"
           FROM unnest($1::uuid[]) AS c (id)
           LEFT JOIN (SELECT customer_id, count(*) FROM mail.domains
                      WHERE customer_id = ANY($1) AND status <> 'deleted' GROUP BY 1) d
               ON d.customer_id = c.id
           LEFT JOIN (SELECT customer_id, count(*), sum(coalesce(used_bytes, 0))::bigint AS used
                      FROM mail.mailboxes
                      WHERE customer_id = ANY($1) AND status <> 'deleted' GROUP BY 1) m
               ON m.customer_id = c.id"#,
        ids
    )
    .fetch_all(tx.conn())
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.id, (row.domains, row.mailboxes, row.used)))
        .collect())
}

/// Newest first. Reads each visible reseller through its index, because one
/// condition over all of them would read the customers of the whole platform.
async fn select(
    tx: &mut ScopedTx,
    actor: &Identity,
    filter: &CustomerFilter,
    page: PageRequest,
) -> Result<Vec<Row>, sqlx::Error> {
    let scope = tx.scope().filter();
    let status = filter.status.map(TenantStatus::as_str);
    let billing = sees_plans(actor);
    let external_id = filter.external_id.as_deref();
    if scope.all && filter.reseller.is_none() {
        return sqlx::query_as!(
            Row,
            r#"SELECT c.id, c.reseller_id, c.name, c.contact_email, c.contact_phone, c.status,
                    c.suspension_reason, c.sending_blocked_at, c.erase_requested_at, c.erased_at, c.created_at,
                    (SELECT r.name FROM reseller.resellers r WHERE r.id = c.reseller_id) AS reseller_name,
                billing.plan_name(coalesce(g.plan_id, s.plan_id)) AS plan_name,
                CASE WHEN g.customer_id IS NULL THEN s.status WHEN c.billing_blocked_at IS NULL
                     THEN 'active' ELSE 'blocked' END AS "subscription_state?",
                CASE WHEN $5 THEN c.billing_blocked_at END AS billing_blocked_at,
                CASE WHEN true THEN c.external_id END AS external_id
             FROM customer.customers c
         LEFT JOIN billing.given_plans g ON g.customer_id = c.id AND $5
         LEFT JOIN billing.subscriptions s
             ON s.customer_id = c.id AND s.status <> 'ended' AND $5
             WHERE ($1::text IS NULL OR c.status = $1)
               AND ($2::text IS NULL OR strpos(lower(c.name), lower($2)) > 0)
               AND ($3::uuid IS NULL OR c.id < $3)
               AND ($6::text IS NULL OR c.external_id = $6)
             ORDER BY c.id DESC LIMIT $4"#,
            status,
            filter.search.as_deref(),
            page.before,
            page.limit + 1,
            billing,
            external_id,
        )
        .fetch_all(tx.conn())
        .await;
    }
    sqlx::query_as!(
        Row,
        r#"
        WITH resellers AS MATERIALIZED (
            SELECT r.id FROM reseller.resellers r
            WHERE ($1 OR r.id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                  WHERE ancestor_id = $2))
              AND ($3::uuid IS NULL OR r.id = $3)
        )
        SELECT c.id AS "id!", c.reseller_id, c.name AS "name!", c.contact_email, c.contact_phone,
               c.status AS "status!", c.suspension_reason, c.sending_blocked_at, c.erase_requested_at, c.erased_at, c.created_at AS "created_at!",
               (SELECT r.name FROM reseller.resellers r WHERE r.id = c.reseller_id) AS reseller_name,
                billing.plan_name(coalesce(g.plan_id, s.plan_id)) AS plan_name,
                CASE WHEN g.customer_id IS NULL THEN s.status WHEN c.billing_blocked_at IS NULL
                     THEN 'active' ELSE 'blocked' END AS "subscription_state?",
                CASE WHEN $8 THEN c.billing_blocked_at END AS billing_blocked_at,
                CASE WHEN $1 THEN c.external_id END AS external_id
        FROM resellers t CROSS JOIN LATERAL (
            SELECT * FROM customer.customers c
            WHERE c.reseller_id = t.id
              AND ($4::text IS NULL OR c.status = $4)
              AND ($5::text IS NULL OR strpos(lower(c.name), lower($5)) > 0)
              AND ($6::uuid IS NULL OR c.id < $6)
              AND ($9::text IS NULL OR c.external_id = $9)
            ORDER BY c.id DESC LIMIT $7) c
        LEFT JOIN billing.given_plans g ON g.customer_id = c.id AND $8
        LEFT JOIN billing.subscriptions s
             ON s.customer_id = c.id AND s.status <> 'ended' AND $8
        ORDER BY c.id DESC LIMIT $7
        "#,
        scope.all,
        scope.reseller,
        filter.reseller,
        status,
        filter.search.as_deref(),
        page.before,
        page.limit + 1,
        billing,
        external_id,
    )
    .fetch_all(tx.conn())
    .await
}

/// Finds and locks a customer.
async fn target(
    tx: &mut ScopedTx,
    actor: &Identity,
    id: CustomerId,
) -> Result<(Customer, Current), TenantError> {
    let id = id.as_uuid();
    // Lock first: what is read afterwards is then current. Not FOR UPDATE, for
    // which everybody would wait who adds something to the customer: they may
    // hold a mailbox that a change of the status needs. Row-level security
    // already limits this statement to the scope.
    let row = sqlx::query!(
        "SELECT status, status_rank, suspension_reason FROM customer.customers
         WHERE id = $1 FOR NO KEY UPDATE",
        id
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(TenantError::NotFound)?;
    let current = Current::read(
        &row.status,
        row.status_rank,
        row.suspension_reason.as_deref(),
    )?;
    let customer = find(tx, actor, id).await?;
    if customer.erase_requested_at.is_some() {
        return Err(TenantError::Conflict(
            "The data of this customer is erased, so nothing about it can be changed.",
        ));
    }
    Ok((customer, current))
}

const fn entry<'a>(actor: &'a Identity, id: CustomerId, client: &'a Client) -> Entry<'a> {
    Entry {
        actor,
        resource: ("customer", id.as_uuid()),
        tenant: Tenant::Customer(id),
        client,
    }
}

impl Tenants {
    pub async fn customers(
        &self,
        actor: &Identity,
        filter: &CustomerFilter,
        page: PageRequest,
    ) -> Result<Page<Customer>, TenantError> {
        let mut tx = self.begin(actor, Permission::CustomersRead).await?;
        if let Some(reseller) = filter.reseller {
            resolve_reseller(&mut tx, reseller).await?;
        }
        if filter.external_id.is_some() {
            may_use_external_ids(actor)?;
        }
        let rows = select(&mut tx, actor, filter, page).await?;
        tx.commit().await?;
        page_of(Page::from_rows(rows, page.limit, |row| row.id))
    }

    /// Everything that [`Self::customers`] would show on all its pages, as a CSV file.
    pub async fn export_customers(
        &self,
        actor: &Identity,
        filter: &CustomerFilter,
        client: &Client,
    ) -> Result<Vec<u8>, TenantError> {
        let mut tx = self.begin(actor, Permission::CustomersRead).await?;
        if let Some(reseller) = filter.reseller {
            resolve_reseller(&mut tx, reseller).await?;
        }
        if filter.external_id.is_some() {
            may_use_external_ids(actor)?;
        }
        let mut file = CsvFile::new(&[
            "Name",
            "State",
            "Reseller",
            "Email",
            "Phone",
            "Domains",
            "Mailboxes",
            "Used (MB)",
            "Created (IST)",
        ])?;
        let mut page = PageRequest {
            limit: LINES_AT_ONCE,
            before: None,
        };
        loop {
            let rows = select(&mut tx, actor, filter, page).await?;
            let rows = Page::from_rows(rows, page.limit, |row| row.id);
            let ids: Vec<Uuid> = rows.items.iter().map(|row| row.id).collect();
            let figures = figures(&mut tx, &ids).await?;
            for row in &rows.items {
                let (domains, mailboxes, used) = figures.get(&row.id).copied().unwrap_or_default();
                file.line([
                    row.name.as_str(),
                    &row.status,
                    row.reseller_name.as_deref().unwrap_or(""),
                    row.contact_email.as_deref().unwrap_or(""),
                    row.contact_phone.as_deref().unwrap_or(""),
                    &domains.to_string(),
                    &mailboxes.to_string(),
                    &megabytes(used),
                    &iso(row.created_at),
                ])?;
            }
            page.before = rows.next;
            if page.before.is_none() {
                break;
            }
        }
        let event = Event {
            action: Action::CustomersExported,
            actor: Some(actor.user_id),
            resource: actor.tenant.as_resource(),
            tenant: actor.tenant,
            client: Some(client),
            detail: json!({"lines": file.lines(), "status": filter.status.map(TenantStatus::as_str),
                "reseller": filter.reseller, "search": filter.search}),
        };
        record(tx.conn(), event).await?;
        tx.commit().await?;
        Ok(file.finish()?)
    }

    pub async fn customer(
        &self,
        actor: &Identity,
        id: CustomerId,
    ) -> Result<Customer, TenantError> {
        let mut tx = self.begin(actor, Permission::CustomersRead).await?;
        let customer = find(&mut tx, actor, id.as_uuid()).await?;
        tx.commit().await?;
        Ok(customer)
    }

    /// For who gives plans, and may know nothing else about customers.
    pub async fn customer_with_plan(
        &self,
        actor: &Identity,
        id: CustomerId,
    ) -> Result<Customer, TenantError> {
        let mut tx = self.begin(actor, Permission::PlansAssign).await?;
        let customer = find(&mut tx, actor, id.as_uuid()).await?;
        tx.commit().await?;
        Ok(customer)
    }

    pub async fn create_customer(
        &self,
        actor: &Identity,
        new: NewCustomer,
        client: &Client,
    ) -> Result<Customer, TenantError> {
        let mut tx = self.begin(actor, Permission::CustomersManage).await?;
        // First: whoever asks again because an answer got lost learns what there is already.
        let external_id =
            free_external_id(&mut tx, actor, TenantKind::Customer, new.external_id).await?;
        let reseller = new.reseller.or(actor.tenant.reseller_id());
        if let Some(reseller) = reseller {
            active_parent(&mut tx, reseller).await?;
        }
        let name = valid_name(&new.name)?;
        let contact = Changes {
            name: None,
            contact_email: new.contact_email,
            contact_phone: new.contact_phone,
            external_id: None,
        }
        .validate()?;
        let id = CustomerId::new();
        let added = sqlx::query!(
            "INSERT INTO customer.customers
                 (id, reseller_id, name, contact_email, contact_phone, external_id)
             VALUES ($1, $2, $3, nullif($4, ''), nullif($5, ''), $6)",
            id.as_uuid(),
            reseller,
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
            let (of, id) = (TenantKind::Customer, external_id.as_deref());
            return Err(self.owner_of_external_id(actor, of, id).await?);
        }
        entry(actor, id, client)
            .record(&mut tx, Action::CustomerCreated, json!({"name": name}))
            .await?;
        let customer = find(&mut tx, actor, id.as_uuid()).await?;
        tx.commit().await?;
        Ok(customer)
    }

    pub async fn change_customer(
        &self,
        actor: &Identity,
        id: CustomerId,
        changes: Changes,
        client: &Client,
    ) -> Result<Customer, TenantError> {
        let mut tx = self.begin(actor, Permission::CustomersManage).await?;
        let (before, _) = target(&mut tx, actor, id).await?;
        if changes.external_id.is_some() {
            may_use_external_ids(actor)?;
        }
        let changes = changes.validate()?;
        let external_id = changes.external_id.as_ref().and_then(Option::as_deref);
        let changed = sqlx::query!(
            "UPDATE customer.customers SET
                 name = coalesce($2, name),
                 contact_email = nullif(coalesce($3, contact_email), ''),
                 contact_phone = nullif(coalesce($4, contact_phone), ''),
                 external_id = CASE WHEN $5 THEN $6 ELSE external_id END,
                 updated_at = now()
             WHERE id = $1",
            id.as_uuid(),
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
            let of = TenantKind::Customer;
            return Err(self.owner_of_external_id(actor, of, external_id).await?);
        }
        let after = find(&mut tx, actor, id.as_uuid()).await?;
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
        entry(actor, id, client)
            .record(&mut tx, Action::CustomerChanged, detail)
            .await?;
        tx.commit().await?;
        Ok(after)
    }

    /// Stops sign-in for the customer's users. Suspending again replaces the
    /// reason, except abuse, and, if the caller stands higher, who can lift it.
    pub async fn suspend_customer(
        &self,
        actor: &Identity,
        id: CustomerId,
        reason: SuspensionReason,
        client: &Client,
    ) -> Result<Customer, TenantError> {
        let mut tx = self.begin(actor, Permission::CustomersManage).await?;
        let (_, current) = target(&mut tx, actor, id).await?;
        current.may_suspend(actor, reason)?;
        let status = (TenantStatus::Suspended, Some(reason));
        let detail = json!({"reason": reason});
        let entry = entry(actor, id, client);
        let (tx, customer) =
            set_status(tx, &entry, status, Action::CustomerSuspended, detail).await?;
        tx.commit().await?;
        Ok(customer)
    }

    /// A customer that was closed needs a new subscription: the billing block
    /// stays until it is paid.
    pub async fn restore_customer(
        &self,
        actor: &Identity,
        id: CustomerId,
        client: &Client,
    ) -> Result<Customer, TenantError> {
        let mut tx = self.begin(actor, Permission::CustomersManage).await?;
        let (customer, current) = target(&mut tx, actor, id).await?;
        if current.status == TenantStatus::Active {
            return Ok(customer);
        }
        current.may_restore(actor)?;
        if let Some(reseller) = customer.reseller {
            open_parent(&mut tx, reseller).await?;
        }
        let status = (TenantStatus::Active, None);
        let detail = json!({"from": current.status});
        let entry = entry(actor, id, client);
        let (tx, customer) =
            set_status(tx, &entry, status, Action::CustomerRestored, detail).await?;
        tx.commit().await?;
        Ok(customer)
    }

    /// Keeps all data. Ends the subscription.
    pub async fn close_customer(
        &self,
        actor: &Identity,
        id: CustomerId,
        client: &Client,
    ) -> Result<Customer, TenantError> {
        let mut tx = self.begin(actor, Permission::CustomersManage).await?;
        let (customer, current) = target(&mut tx, actor, id).await?;
        self.may_close(actor)?;
        current.may_change(actor)?;
        if current.status == TenantStatus::Closed && current.rank == Some(actor.authority()) {
            return Ok(customer);
        }
        let status = (TenantStatus::Closed, None);
        let entry = entry(actor, id, client);
        let (tx, customer) =
            set_status(tx, &entry, status, Action::CustomerClosed, json!({})).await?;
        let mut tx = tx.into_system().await?;
        self.billing
            .customer_closed(tx.conn(), id.as_uuid())
            .await?;
        tx.commit().await?;
        Ok(customer)
    }

    /// Has the personal data of a closed customer erased, which cannot be taken back. The
    /// usage worker does it. `name` is the second confirmation: whoever asks typed it.
    pub async fn erase_customer(
        &self,
        actor: &Identity,
        id: CustomerId,
        name: &str,
        reason: &str,
        client: &Client,
    ) -> Result<Customer, TenantError> {
        let mut tx = self.begin(actor, Permission::CustomersManage).await?;
        let reason = reason.trim();
        if !(10..=500).contains(&reason.chars().count()) || reason.chars().any(char::is_control) {
            return Err(TenantError::Invalid {
                field: "reason",
                message: "Enter a reason of 10 to 500 characters.",
            });
        }
        // First, so that a customer outside the scope is not found.
        find(&mut tx, actor, id.as_uuid()).await?;
        if actor.authority() < PLATFORM {
            return Err(TenantError::Forbidden(
                "Only the platform can erase the data of a customer.",
            ));
        }
        let (customer, current) = target(&mut tx, actor, id).await?;
        current.may_change(actor)?;
        if customer.status != TenantStatus::Closed {
            return Err(TenantError::Conflict("Close the customer first."));
        }
        if name.trim() != customer.name {
            return Err(TenantError::Invalid {
                field: "name",
                message: "This is not the name of the customer.",
            });
        }
        let mail = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM mail.domains
                              WHERE customer_id = $1 AND status <> 'deleted')
                   OR EXISTS (SELECT 1 FROM mail.mailboxes
                              WHERE customer_id = $1 AND status <> 'deleted')
                   OR EXISTS (SELECT 1 FROM mail.mail_forwarders
                              WHERE customer_id = $1 AND status <> 'deleted') AS "mail!""#,
            id.as_uuid()
        )
        .fetch_one(tx.conn())
        .await?;
        if mail {
            return Err(TenantError::Conflict(
                "This customer still has mail. Delete its domains, mailboxes and forwarding \
                 addresses first and wait until they are gone.",
            ));
        }
        sqlx::query!(
            "UPDATE customer.customers SET erase_requested_at = now(), updated_at = now()
             WHERE id = $1",
            id.as_uuid()
        )
        .execute(tx.conn())
        .await?;
        // Without the name, because this entry is not changed any more.
        let detail = json!({"name": "Erased customer", "reason": reason});
        entry(actor, id, client)
            .record(&mut tx, Action::CustomerErasureRequested, detail)
            .await?;
        let customer = find(&mut tx, actor, id.as_uuid()).await?;
        tx.commit().await?;
        Ok(customer)
    }

    /// Gives the customer to another reseller, or with `None` to the platform.
    /// Users and history move along. The previous owner keeps one audit entry.
    pub async fn move_customer(
        &self,
        actor: &Identity,
        id: CustomerId,
        to: Option<Uuid>,
        client: &Client,
    ) -> Result<Customer, TenantError> {
        let mut tx = self.begin(actor, Permission::CustomersManage).await?;
        self.billing
            .customer_moves(tx.conn(), id.as_uuid(), to)
            .await?;
        let (before, _) = target(&mut tx, actor, id).await?;
        match to {
            Some(reseller) => {
                active_parent(&mut tx, reseller).await?;
            }
            None if actor.tenant == Tenant::Platform => {}
            None => {
                return Err(TenantError::Forbidden(
                    "Only the platform can take over a customer directly.",
                ));
            }
        }
        if before.reseller == to {
            return Ok(before);
        }
        refuse_while_any_moves(tx.conn(), id.as_uuid()).await?;
        // Written first, while the customer still belongs to the previous owner.
        // Neither entry names a reseller: the history moves along, so a later
        // owner would read it. The platform can follow the first kind.
        if let Some(previous) = before.reseller {
            may_leave(&mut tx, actor, previous).await?;
            let away = Entry {
                tenant: resolve_reseller(&mut tx, previous).await?,
                ..entry(actor, id, client)
            };
            let detail = json!({"name": before.name});
            away.record(&mut tx, Action::CustomerMovedAway, detail)
                .await?;
        }
        sqlx::query!(
            "UPDATE customer.customers SET reseller_id = $2, updated_at = now() WHERE id = $1",
            id.as_uuid(),
            to
        )
        .execute(tx.conn())
        .await?;
        entry(actor, id, client)
            .record(&mut tx, Action::CustomerMoved, json!({}))
            .await?;
        let customer = find(&mut tx, actor, id.as_uuid()).await?;
        let mut tx = tx.into_system().await?;
        self.billing.customer_moved(tx.conn(), id.as_uuid()).await?;
        tx.commit().await?;
        Ok(customer)
    }
}

/// Taking a customer out of a suspended reseller lets its users sign in again,
/// so it needs the same authority as lifting the suspension.
async fn may_leave(tx: &mut ScopedTx, actor: &Identity, reseller: Uuid) -> Result<(), TenantError> {
    let row = sqlx::query!(
        "SELECT status, status_rank, suspension_reason FROM reseller.resellers
         WHERE id = $1 FOR SHARE",
        reseller
    )
    .fetch_one(tx.conn())
    .await?;
    let current = Current::read(
        &row.status,
        row.status_rank,
        row.suspension_reason.as_deref(),
    )?;
    current.may_restore(actor)
}

/// Stores the status with its audit entry. Closing keeps the reason
/// of a suspension: mail of a customer blocked for abuse stays refused.
async fn set_status(
    mut tx: ScopedTx,
    entry: &Entry<'_>,
    (status, reason): (TenantStatus, Option<SuspensionReason>),
    action: Action,
    detail: serde_json::Value,
) -> Result<(ScopedTx, Customer), TenantError> {
    let id = entry.resource.1;
    let rank = (status != TenantStatus::Active).then(|| entry.actor.authority());
    sqlx::query!(
        "UPDATE customer.customers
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
    let customer = find(&mut tx, entry.actor, id).await?;
    Ok((tx, customer))
}
