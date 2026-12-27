//! Second names of a domain, and who gets the mail to names that nobody has.

use resellermail_audit::Action;
use resellermail_core::{Client, DomainId};
use resellermail_mail_engine::RULES;
use resellermail_rbac::{Identity, Permission, ScopedTx};
use resellermail_tenants::refuse_while_moving;
use serde_json::json;
use uuid::Uuid;

use crate::{
    DomainDetail, DomainError, DomainStatus, Domains,
    manage::{find, target},
};

/// Takes the locks in the order of everybody who changes addresses: customer, domains.
async fn lock_with(
    tx: &mut ScopedTx,
    id: DomainId,
    other: Option<Uuid>,
) -> Result<(), DomainError> {
    let customer = find(tx, id).await?.domain.customer;
    sqlx::query!(
        "SELECT id FROM customer.customers WHERE id = $1 FOR NO KEY UPDATE",
        customer
    )
    .fetch_optional(tx.conn())
    .await?;
    sqlx::query!(
        "SELECT id FROM mail.domains WHERE id = $1 OR id = $2 ORDER BY id FOR UPDATE",
        id.as_uuid(),
        other
    )
    .fetch_all(tx.conn())
    .await?;
    Ok(())
}

/// A second domain that is off because its main one is stays off as long as that.
pub(crate) async fn refuse_with_main(tx: &mut ScopedTx, id: DomainId) -> Result<(), DomainError> {
    let with_main = sqlx::query_scalar!(
        r#"SELECT o.suspension_reason IS NOT NULL AS "off!"
           FROM mail.domains d JOIN mail.domains o ON o.id = d.main_domain_id WHERE d.id = $1"#,
        id.as_uuid()
    )
    .fetch_optional(tx.conn())
    .await?;
    if with_main == Some(true) {
        return Err(DomainError::Conflict(
            "This is a second name of a domain that is suspended. Restore the main domain, and \
             this one follows.",
        ));
    }
    Ok(())
}

/// Before a domain is deleted.
pub(crate) async fn let_go(tx: &mut ScopedTx, id: DomainId, name: &str) -> Result<(), DomainError> {
    let id = id.as_uuid();
    let seconds = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM mail.domains
                          WHERE main_domain_id = $1 AND status <> 'deleted') AS "any!""#,
        id
    )
    .fetch_one(tx.conn())
    .await?;
    if seconds {
        return Err(DomainError::Conflict(
            "This domain still has second names. Delete those domains first, or end that they are \
             second names of this one.",
        ));
    }
    let gone = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM mail.addresses WHERE domain_id = $1 AND mirrored"#,
        id
    )
    .fetch_one(tx.conn())
    .await?;
    if gone > 0 {
        // The status first: names of the main domain that come later stay away.
        sqlx::query!(
            "UPDATE mail.domains SET status = 'deleting' WHERE id = $1",
            id
        )
        .execute(tx.conn())
        .await?;
        sqlx::query!("SELECT mail.end_mirror($1)", id)
            .execute(tx.conn())
            .await?;
        tracing::info!(domain = name, "second domain on its way out");
    }
    Ok(())
}

impl Domains {
    /// Not closed for a move, and on a server that was set up for this. To be called with the
    /// lock on the domain. A move that only copies takes what changes along.
    async fn may_use(&self, tx: &mut ScopedTx, id: Uuid) -> Result<(), DomainError> {
        refuse_while_moving(tx.conn(), id).await?;
        // Customers do not see moves and mail servers.
        let mut system = self.db.begin_system().await?;
        let state = sqlx::query!(
            r#"SELECT n.rules_version >= $2 AS "has_rules!"
               FROM mail.domains d JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
               WHERE d.id = $1"#,
            id,
            i32::try_from(RULES).unwrap_or(i32::MAX)
        )
        .fetch_optional(system.conn())
        .await?
        .ok_or(DomainError::NotFound)?;
        system.commit().await?;
        if !state.has_rules {
            return Err(DomainError::Conflict(
                "The mail server of this domain is still being updated for this. Try again later, \
                 or ask your provider.",
            ));
        }
        Ok(())
    }

