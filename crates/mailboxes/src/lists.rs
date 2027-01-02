//! Lists: addresses that pass mail on to many mailboxes. They are rows of the forwarding
//! addresses, and count as such for the limits of a subscription.

use resellermail_audit::Action;
use resellermail_core::{Client, Page, PageRequest};
use resellermail_rbac::{Identity, Permission, ScopedTx};
use resellermail_tenants::{refuse_while_moving, resolve_customer, resolve_reseller};
use serde::Serialize;
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    Entry, ForwarderFilter, ForwarderStatus, MAX_LIST_MEMBERS, MailboxError, Mailboxes,
    address::{Address, Owner, Place, lock_customer, place, reserve},
    forwarders::{check_chain, parse_outside},
    holder::taken,
    invalid,
    limits::Limits,
    manage::{KEY_USED, valid_key},
    rules::inside::check_way,
    shared::{Member, MemberRow, recipients},
};

/// An address without a mailbox. Mail to it goes to all members.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailingList)]
pub struct List {
    pub id: Uuid,
    pub customer: Uuid,
    pub customer_name: String,
    pub domain: Uuid,
    pub address: String,
    /// All people of the domain are members, also those who come later.
    pub everyone: bool,
    /// Only people of the customer can write to it. The mail server checks that they are
    /// signed in.
    pub internal_only: bool,
    /// Members elsewhere.
    pub destinations: Vec<String>,
    /// Destinations that get nothing, because the mail server does not pass mail on to them.
    pub left_out: Vec<String>,
    /// Those who were chosen, or with `everyone` all who can get mail now.
    pub members: i64,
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

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailingListMembers)]
pub struct ListMembers {
    pub everyone: bool,
    /// By address. With `everyone`, those who can get mail now, at most `most` of them.
    pub members: Vec<Member>,
    /// So many can be chosen.
    pub most: usize,
}

pub struct NewList {
    pub address: String,
    pub everyone: bool,
    /// On with `everyone` and off otherwise, if absent.
    pub internal_only: Option<bool>,
    pub members: Vec<Uuid>,
    pub destinations: Vec<String>,
}

/// `None` leaves a field as it is.
#[derive(Default)]
pub struct ChangeList {
    pub everyone: Option<bool>,
    pub internal_only: Option<bool>,
    pub destinations: Option<Vec<String>>,
    /// Replaces all chosen members.
    pub members: Option<Vec<Uuid>>,
}

const EVERYONE: MailboxError = invalid(
    "members",
    "Everybody is a member already. Choose either everybody or chosen people.",
);
const NOBODY: MailboxError = invalid(
    "members",
    "Choose at least one person, enter an address outside, or choose everybody.",
);

struct Row {
    id: Uuid,
    customer_id: Uuid,
    customer_name: String,
    domain_id: Uuid,
    address: String,
    everyone: bool,
    internal_only: bool,
    destinations: Vec<String>,
    left_out: Vec<String>,
    members: i64,
    status: String,
    server_work: bool,
    moving: bool,
    customer_sending_blocked_at: Option<OffsetDateTime>,
    created_at: OffsetDateTime,
    last_error: Option<String>,
}

