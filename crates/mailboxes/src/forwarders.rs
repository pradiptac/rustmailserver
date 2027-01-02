use std::collections::BTreeSet;

use resellermail_audit::Action;
use resellermail_auth::normalize_email;
use resellermail_core::{Client, Page, PageRequest};
use resellermail_domains::normalize_name;
use resellermail_mail_engine::is_reserved;
use resellermail_rbac::{Identity, Permission, ScopedTx};
use resellermail_tenants::{refuse_while_moving, resolve_customer, resolve_reseller};
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    Entry, MAX_DESTINATIONS, MailboxError, Mailboxes,
    address::{Address, Owner, Place, RESERVED, lock_customer, place, reserve},
    holder::taken,
    invalid,
    limits::Limits,
    manage::{KEY_USED, valid_key},
    rules::inside::check_way,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ForwarderStatus {
    Active,
    /// Being removed from the mail server.
    Deleting,
}

impl ForwarderStatus {
    pub(crate) fn parse(text: &str) -> Result<Self, MailboxError> {
        match text {
            "active" => Ok(Self::Active),
            "deleting" => Ok(Self::Deleting),
            _ => Err(MailboxError::Data("forwarder status")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ForwarderKind {
    Forwarder,
    /// It has members. Everything else about it is at `/lists`.
    List,
}

impl ForwarderKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Forwarder => "forwarder",
            Self::List => "list",
        }
    }
}

/// An address without a mailbox. Mail to it goes to all destinations.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Forwarder {
    pub id: Uuid,
    pub kind: ForwarderKind,
    pub customer: Uuid,
    pub customer_name: String,
    pub domain: Uuid,
    pub address: String,
    /// Of a list, only those that are not its members.
    pub destinations: Vec<String>,
    /// Destinations that get nothing, because the mail server does not pass mail on to them.
    pub left_out: Vec<String>,
    /// `postmaster@` or `abuse@`, made by us. Leads to the oldest mailbox of the domain
    /// until the destinations are changed, and cannot be deleted.
    pub automatic: bool,
    pub status: ForwarderStatus,
    /// The mail server does not have the latest change yet.
    pub pending: bool,
    /// Its domain is closed for up to an hour while it is moved to another
    /// server. All changes answer 409.
    pub moving: bool,
    /// It passes nothing on, because several mailboxes of the customer look stolen. Only the
    /// platform ends it.
    #[serde(with = "time::serde::rfc3339::option")]
    pub customer_sending_blocked_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// Why the last step on the mail server failed; it is repeated. Only for
    /// the platform.
    pub last_error: Option<String>,
}

