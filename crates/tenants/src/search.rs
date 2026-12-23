//! The search field at the top of a portal.

use resellermail_rbac::{Identity, Permission};
use serde::Serialize;
use uuid::Uuid;

use crate::{TenantError, Tenants};

/// Of each kind.
const HITS: i64 = 5;
const LENGTH: std::ops::RangeInclusive<usize> = 2..=200;

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = TenantHit)]
pub struct Named {
    pub id: Uuid,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct DomainHit {
    pub id: Uuid,
    pub name: String,
    pub customer: Uuid,
    pub customer_name: String,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct MailboxHit {
    pub id: Uuid,
    pub address: String,
    pub customer: Uuid,
    pub customer_name: String,
}

/// At most 5 of each kind: first those that begin with the text, then the
/// newest. A list is empty as well if you may not read its kind.
#[derive(Clone, Debug, Default, Serialize, utoipa::ToSchema)]
pub struct SearchHits {
    /// Without your own.
    pub resellers: Vec<Named>,
    pub customers: Vec<Named>,
    pub domains: Vec<DomainHit>,
    pub mailboxes: Vec<MailboxHit>,
}

impl Tenants {
    pub async fn search(&self, actor: &Identity, text: &str) -> Result<SearchHits, TenantError> {
        let text = text.trim().to_lowercase();
        if !LENGTH.contains(&text.chars().count()) {
            return Err(TenantError::Invalid {
                field: "q",
                message: "Enter 2 to 200 characters.",
            });
        }
        let mut hits = SearchHits::default();
        let mut tx = self.auth.db().begin(actor.scope()).await?;
        let scope = tx.scope().filter();
        if actor.has(Permission::ResellersRead) {
            hits.resellers = sqlx::query_as!(
                Named,
                "SELECT id, name FROM reseller.resellers
                 WHERE ($1 OR id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                     WHERE ancestor_id = $2 AND depth > 0))
                   AND strpos(lower(name), $3) > 0
                 ORDER BY starts_with(lower(name), $3) DESC, id DESC LIMIT $4",
                scope.all,
                scope.reseller,
                text,
                HITS
            )
            .fetch_all(tx.conn())
            .await?;
        }
        if actor.has(Permission::CustomersRead) {
            hits.customers = sqlx::query_as!(
                Named,
                "SELECT id, name FROM customer.customers
                 WHERE ($1 OR id = $3 OR reseller_id IN (
                           SELECT descendant_id FROM reseller.reseller_hierarchy
                           WHERE ancestor_id = $2))
                   AND strpos(lower(name), $4) > 0
                 ORDER BY starts_with(lower(name), $4) DESC, id DESC LIMIT $5",
                scope.all,
                scope.reseller,
                scope.customer,
                text,
                HITS
            )
            .fetch_all(tx.conn())
            .await?;
        }
        if actor.has(Permission::DomainsRead) {
            hits.domains = sqlx::query_as!(
                DomainHit,
                r#"WITH customers AS MATERIALIZED (
                       SELECT id FROM customer.customers
                       WHERE id = $3 OR reseller_id IN (
                           SELECT descendant_id FROM reseller.reseller_hierarchy
                           WHERE ancestor_id = $2)
                   ), hits AS (
                       SELECT d.id, d.name, d.customer_id,
                              starts_with(d.name, $4) AS first
                       FROM mail.domains d
                       WHERE d.status <> 'deleted' AND strpos(d.name, $4) > 0
                         AND ($1 OR d.customer_id IN (SELECT id FROM customers))
                       ORDER BY first DESC, d.id DESC LIMIT $5
                   )
                   SELECT h.id, h.name, h.customer_id AS customer, c.name AS customer_name
                   FROM hits h JOIN customer.customers c ON c.id = h.customer_id
                   ORDER BY h.first DESC, h.id DESC"#,
                scope.all,
                scope.reseller,
                scope.customer,
                text,
                HITS
            )
            .fetch_all(tx.conn())
            .await?;
        }
        if actor.has(Permission::MailboxesRead) {
            hits.mailboxes = sqlx::query_as!(
                MailboxHit,
                r#"WITH customers AS MATERIALIZED (
                       SELECT id FROM customer.customers
                       WHERE id = $3 OR reseller_id IN (
                           SELECT descendant_id FROM reseller.reseller_hierarchy
                           WHERE ancestor_id = $2)
                   ), hits AS (
                       SELECT m.id, m.local_part || '@' || d.name AS address, m.customer_id,
                              starts_with(m.local_part || '@' || d.name, $4) AS first
                       FROM mail.mailboxes m JOIN mail.domains d ON d.id = m.domain_id
                       WHERE m.status <> 'deleted'
                         AND strpos(m.local_part || '@' || d.name, $4) > 0
                         AND ($1 OR m.customer_id IN (SELECT id FROM customers))
                       ORDER BY first DESC, m.id DESC LIMIT $5
                   )
                   SELECT h.id, h.address AS "address!", h.customer_id AS customer,
                          c.name AS customer_name
                   FROM hits h JOIN customer.customers c ON c.id = h.customer_id
                   ORDER BY h.first DESC, h.id DESC"#,
                scope.all,
                scope.reseller,
                scope.customer,
                text,
                HITS
            )
            .fetch_all(tx.conn())
            .await?;
        }
        tx.commit().await?;
        Ok(hits)
    }
}
