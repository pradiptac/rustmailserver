use resellermail_rbac::ScopedTx;
use uuid::Uuid;

use crate::{
    MailboxError, MailboxKind,
    contacts::{CONTACTS, is_contact},
    invalid,
};

/// What the subscription of a customer allows. Valid as long as the customer is
/// locked: every change of a subscription needs the same lock.
pub(crate) struct Limits {
    state: String,
    mailboxes: i64,
    /// So many shared mailboxes are free. Each further one counts as a mailbox.
    shared_mailboxes: i64,
    storage_bytes: i64,
    forwarders: i64,
    aliases: i64,
}

impl Limits {
    pub async fn of(tx: &mut ScopedTx, customer: Uuid) -> Result<Self, MailboxError> {
        sqlx::query_as!(
            Self,
            r#"SELECT state AS "state!", mailboxes AS "mailboxes!",
                      billing.shared_mailboxes($1) AS "shared_mailboxes!",
                      storage_bytes AS "storage_bytes!", forwarders AS "forwarders!",
                      aliases AS "aliases!"
               FROM billing.limits($1)"#,
            customer
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(MailboxError::NotFound)
    }

    /// Emails with invitations in a day. They go to anybody, so they are limited.
    pub const fn invitations(&self) -> i64 {
        200 + self.mailboxes
    }

    /// Whether anything at all can be added.
    pub fn may_add(&self) -> Result<(), MailboxError> {
        match self.state.as_str() {
            "paid" | "exempt" => Ok(()),
            "unpaid" => Err(MailboxError::Conflict(
                "The subscription of this customer is not paid. Nothing can be added until it is \
                 paid or a new one is ordered.",
            )),
            "none" => Err(MailboxError::Conflict(
                "This customer has no subscription yet, and needs one first.",
            )),
            _ => Err(MailboxError::Data("state of limits")),
        }
    }

    pub async fn mailboxes(
        &self,
        tx: &mut ScopedTx,
        customer: Uuid,
        kind: MailboxKind,
        more: i64,
    ) -> Result<(), MailboxError> {
        self.may_add()?;
        let now = sqlx::query!(
            r#"SELECT mail.counted_mailboxes($1, $2) AS "counted!",
                      (SELECT count(*) FROM mail.mailboxes WHERE customer_id = $1
                       AND kind = 'shared' AND status <> 'deleted') AS "shared!""#,
            customer,
            self.shared_mailboxes
        )
        .fetch_one(tx.conn())
        .await?;
        let more = match kind {
            MailboxKind::Person => more,
            MailboxKind::Shared => {
                let free = (self.shared_mailboxes - now.shared).max(0);
                (more - free).max(0)
            }
        };
        if more > 0 && now.counted + more > self.mailboxes {
            return Err(MailboxError::Conflict(
                "The subscription does not include that many mailboxes. Extra mailboxes or a \
                 larger plan allow more, or delete some. Deleted ones count until they are \
                 destroyed, and for 15 to 30 minutes more.",
            ));
        }
        Ok(())
    }

    /// `None`: the usual size, or as much as there is.
    pub fn quota(&self, wanted: Option<i64>) -> Result<i64, &'static str> {
        match wanted {
            None => Ok(crate::DEFAULT_QUOTA.min(self.storage_bytes)),
            Some(bytes) if bytes <= self.storage_bytes => Ok(bytes),
            Some(_) => Err(
                "The subscription does not allow a mailbox of this size. Choose a smaller one; a \
                 larger plan allows more.",
            ),
        }
    }

    /// The most that one mailbox can have.
    pub const fn storage(&self) -> i64 {
        self.storage_bytes
    }

    pub fn aliases(&self, count: usize) -> Result<(), &'static str> {
        if i64::try_from(count).is_ok_and(|count| count <= self.aliases) {
            return Ok(());
        }
        Err(
            "The subscription does not allow that many aliases per mailbox. Use fewer; a larger \
             plan allows more.",
        )
    }

    /// `postmaster` and `abuse` never count: every domain has them.
    pub async fn forwarder(
        &self,
        tx: &mut ScopedTx,
        domain: Uuid,
        name: &str,
    ) -> Result<(), MailboxError> {
        self.may_add()?;
        if is_contact(name) {
            return Ok(());
        }
        let count = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM mail.mail_forwarders
               WHERE domain_id = $1 AND status <> 'deleted' AND local_part <> ALL($2)"#,
            domain,
            &CONTACTS.map(String::from)
        )
        .fetch_one(tx.conn())
        .await?;
        if count >= self.forwarders {
            return Err(MailboxError::Conflict(
                "The subscription does not allow more forwarding addresses for this domain. Delete \
                 one; a larger plan allows more.",
            ));
        }
        Ok(())
    }
}

pub(crate) fn wrong_quota(message: &'static str) -> MailboxError {
    invalid("quota_bytes", message)
}

pub(crate) fn wrong_aliases(message: &'static str) -> MailboxError {
    invalid("aliases", message)
}