    /// A second domain goes where its main one goes, and not on a way of its own. Planning a
    /// move takes the lock on the domain as well.
    async fn refuse_own_move(&self, id: Uuid) -> Result<(), DomainError> {
        // Customers do not see moves.
        let mut system = self.db.begin_system().await?;
        let moves = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM infrastructure.mail_moves
                              WHERE domain_id = $1 AND main_move_id IS NULL AND ended_at IS NULL
                                AND opened_at IS NULL) AS "moves!""#,
            id
        )
        .fetch_one(system.conn())
        .await?;
        system.commit().await?;
        if moves {
            return Err(DomainError::Conflict(
                "This domain is about to be moved to another server. Try again after that.",
            ));
        }
        Ok(())
    }

    /// Makes the domain a second name of another one of the same customer: every address of
    /// that one exists here too, also each that is made later. Names that somebody has here
    /// already stay his.
    pub async fn set_main(
        &self,
        actor: &Identity,
        id: DomainId,
        main: Uuid,
        client: &Client,
    ) -> Result<DomainDetail, DomainError> {
        const FIELD: &str = "main";
        let mut tx = self.begin(actor, Permission::DomainsManage).await?;
        lock_with(&mut tx, id, Some(main)).await?;
        let (before, _) = target(&mut tx, id).await?;
        if before
            .domain
            .main_domain
            .as_ref()
            .is_some_and(|m| m.id == main)
        {
            return Ok(before);
        }
        let of = match find(&mut tx, DomainId::from_uuid(main)).await {
            Ok(of) if of.domain.customer == before.domain.customer && main != before.domain.id => {
                of
            }
            Ok(_) | Err(DomainError::NotFound) => {
                return Err(DomainError::Invalid {
                    field: FIELD,
                    message: "Choose another domain of the same customer.",
                });
            }
            Err(error) => return Err(error),
        };
        if before.domain.main_domain.is_some() {
            return Err(DomainError::Conflict(
                "This domain is a second name of another one already. End that first.",
            ));
        }
        if !before.second_domains.is_empty() || of.domain.main_domain.is_some() {
            return Err(DomainError::Conflict(
                "A second name cannot have second names itself. Choose the main domain of both.",
            ));
        }
        if [&before, &of]
            .iter()
            .any(|one| one.domain.status != DomainStatus::Active)
        {
            return Err(DomainError::Conflict(
                "Both domains have to be active. Finish the proof of ownership first, or ask your \
                 provider if one is suspended.",
            ));
        }
        if before.domain.catch_all.is_some() {
            return Err(DomainError::Conflict(
                "Mail to unknown names of this domain goes to a mailbox. Switch that off first: a \
                 second name follows its main domain.",
            ));
        }
        self.may_use(&mut tx, before.domain.id).await?;
        self.may_use(&mut tx, main).await?;
        self.refuse_own_move(before.domain.id).await?;
        let together = sqlx::query_scalar!(
            r#"SELECT count(DISTINCT mail_node_id) = 1 AS "same!" FROM mail.domains
               WHERE id = $1 OR id = $2"#,
            id.as_uuid(),
            main
        )
        .fetch_one(tx.conn())
        .await?;
        if !together {
            return Err(DomainError::Conflict(
                "These two domains are not in the same place yet. Ask your provider to bring them \
                 together, then this works.",
            ));
        }
        sqlx::query!(
            "UPDATE mail.domains
             SET main_domain_id = $2, settings_revision = settings_revision + 1, next_run_at = now()
             WHERE id = $1",
            id.as_uuid(),
            main
        )
        .execute(tx.conn())
        .await?;
        sqlx::query!("SELECT mail.mirror_domain($1)", id.as_uuid())
            .execute(tx.conn())
            .await?;
        let detail = json!({"name": before.domain.name, "main": of.domain.name});
        self.finish(
            tx,
            actor,
            &before,
            client,
            Action::DomainMainChanged,
            detail,
        )
        .await
    }

    /// From now on only its own names exist here. Mail that has arrived stays where it is.
    pub async fn end_main(
        &self,
        actor: &Identity,
        id: DomainId,
        client: &Client,
    ) -> Result<DomainDetail, DomainError> {
        let mut tx = self.begin(actor, Permission::DomainsManage).await?;
        lock_with(&mut tx, id, None).await?;
        let (before, _) = target(&mut tx, id).await?;
        let Some(main) = before.domain.main_domain.clone() else {
            return Ok(before);
        };
        if before.domain.status == DomainStatus::Deleting {
            return Err(DomainError::Conflict("This domain is being deleted."));
        }
        refuse_while_moving(tx.conn(), before.domain.id).await?;
        sqlx::query!("SELECT mail.end_mirror($1)", id.as_uuid())
            .execute(tx.conn())
            .await?;
        // A suspension stays: leaving the main domain is no way out of it.
        sqlx::query!(
            "UPDATE mail.domains
             SET main_domain_id = NULL, suspended_with_main = false,
                 -- What the rules still say about lists of the main domain goes with it.
                 mailboxes_compared_at = NULL,
                 settings_revision = settings_revision + 1, next_run_at = now()
             WHERE id = $1",
            id.as_uuid()
        )
        .execute(tx.conn())
        .await?;
        let detail = json!({"name": before.domain.name, "main": null, "from": main.name});
        self.finish(
            tx,
            actor,
            &before,
            client,
            Action::DomainMainChanged,
            detail,
        )
        .await
    }

    /// Lets a mailbox of the domain get the mail to names that nobody has.
    pub async fn set_catch_all(
        &self,
        actor: &Identity,
        id: DomainId,
        mailbox: Uuid,
        client: &Client,
    ) -> Result<DomainDetail, DomainError> {
        let mut tx = self.begin(actor, Permission::DomainsManage).await?;
        lock_with(&mut tx, id, None).await?;
        let (before, _) = target(&mut tx, id).await?;
        if before.domain.main_domain.is_some() {
            return Err(DomainError::Conflict(
                "This is a second name of another domain and follows it. Choose the mailbox in the \
                 main domain.",
            ));
        }
        if before.domain.status != DomainStatus::Active {
            return Err(DomainError::Conflict(
                "This works only for an active domain.",
            ));
        }
        // The lock, so that it is not deleted meanwhile.
        let found = sqlx::query!(
            r#"SELECT state AS "state!" FROM mail.mailboxes
               WHERE id = $1 AND domain_id = $2 FOR NO KEY UPDATE"#,
            mailbox,
            id.as_uuid()
        )
        .fetch_optional(tx.conn())
        .await?;
        if found.is_none_or(|found| found.state != "active") {
            return Err(DomainError::Invalid {
                field: "mailbox",
                message: "Choose an active mailbox of this domain.",
            });
        }
        if before
            .domain
            .catch_all
            .as_ref()
            .is_some_and(|c| c.mailbox == mailbox)
        {
            return Ok(before);
        }
        self.may_use(&mut tx, before.domain.id).await?;
        self.store_catch_all(tx, actor, before, Some(mailbox), client)
            .await
    }

    pub async fn end_catch_all(
        &self,
        actor: &Identity,
        id: DomainId,
        client: &Client,
    ) -> Result<DomainDetail, DomainError> {
        let mut tx = self.begin(actor, Permission::DomainsManage).await?;
        lock_with(&mut tx, id, None).await?;
        let (before, _) = target(&mut tx, id).await?;
        if before.domain.catch_all.is_none() {
            return Ok(before);
        }
        refuse_while_moving(tx.conn(), before.domain.id).await?;
        self.store_catch_all(tx, actor, before, None, client).await
    }

    async fn store_catch_all(
        &self,
        mut tx: ScopedTx,
        actor: &Identity,
        before: DomainDetail,
        mailbox: Option<Uuid>,
        client: &Client,
    ) -> Result<DomainDetail, DomainError> {
        let id = before.domain.id;
        sqlx::query!(
            "UPDATE mail.domains
             SET catch_all_mailbox_id = CASE WHEN id = $1 THEN $2 ELSE catch_all_mailbox_id END,
                 settings_revision = settings_revision + 1, next_run_at = now()
             WHERE id = $1 OR main_domain_id = $1",
            id,
            mailbox
        )
        .execute(tx.conn())
        .await?;
        let now = find(&mut tx, DomainId::from_uuid(id)).await?;
        let address = |detail: &DomainDetail| {
            let found = detail.domain.catch_all.as_ref();
            found.map(|c| c.address.clone())
        };
        let detail = json!({
            "name": before.domain.name, "from": address(&before), "to": address(&now),
        });
        let action = Action::DomainCatchAllChanged;
        self.finish(tx, actor, &before, client, action, detail)
            .await
    }
}
