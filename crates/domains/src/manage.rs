use resellermail_audit::{Action, Event};
use resellermail_core::{Client, DomainId, Page, PageRequest, Refusal, RefusalKind};
use resellermail_crypto::OpaqueToken;
use resellermail_dns::{RecordPurpose, RecordState};
use resellermail_rbac::{Identity, Permission, ScopedTx, Tenant, TenantKind};
use resellermail_tenants::{
    SuspensionReason, refuse_while_moving, resolve_customer, resolve_reseller,
};
use secrecy::ExposeSecret;
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    CLAIM_DAYS, CatchAll, Domain, DomainDetail, DomainError, DomainLink, DomainStatus, Domains,
    Entry, MailArrives, NO_SERVER, Record, name::normalize, parse_purpose, programs, second,
};

/// Claims without proof that a customer may have at the same time.
const MAX_CLAIMS: i64 = 50;

pub struct NewDomain {
    /// The caller's own customer if absent.
    pub customer: Option<Uuid>,
    pub name: String,
}

#[derive(Clone, Debug, Default)]
pub struct DomainFilter {
    pub status: Option<DomainStatus>,
    pub customer: Option<Uuid>,
    /// Its customers and those of all resellers below it.
    pub reseller: Option<Uuid>,
    /// Part of the name.
    pub search: Option<String>,
    /// Only active domains with a record that is wrong, as the summary counts them.
    pub problems: bool,
    /// Only proven claims that wait for a place.
    pub being_prepared: bool,
    /// Only of customers that are neither suspended nor closed.
    pub customer_active: bool,
    /// Only for the platform.
    pub mail_node: Option<Uuid>,
}

struct Row {
    id: Uuid,
    customer_id: Uuid,
    customer_name: String,
    mailboxes: i64,
    name: String,
    state: String,
    name_taken: bool,
    suspension_reason: Option<String>,
    dns_ok: Option<bool>,
    created_at: OffsetDateTime,
    verified_at: Option<OffsetDateTime>,
    mail_node_id: Option<Uuid>,
    wanted_node_id: Option<Uuid>,
    last_error: Option<String>,
    sending_since: Option<OffsetDateTime>,
    unknown_mailboxes: i32,
    moving: bool,
    main_domain_id: Option<Uuid>,
    main_name: Option<String>,
    mx_elsewhere: bool,
    sent_elsewhere: Option<bool>,
    catch_all_mailbox_id: Option<Uuid>,
    catch_all_address: Option<String>,
    catch_all_works: bool,
}

impl Row {
    fn into_domain(self, platform: bool) -> Result<Domain, DomainError> {
        let status = DomainStatus::parse(&self.state)?;
        let being_prepared = status == DomainStatus::Pending
            && !self.name_taken
            && self.last_error.as_deref() == Some(NO_SERVER);
        // Only a claim that waits for its owner ends.
        let ends = status == DomainStatus::Pending && !self.name_taken && !being_prepared;
        let expires = self.created_at + time::Duration::days(CLAIM_DAYS.into());
        let on_server = matches!(status, DomainStatus::Active | DomainStatus::Suspended)
            && self.mail_node_id.is_some();
        let arrives = match (self.mx_elsewhere, self.sent_elsewhere) {
            (false, _) => MailArrives::Here,
            (true, Some(true)) => MailArrives::Elsewhere,
            (true, _) => MailArrives::Split,
        };
        let main_domain = self.main_domain_id.zip(self.main_name);
        let catch_all = self.catch_all_mailbox_id.zip(self.catch_all_address);
        Ok(Domain {
            main_domain: main_domain.map(|(id, name)| DomainLink { id, name }),
            mail_arrives: on_server.then_some(arrives),
            catch_all: catch_all.map(|(mailbox, address)| CatchAll {
                mailbox,
                address,
                works: self.catch_all_works,
            }),
            id: self.id,
            customer: self.customer_id,
            customer_name: self.customer_name,
            mailboxes: self.mailboxes,
            name: self.name,
            status,
            name_taken: self.name_taken,
            being_prepared,
            moving: self.moving,
            suspension_reason: self
                .suspension_reason
                .as_deref()
                .map(SuspensionReason::parse)
                .transpose()?,
            dns_ok: self.dns_ok,
            created_at: self.created_at,
            verified_at: self.verified_at,
            expires_at: ends.then_some(expires),
            mail_node: self.mail_node_id.filter(|_| platform),
            wanted_mail_node: self.wanted_node_id.filter(|_| platform),
            last_error: self.last_error.filter(|_| platform),
            sending_since: self.sending_since,
            unknown_mailboxes: platform.then_some(self.unknown_mailboxes),
        })
    }
}

