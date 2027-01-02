use resellermail_core::{Refusal, RefusalKind, storage_words};
use resellermail_rbac::ScopedTx;
use uuid::Uuid;

use crate::{
    DEFAULT_QUOTA, MIB, MIN_QUOTA, MailboxError, MailboxKind,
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
    /// Of one mailbox.
    storage_bytes: i64,
    /// Of all mailboxes together. `None`: no such limit.
    company: Option<i64>,
    /// What they have together now, with deleted ones until they are destroyed.
    booked: i64,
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
                      aliases AS "aliases!", billing.company_storage($1) AS company,
                      (SELECT coalesce(sum(quota_bytes), 0)::bigint FROM mail.mailboxes
                       WHERE customer_id = $1 AND status <> 'deleted') AS "booked!"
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
            "unpaid" => Err(Refusal::new(
                RefusalKind::Unpaid,
                "The subscription of this customer is not paid. Nothing can be added until it is \
                 paid or a new one is ordered.",
            )
            .into()),
            "none" => Err(Refusal::new(
                RefusalKind::NoPlan,
                "This customer has no subscription yet, and needs one first.",
            )
            .into()),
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
            return Err(Refusal::new(
                RefusalKind::LimitReached,
                "The subscription does not include that many mailboxes. Extra mailboxes or a \
                 larger plan allow more, or delete some. Deleted ones count until they are \
                 destroyed, and for 15 to 30 minutes more.",
            )
            .field(
                "mailboxes",
                format!(
                    "Mailboxes in use: {}, asked for: {more}, allowed: {}.",
                    now.counted, self.mailboxes
                ),
            )
            .into());
        }
        Ok(())
    }

    /// Whether one mailbox can be so large. What the company has left is another question, see
    /// [`Self::sizes`] and [`Self::room`].
    pub fn quota(&self, wanted: Option<i64>) -> Result<(), &'static str> {
        match wanted {
            Some(bytes) if bytes > self.storage_bytes => Err(
                "The subscription does not allow a mailbox of this size. Choose a smaller one; a \
                 larger plan allows more.",
            ),
            _ => Ok(()),
        }
    }

    /// What the company can still give to its mailboxes. `None`: no limit.
    pub fn left(&self) -> Option<i64> {
        self.company.map(|most| (most - self.booked).max(0))
    }

    /// Whether the mailboxes can have so much more together.
    pub fn room(&self, more: i64) -> Result<(), Refusal> {
        match self.left() {
            Some(left) if more > left => Err(self.full(more, left)),
            _ => Ok(()),
        }
    }

    fn full(&self, more: i64, left: i64) -> Refusal {
        let most = self.company.unwrap_or_default();
        Refusal::new(
            RefusalKind::LimitReached,
            "The plan of this customer has not so much storage left. Choose a smaller size, make \
             another mailbox smaller, or delete one. Deleted ones count until they are destroyed.",
        )
        .field(
            "storage",
            format!(
                "Asked for: {}, left: {}. All mailboxes together may have {}.",
                storage_words(more),
                storage_words(left),
                storage_words(most)
            ),
        )
    }

    /// The sizes of new mailboxes, all of them or none. Without a wish a mailbox gets the usual
    /// size, or as much as the plan allows, or its part of what the others leave.
    pub fn sizes(&self, wanted: &[Option<i64>]) -> Result<Vec<i64>, Refusal> {
        let usual = DEFAULT_QUOTA.min(self.storage_bytes);
        let fixed = wanted
            .iter()
            .flatten()
            .fold(0_i64, |sum, bytes| sum.saturating_add(*bytes));
        self.room(fixed)?;
        let open = i64::try_from(wanted.iter().filter(|size| size.is_none()).count());
        let open = open.unwrap_or(i64::MAX);
        let each = match self.left() {
            Some(left) if open > 0 && (left - fixed) / open < usual => {
                // Whole megabytes, as people see them.
                let each = (left - fixed) / open / MIB * MIB;
                if each < MIN_QUOTA {
                    let least = fixed.saturating_add(MIN_QUOTA.saturating_mul(open));
                    return Err(self.full(least, left));
                }
                each
            }
            _ => usual,
        };
        Ok(wanted.iter().map(|size| size.unwrap_or(each)).collect())
    }

    pub fn size(&self, wanted: Option<i64>) -> Result<i64, MailboxError> {
        let sizes = self.sizes(&[wanted])?;
        sizes
            .first()
            .copied()
            .ok_or(MailboxError::Data("size of a mailbox"))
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
            return Err(Refusal::new(
                RefusalKind::LimitReached,
                "The subscription does not allow more forwarding addresses for this domain. Delete \
                 one; a larger plan allows more.",
            )
            .field(
                "forwarders",
                format!(
                    "Forwarding addresses in this domain: {count}, allowed: {}.",
                    self.forwarders
                ),
            )
            .into());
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

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: i64 = 1024 * MIB;

    fn limits(company: Option<i64>, booked: i64) -> Limits {
        Limits {
            state: "paid".into(),
            mailboxes: 10,
            shared_mailboxes: 0,
            storage_bytes: 5 * GIB,
            company,
            booked,
            forwarders: 0,
            aliases: 0,
        }
    }

    #[test]
    fn what_nobody_asks_for_gets_what_is_left() {
        let open = [None, None];
        // No limit for the company, or enough.
        assert_eq!(limits(None, 90 * GIB).sizes(&open), Ok(vec![GIB, GIB]));
        assert_eq!(
            limits(Some(9 * GIB), 7 * GIB).sizes(&open),
            Ok(vec![GIB, GIB])
        );
        // Divided, in whole megabytes.
        let tight = limits(Some(GIB + 1), 0);
        assert_eq!(tight.sizes(&open), Ok(vec![GIB / 2, GIB / 2]));
        // A wish goes first.
        let mixed = tight.sizes(&[Some(GIB - 20 * MIB), None, None]);
        assert_eq!(mixed, Ok(vec![GIB - 20 * MIB, 10 * MIB, 10 * MIB]));
        assert!(tight.sizes(&[Some(GIB - 19 * MIB), None, None]).is_err());
        // To the last byte, and not one more.
        assert!(tight.sizes(&[Some(GIB + 1)]).is_ok());
        assert!(tight.sizes(&[Some(GIB + 2)]).is_err());
        assert!(limits(Some(GIB), GIB).sizes(&[None]).is_err());
        // More than it may have, after a restore: nothing more, and nothing breaks.
        let over = limits(Some(GIB), 3 * GIB);
        assert_eq!(over.left(), Some(0));
        assert!(over.room(1).is_err());
        assert!(over.room(0).is_ok());
        assert_eq!(over.sizes(&[]), Ok(Vec::new()));
        assert!(tight.sizes(&[Some(i64::MAX), Some(i64::MAX)]).is_err());
    }
}
