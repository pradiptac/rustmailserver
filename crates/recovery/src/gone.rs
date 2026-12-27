//! Customers whose data had to be erased, or who were closed, after the moment to which the
//! platform went back. The platform no longer knows it, so a list outside of it does, with
//! IDs and times only: `infrastructure/backup/scripts/gone.sh`.
//!
//! This repeats what a person ordered, and destroys nothing itself: the customer is closed,
//! its mail is to be deleted, and the workers do the rest once the platform is open.

use std::{collections::BTreeMap, str::FromStr};

use resellermail_billing::tenants::Subscriptions;
use resellermail_tenants::{Billing, TenantError};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::{
    RecoveryError,
    after::{Run, Step},
    mail::{KEEP_DAYS, RANK},
};

/// The list, by the IDs of the customers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gone {
    /// It knows everything until then.
    pub until: OffsetDateTime,
    /// When somebody asked for it.
    pub erased: BTreeMap<Uuid, OffsetDateTime>,
    /// When they were closed. Some may be open again since.
    pub closed: BTreeMap<Uuid, OffsetDateTime>,
}

impl FromStr for Gone {
    type Err = RecoveryError;

    /// A list that is not whole must never count as a short one.
    fn from_str(text: &str) -> Result<Self, RecoveryError> {
        let wrong = |number: usize| {
            RecoveryError::Refused(format!(
                "the list of erased customers cannot be read, line {number}"
            ))
        };
        let time = |text: &str| OffsetDateTime::parse(text, &Rfc3339).ok();
        let lines: Vec<&str> = text.lines().collect();
        let [first, lines @ .., last] = lines.as_slice() else {
            return Err(wrong(lines.len()));
        };
        let until = first.strip_prefix("customers 1 ").and_then(time);
        let mut gone = Self {
            until: until.ok_or_else(|| wrong(1))?,
            erased: BTreeMap::new(),
            closed: BTreeMap::new(),
        };
        for (index, line) in lines.iter().enumerate() {
            let wrong = || wrong(index + 2);
            let mut words = line.split(' ');
            let (Some(kind), Some(id), Some(at), None) =
                (words.next(), words.next(), words.next(), words.next())
            else {
                return Err(wrong());
            };
            let all = match kind {
                "erased" => &mut gone.erased,
                "closed" => &mut gone.closed,
                _ => return Err(wrong()),
            };
            let id = id.parse().map_err(|_| wrong())?;
            all.insert(id, time(at).ok_or_else(wrong)?);
        }
        if *last != format!("end {}", lines.len()) {
            return Err(wrong(lines.len() + 2));
        }
        Ok(gone)
    }
}

impl Run<'_> {
    /// Before the mail is compared, so that nobody is told to look for mail that had to go.
    pub async fn gone(&mut self, since: OffsetDateTime) -> Result<(), RecoveryError> {
        let gone = self.options.gone.as_ref();
        self.step("customers", async |step| match gone {
            Some(gone) => customers(step, gone, since).await,
            None => {
                step.check(format!(
                    "Which customers were erased after {since}? There is no list of them, and the \
                     platform has their data again. Close and erase them once more."
                ));
                step.check(format!(
                    "After {since}: customers who were closed or suspended are as before. Who was \
                     that?"
                ));
                Ok(())
            }
        })
        .await
    }

    /// For what was found on the mail servers since.
    pub async fn mail_of_gone(&mut self) -> Result<(), RecoveryError> {
        let gone = self.options.gone.as_ref();
        self.step("customers:mail", async |step| {
            for (&id, &at) in gone.iter().flat_map(|gone| &gone.erased) {
                if erase_again(step, id, at).await? {
                    forget_claims(step, id).await?;
                }
            }
            Ok(())
        })
        .await
    }
}

