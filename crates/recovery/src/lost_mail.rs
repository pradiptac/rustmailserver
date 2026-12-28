//! Bringing back the lost mail of one mailbox from the backup of its mail server. An
//! administrator does it on the server, with `scripts/restore-mailbox.sh`.

use std::{pin::pin, time::Duration};

use resellermail_audit::{Action, Event};
use resellermail_core::{CustomerId, UserId};
use resellermail_mail_engine::{
    AccountRef, Brought, DomainRef, EngineDomainId, LostMailbox, MailError,
};
use resellermail_rbac::{Db, Tenant};
use serde_json::{Value, json};
use sqlx::PgConnection;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::time::timeout;
use uuid::Uuid;

use crate::RecoveryError;

#[derive(Debug)]
pub struct Request {
    pub address: String,
    /// `None`: the newest change in the backup storage.
    pub moment: Option<OffsetDateTime>,
    /// The customer can read it.
    pub reason: String,
    /// Email address of the administrator.
    pub by: String,
}

/// Where the mailbox is, and where it was at the moment.
#[derive(Debug)]
pub struct Place {
    /// Names of mail servers.
    pub now: String,
    pub then: String,
    pub domain: DomainRef,
    pub mailbox: AccountRef,
    /// What it was at that moment. The number in the copy is not known.
    pub mailbox_then: AccountRef,
    id: Uuid,
    customer: CustomerId,
    by: UserId,
}

pub struct LostMail {
    db: Db,
}

fn refused(text: impl Into<String>) -> RecoveryError {
    RecoveryError::Refused(text.into())
}

fn megabytes(bytes: u64) -> String {
    let tenths = bytes.div_ceil(100_000);
    format!("{}.{} MB", tenths / 10, tenths % 10)
}

impl LostMail {
    pub const fn new(db: Db) -> Self {
        Self { db }
    }

    /// Everything that can be said without a copy. Changes nothing.
    pub async fn check(&self, request: &Request) -> Result<Place, RecoveryError> {
        let reason = request.reason.trim().chars().count();
        if !(10..=500).contains(&reason) {
            return Err(refused("The reason needs 10 to 500 characters."));
        }
        let locked = self.db.recovery_needed().await?;
        if !locked.is_empty() {
            return Err(refused(
                "A database was restored. Run scripts/after-restore.sh first.",
            ));
        }
        let mut tx = self.db.begin_system().await?;
        let by = administrator(tx.conn(), &request.by).await?;
        let moment = request.moment.unwrap_or_else(OffsetDateTime::now_utc);
        if moment > OffsetDateTime::now_utc() {
            return Err(refused("That moment has not come yet."));
        }
        place(tx.conn(), &request.address, moment, by).await
    }

    /// Adds what is lost, until `stop`. The audit trail of the customer says so, whatever
    /// happens.
    pub async fn bring_back(
        &self,
        request: &Request,
        mailbox: &dyn LostMailbox,
        stop: impl Future<Output = ()>,
    ) -> Result<Brought, RecoveryError> {
        let place = self.check(request).await?;
        self.write(
            &place,
            request,
            Action::MailboxMailRestoreStarted,
            json!({}),
        )
        .await?;
        let mut work = pin!(self.work(&place, request, mailbox));
        let done = tokio::select! {
            done = &mut work => done,
            () = stop => {
                mailbox.stop();
                let cut_off = || Err(refused("Cut off. Start again for the rest."));
                // Less than the time that Docker leaves the process.
                timeout(Duration::from_secs(20), work).await.unwrap_or_else(|_| cut_off())
            }
        };
        let (action, detail) = match &done {
            Ok(brought) => (
                Action::MailboxMailRestored,
                json!({"messages": brought.messages, "refused": brought.refused}),
            ),
            Err(_) => (
                Action::MailboxMailRestoreFailed,
                json!({"messages": mailbox.brought()}),
            ),
        };
        let written = self.write(&place, request, action, detail).await;
        let brought = done?;
        written?;
        Ok(brought)
    }