pub struct NewForwarder {
    pub address: String,
    pub destinations: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ForwarderFilter {
    pub kind: Option<ForwarderKind>,
    pub customer: Option<Uuid>,
    /// Its customers and those of all resellers below it.
    pub reseller: Option<Uuid>,
    pub domain: Option<Uuid>,
    /// Part of the address.
    pub search: Option<String>,
}

struct Row {
    id: Uuid,
    kind: String,
    customer_id: Uuid,
    customer_name: String,
    domain_id: Uuid,
    address: String,
    destinations: Vec<String>,
    left_out: Vec<String>,
    automatic: bool,
    status: String,
    server_work: bool,
    moving: bool,
    customer_sending_blocked_at: Option<OffsetDateTime>,
    created_at: OffsetDateTime,
    last_error: Option<String>,
}

impl Row {
    fn into_forwarder(self, platform: bool) -> Result<Forwarder, MailboxError> {
        Ok(Forwarder {
            id: self.id,
            customer: self.customer_id,
            customer_name: self.customer_name,
            domain: self.domain_id,
            address: self.address,
            destinations: self.destinations,
            left_out: self.left_out,
            automatic: self.automatic,
            kind: match self.kind.as_str() {
                "forwarder" => ForwarderKind::Forwarder,
                "list" => ForwarderKind::List,
                _ => return Err(MailboxError::Data("kind of a forwarder")),
            },
            status: ForwarderStatus::parse(&self.status)?,
            pending: self.server_work,
            moving: self.moving,
            customer_sending_blocked_at: self.customer_sending_blocked_at,
            created_at: self.created_at,
            last_error: self
                .last_error
                .filter(|error| platform || error == "invalid_input"),
        })
    }
}

async fn find(tx: &mut ScopedTx, id: Uuid) -> Result<Forwarder, MailboxError> {
    let scope = tx.scope().filter();
    sqlx::query_as!(
        Row,
        r#"SELECT f.id AS "id!", f.customer_id AS "customer_id!", f.domain_id AS "domain_id!",
               f.local_part || '@' || d.name AS "address!", f.destinations AS "destinations!", f.left_out AS "left_out!",
               f.automatic AS "automatic!", f.kind AS "kind!",
               f.status AS "status!", f.server_work AS "server_work!",
               d.moving_since IS NOT NULL AS "moving!",
               f.created_at AS "created_at!", f.last_error,
               (SELECT c.sending_blocked_at FROM customer.customers c WHERE c.id = f.customer_id)
                   AS customer_sending_blocked_at,
               (SELECT c.name FROM customer.customers c WHERE c.id = f.customer_id) AS "customer_name!"
           FROM mail.mail_forwarders f JOIN mail.domains d ON d.id = f.domain_id
           WHERE f.id = $4 AND f.status <> 'deleted' AND ($1 OR f.customer_id = $3
               OR f.customer_id IN (
                   SELECT c.id FROM customer.customers c
                   JOIN reseller.reseller_hierarchy h ON h.descendant_id = c.reseller_id
                   WHERE h.ancestor_id = $2))"#,
        scope.all,
        scope.reseller,
        scope.customer,
        id
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(MailboxError::NotFound)?
    .into_forwarder(scope.all)
}

/// Locks the customer and then the address, and reads it.
async fn target(tx: &mut ScopedTx, id: Uuid) -> Result<Forwarder, MailboxError> {
    let customer = find(tx, id).await?.customer;
    lock_customer(tx, customer).await?;
    sqlx::query!(
        "SELECT id FROM mail.mail_forwarders WHERE id = $1 FOR UPDATE",
        id
    )
    .fetch_optional(tx.conn())
    .await?;
    find(tx, id).await
}

/// Complete addresses, sorted and without repetitions.
fn parse_destinations(
    destinations: &[String],
    address: &Address,
) -> Result<Vec<String>, MailboxError> {
    let mut parsed = BTreeSet::new();
    for destination in destinations {
        // Also at domains of others: it would lead past the rules of their list.
        if is_reserved(destination) {
            return Err(invalid("destinations", RESERVED));
        }
        let valid = normalize_email(destination).and_then(|text| {
            let (local_part, domain) = text.rsplit_once('@')?;
            // As the mail server wants it. Only that one knows all top-level
            // domains; what it refuses is shown as the last error.
            let dots = local_part.starts_with('.')
                || local_part.ends_with('.')
                || local_part.contains("..");
            let local_part = (local_part.is_ascii() && !dots).then_some(local_part)?;
            Some(format!("{local_part}@{}", normalize_name(domain).ok()?))
        });
        let valid = valid.ok_or(invalid(
            "destinations",
            "Enter complete addresses, like name@example.com.",
        ))?;
        if without_extension(&valid) == address.to_string() {
            return Err(invalid(
                "destinations",
                "An address cannot forward to itself.",
            ));
        }
        parsed.insert(valid);
    }
    if !(1..=MAX_DESTINATIONS).contains(&parsed.len()) {
        return Err(invalid(
            "destinations",
            "Enter between one and five destinations.",
        ));
    }
    Ok(parsed.into_iter().collect())
}

/// The mail server delivers name+anything@ like name@.
fn without_extension(address: &str) -> String {
    let Some((local_part, domain)) = address.rsplit_once('@') else {
        return address.to_owned();
    };
    let name = local_part.split('+').next().unwrap_or_default();
    format!("{name}@{domain}")
}

/// Mail goes through one forwarding address or list at most. The mail server stops
/// loops here, but not those over other servers. `name` is that of a new address. It and
/// all others also exist in the second domains. Needs the lock on the customer.
pub(crate) async fn check_chain(
    tx: &mut ScopedTx,
    place: Place,
    name: Option<&str>,
    destinations: &[String],
) -> Result<(), MailboxError> {
    let destinations: Vec<String> = destinations
        .iter()
        .map(|address| without_extension(address))
        .collect();
    let chain = sqlx::query!(
        r#"SELECT
               EXISTS (
                   SELECT FROM mail.addresses a
                   JOIN mail.mail_forwarders f ON f.id = a.forwarder_id
                   JOIN mail.domains d ON d.id = a.domain_id
                   WHERE a.customer_id = $1 AND f.status = 'active'
                     AND a.local_part || '@' || d.name = ANY($4)) AS "onward!",
               EXISTS (
                   SELECT FROM mail.mail_forwarders f
                   CROSS JOIN unnest(f.destinations) destination
                   JOIN mail.domains d ON d.id = $2 OR d.main_domain_id = $2
                   WHERE f.customer_id = $1 AND f.status = 'active' AND NOT f.automatic
                     AND regexp_replace(destination, '\+[^@]*@', '@') = $3 || '@' || d.name)
                   AS "from_other!""#,
        place.customer,
        place.domain,
        name,
        &destinations
    )
    .fetch_one(tx.conn())
    .await?;
    if chain.onward {
        return Err(invalid(
            "destinations",
            "A destination cannot be a forwarding address or a list itself.",
        ));
    }
    if chain.from_other {
        return Err(invalid(
            "address",
            "Another forwarding address or list already sends to this one.",
        ));
    }
    Ok(())
}

/// Of a list. Mailboxes of its own domain are members instead.
pub(crate) fn parse_outside(
    destinations: &[String],
    address: &Address,
) -> Result<Vec<String>, MailboxError> {
    if destinations.is_empty() {
        return Ok(Vec::new());
    }
    let parsed = parse_destinations(destinations, address)?;
    let own = format!("@{}", address.domain);
    if parsed.iter().any(|destination| destination.ends_with(&own)) {
        return Err(invalid(
            "destinations",
            "Enter only addresses elsewhere here. Mailboxes of this domain are members.",
        ));
    }
    Ok(parsed)
}

const A_LIST: MailboxError =
    MailboxError::Conflict("This address is a list. Change or delete it among the lists.");

impl Mailboxes {
    /// Newest first.
    pub async fn forwarders(
        &self,
        actor: &Identity,
        filter: &ForwarderFilter,
        page: PageRequest,
    ) -> Result<Page<Forwarder>, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        if let Some(customer) = filter.customer {
            resolve_customer(&mut tx, customer).await?;
        }
        if let Some(reseller) = filter.reseller {
            resolve_reseller(&mut tx, reseller).await?;
        }
        let scope = tx.scope().filter();
        let rows = sqlx::query_as!(
            Row,
            r#"
            WITH customers AS MATERIALIZED (
                SELECT c.id FROM customer.customers c
                WHERE ($1 OR c.id = $3
                       OR c.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                            WHERE ancestor_id = $2))
                  AND ($9::uuid IS NULL OR c.reseller_id IN (
                       SELECT descendant_id FROM reseller.reseller_hierarchy WHERE ancestor_id = $9))
            )
            SELECT f.id AS "id!", f.customer_id AS "customer_id!", f.domain_id AS "domain_id!",
               f.local_part || '@' || d.name AS "address!", f.destinations AS "destinations!", f.left_out AS "left_out!",
               f.automatic AS "automatic!", f.kind AS "kind!",
               f.status AS "status!", f.server_work AS "server_work!",
               d.moving_since IS NOT NULL AS "moving!",
               f.created_at AS "created_at!", f.last_error,
               (SELECT c.sending_blocked_at FROM customer.customers c WHERE c.id = f.customer_id)
                   AS customer_sending_blocked_at,
               (SELECT c.name FROM customer.customers c WHERE c.id = f.customer_id) AS "customer_name!"
            FROM mail.mail_forwarders f JOIN mail.domains d ON d.id = f.domain_id
            WHERE f.status <> 'deleted' AND (($1 AND $9::uuid IS NULL) OR f.customer_id IN (SELECT id FROM customers))
              AND ($4::uuid IS NULL OR f.customer_id = $4)
              AND ($5::uuid IS NULL OR f.domain_id = $5)
              AND ($6::text IS NULL OR strpos(f.local_part || '@' || d.name, lower($6)) > 0)
              AND ($7::uuid IS NULL OR f.id < $7)
              AND ($10::text IS NULL OR f.kind = $10)
            ORDER BY f.id DESC LIMIT $8
            "#,
            scope.all,
            scope.reseller,
            scope.customer,
            filter.customer,
            filter.domain,
            filter.search.as_deref(),
            page.before,
            page.limit + 1,
            filter.reseller,
            filter.kind.map(ForwarderKind::as_str),
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        let page = Page::from_rows(rows, page.limit, |row| row.id);
        Ok(Page {
            items: page
                .items
                .into_iter()
                .map(|row| row.into_forwarder(scope.all))
                .collect::<Result<_, _>>()?,
            next: page.next,
        })
    }

    pub async fn forwarder(&self, actor: &Identity, id: Uuid) -> Result<Forwarder, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        let forwarder = find(&mut tx, id).await?;
        tx.commit().await?;
        Ok(forwarder)
    }

