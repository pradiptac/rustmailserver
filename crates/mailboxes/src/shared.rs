//! Shared mailboxes and who can open them. That changes on the mail server at once, also for
//! whoever is signed in there. If a member is suspended or deleted, `mail.groups_follow` in
//! the database tells the worker.

use std::collections::BTreeSet;

use resellermail_audit::Action;
use resellermail_core::{Client, MailboxId};
use resellermail_rbac::{Identity, Permission, ScopedTx};
use resellermail_tenants::refuse_while_moving;
use serde::Serialize;
use serde_json::json;
use uuid::Uuid;

use crate::{
    MAX_LIST_MEMBERS, MAX_MEMBERS, Mailbox, MailboxError, MailboxKind, MailboxStatus, Mailboxes,
    address::{Place, lock_customer},
    invalid,
    manage::{find, not_deleted, target, touch},
};

/// A mailbox that belongs to a shared mailbox or a list.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = GroupMember)]
pub struct Member {
    pub id: Uuid,
    pub address: String,
    pub display_name: Option<String>,
    pub status: MailboxStatus,
    /// Not while it is suspended or deleted. Back by itself when it is restored.
    pub active: bool,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = SharedMailboxMembers)]
pub struct Members {
    /// By address.
    pub members: Vec<Member>,
    /// So many are possible.
    pub most: usize,
}

const NOT_SHARED: MailboxError = MailboxError::Conflict(
    "This mailbox belongs to one person. Only shared mailboxes have members.",
);

/// Checks and locks the mailboxes, until the end of the transaction, and returns their
/// addresses. Whoever suspends or deletes one of them locks it first, and then sees where it
/// is a member.
async fn choose(
    tx: &mut ScopedTx,
    place: Place,
    ids: &[Uuid],
    shared_too: bool,
) -> Result<Vec<String>, MailboxError> {
    let wanted: BTreeSet<&Uuid> = ids.iter().collect();
    let found = sqlx::query_scalar!(
        r#"WITH chosen AS MATERIALIZED (
               SELECT m.id, m.local_part FROM mail.mailboxes m
               WHERE m.id = ANY($1) AND m.domain_id = $2 AND m.customer_id = $3
                 AND m.status IN ('provisioning', 'active') AND (m.kind = 'person' OR $4)
               ORDER BY m.kind, m.id FOR SHARE)
           SELECT chosen.local_part || '@' || d.name AS "address!"
           FROM chosen CROSS JOIN mail.domains d WHERE d.id = $2 ORDER BY 1"#,
        ids,
        place.domain,
        place.customer,
        shared_too
    )
    .fetch_all(tx.conn())
    .await?;
    if found.len() == wanted.len() {
        return Ok(found);
    }
    Err(invalid(
        "members",
        if shared_too {
            "Choose mailboxes that exist in the domain of the list."
        } else {
            "Choose mailboxes of people in the domain of the shared mailbox."
        },
    ))
}

/// Of a shared mailbox.
pub(crate) async fn people(
    tx: &mut ScopedTx,
    place: Place,
    ids: &[Uuid],
) -> Result<Vec<String>, MailboxError> {
    if ids.iter().collect::<BTreeSet<_>>().len() > MAX_MEMBERS {
        return Err(invalid(
            "members",
            "A shared mailbox can have at most 20 members.",
        ));
    }
    choose(tx, place, ids, false).await
}

/// Of a list.
pub(crate) async fn recipients(
    tx: &mut ScopedTx,
    place: Place,
    ids: &[Uuid],
) -> Result<Vec<String>, MailboxError> {
    if ids.iter().collect::<BTreeSet<_>>().len() > MAX_LIST_MEMBERS {
        return Err(invalid(
            "members",
            "A list can have at most 500 members. For all mailboxes of the domain, choose \
             everyone instead.",
        ));
    }
    choose(tx, place, ids, true).await
}