pub(crate) async fn find(tx: &mut ScopedTx, id: DomainId) -> Result<DomainDetail, DomainError> {
    let scope = tx.scope().filter();
    let id = id.as_uuid();
    let domain = sqlx::query_as!(
        Row,
        r#"SELECT d.id, d.customer_id, d.name, d.state AS "state!", d.name_taken,
                  d.suspension_reason,
                  (SELECT bool_and(r.state IS NOT DISTINCT FROM 'verified'
                       AND coalesce(r.failing_since > now() - interval '24 hours', true))
                   FROM mail.domain_dns_records r
                   WHERE r.domain_id = d.id AND r.purpose <> 'ownership') AS dns_ok,
                  d.created_at, d.verified_at, d.mail_node_id, d.wanted_node_id, d.last_error,
                  d.sending_since, d.unknown_mailboxes AS "unknown_mailboxes!",
                  d.moving_since IS NOT NULL AS "moving!",
                  d.main_domain_id, d.mx_elsewhere AS "mx_elsewhere!", d.sent_elsewhere,
                  (SELECT o.name FROM mail.domains o WHERE o.id = d.main_domain_id) AS main_name,
                  d.catch_all_mailbox_id,
                  (SELECT m.local_part || '@' || d.name FROM mail.mailboxes m
                   WHERE m.id = d.catch_all_mailbox_id) AS catch_all_address,
                  mail.catch_all_address(d.id) IS NOT NULL AS "catch_all_works!",
                  (SELECT c.name FROM customer.customers c WHERE c.id = d.customer_id) AS "customer_name!",
                  (SELECT count(*) FROM mail.mailboxes m
                   WHERE m.domain_id = d.id AND m.status <> 'deleted') AS "mailboxes!"
           FROM mail.domains d JOIN customer.customers c ON c.id = d.customer_id
           WHERE d.id = $4 AND d.status <> 'deleted' AND ($1 OR c.id = $3
               OR c.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                    WHERE ancestor_id = $2))"#,
        scope.all,
        scope.reseller,
        scope.customer,
        id
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(DomainError::NotFound)?
    .into_domain(scope.all)?;
    // Ownership first, then the order in which people think of the records.
    let records = sqlx::query!(
        "SELECT purpose, name, value, state, found, suggestion, checked_at, failing_since
         FROM mail.domain_dns_records WHERE domain_id = $1
         ORDER BY array_position(ARRAY['ownership', 'mx', 'spf', 'dkim', 'dmarc'], purpose), name",
        id
    )
    .fetch_all(tx.conn())
    .await?
    .into_iter()
    .map(|row| {
        let purpose = parse_purpose(&row.purpose)?;
        let state = row
            .state
            .map(|text| RecordState::parse(&text).ok_or(DomainError::Data("record state")));
        Ok(Record {
            purpose,
            record_type: purpose.record_type(),
            name: row.name,
            value: row.value,
            state: state.transpose()?,
            found: row.found,
            suggestion: row.suggestion,
            checked_at: row.checked_at,
            failing_since: row.failing_since,
        })
    })
    .collect::<Result<Vec<_>, DomainError>>()?;
    let second_domains = sqlx::query_as!(
        DomainLink,
        "SELECT id, name FROM mail.domains WHERE main_domain_id = $1 AND status <> 'deleted'
         ORDER BY name",
        id
    )
    .fetch_all(tx.conn())
    .await?;
    // Not under one that was started after new mail arrived here already.
    let copying_import = sqlx::query_scalar!(
        "SELECT id FROM imports.jobs
         WHERE domain_id = $1 AND state IN ('checking', 'running') AND switched_at IS NULL
         ORDER BY id DESC LIMIT 1",
        id
    )
    .fetch_optional(tx.conn())
    .await?;
    let recommended = programs::recommended(tx, id, &domain.name, &records).await?;
    Ok(DomainDetail {
        domain,
        records,
        recommended,
        second_domains,
        copying_import,
    })
}

