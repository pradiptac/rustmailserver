//! Further addresses of mailboxes, across all of them.

use resellermail_core::{Page, PageRequest};
use resellermail_rbac::{Identity, Permission};
use resellermail_tenants::{resolve_customer, resolve_reseller};
use serde::Serialize;
use uuid::Uuid;

use crate::{MailboxError, Mailboxes};

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Alias {
    /// Changes when the aliases of the mailbox are set anew.
    pub id: Uuid,
    pub address: String,
    pub mailbox: Uuid,
    pub mailbox_address: String,
    pub domain: Uuid,
    pub customer: Uuid,
    pub customer_name: String,
}

#[derive(Clone, Debug, Default)]
pub struct AliasFilter {
    pub customer: Option<Uuid>,
    /// Its customers and those of all resellers below it.
    pub reseller: Option<Uuid>,
    pub domain: Option<Uuid>,
    /// Part of the address.
    pub search: Option<String>,
}

impl Mailboxes {
    /// Newest first. One list for each visible customer, for the same reason as
    /// for mailboxes.
    pub async fn aliases(
        &self,
        actor: &Identity,
        filter: &AliasFilter,
        page: PageRequest,
    ) -> Result<Page<Alias>, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        if let Some(customer) = filter.customer {
            resolve_customer(&mut tx, customer).await?;
        }
        if let Some(reseller) = filter.reseller {
            resolve_reseller(&mut tx, reseller).await?;
        }
        let scope = tx.scope().filter();
        let everywhere = scope.all && filter.customer.is_none() && filter.reseller.is_none();
        let rows = if everywhere {
            sqlx::query_as!(
                Alias,
                r#"
                SELECT a.id, a.local_part || '@' || d.name AS "address!",
                       a.mailbox_id AS "mailbox!", m.local_part || '@' || d.name AS "mailbox_address!",
                       a.domain_id AS domain, a.customer_id AS customer, c.name AS customer_name
                FROM mail.addresses a
                JOIN mail.domains d ON d.id = a.domain_id
                JOIN mail.mailboxes m ON m.id = a.mailbox_id
                JOIN customer.customers c ON c.id = a.customer_id
                WHERE a.alias AND ($1::uuid IS NULL OR a.domain_id = $1)
                  AND ($2::text IS NULL OR strpos(a.local_part || '@' || d.name, lower($2)) > 0)
                  AND ($3::uuid IS NULL OR a.id < $3)
                ORDER BY a.id DESC LIMIT $4
                "#,
                filter.domain,
                filter.search.as_deref(),
                page.before,
                page.limit + 1,
            )
            .fetch_all(tx.conn())
            .await?
        } else {
            sqlx::query_as!(
            Alias,
            r#"
            WITH customers AS MATERIALIZED (
                SELECT c.id FROM customer.customers c
                WHERE ($1 OR c.id = $3
                       OR c.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                            WHERE ancestor_id = $2))
                  AND ($4::uuid IS NULL OR c.id = $4)
                  AND ($5::uuid IS NULL OR c.reseller_id IN (
                       SELECT descendant_id FROM reseller.reseller_hierarchy WHERE ancestor_id = $5))
            )
            SELECT a.id AS "id!", a.address AS "address!", a.mailbox_id AS "mailbox!",
                   m.local_part || '@' || a.domain_name AS "mailbox_address!",
                   a.domain_id AS "domain!", a.customer_id AS "customer!", c.name AS "customer_name!"
            FROM (SELECT f.* FROM customers t CROSS JOIN LATERAL (
                      SELECT a.*, d.name AS domain_name, a.local_part || '@' || d.name AS address
                      FROM mail.addresses a JOIN mail.domains d ON d.id = a.domain_id
                      WHERE a.customer_id = t.id AND a.alias
                        AND ($6::uuid IS NULL OR a.domain_id = $6)
                        AND ($7::text IS NULL OR strpos(a.local_part || '@' || d.name, lower($7)) > 0)
                        AND ($8::uuid IS NULL OR a.id < $8)
                      ORDER BY a.id DESC LIMIT $9) f
                  ORDER BY f.id DESC LIMIT $9) a
            JOIN mail.mailboxes m ON m.id = a.mailbox_id
            JOIN customer.customers c ON c.id = a.customer_id
            ORDER BY a.id DESC
            "#,
            scope.all,
            scope.reseller,
            scope.customer,
            filter.customer,
            filter.reseller,
            filter.domain,
            filter.search.as_deref(),
            page.before,
            page.limit + 1,
        )
        .fetch_all(tx.conn())
        .await?
        };
        tx.commit().await?;
        Ok(Page::from_rows(rows, page.limit, |row| row.id))
    }
}