pub(crate) async fn add_members(
    tx: &mut ScopedTx,
    place: Place,
    mailbox: MailboxId,
    members: &[Uuid],
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO mail.mailbox_members (mailbox_id, member_id, domain_id, customer_id)
         SELECT $1, member, $2, $3 FROM unnest($4::uuid[]) member ON CONFLICT DO NOTHING",
        mailbox.as_uuid(),
        place.domain,
        place.customer,
        members
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

pub(crate) struct MemberRow {
    pub id: Uuid,
    pub address: String,
    pub display_name: Option<String>,
    pub state: String,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Membership {
    pub id: Uuid,
    pub address: String,
}

/// What stops working for others when the mailbox goes.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Memberships {
    /// Shared mailboxes that it can open.
    pub shared: Vec<Membership>,
    /// Lists for which it was chosen. Those for everyone are not here.
    pub lists: Vec<Membership>,
    /// Name of the domain whose mail to unknown names it gets.
    pub catch_all: Option<String>,
}

impl TryFrom<MemberRow> for Member {
    type Error = MailboxError;
    fn try_from(row: MemberRow) -> Result<Self, MailboxError> {
        let status = MailboxStatus::parse(&row.state)?;
        Ok(Self {
            id: row.id,
            address: row.address,
            display_name: row.display_name,
            status,
            active: status == MailboxStatus::Active,
        })
    }
}

/// `mailbox` has been read within the scope of the transaction.
async fn members_of(tx: &mut ScopedTx, mailbox: &Mailbox) -> Result<Vec<Member>, MailboxError> {
    sqlx::query_as!(
        MemberRow,
        r#"SELECT m.id, m.local_part || '@' || d.name AS "address!", m.display_name,
                  m.state AS "state!"
           FROM mail.mailbox_members s
           JOIN mail.mailboxes m ON m.id = s.member_id
           JOIN mail.domains d ON d.id = m.domain_id
           WHERE s.mailbox_id = $1 AND s.customer_id = $2
             AND m.status IN ('provisioning', 'active')
           ORDER BY 2"#,
        mailbox.id,
        mailbox.customer
    )
    .fetch_all(tx.conn())
    .await?
    .into_iter()
    .map(Member::try_from)
    .collect()
}

impl Mailboxes {
    pub async fn members(&self, actor: &Identity, id: MailboxId) -> Result<Members, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        let mailbox = find(&mut tx, id.as_uuid()).await?;
        if mailbox.kind != MailboxKind::Shared {
            return Err(NOT_SHARED);
        }
        let members = members_of(&mut tx, &mailbox).await?;
        tx.commit().await?;
        Ok(Members {
            members,
            most: MAX_MEMBERS,
        })
    }

    /// Of a person or a shared mailbox.
    pub async fn memberships(
        &self,
        actor: &Identity,
        id: MailboxId,
    ) -> Result<Memberships, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        let mailbox = find(&mut tx, id.as_uuid()).await?;
        let shared = sqlx::query_as!(
            Membership,
            r#"SELECT m.id, m.local_part || '@' || d.name AS "address!"
               FROM mail.mailbox_members s JOIN mail.mailboxes m ON m.id = s.mailbox_id
               JOIN mail.domains d ON d.id = m.domain_id
               WHERE s.member_id = $1 AND s.customer_id = $2 ORDER BY 2"#,
            mailbox.id,
            mailbox.customer
        )
        .fetch_all(tx.conn())
        .await?;
        let lists = sqlx::query_as!(
            Membership,
            r#"SELECT f.id, f.local_part || '@' || d.name AS "address!"
               FROM mail.list_members l JOIN mail.mail_forwarders f ON f.id = l.forwarder_id
               JOIN mail.domains d ON d.id = f.domain_id
               WHERE l.mailbox_id = $1 AND l.customer_id = $2 AND NOT f.everyone
                 AND f.status = 'active' ORDER BY 2"#,
            mailbox.id,
            mailbox.customer
        )
        .fetch_all(tx.conn())
        .await?;
        let catch_all = sqlx::query_scalar!(
            "SELECT name FROM mail.domains
             WHERE catch_all_mailbox_id = $1 AND customer_id = $2 AND status <> 'deleted'
             ORDER BY name LIMIT 1",
            mailbox.id,
            mailbox.customer
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(Memberships {
            shared,
            lists,
            catch_all,
        })
    }

    /// Whether somebody could open the mailbox who cannot now.
    pub async fn adds_members(
        &self,
        actor: &Identity,
        id: MailboxId,
        members: &[Uuid],
    ) -> Result<bool, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        find(&mut tx, id.as_uuid()).await?;
        let before = sqlx::query_scalar!(
            "SELECT member_id FROM mail.mailbox_members WHERE mailbox_id = $1",
            id.as_uuid()
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(members.iter().any(|one| !before.contains(one)))
    }

    /// Replaces all of them.
    pub async fn set_members(
        &self,
        actor: &Identity,
        id: MailboxId,
        members: &[Uuid],
        client: &Client,
    ) -> Result<Members, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let mailbox = find(&mut tx, id.as_uuid()).await?;
        if mailbox.kind != MailboxKind::Shared {
            return Err(NOT_SHARED);
        }
        lock_customer(&mut tx, mailbox.customer).await?;
        let place = Place {
            customer: mailbox.customer,
            domain: mailbox.domain,
        };
        // People before the shared mailbox, as everywhere: two changes then never wait
        // for each other.
        let wanted = people(&mut tx, place, members).await?;
        let (mailbox, _) = target(&mut tx, id).await?;
        not_deleted(&mailbox)?;
        refuse_while_moving(tx.conn(), mailbox.domain).await?;
        let before: Vec<String> = members_of(&mut tx, &mailbox)
            .await?
            .into_iter()
            .map(|member| member.address)
            .collect();
        let added: Vec<&String> = wanted.iter().filter(|a| !before.contains(a)).collect();
        let removed: Vec<&String> = before.iter().filter(|a| !wanted.contains(a)).collect();
        if !added.is_empty() || !removed.is_empty() {
            sqlx::query!(
                "DELETE FROM mail.mailbox_members WHERE mailbox_id = $1 AND member_id <> ALL($2)",
                id.as_uuid(),
                members
            )
            .execute(tx.conn())
            .await?;
            add_members(&mut tx, place, id, members).await?;
            touch(&mut tx, id, !removed.is_empty()).await?;
            let detail = json!({"address": mailbox.address, "added": added, "removed": removed});
            let entry = crate::Entry {
                actor,
                resource: ("mailbox", mailbox.id),
                customer: mailbox.customer,
                client,
            };
            entry
                .record(&mut tx, Action::MailboxMembersChanged, detail)
                .await?;
        }
        let members = members_of(&mut tx, &mailbox).await?;
        tx.commit().await?;
        Ok(Members {
            members,
            most: MAX_MEMBERS,
        })
    }
}