/// Newest first. Reads each visible customer through its index, because one
/// condition over all of them would read the domains of the whole platform.
async fn select(
    tx: &mut ScopedTx,
    filter: &DomainFilter,
    page: PageRequest,
) -> Result<Vec<Row>, sqlx::Error> {
    let scope = tx.scope().filter();
    let status = filter.status.map(DomainStatus::as_str);
    if scope.all && filter.customer.is_none() && filter.reseller.is_none() {
        return sqlx::query_as!(
            Row,
            r#"SELECT d.id, d.customer_id, d.name, d.state AS "state!", d.name_taken,
                      d.suspension_reason,
                      (SELECT bool_and(r.state IS NOT DISTINCT FROM 'verified'
                           AND coalesce(r.failing_since > now() - interval '24 hours', true))
                       FROM mail.domain_dns_records r
                       WHERE r.domain_id = d.id AND r.purpose <> 'ownership') AS dns_ok,
                      d.created_at, d.verified_at, d.mail_node_id, d.wanted_node_id, d.last_error,
                  d.sending_since, d.unknown_mailboxes AS "unknown_mailboxes!",
                  d.moving_since IS NOT NULL AS "moving!",
                  d.main_domain_id, d.mx_elsewhere AS "mx_elsewhere!", d.sent_elsewhere,
                  (SELECT o.name FROM mail.domains o WHERE o.id = d.main_domain_id) AS main_name,
                  d.catch_all_mailbox_id,
                  (SELECT m.local_part || '@' || d.name FROM mail.mailboxes m
                   WHERE m.id = d.catch_all_mailbox_id) AS catch_all_address,
                  mail.catch_all_address(d.id) IS NOT NULL AS "catch_all_works!",
                  (SELECT c.name FROM customer.customers c WHERE c.id = d.customer_id) AS "customer_name!",
                  (SELECT count(*) FROM mail.mailboxes m
                   WHERE m.domain_id = d.id AND m.status <> 'deleted') AS "mailboxes!"
               FROM mail.domains d
               WHERE d.status <> 'deleted' AND ($1::text IS NULL OR d.state = $1)
                 AND ($2::text IS NULL OR strpos(d.name, lower($2)) > 0)
                 AND ($3::uuid IS NULL OR d.id < $3)
                 AND ($6::uuid IS NULL OR d.mail_node_id = $6)
                 AND (NOT $8 OR EXISTS (SELECT 1 FROM customer.customers c
                                        WHERE c.id = d.customer_id AND c.status = 'active'))
                 AND (NOT $7 OR (d.state = 'pending' AND NOT d.name_taken
                                 AND d.last_error IS NOT DISTINCT FROM 'no_server'))
                 AND (NOT $5 OR (d.state = 'active' AND EXISTS (
                     SELECT 1 FROM mail.domain_dns_records r
                     WHERE r.domain_id = d.id AND r.purpose <> 'ownership'
                       AND (r.state IS DISTINCT FROM 'verified'
                            OR r.failing_since <= now() - interval '24 hours'))))
               ORDER BY d.id DESC LIMIT $4"#,
            status,
            filter.search.as_deref(),
            page.before,
            page.limit + 1,
            filter.problems,
            filter.mail_node,
            filter.being_prepared,
            filter.customer_active,
        )
        .fetch_all(tx.conn())
        .await;
    }
    sqlx::query_as!(
        Row,
        r#"
        WITH customers AS MATERIALIZED (
            SELECT c.id FROM customer.customers c
            WHERE ($1 OR c.id = $3
                   OR c.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                        WHERE ancestor_id = $2))
              AND ($4::uuid IS NULL OR c.id = $4)
              AND (NOT $13 OR c.status = 'active')
              AND ($9::uuid IS NULL OR c.reseller_id IN (
                       SELECT descendant_id FROM reseller.reseller_hierarchy WHERE ancestor_id = $9))
        ), page AS (
            SELECT d.* FROM customers t CROSS JOIN LATERAL (
                SELECT * FROM mail.domains d
                WHERE d.customer_id = t.id AND d.status <> 'deleted'
                  AND ($5::text IS NULL OR d.state = $5)
                  AND ($6::text IS NULL OR strpos(d.name, lower($6)) > 0)
                  AND ($7::uuid IS NULL OR d.id < $7)
                  AND ($11::uuid IS NULL OR d.mail_node_id = $11)
                  AND (NOT $12 OR (d.state = 'pending' AND NOT d.name_taken
                                   AND d.last_error IS NOT DISTINCT FROM 'no_server'))
                  AND (NOT $10 OR (d.state = 'active' AND EXISTS (
                      SELECT 1 FROM mail.domain_dns_records r
                      WHERE r.domain_id = d.id AND r.purpose <> 'ownership'
                        AND (r.state IS DISTINCT FROM 'verified'
                             OR r.failing_since <= now() - interval '24 hours'))))
                ORDER BY d.id DESC LIMIT $8) d
            ORDER BY d.id DESC LIMIT $8
        )
        SELECT d.id AS "id!", d.customer_id AS "customer_id!", d.name AS "name!",
               d.state AS "state!", d.name_taken AS "name_taken!", d.suspension_reason,
               (SELECT bool_and(r.state IS NOT DISTINCT FROM 'verified'
                    AND coalesce(r.failing_since > now() - interval '24 hours', true))
                FROM mail.domain_dns_records r
                WHERE r.domain_id = d.id AND r.purpose <> 'ownership') AS dns_ok,
               d.created_at AS "created_at!", d.verified_at, d.mail_node_id, d.wanted_node_id, d.last_error,
                  d.sending_since, d.unknown_mailboxes AS "unknown_mailboxes!",
                  d.moving_since IS NOT NULL AS "moving!",
                  d.main_domain_id, d.mx_elsewhere AS "mx_elsewhere!", d.sent_elsewhere,
                  (SELECT o.name FROM mail.domains o WHERE o.id = d.main_domain_id) AS main_name,
                  d.catch_all_mailbox_id,
                  (SELECT m.local_part || '@' || d.name FROM mail.mailboxes m
                   WHERE m.id = d.catch_all_mailbox_id) AS catch_all_address,
                  mail.catch_all_address(d.id) IS NOT NULL AS "catch_all_works!",
                  (SELECT c.name FROM customer.customers c WHERE c.id = d.customer_id) AS "customer_name!",
                  (SELECT count(*) FROM mail.mailboxes m
                   WHERE m.domain_id = d.id AND m.status <> 'deleted') AS "mailboxes!"
        FROM page d ORDER BY d.id DESC
        "#,
        scope.all,
        scope.reseller,
        scope.customer,
        filter.customer,
        status,
        filter.search.as_deref(),
        page.before,
        page.limit + 1,
        filter.reseller,
        filter.problems,
        filter.mail_node,
        filter.being_prepared,
        filter.customer_active,
    )
    .fetch_all(tx.conn())
    .await
}

