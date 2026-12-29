//! One action for many mailboxes. Each has its own transaction, checks and audit entry, those
//! of the same action for one: what fails for one is done for the others. In the work for the
//! mail server they come after what is urgent for single mailboxes.

use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex, PoisonError},
};

use resellermail_audit::Action;
use resellermail_auth::Auth;
use resellermail_core::{Client, MailboxId};
use resellermail_rbac::{Identity, Permission, ScopedTx};
use resellermail_tenants::SuspensionReason;
use uuid::Uuid;

use crate::{
    ChangeUses, Changes, KEEP_DAYS, MAX_AT_ONCE, Mailbox, MailboxError, Mailboxes, invalid,
    manage::{touch, valid_quota},
    told::{outsider, tell_administrators},
};

/// Seconds between the work for two rows that is not urgent, so that the changes of others do
/// not wait behind all of them. As for an import.
const APART: f64 = 0.2;

#[derive(Clone, Copy, Debug)]
pub struct BulkChange {
    pub quota_bytes: Option<i64>,
    pub allowed: ChangeUses,
}

/// Neither new passwords nor deletion for good: both cannot be undone.
#[derive(Clone, Copy, Debug)]
pub enum BulkAction {
    Suspend(SuspensionReason),
    Restore,
    Delete,
    Change(BulkChange),
    /// Tells the owner once more about two-step sign-in.
    Remind,
}

/// An action that was checked as a whole.
pub struct Bulk {
    mailboxes: Mailboxes,
    action: BulkAction,
    /// Customers whose administrators know that their mailboxes are being deleted. `None`: a
    /// single one, which nobody has to be told about.
    told: Option<Arc<Mutex<BTreeSet<Uuid>>>>,
}

/// Goes with one row through the methods for a single mailbox.
#[derive(Clone)]
pub(crate) struct Row {
    position: u32,
    told: Option<Arc<Mutex<BTreeSet<Uuid>>>>,
}

impl Mailboxes {
    /// Checks what does not depend on a mailbox. Then each is done with [`Bulk::row`].
    pub fn bulk(
        &self,
        actor: &Identity,
        ids: &[Uuid],
        action: BulkAction,
    ) -> Result<Bulk, MailboxError> {
        actor.require(Permission::MailboxesManage)?;
        if ids.is_empty() || ids.len() > MAX_AT_ONCE {
            return Err(invalid("mailboxes", "Choose 1 to 100 mailboxes."));
        }
        if ids.iter().collect::<BTreeSet<_>>().len() < ids.len() {
            return Err(invalid("mailboxes", "A mailbox is named twice."));
        }
        if let BulkAction::Change(change) = action {
            change.quota_bytes.map(valid_quota).transpose()?;
            if change.quota_bytes.is_none() && change.allowed.is_empty() {
                return Err(invalid("change", "Choose what should change."));
            }
        }
        Ok(Bulk {
            mailboxes: self.clone(),
            action,
            told: (ids.len() > 1).then(Arc::default),
        })
    }

    /// Tells the worker about a change of the settings, as [`touch`].
    pub(crate) async fn touch(
        &self,
        tx: &mut ScopedTx,
        id: MailboxId,
        urgent: bool,
    ) -> Result<(), sqlx::Error> {
        let Some(row) = &self.bulk else {
            return touch(tx, id, urgent).await;
        };
        // What was urgent before, such as a block for abuse, keeps its place in front.
        sqlx::query!(
            "UPDATE mail.mailboxes
             SET revision = revision + 1, urgent = urgent OR $2,
                 bulk_revision = CASE WHEN bulk OR NOT urgent THEN revision + 1 END,
                 next_run_at = now() + CASE WHEN urgent OR $2 THEN interval '0'
                                            ELSE make_interval(secs => $3) END
             WHERE id = $1",
            id.as_uuid(),
            urgent,
            f64::from(row.position) * APART
        )
        .execute(tx.conn())
        .await?;
        Ok(())
    }
}

impl Bulk {
    /// `position` counts from 0, in the order of the request.
    pub async fn row(
        &self,
        actor: &Identity,
        position: u32,
        id: Uuid,
        client: &Client,
    ) -> Result<Mailbox, MailboxError> {
        let mailboxes = Mailboxes {
            bulk: Some(Row {
                position,
                told: self.told.clone(),
            }),
            ..self.mailboxes.clone()
        };
        let id = MailboxId::from_uuid(id);
        match self.action {
            BulkAction::Suspend(reason) => mailboxes.suspend(actor, id, reason, client).await,
            BulkAction::Restore => mailboxes.restore(actor, id, None, client).await,
            BulkAction::Delete => mailboxes.delete(actor, id, false, client).await,
            BulkAction::Remind => mailboxes.remind(actor, id, client).await,
            BulkAction::Change(change) => {
                let changes = Changes {
                    display_name: None,
                    quota_bytes: change.quota_bytes,
                    allowed: change.allowed,
                    ..Changes::default()
                };
                mailboxes.change(actor, id, changes, client).await
            }
        }
    }
}

impl Row {
    /// Many mailboxes deleted at once can be a mistake, or somebody with a stolen password. The
    /// first one tells the administrators, in its own transaction: whoever breaks off the
    /// request later cannot keep the email back.
    pub async fn tell(
        &self,
        tx: &mut ScopedTx,
        auth: &Auth,
        actor: &Identity,
        mailbox: &Mailbox,
        action: Action,
    ) -> Result<(), MailboxError> {
        let Some(told) = &self.told else {
            return Ok(());
        };
        if action != Action::MailboxDeletionRequested
            || !told
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(mailbox.customer)
        {
            return Ok(());
        }
        let who = outsider(actor).map_or_else(
            || "A user of your portal".to_owned(),
            |who| format!("Somebody at {who}"),
        );
        let text = format!(
            "{who} chose several mailboxes to be deleted at once. One of them is {}.\n\n\
             Nobody can sign in to a deleted mailbox, and mail to it is refused. All mail in it is \
             kept for {KEEP_DAYS} days. Until then you can restore it.\n\n\
             If this was not meant to happen, restore the mailboxes, and look into the audit log \
             to see who deleted them.\n\n\
             You find them in your portal:",
            mailbox.address
        );
        let subject = "Several mailboxes are being deleted";
        let customer = mailbox.customer;
        tell_administrators(tx.conn(), auth, customer, subject, &text, "/mailboxes").await
    }
}