    /// `key` as for [`Mailboxes::create`].
    pub async fn create_forwarder(
        &self,
        actor: &Identity,
        new: NewForwarder,
        key: Option<&str>,
        client: &Client,
    ) -> Result<Forwarder, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        valid_key(key)?;
        let address = Address::parse(&new.address)?;
        let destinations = parse_destinations(&new.destinations, &address)?;
        let place = place(&mut tx, &address.domain).await?;
        let known = sqlx::query!(
            "SELECT id, domain_id, local_part, status, destinations, kind FROM mail.mail_forwarders
             WHERE customer_id = $1 AND request_key = $2",
            place.customer,
            key
        )
        .fetch_optional(tx.conn())
        .await?;
        if let Some(known) = known {
            let same = known.domain_id == place.domain
                && known.local_part == address.local_part
                && known.kind == "forwarder"
                && known.status == "active"
                && known.destinations == destinations;
            return if same {
                find(&mut tx, known.id).await
            } else {
                Err(KEY_USED)
            };
        }
        Limits::of(&mut tx, place.customer)
            .await?
            .forwarder(&mut tx, place.domain, &address.local_part)
            .await?;
        check_chain(&mut tx, place, Some(&address.local_part), &destinations).await?;
        let id = Uuid::now_v7();
        sqlx::query!(
            "INSERT INTO mail.mail_forwarders
                 (id, customer_id, domain_id, local_part, destinations, request_key)
             VALUES ($1, $2, $3, $4, $5, $6)",
            id,
            place.customer,
            place.domain,
            address.local_part,
            &destinations,
            key
        )
        .execute(tx.conn())
        .await?;
        let name = std::slice::from_ref(&address.local_part);
        if !reserve(&mut tx, place, Owner::Forwarder(id), name).await? {
            return Err(taken(&mut tx, place, "address", name, Some(id)).await?);
        }
        check_way(&mut tx, place.customer, id).await?;
        let forwarder = find(&mut tx, id).await?;
        let detail = json!({"address": forwarder.address, "destinations": destinations});
        let entry = Entry {
            actor,
            resource: ("forwarder", id),
            customer: place.customer,
            client,
        };
        entry
            .record(&mut tx, Action::ForwarderCreated, detail)
            .await?;
        tx.commit().await?;
        Ok(forwarder)
    }

    /// Whether somebody would get mail of this address who does not get it now.
    pub async fn adds_destinations(
        &self,
        actor: &Identity,
        id: Uuid,
        destinations: &[String],
    ) -> Result<bool, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let before = find(&mut tx, id).await?;
        tx.commit().await?;
        let wanted = parse_destinations(destinations, &Address::parse(&before.address)?)?;
        Ok(wanted.iter().any(|one| !before.destinations.contains(one)))
    }

    /// Replaces all destinations.
    pub async fn set_destinations(
        &self,
        actor: &Identity,
        id: Uuid,
        destinations: &[String],
        client: &Client,
    ) -> Result<Forwarder, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let before = target(&mut tx, id).await?;
        if before.kind == ForwarderKind::List {
            return Err(A_LIST);
        }
        if before.status == ForwarderStatus::Deleting {
            return Err(MailboxError::Conflict("This address is being deleted."));
        }
        refuse_while_moving(tx.conn(), before.domain).await?;
        let destinations = parse_destinations(destinations, &Address::parse(&before.address)?)?;
        if destinations == before.destinations {
            return Ok(before);
        }
        let place = Place {
            customer: before.customer,
            domain: before.domain,
        };
        check_chain(&mut tx, place, None, &destinations).await?;
        sqlx::query!(
            "UPDATE mail.mail_forwarders
             SET destinations = $2, automatic = false, revision = revision + 1, next_run_at = now()
             WHERE id = $1",
            id,
            &destinations
        )
        .execute(tx.conn())
        .await?;
        check_way(&mut tx, place.customer, id).await?;
        let detail = json!({
            "address": before.address,
            "from": before.destinations,
            "to": destinations,
        });
        let entry = Entry {
            actor,
            resource: ("forwarder", id),
            customer: before.customer,
            client,
        };
        entry
            .record(&mut tx, Action::ForwarderChanged, detail)
            .await?;
        let after = find(&mut tx, id).await?;
        tx.commit().await?;
        Ok(after)
    }

    /// The address is free again once the mail server has removed it. `postmaster@` and
    /// `abuse@` then come back as automatic ones.
    pub async fn delete_forwarder(
        &self,
        actor: &Identity,
        id: Uuid,
        client: &Client,
    ) -> Result<(), MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let before = target(&mut tx, id).await?;
        if before.kind == ForwarderKind::List {
            return Err(A_LIST);
        }
        if before.status == ForwarderStatus::Deleting {
            return Ok(());
        }
        refuse_while_moving(tx.conn(), before.domain).await?;
        if before.automatic {
            return Err(MailboxError::Conflict(
                "Every domain with a mailbox has this address, because others report problems \
                 there. Choose another destination instead.",
            ));
        }
        sqlx::query!(
            "UPDATE mail.mail_forwarders SET status = 'deleting', next_run_at = now()
             WHERE id = $1",
            id
        )
        .execute(tx.conn())
        .await?;
        let entry = Entry {
            actor,
            resource: ("forwarder", id),
            customer: before.customer,
            client,
        };
        let detail = json!({"address": before.address});
        entry
            .record(&mut tx, Action::ForwarderDeletionRequested, detail)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destinations_have_one_form_and_a_limit() {
        let sales = Address::parse("sales@example.com").unwrap();
        let of = |texts: &[&str]| {
            let texts: Vec<String> = texts.iter().map(|&text| text.into()).collect();
            parse_destinations(&texts, &sales).ok()
        };
        assert_eq!(
            of(&["B@Example.org", "a+x@münchen.example", "b@example.org"]).unwrap(),
            ["a+x@xn--mnchen-3ya.example", "b@example.org"]
        );
        assert_eq!(of(&[]), None);
        assert_eq!(of(&["Sales@example.com"]), None);
        assert_eq!(of(&["nobody"]), None);
        assert_eq!(of(&["ä@example.org"]), None);
        // Nor what the mail server calls a list, whoever has the domain.
        for hidden in [
            "resellermail-list-1@example.org",
            "RESELLERMAIL-List-1+x@Example.org ",
            "\"resellermail-list-1\"@example.org",
        ] {
            assert_eq!(of(&["b@example.org", hidden]), None, "{hidden}");
        }
        let many: Vec<String> = (0..6).map(|n| format!("n{n}@example.org")).collect();
        assert!(parse_destinations(&many[..5], &sales).is_ok());
        assert!(parse_destinations(&many, &sales).is_err());
    }
}