async fn customers(
    step: &mut Step,
    gone: &Gone,
    since: OffsetDateTime,
) -> Result<(), RecoveryError> {
    let mut unknown = Vec::new();
    for (&id, &at) in &gone.erased {
        let found = sqlx::query!(
            "SELECT erase_requested_at, created_at FROM customer.customers WHERE id = $1",
            id
        )
        .fetch_optional(step.conn())
        .await?;
        let Some(found) = found else {
            unknown.push(id.to_string());
            continue;
        };
        if found.erase_requested_at.is_some() {
            continue;
        }
        if !erase_again(step, id, at).await? {
            step.check(format!(
                "Customer {id}: the list says that its data had to be erased at {at}, but it was \
                 created later, at {}. Nothing was changed. Find out which is right.",
                found.created_at
            ));
            continue;
        }
        let text = format!(
            "Customer {id}: its data had to be erased since {at}, and the platform has it again. It \
             is closed, its domains, mailboxes and forwarding addresses are deleted, and then its \
             data is erased. What a mail server still has of it goes after {KEEP_DAYS} days."
        );
        // Its name must not get into the audit log once more.
        step.changed(
            "customer_erased_again",
            ("customer", id),
            &id.to_string(),
            text,
        )
        .await?;
    }
    if !unknown.is_empty() {
        step.check(format!(
            "Erased, but unknown to the platform, because they were created after its last backup: \
             {}. If something below belongs to nobody, it may be theirs: then delete it on the \
             mail server.",
            unknown.join(", ")
        ));
    }
    let closed: Vec<Uuid> = gone
        .closed
        .iter()
        .filter(|&(id, at)| *at > since && !gone.erased.contains_key(id))
        .map(|(&id, _)| id)
        .collect();
    let open = sqlx::query!(
        "SELECT id, name FROM customer.customers
         WHERE id = ANY($1) AND status <> 'closed' ORDER BY name, id",
        &closed
    )
    .fetch_all(step.conn())
    .await?;
    for customer in open {
        step.check(format!(
            "Customer {} ({}) was closed after {since}, and is open again. Close it once more, \
             unless somebody has opened it since.",
            customer.name, customer.id
        ));
    }
    // What was done in the last minute before the failure is in no list.
    step.check(format!(
        "Which customers were erased or closed after {}? The list of them ends there. And after \
         {since}: customers who were suspended are as before.",
        gone.until.max(since)
    ));
    Ok(())
}

/// Domains that were never proven. Only once it is sure that no mail server has them: then
/// they were proven after the backup, and are deleted like the others.
async fn forget_claims(step: &mut Step, customer: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "DELETE FROM mail.domain_dns_records r USING mail.domains d
         WHERE d.customer_id = $1 AND d.status = 'pending' AND r.domain_id = d.id",
        customer
    )
    .execute(step.conn())
    .await?;
    sqlx::query!(
        "UPDATE mail.domains SET status = 'deleted', deleted_at = now(), name_taken = false
         WHERE customer_id = $1 AND status = 'pending'",
        customer
    )
    .execute(step.conn())
    .await?;
    Ok(())
}