    async fn work(
        &self,
        place: &Place,
        request: &Request,
        mailbox: &dyn LostMailbox,
    ) -> Result<Brought, RecoveryError> {
        let failed = |error| RecoveryError::Mail {
            node: format!("{} or its copy", place.now),
            error,
        };
        let domain = mailbox.domain_then().await.map_err(failed)?;
        let domain = domain.ok_or_else(|| {
            refused("There was no mailbox with this address in the backup at that moment.")
        })?;
        self.belonged(domain, place).await?;
        let lost = mailbox.find().await.map_err(|error| match error {
            MailError::Conflict(word) if word == "encrypted_mailbox" => refused(
                "The mail server encrypts what is added to this mailbox, so nobody could tell \
                 what is there already.",
            ),
            error => failed(error),
        })?;
        if lost.too_much > 0 {
            return Err(refused(format!(
                "{} messages with {} are lost. The mailbox has {} too little room for them. \
                 Nothing was added. Give it more storage and start again.",
                lost.messages,
                megabytes(lost.bytes),
                megabytes(lost.too_much)
            )));
        }
        let brought = mailbox.bring_back().await.map_err(failed)?;
        // What was added while the last copy of a move was made could be missing.
        let after = self.check(request).await;
        if after.is_ok_and(|after| after.now == place.now) {
            return Ok(brought);
        }
        Err(refused(
            "The mailbox was moved, blocked or deleted meanwhile. Start again when it works.",
        ))
    }

    /// The copy says which domain it was. Its customer must be the one of today.
    async fn belonged(&self, domain: Uuid, place: &Place) -> Result<(), RecoveryError> {
        let mut tx = self.db.begin_system().await?;
        let same = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM mail.domains WHERE id = $1 AND customer_id = $2"#,
            domain,
            place.customer.as_uuid()
        )
        .fetch_one(tx.conn())
        .await?;
        if same == 0 {
            return Err(refused("The mail in the backup belongs to somebody else."));
        }
        Ok(())
    }

    async fn write(
        &self,
        place: &Place,
        request: &Request,
        action: Action,
        mut detail: Value,
    ) -> Result<(), RecoveryError> {
        let moment = request.moment.map(|moment| moment.format(&Rfc3339));
        let moment = moment
            .transpose()
            .map_err(|_| RecoveryError::Data("moment"))?;
        detail["reason"] = request.reason.trim().into();
        detail["moment"] = moment.unwrap_or_else(|| "newest".into()).into();
        let mut tx = self.db.begin_system().await?;
        let event = Event {
            action,
            actor: Some(place.by),
            resource: ("mailbox", place.id),
            tenant: Tenant::Customer(place.customer),
            client: None,
            detail,
        };
        resellermail_audit::record(tx.conn(), event).await?;
        Ok(tx.commit().await?)
    }
}

async fn administrator(db: &mut PgConnection, email: &str) -> Result<UserId, RecoveryError> {
    let id = sqlx::query_scalar!(
        "SELECT u.id FROM identity.users u JOIN identity.user_roles r ON r.user_id = u.id
         WHERE u.email = lower($1) AND u.status = 'active' AND r.role = 'SUPER_ADMIN'",
        email.trim()
    )
    .fetch_optional(db)
    .await?;
    id.map(UserId::from_uuid)
        .ok_or_else(|| refused(format!("{email} is no active administrator.")))
}