/// Finds and locks a domain. The second value is the authority of whoever
/// suspended it.
pub(crate) async fn target(
    tx: &mut ScopedTx,
    id: DomainId,
) -> Result<(DomainDetail, Option<i16>), DomainError> {
    // Lock first: what is read afterwards is then current. Row-level security
    // already limits this statement to the scope.
    let rank = sqlx::query_scalar!(
        "SELECT suspension_rank FROM mail.domains WHERE id = $1 FOR UPDATE",
        id.as_uuid()
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(DomainError::NotFound)?;
    Ok((find(tx, id).await?, rank))
}

fn may_lift(actor: &Identity, rank: Option<i16>) -> Result<(), DomainError> {
    if rank.is_some_and(|rank| rank > actor.authority()) {
        return Err(DomainError::Forbidden(
            "This domain was suspended by someone above you. Ask them to change it.",
        ));
    }
    Ok(())
}

fn not_a_customer(actor: &Identity) -> Result<(), DomainError> {
    if actor.tenant.kind() == TenantKind::Customer {
        return Err(DomainError::Forbidden(
            "Only your provider can suspend or restore a domain.",
        ));
    }
    Ok(())
}

/// Lets the worker look at the domain as soon as it can.
pub(crate) async fn wake(tx: &mut ScopedTx, id: DomainId) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE mail.domains SET next_run_at = now() WHERE id = $1",
        id.as_uuid()
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

impl Domains {
    pub async fn list(
        &self,
        actor: &Identity,
        filter: &DomainFilter,
        page: PageRequest,
    ) -> Result<Page<Domain>, DomainError> {
        if filter.mail_node.is_some() {
            actor.require(Permission::MailNodesRead)?;
        }
        let mut tx = self.begin(actor, Permission::DomainsRead).await?;
        if let Some(customer) = filter.customer {
            resolve_customer(&mut tx, customer).await?;
        }
        if let Some(reseller) = filter.reseller {
            resolve_reseller(&mut tx, reseller).await?;
        }
        let platform = tx.scope().filter().all;
        let rows = select(&mut tx, filter, page).await?;
        tx.commit().await?;
        let page = Page::from_rows(rows, page.limit, |row| row.id);
        Ok(Page {
            items: page
                .items
                .into_iter()
                .map(|row| row.into_domain(platform))
                .collect::<Result<_, _>>()?,
            next: page.next,
        })
    }

    pub async fn get(&self, actor: &Identity, id: DomainId) -> Result<DomainDetail, DomainError> {
        let mut tx = self.begin(actor, Permission::DomainsRead).await?;
        let domain = find(&mut tx, id).await?;
        tx.commit().await?;
        Ok(domain)
    }

    /// Claims a name. Says nothing about other customers who have it: that
    /// shows only after the proof.
    pub async fn add(
        &self,
        actor: &Identity,
        new: NewDomain,
        client: &Client,
    ) -> Result<DomainDetail, DomainError> {
        let mut tx = self.begin(actor, Permission::DomainsManage).await?;
        let customer = new
            .customer
            .or(actor.tenant.customer_id())
            .ok_or(DomainError::Invalid {
                field: "customer",
                message: "Say which customer the domain is for.",
            })?;
        // The lock lets one claim at a time pass the limit below.
        sqlx::query!(
            "SELECT id FROM customer.customers WHERE id = $1 FOR NO KEY UPDATE",
            customer
        )
        .fetch_optional(tx.conn())
        .await?;
        let customer = resolve_customer(&mut tx, customer).await?.as_uuid();
        let name = normalize(&new.name)?;
        if self.reserved.contains(&name) || self.is_mail_server(&name).await? {
            return Err(DomainError::Invalid {
                field: "name",
                message: "This name belongs to the platform.",
            });
        }
        let state = sqlx::query!(
            r#"SELECT identity.tenant_active(NULL, $1) AS "active!",
                      (SELECT count(*) FROM mail.domains
                       WHERE customer_id = $1 AND status = 'pending') AS "claims!",
                      (SELECT count(*) FROM mail.domains
                       WHERE customer_id = $1 AND status <> 'deleted') AS "count!",
                      l.state AS "limits!", l.domains AS "most!"
               FROM billing.limits($1) l"#,
            customer
        )
        .fetch_one(tx.conn())
        .await?;
        if !state.active {
            return Err(DomainError::Conflict(
                "This customer is suspended or closed.",
            ));
        }
        if state.limits == "unpaid" {
            return Err(Refusal::new(
                RefusalKind::Unpaid,
                "The subscription of this customer is not paid. Nothing can be added until it is \
                 paid or a new one is ordered.",
            )
            .into());
        }
        if state.count >= state.most {
            let (kind, message) = if state.limits == "none" {
                (
                    RefusalKind::NoPlan,
                    "Without a subscription a customer can prepare only a few domains. Order one, \
                     or delete a domain.",
                )
            } else {
                (
                    RefusalKind::LimitReached,
                    "The subscription does not include more domains. A larger plan allows more, or \
                     delete a domain.",
                )
            };
            let numbers = format!("Domains: {}, allowed: {}.", state.count, state.most);
            return Err(Refusal::new(kind, message).field("domains", numbers).into());
        }
        if state.claims >= MAX_CLAIMS {
            return Err(DomainError::Conflict(
                "Too many domains are waiting for their proof. Finish or delete some first.",
            ));
        }
        let id = DomainId::new();
        let added = sqlx::query!(
            "INSERT INTO mail.domains (id, customer_id, name) VALUES ($1, $2, $3)
             ON CONFLICT (customer_id, name) WHERE status <> 'deleted' DO NOTHING",
            id.as_uuid(),
            customer,
            name
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
        if added == 0 {
            return Err(DomainError::Conflict(
                "This customer already has the domain.",
            ));
        }
        let token = OpaqueToken::generate()?;
        sqlx::query!(
            "INSERT INTO mail.domain_dns_records (domain_id, customer_id, purpose, name, value)
             VALUES ($1, $2, $3, $4, $5)",
            id.as_uuid(),
            customer,
            RecordPurpose::Ownership.as_str(),
            format!("_mail-verify.{name}"),
            format!("mail-verify={}", token.token.expose_secret())
        )
        .execute(tx.conn())
        .await?;
        let entry = Entry {
            actor,
            domain: id,
            customer,
            client,
        };
        entry
            .record(&mut tx, Action::DomainAdded, json!({"name": name}))
            .await?;
        let domain = find(&mut tx, id).await?;
        tx.commit().await?;
        Ok(domain)
    }

    /// Asks the worker to look at the domain now. The answer still has the
    /// state from before.
    pub async fn check(&self, actor: &Identity, id: DomainId) -> Result<DomainDetail, DomainError> {
        let mut tx = self.begin(actor, Permission::DomainsManage).await?;
        let (domain, _) = target(&mut tx, id).await?;
        wake(&mut tx, id).await?;
        tx.commit().await?;
        Ok(domain)
    }

    /// Suspending again replaces the reason, except abuse, and, if the caller stands higher,
    /// who can lift it.
    pub async fn suspend(
        &self,
        actor: &Identity,
        id: DomainId,
        reason: SuspensionReason,
        client: &Client,
    ) -> Result<DomainDetail, DomainError> {
        let mut tx = self.begin(actor, Permission::DomainsManage).await?;
        let (before, rank) = target(&mut tx, id).await?;
        not_a_customer(actor)?;
        match before.domain.status {
            // Mail works until the mail server has deleted the domain.
            DomainStatus::Verified
            | DomainStatus::Active
            | DomainStatus::Suspended
            | DomainStatus::Deleting => {}
            DomainStatus::Pending => {
                return Err(DomainError::Conflict(
                    "This domain is not in use yet. Delete it instead.",
                ));
            }
        }
        may_lift(actor, rank)?;
        if let Some(why) = before
            .domain
            .suspension_reason
            .and_then(|old| old.stays(reason))
        {
            return Err(DomainError::Conflict(why));
        }
        sqlx::query!(
            "UPDATE mail.domains
             SET suspension_reason = $2, suspension_rank = $3, suspended_with_main = false,
                 next_run_at = now()
             WHERE id = $1",
            id.as_uuid(),
            reason.as_str(),
            actor.authority()
        )
        .execute(tx.conn())
        .await?;
        let detail = json!({"name": before.domain.name, "reason": reason});
        self.finish(tx, actor, &before, client, Action::DomainSuspended, detail)
            .await
    }

    pub async fn restore(
        &self,
        actor: &Identity,
        id: DomainId,
        client: &Client,
    ) -> Result<DomainDetail, DomainError> {
        let mut tx = self.begin(actor, Permission::DomainsManage).await?;
        let (before, rank) = target(&mut tx, id).await?;
        not_a_customer(actor)?;
        let Some(reason) = before.domain.suspension_reason else {
            return Ok(before);
        };
        may_lift(actor, rank)?;
        if let Some(why) = reason.needs_a_person(actor) {
            return Err(DomainError::Forbidden(why));
        }
        refuse_while_moving(tx.conn(), id.as_uuid()).await?;
        second::refuse_with_main(&mut tx, id).await?;
        sqlx::query!(
            "UPDATE mail.domains
             SET suspension_reason = NULL, suspension_rank = NULL, next_run_at = now()
             WHERE id = $1",
            id.as_uuid()
        )
        .execute(tx.conn())
        .await?;
        let detail = json!({"name": before.domain.name});
        self.finish(tx, actor, &before, client, Action::DomainRestored, detail)
            .await
    }

    /// Chooses the mail server before the domain is on one, or leaves the choice
    /// to the platform. A server without room, or that is not in use, is passed
    /// over later.
    pub async fn choose_mail_node(
        &self,
        actor: &Identity,
        id: DomainId,
        node: Option<Uuid>,
        client: &Client,
    ) -> Result<DomainDetail, DomainError> {
        let mut tx = self.begin(actor, Permission::MailNodesManage).await?;
        let (before, _) = target(&mut tx, id).await?;
        if before.domain.mail_node.is_some() {
            return Err(DomainError::Conflict(
                "This domain is on a mail server already. Plan a move to another one instead.",
            ));
        }
        let name = match node {
            Some(node) => Some(
                sqlx::query_scalar!(
                    "SELECT name FROM infrastructure.mail_nodes
                     WHERE id = $1 AND status <> 'removed'",
                    node
                )
                .fetch_optional(tx.conn())
                .await?
                .ok_or(DomainError::Invalid {
                    field: "mail_node",
                    message: "This mail server does not exist.",
                })?,
            ),
            None => None,
        };
        sqlx::query!(
            "UPDATE mail.domains SET wanted_node_id = $2, next_run_at = now() WHERE id = $1",
            id.as_uuid(),
            node
        )
        .execute(tx.conn())
        .await?;
        // Of the platform: the customer must not learn about servers.
        let event = Event {
            action: Action::DomainMailNodeChosen,
            actor: Some(actor.user_id),
            resource: ("domain", id.as_uuid()),
            tenant: Tenant::Platform,
            client: Some(client),
            detail: json!({"name": before.domain.name, "mail_node": name}),
        };
        resellermail_audit::record(tx.conn(), event).await?;
        let domain = find(&mut tx, id).await?;
        tx.commit().await?;
        Ok(domain)
    }

    pub(crate) async fn finish(
        &self,
        mut tx: ScopedTx,
        actor: &Identity,
        before: &DomainDetail,
        client: &Client,
        action: Action,
        detail: serde_json::Value,
    ) -> Result<DomainDetail, DomainError> {
        let entry = Entry {
            actor,
            domain: DomainId::from_uuid(before.domain.id),
            customer: before.domain.customer,
            client,
        };
        entry.record(&mut tx, action, detail).await?;
        let domain = find(&mut tx, entry.domain).await?;
        tx.commit().await?;
        Ok(domain)
    }

    /// A claim is gone at once. A domain in use is first removed from the mail
    /// server, which refuses while it still has mailboxes. Deleting and adding a
    /// domain again must not lift a suspension, so it needs the same authority.
    pub async fn delete(
        &self,
        actor: &Identity,
        id: DomainId,
        client: &Client,
    ) -> Result<(), DomainError> {
        let mut tx = self.begin(actor, Permission::DomainsManage).await?;
        let (DomainDetail { domain, .. }, rank) = target(&mut tx, id).await?;
        if domain.status == DomainStatus::Deleting {
            // Releases the lock now, not some time after the answer.
            tx.commit().await?;
            return Ok(());
        }
        may_lift(actor, rank)?;
        refuse_while_moving(tx.conn(), id.as_uuid()).await?;
        let action = if domain.status == DomainStatus::Pending {
            sqlx::query!(
                "DELETE FROM mail.domain_dns_records WHERE domain_id = $1",
                id.as_uuid()
            )
            .execute(tx.conn())
            .await?;
            sqlx::query!(
                "UPDATE mail.domains SET status = 'deleted', deleted_at = now(), name_taken = false
                 WHERE id = $1",
                id.as_uuid()
            )
            .execute(tx.conn())
            .await?;
            Action::DomainDeleted
        } else {
            second::let_go(&mut tx, id, &domain.name).await?;
            // New addresses need a lock on the domain, so none can slip in. Those that the
            // platform keeps go with the domain, because nobody can delete them. They may be on
            // their way out already, because the last mailbox has gone.
            sqlx::query!(
                "WITH gone AS (
                     UPDATE mail.mail_forwarders SET status = 'deleting', next_run_at = now()
                     WHERE domain_id = $1 AND automatic AND status = 'active')
                 DELETE FROM mail.addresses WHERE forwarder_id IN
                     (SELECT id FROM mail.mail_forwarders WHERE domain_id = $1 AND automatic)",
                id.as_uuid()
            )
            .execute(tx.conn())
            .await?;
            let used = sqlx::query_scalar!(
                r#"SELECT EXISTS (SELECT 1 FROM mail.addresses WHERE domain_id = $1) AS "used!""#,
                id.as_uuid()
            )
            .fetch_one(tx.conn())
            .await?;
            if used {
                return Err(DomainError::Conflict(
                    "This domain still has mailboxes or forwarding addresses. Mailboxes that were \
                     deleted count until they are destroyed.",
                ));
            }
            sqlx::query!(
                "UPDATE mail.domains SET status = 'deleting', next_run_at = now() WHERE id = $1",
                id.as_uuid()
            )
            .execute(tx.conn())
            .await?;
            Action::DomainDeletionRequested
        };
        let entry = Entry {
            actor,
            domain: id,
            customer: domain.customer,
            client,
        };
        entry
            .record(&mut tx, action, json!({"name": domain.name}))
            .await?;
        tx.commit().await?;
        Ok(())
    }
}