/// Does what a person did in the portals: closes the customer, has its mail deleted and its
/// data erased. Can be repeated. `false`: it does not fit, or it is erased already. Leaves
/// domains that are not proven.
pub(crate) async fn erase_again(
    step: &mut Step,
    id: Uuid,
    at: OffsetDateTime,
) -> Result<bool, RecoveryError> {
    // As closing does: the reason of a suspension stays.
    let closed = sqlx::query!(
        "UPDATE customer.customers SET status = 'closed',
             status_rank = greatest(coalesce(status_rank, $3), $3),
             erase_requested_at = coalesce(erase_requested_at, $2), updated_at = now()
         WHERE id = $1 AND erased_at IS NULL AND created_at <= $2",
        id,
        at,
        RANK
    )
    .execute(step.conn())
    .await?
    .rows_affected();
    if closed == 0 {
        return Ok(false);
    }
    Subscriptions
        .customer_closed(step.conn(), id)
        .await
        .map_err(|error| match error {
            TenantError::Database(error) => RecoveryError::Database(error),
            _ => RecoveryError::Data("subscription of a customer"),
        })?;
    sqlx::query!(
        "UPDATE mail.mailboxes SET destroy_at_once = false,
             purge_at = least(purge_at, now() + make_interval(days => $2)),
             revision = revision + 1, urgent = true, next_run_at = now(), leased_until = NULL,
             failures = 0, last_error = NULL
         WHERE customer_id = $1 AND status IN ('provisioning', 'active')
           AND (purge_at IS NULL OR purge_at > now() + make_interval(days => $2))",
        id,
        KEEP_DAYS
    )
    .execute(step.conn())
    .await?;
    sqlx::query!(
        "UPDATE mail.mail_forwarders SET status = 'deleting', next_run_at = now(),
             leased_until = NULL
         WHERE customer_id = $1 AND status = 'active'",
        id
    )
    .execute(step.conn())
    .await?;
    // Switched off until the mailboxes are gone.
    sqlx::query!(
        "UPDATE mail.domains SET status = 'deleting',
             suspension_reason = coalesce(suspension_reason, 'admin'),
             suspension_rank = coalesce(suspension_rank, $2),
             next_run_at = now() + make_interval(days => $3, hours => 1), leased_until = NULL,
             failures = 0, last_error = NULL
         WHERE customer_id = $1 AND status IN ('verified', 'active')",
        id,
        RANK,
        KEEP_DAYS
    )
    .execute(step.conn())
    .await?;
    // Names of a main domain in its second ones. A second one that goes first would keep them,
    // with nobody who takes them away.
    sqlx::query!(
        "SELECT mail.end_mirror(id) FROM mail.domains
         WHERE customer_id = $1 AND status = 'deleting' AND main_domain_id IS NOT NULL",
        id
    )
    .fetch_all(step.conn())
    .await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "01890a5d-ac96-774b-bcce-b302099a8057";

    fn list(lines: &[&str]) -> Result<Gone, RecoveryError> {
        lines.join("\n").parse()
    }

    #[test]
    fn a_whole_list_is_read() {
        let first = "customers 1 2026-12-25T10:00:00.123456Z";
        let erased = format!("erased {ID} 2026-12-24T10:00:00.000000Z");
        let closed = format!("closed {ID} 2026-12-23T10:00:00.000000Z");
        let gone = list(&[first, &closed, &erased, "end 2", ""]).unwrap();
        let id = ID.parse().unwrap();
        assert_eq!(gone.erased[&id] - gone.closed[&id], time::Duration::DAY);
        assert!(gone.until > gone.erased[&id]);
        assert!(list(&[first, "end 0"]).unwrap().erased.is_empty());
    }

    #[test]
    fn a_broken_list_is_not_a_short_one() {
        let first = "customers 1 2026-12-25T10:00:00Z";
        let erased = &*format!("erased {ID} 2026-12-24T10:00:00Z");
        for (lines, number) in [
            (&[][..], "line 0"),
            (&[first][..], "line 1"),
            (&[first, erased], "line 2"),
            (&[first, erased, "end 2"], "line 3"),
            (&[first, "end 1"], "line 2"),
            (&["customers 2 2026-12-25T10:00:00Z", "end 0"], "line 1"),
            (&[erased, "end 0"], "line 1"),
            (&[first, "erased", "end 1"], "line 2"),
            (&[first, "erased x 2026-12-24T10:00:00Z", "end 1"], "line 2"),
            (&[first, &format!("erased {ID} today"), "end 1"], "line 2"),
            (&[first, &format!("{erased} more"), "end 1"], "line 2"),
            (
                &[first, &erased.replace("erased", "gone"), "end 1"],
                "line 2",
            ),
        ] {
            let error = list(lines).unwrap_err().to_string();
            assert!(error.ends_with(number), "{lines:?}: {error}");
        }
    }
}