async fn place(
    db: &mut PgConnection,
    address: &str,
    moment: OffsetDateTime,
    by: UserId,
) -> Result<Place, RecoveryError> {
    let address = address.trim().to_lowercase();
    let found = sqlx::query!(
        r#"SELECT m.id, m.kind, m.customer_id, m.engine_id, v.address AS "address!", v.state AS "state!",
                  v.access IN ('full', 'no_sending') AND NOT v.server_work
                      AND v.missing_since IS NULL AND d.state = 'active' AS "works!",
                  d.id AS domain_id, d.engine_id AS domain_engine_id, n.name AS "node?",
                  d.moving_since IS NOT NULL OR EXISTS (
                      SELECT 1 FROM infrastructure.mail_moves v WHERE v.domain_id = d.id
                          AND v.status IN ('planned', 'copying', 'closing', 'redirecting')) AS "moves!"
           FROM mail.mailbox_details v
           JOIN mail.mailboxes m ON m.id = v.id
           JOIN mail.domains d ON d.id = m.domain_id
           LEFT JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
           -- Somebody else can have the address of one that gave it away.
           WHERE (v.address = $1 OR $1 = ANY (v.aliases)) AND m.address_free_at IS NULL
           ORDER BY v.address = $1 DESC LIMIT 1"#,
        address
    )
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(|| refused(format!("There is no mailbox {address}.")))?;
    if found.address != address {
        return Err(refused(format!(
            "{address} is another address of {}. Start again with that one.",
            found.address
        )));
    }
    if found.moves {
        return Err(refused(
            "The domain is being moved to another mail server, or will be. Wait for the end of it, \
             or cancel it.",
        ));
    }
    let (true, "active", Some(id), Some(domain_id), Some(now)) = (
        found.works,
        found.state.as_str(),
        found.engine_id,
        found.domain_engine_id,
        found.node,
    ) else {
        return Err(refused(format!(
            "The mailbox does not work now: it is {}, blocked, or waits for a change.",
            found.state
        )));
    };
    // With the name that it had at that moment. One that was destroyed and made again by the same
    // customer counts as the same. Not one whose address went to somebody else, and not a
    // shared mailbox where a person had one: its members would read that mail.
    let then = sqlx::query!(
        r#"SELECT n.name, m.id, o.local_part || '@' || d.name AS "address!"
           FROM mail.mailboxes m
           JOIN mail.domains d ON d.id = m.domain_id
           CROSS JOIN LATERAL (
               SELECT coalesce((SELECT f.local_part FROM mail.former_names f
                                WHERE f.mailbox_id = m.id AND NOT f.alias AND f.until > $3
                                ORDER BY f.until, f.id LIMIT 1), m.local_part) AS local_part) o
           LEFT JOIN LATERAL (
               SELECT v.source_node_id FROM infrastructure.mail_moves v
               WHERE v.domain_id = d.id AND v.opened_at > $3
               ORDER BY v.opened_at LIMIT 1) v ON true
           JOIN infrastructure.mail_nodes n ON n.id = coalesce(v.source_node_id, d.mail_node_id)
           WHERE m.customer_id = $2 AND m.created_at <= $3
             AND (m.deleted_at IS NULL OR m.deleted_at > $3) AND m.kind = $4
             AND (m.id = $5 OR m.status = 'deleted' AND m.address_free_at IS NULL
                  AND o.local_part || '@' || d.name = $1 AND m.local_part || '@' || d.name = $1)
           ORDER BY m.id = $5 DESC, m.created_at DESC LIMIT 1"#,
        address,
        found.customer_id,
        moment,
        found.kind,
        found.id
    )
    .fetch_optional(db)
    .await?
    .ok_or_else(|| refused("The customer did not have this mailbox at that moment."))?;
    Ok(Place {
        now,
        then: then.name,
        domain: DomainRef {
            id: EngineDomainId(domain_id),
            owner_ref: found.domain_id,
        },
        mailbox: AccountRef {
            id,
            address,
            mailbox: Some(found.id),
            ..Default::default()
        },
        mailbox_then: AccountRef {
            address: then.address,
            mailbox: Some(then.id),
            ..Default::default()
        },
        id: found.id,
        customer: CustomerId::from_uuid(found.customer_id),
        by,
    })
}