impl Row {
    fn into_list(self, platform: bool) -> Result<List, MailboxError> {
        Ok(List {
            id: self.id,
            customer: self.customer_id,
            customer_name: self.customer_name,
            domain: self.domain_id,
            address: self.address,
            everyone: self.everyone,
            internal_only: self.internal_only,
            destinations: self.destinations,
            left_out: self.left_out,
            members: self.members,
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

/// With an ID only that one, otherwise the newest first.
async fn select(
    tx: &mut ScopedTx,
    id: Option<Uuid>,
    filter: &ForwarderFilter,
    before: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Row>, sqlx::Error> {
    let scope = tx.scope().filter();
    sqlx::query_as!(
        Row,
        r#"
        WITH customers AS MATERIALIZED (
            SELECT c.id FROM customer.customers c
            WHERE ($1 OR c.id = $3
                   OR c.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                        WHERE ancestor_id = $2))
              AND ($9::uuid IS NULL OR c.reseller_id IN (
                   SELECT descendant_id FROM reseller.reseller_hierarchy WHERE ancestor_id = $9)))
        SELECT f.id AS "id!", f.customer_id AS "customer_id!", f.domain_id AS "domain_id!",
           f.local_part || '@' || d.name AS "address!", f.destinations AS "destinations!", f.left_out AS "left_out!",
           f.everyone AS "everyone!", f.internal_only AS "internal_only!",
           CASE WHEN f.everyone
                THEN (SELECT count(*) FROM mail.mailboxes m WHERE m.domain_id = f.domain_id
                      AND m.kind = 'person' AND m.state = 'active')
                ELSE (SELECT count(*) FROM mail.list_members l WHERE l.forwarder_id = f.id)
                END AS "members!",
           f.status AS "status!", f.server_work AS "server_work!",
           d.moving_since IS NOT NULL AS "moving!",
           f.created_at AS "created_at!", f.last_error,
           (SELECT c.sending_blocked_at FROM customer.customers c WHERE c.id = f.customer_id)
               AS customer_sending_blocked_at,
           (SELECT c.name FROM customer.customers c WHERE c.id = f.customer_id) AS "customer_name!"
        FROM mail.mail_forwarders f JOIN mail.domains d ON d.id = f.domain_id
        WHERE f.kind = 'list' AND f.status <> 'deleted'
          AND (($1 AND $9::uuid IS NULL) OR f.customer_id IN (SELECT id FROM customers))
          AND ($4::uuid IS NULL OR f.customer_id = $4)
          AND ($5::uuid IS NULL OR f.domain_id = $5)
          AND ($6::text IS NULL OR strpos(f.local_part || '@' || d.name, lower($6)) > 0)
          AND ($7::uuid IS NULL OR f.id < $7)
          AND ($10::uuid IS NULL OR f.id = $10)
        ORDER BY f.id DESC LIMIT $8
        "#,
        scope.all,
        scope.reseller,
        scope.customer,
        filter.customer,
        filter.domain,
        filter.search.as_deref(),
        before,
        limit,
        filter.reseller,
        id
    )
    .fetch_all(tx.conn())
    .await
}

async fn find(tx: &mut ScopedTx, id: Uuid) -> Result<List, MailboxError> {
    let platform = tx.scope().filter().all;
    select(tx, Some(id), &ForwarderFilter::default(), None, 1)
        .await?
        .pop()
        .ok_or(MailboxError::NotFound)?
        .into_list(platform)
}

/// Locks the customer, those who will be members, and the list. It can be changed.
async fn target(
    tx: &mut ScopedTx,
    id: Uuid,
    members: &[Uuid],
) -> Result<(List, Place, Vec<String>), MailboxError> {
    let list = find(tx, id).await?;
    lock_customer(tx, list.customer).await?;
    let place = Place {
        customer: list.customer,
        domain: list.domain,
    };
    let addresses = recipients(tx, place, members).await?;
    sqlx::query!(
        "SELECT id FROM mail.mail_forwarders WHERE id = $1 FOR UPDATE",
        id
    )
    .fetch_optional(tx.conn())
    .await?;
    let list = find(tx, id).await?;
    if list.status == ForwarderStatus::Deleting {
        return Err(MailboxError::Conflict("This list is being deleted."));
    }
    refuse_while_moving(tx.conn(), list.domain).await?;
    Ok((list, place, addresses))
}

async fn add_members(
    tx: &mut ScopedTx,
    place: Place,
    list: Uuid,
    members: &[Uuid],
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO mail.list_members (forwarder_id, mailbox_id, domain_id, customer_id)
         SELECT $1, member, $2, $3 FROM unnest($4::uuid[]) member ON CONFLICT DO NOTHING",
        list,
        place.domain,
        place.customer,
        members
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

struct Replaced {
    added: Vec<String>,
    removed: Vec<String>,
}

/// Those who were chosen, also while everybody is a member. `wanted` are the addresses of
/// `members`. `None`: they are the same.
async fn replace_members(
    tx: &mut ScopedTx,
    place: Place,
    list: Uuid,
    members: &[Uuid],
    wanted: &[String],
) -> Result<Option<Replaced>, sqlx::Error> {
    let before = sqlx::query_scalar!(
        r#"SELECT m.local_part || '@' || d.name AS "address!"
           FROM mail.list_members l JOIN mail.mailboxes m ON m.id = l.mailbox_id
           JOIN mail.domains d ON d.id = m.domain_id
           WHERE l.forwarder_id = $1 AND l.customer_id = $2 ORDER BY 1"#,
        list,
        place.customer
    )
    .fetch_all(tx.conn())
    .await?;
    let not_in = |these: &[String], those: &[String]| {
        let left = these.iter().filter(|address| !those.contains(address));
        left.cloned().collect::<Vec<_>>()
    };
    let (added, removed) = (not_in(wanted, &before), not_in(&before, wanted));
    if added.is_empty() && removed.is_empty() {
        return Ok(None);
    }
    sqlx::query!(
        "DELETE FROM mail.list_members WHERE forwarder_id = $1 AND mailbox_id <> ALL($2)",
        list,
        members
    )
    .execute(tx.conn())
    .await?;
    add_members(tx, place, list, members).await?;
    Ok(Some(Replaced { added, removed }))
}

async fn members_of(tx: &mut ScopedTx, list: &List) -> Result<Vec<Member>, MailboxError> {
    let most = i64::try_from(MAX_LIST_MEMBERS).unwrap_or(i64::MAX);
    sqlx::query_as!(
        MemberRow,
        r#"SELECT m.id, m.local_part || '@' || d.name AS "address!", m.display_name,
                  m.state AS "state!"
           FROM mail.mailboxes m JOIN mail.domains d ON d.id = m.domain_id
           WHERE m.domain_id = $1 AND m.customer_id = $2
             AND m.status IN ('provisioning', 'active')
             AND CASE WHEN $3 THEN m.kind = 'person' AND m.state = 'active'
                      ELSE m.id IN (SELECT mailbox_id FROM mail.list_members
                                    WHERE forwarder_id = $4) END
           ORDER BY 2 LIMIT $5"#,
        list.domain,
        list.customer,
        list.everyone,
        list.id,
        most
    )
    .fetch_all(tx.conn())
    .await?
    .into_iter()
    .map(Member::try_from)
    .collect()
}

async fn touch(tx: &mut ScopedTx, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE mail.mail_forwarders SET revision = revision + 1, next_run_at = now()
         WHERE id = $1",
        id
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

fn entry<'a>(actor: &'a Identity, client: &'a Client, id: Uuid, customer: Uuid) -> Entry<'a> {
    Entry {
        actor,
        resource: ("forwarder", id),
        customer,
        client,
    }
}

impl Mailboxes {
    /// Newest first.
    pub async fn lists(
        &self,
        actor: &Identity,
        filter: &ForwarderFilter,
        page: PageRequest,
    ) -> Result<Page<List>, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        if let Some(customer) = filter.customer {
            resolve_customer(&mut tx, customer).await?;
        }
        if let Some(reseller) = filter.reseller {
            resolve_reseller(&mut tx, reseller).await?;
        }
        let platform = tx.scope().filter().all;
        let rows = select(&mut tx, None, filter, page.before, page.limit + 1).await?;
        tx.commit().await?;
        let page = Page::from_rows(rows, page.limit, |row| row.id);
        let lists = page.items.into_iter().map(|row| row.into_list(platform));
        Ok(Page {
            items: lists.collect::<Result<_, _>>()?,
            next: page.next,
        })
    }

    pub async fn mailing_list(&self, actor: &Identity, id: Uuid) -> Result<List, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        let list = find(&mut tx, id).await?;
        tx.commit().await?;
        Ok(list)
    }

    pub async fn list_members(
        &self,
        actor: &Identity,
        id: Uuid,
    ) -> Result<ListMembers, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        let list = find(&mut tx, id).await?;
        let members = members_of(&mut tx, &list).await?;
        tx.commit().await?;
        Ok(ListMembers {
            everyone: list.everyone,
            members,
            most: MAX_LIST_MEMBERS,
        })
    }

    /// `key` as for [`Mailboxes::create`].
    pub async fn create_list(
        &self,
        actor: &Identity,
        new: NewList,
        key: Option<&str>,
        client: &Client,
    ) -> Result<List, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        valid_key(key)?;
        let address = Address::parse(&new.address)?;
        let destinations = parse_outside(&new.destinations, &address)?;
        if new.everyone && !new.members.is_empty() {
            return Err(EVERYONE);
        }
        if !new.everyone && new.members.is_empty() && destinations.is_empty() {
            return Err(NOBODY);
        }
        let internal_only = new.internal_only.unwrap_or(new.everyone);
        let place = place(&mut tx, &address.domain).await?;
        let known = sqlx::query!(
            "SELECT id, domain_id, local_part, status, kind FROM mail.mail_forwarders
             WHERE customer_id = $1 AND request_key = $2",
            place.customer,
            key
        )
        .fetch_optional(tx.conn())
        .await?;
        if let Some(known) = known {
            let same = known.domain_id == place.domain
                && known.local_part == address.local_part
                && known.kind == "list"
                && known.status == "active";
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
        let members = recipients(&mut tx, place, &new.members).await?;
        let id = Uuid::now_v7();
        sqlx::query!(
            "INSERT INTO mail.mail_forwarders (id, customer_id, domain_id, local_part,
                 destinations, request_key, kind, everyone, internal_only)
             VALUES ($1, $2, $3, $4, $5, $6, 'list', $7, $8)",
            id,
            place.customer,
            place.domain,
            address.local_part,
            &destinations,
            key,
            new.everyone,
            internal_only
        )
        .execute(tx.conn())
        .await?;
        let name = std::slice::from_ref(&address.local_part);
        if !reserve(&mut tx, place, Owner::Forwarder(id), name).await? {
            return Err(taken(&mut tx, place, "address", name, Some(id)).await?);
        }
        add_members(&mut tx, place, id, &new.members).await?;
        check_way(&mut tx, place.customer, id).await?;
        let list = find(&mut tx, id).await?;
        let detail = json!({
            "address": list.address,
            "everyone": list.everyone,
            "internal_only": list.internal_only,
            "members": members,
            "destinations": list.destinations,
        });
        entry(actor, client, id, place.customer)
            .record(&mut tx, Action::ListCreated, detail)
            .await?;
        tx.commit().await?;
        Ok(list)
    }

    pub async fn change_list(
        &self,
        actor: &Identity,
        id: Uuid,
        changes: ChangeList,
        client: &Client,
    ) -> Result<List, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let members = changes.members.as_deref();
        let (before, place, wanted) = target(&mut tx, id, members.unwrap_or_default()).await?;
        let everyone = changes.everyone.unwrap_or(before.everyone);
        if everyone && members.is_some() {
            return Err(EVERYONE);
        }
        let internal_only = changes.internal_only.unwrap_or(before.internal_only);
        let destinations = match &changes.destinations {
            Some(destinations) => {
                let address = Address::parse(&before.address)?;
                let destinations = parse_outside(destinations, &address)?;
                check_chain(&mut tx, place, None, &destinations).await?;
                destinations
            }
            None => before.destinations.clone(),
        };
        let same = everyone == before.everyone
            && internal_only == before.internal_only
            && destinations == before.destinations;
        let replaced = match members {
            Some(members) => replace_members(&mut tx, place, id, members, &wanted).await?,
            None => None,
        };
        if same && replaced.is_none() {
            return Ok(before);
        }
        sqlx::query!(
            "UPDATE mail.mail_forwarders
             SET everyone = $2, internal_only = $3, destinations = $4 WHERE id = $1",
            id,
            everyone,
            internal_only,
            &destinations
        )
        .execute(tx.conn())
        .await?;
        let after = find(&mut tx, id).await?;
        if !after.everyone && after.members == 0 && after.destinations.is_empty() {
            return Err(NOBODY);
        }
        check_way(&mut tx, place.customer, id).await?;
        touch(&mut tx, id).await?;
        let of = |list: &List| {
            json!({"everyone": list.everyone, "internal_only": list.internal_only,
                   "destinations": list.destinations})
        };
        let detail = json!({"address": before.address, "from": of(&before), "to": of(&after)});
        let entry = entry(actor, client, id, before.customer);
        if !same {
            entry.record(&mut tx, Action::ListChanged, detail).await?;
        }
        if let Some(change) = replaced {
            let detail = json!({"address": before.address, "added": change.added,
                                "removed": change.removed});
            let action = Action::ListMembersChanged;
            entry.record(&mut tx, action, detail).await?;
        }
        let after = find(&mut tx, id).await?;
        tx.commit().await?;
        Ok(after)
    }

    /// Whether somebody would get mail of this list who does not get it now.
    pub async fn adds_recipients(
        &self,
        actor: &Identity,
        id: Uuid,
        changes: &ChangeList,
    ) -> Result<bool, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let before = find(&mut tx, id).await?;
        // Also those who rest while everyone is a member.
        let members = sqlx::query_scalar!(
            "SELECT mailbox_id FROM mail.list_members WHERE forwarder_id = $1",
            id
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        let destinations = match &changes.destinations {
            Some(all) => parse_outside(all, &Address::parse(&before.address)?)?,
            None => Vec::new(),
        };
        let chosen = changes.members.as_deref().unwrap_or_default();
        Ok(changes.everyone == Some(true) && !before.everyone
            || destinations
                .iter()
                .any(|one| !before.destinations.contains(one))
            || chosen.iter().any(|one| !members.contains(one)))
    }

    /// Replaces all of them.
    pub async fn set_list_members(
        &self,
        actor: &Identity,
        id: Uuid,
        members: &[Uuid],
        client: &Client,
    ) -> Result<ListMembers, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let (list, place, wanted) = target(&mut tx, id, members).await?;
        if list.everyone {
            return Err(MailboxError::Conflict(
                "Everyone in the domain is a member of this list. Switch that off to choose \
                 single members.",
            ));
        }
        if members.is_empty() && list.destinations.is_empty() {
            return Err(NOBODY);
        }
        if let Some(change) = replace_members(&mut tx, place, id, members, &wanted).await? {
            check_way(&mut tx, place.customer, id).await?;
            touch(&mut tx, id).await?;
            let detail = json!({"address": list.address, "added": change.added,
                                "removed": change.removed});
            entry(actor, client, id, list.customer)
                .record(&mut tx, Action::ListMembersChanged, detail)
                .await?;
        }
        let members = members_of(&mut tx, &list).await?;
        tx.commit().await?;
        Ok(ListMembers {
            everyone: false,
            members,
            most: MAX_LIST_MEMBERS,
        })
    }

    /// The address is free again once the mail server has removed it.
    pub async fn delete_list(
        &self,
        actor: &Identity,
        id: Uuid,
        client: &Client,
    ) -> Result<(), MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        if find(&mut tx, id).await?.status == ForwarderStatus::Deleting {
            return Ok(());
        }
        let (list, ..) = target(&mut tx, id, &[]).await?;
        sqlx::query!(
            "UPDATE mail.mail_forwarders SET status = 'deleting', next_run_at = now()
             WHERE id = $1",
            id
        )
        .execute(tx.conn())
        .await?;
        let detail = json!({"address": list.address});
        entry(actor, client, id, list.customer)
            .record(&mut tx, Action::ListDeletionRequested, detail)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}
