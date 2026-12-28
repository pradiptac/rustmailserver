//! Warnings before a mailbox is full. The provisioning worker measures, each hour from 75 % on
//! (`work.rs`); the notification worker sends the emails.
//!
//! The owner reads the warning in the mailbox itself, so it has to come while there is room. The
//! level of the last one stands with the mailbox (`mail.full_level_now` in the database).

use resellermail_auth::AccountEmails;
use resellermail_core::CustomerId;
use resellermail_notifications::{Envelope, Job, Validity, enqueue_for_customer};
use uuid::Uuid;

use crate::{MailboxError, MailboxKind, told::tell_administrators_by};

/// Mailboxes, and customers, that one run warns. The job runs each minute. Were thousands due at
/// once, for example after a long pause, codes and links for people who cannot sign in would
/// have to wait behind them, and the email provider would take us for a sender of spam.
const AT_ONCE: usize = 20;
/// So many are named in the email to the administrators.
const NAMED: usize = 50;
/// A warning that could not be delivered for two days says nothing any more.
const USEFUL: Validity = Validity {
    minutes: 2 * 24 * 60,
    link: None,
};

struct Full {
    id: Uuid,
    customer: Uuid,
    kind: String,
    address: String,
    used: i64,
    quota: i64,
}

fn percent(used: i64, quota: i64) -> i128 {
    i128::from(used) * 100 / i128::from(quota.max(1))
}

/// 1024 to 1 unit, as in the portals.
fn size(bytes: i64) -> String {
    const MIB: i64 = 1024 * 1024;
    let tenths = |unit: i64| {
        let tenths = i128::from(bytes) * 10 / i128::from(unit);
        if tenths % 10 == 0 {
            (tenths / 10).to_string()
        } else {
            format!("{}.{}", tenths / 10, tenths % 10)
        }
    };
    if bytes >= 1024 * MIB {
        format!("{} GB", tenths(1024 * MIB))
    } else {
        format!("{} MB", bytes / MIB)
    }
}

/// How full, for people.
fn state(used: i64, quota: i64) -> String {
    match percent(used, quota) {
        100.. => "full".to_owned(),
        percent => format!("{percent}% full"),
    }
}

/// Subject and text for whoever opens the mailbox.
fn warning(full: &Full, shared: bool) -> (String, String) {
    let state = state(full.used, full.quota);
    let what = if shared {
        "The shared mailbox"
    } else {
        "Your mailbox"
    };
    let (address, used, quota) = (&full.address, size(full.used), size(full.quota));
    let all = if shared {
        "What you delete there is gone for all its members, so agree on it with them first.\n\n"
    } else {
        ""
    };
    let text = format!(
        "{what} {address} is {state}: {used} of {quota} are used.\n\n\
         Once it is full, new mail cannot be delivered any more. It waits for some time and then \
         goes back to its senders.\n\n\
         How to make room, in the webmail or in your mail program:\n\n\
         1. Empty the folders with deleted messages and with junk. What lies there still counts.\n\
         2. Sort your folders by size and delete large messages that you no longer need. Do not \
         forget the folder with sent messages: every attachment that you sent is in it.\n\
         3. Empty the folder with deleted messages again. Only then is the room free.\n\n\
         {all}\
         Do you need all of your mail? Then ask the person who looks after the mailboxes in \
         your company for more room.\n\n\
         This message has no link, and nobody needs your password for this."
    );
    (format!("{what} is {state}"), text)
}

/// Warns the owners of mailboxes that have passed 80 or 95 %, members of shared ones. Never
/// `true`, so that the next ones wait for the next run.
pub async fn warn_full(emails: &AccountEmails) -> Result<bool, MailboxError> {
    let mut tx = emails.db().begin_system().await?;
    // The index `mailboxes_full_changed` holds only these. The database cannot know how few
    // they are, and would read all mailboxes each minute.
    sqlx::query!("SET LOCAL enable_seqscan = off")
        .execute(tx.conn())
        .await?;
    let changed = sqlx::query!(
        r#"SELECT id,
               full_level < mail.full_level_now(full_level, used_bytes, quota_bytes) AS "up!"
           FROM mail.mailboxes
           WHERE status <> 'deleted'
             AND full_level <> mail.full_level_now(full_level, used_bytes, quota_bytes)"#
    )
    .fetch_all(tx.conn())
    .await?;
    tx.commit().await?;
    let (mut up, mut down) = (Vec::new(), Vec::new());
    for mailbox in changed {
        if mailbox.up { &mut up } else { &mut down }.push(mailbox.id);
    }
    if !down.is_empty() {
        // Somebody has tidied up, or got more room.
        let mut tx = emails.db().begin_system().await?;
        sqlx::query!(
            "UPDATE mail.mailboxes
             SET full_level = mail.full_level_now(full_level, used_bytes, quota_bytes),
                 full_untold = full_untold
                     AND mail.full_level_now(full_level, used_bytes, quota_bytes) > 0
             WHERE id = ANY (ARRAY(
                 SELECT id FROM mail.mailboxes
                 WHERE id = ANY($1) AND status <> 'deleted'
                   AND full_level > mail.full_level_now(full_level, used_bytes, quota_bytes)
                 LIMIT 1000 FOR NO KEY UPDATE SKIP LOCKED))",
            &down
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
    }
    if !up.is_empty() {
        for _ in 0..AT_ONCE {
            if !warn_one(emails, &up).await? {
                break;
            }
        }
    }
    Ok(false)
}

/// `up`: mailboxes that may have passed a level.
async fn warn_one(emails: &AccountEmails, up: &[Uuid]) -> Result<bool, MailboxError> {
    let mut tx = emails.db().begin_system().await?;
    // Only while somebody can sign in and read it: whoever is closed now is warned when open
    // again. And only by a figure of today: after a restore of our database, or a pause, the
    // mail server says first how full the mailbox is now.
    let full = sqlx::query_as!(
        Full,
        r#"WITH due AS (
               SELECT m.id FROM mail.mailboxes m
               JOIN mail.mailbox_details v ON v.id = m.id
               JOIN mail.domains d ON d.id = m.domain_id
               WHERE m.id = ANY($1)
                 AND m.full_level < mail.full_level_now(m.full_level, m.used_bytes, m.quota_bytes)
                 AND m.state = 'active' AND v.access IN ('full', 'no_sending')
                 AND NOT v.domain_suspended AND d.moving_since IS NULL
                 AND m.missing_since IS NULL AND v.password_lost_at IS NULL
                 AND m.checked_at > now() - interval '26 hours'
                 AND infrastructure.time_is_sure()
               LIMIT 1 FOR NO KEY UPDATE OF m SKIP LOCKED
           )
           UPDATE mail.mailboxes m
           SET full_level = mail.full_level_now(m.full_level, m.used_bytes, m.quota_bytes),
               full_untold = true
           FROM due, mail.domains d
           WHERE m.id = due.id AND d.id = m.domain_id
           RETURNING m.id, m.customer_id AS customer, m.kind,
               m.local_part || '@' || d.name AS "address!", m.used_bytes AS "used!",
               m.quota_bytes AS quota"#,
        up
    )
    .fetch_optional(tx.conn())
    .await?;
    let Some(full) = full else {
        return Ok(false);
    };
    let shared = full.kind == MailboxKind::Shared.as_str();
    let to = if shared {
        sqlx::query_scalar!(
            r#"SELECT v.address AS "address!" FROM mail.mailbox_members s
               JOIN mail.mailbox_details v ON v.id = s.member_id
               WHERE s.mailbox_id = $1 AND v.state = 'active'
                 AND v.access IN ('full', 'no_sending')
               ORDER BY 1"#,
            full.id
        )
        .fetch_all(tx.conn())
        .await?
    } else {
        vec![full.address.clone()]
    };
    let customer = CustomerId::from_uuid(full.customer);
    let envelope = Envelope::of_customer(tx.conn(), emails.portals(), customer).await?;
    let (subject, text) = warning(&full, shared);
    for address in &to {
        let job = Job::Message(envelope.message(address, &subject, text.clone()));
        let sealer = emails.sealer();
        enqueue_for_customer(tx.conn(), sealer, customer, &job, Some(USEFUL)).await?;
    }
    tx.commit().await?;
    tracing::info!(mailbox_id = %full.id, percent = percent(full.used, full.quota) as i64,
        emails = to.len(), "a mailbox is nearly full");
    Ok(true)
}

/// Email to the administrators, about all their mailboxes from 80 % on. `lines`: the fullest.
fn overview(lines: &[Full], all: i64) -> (String, String) {
    let mut list: Vec<String> = lines
        .iter()
        .map(|full| {
            let shared = if full.kind == MailboxKind::Shared.as_str() {
                ", shared"
            } else {
                ""
            };
            let state = state(full.used, full.quota);
            format!("{}: {state} ({}{shared})", full.address, size(full.quota))
        })
        .collect();
    let more = all - i64::try_from(lines.len()).unwrap_or(all);
    if more > 0 {
        list.push(format!("and {more} more"));
    }
    let subject = match all {
        1 => "A mailbox is nearly full".to_owned(),
        all => format!("{all} mailboxes are nearly full"),
    };
    let text = format!(
        "These mailboxes are nearly full:\n\n{}\n\n\
         Once a mailbox is full, new mail cannot be delivered to it any more. It waits for some \
         time and then goes back to its senders.\n\n\
         The owners, and the members of shared mailboxes, got an email with advice on how to \
         make room. If they need all of their mail, give the mailbox more room, as far as your \
         plan allows it.\n\n\
         You get this email at most once a day, and only when another mailbox gets this full.\n\n\
         You find the mailboxes in your portal:",
        list.join("\n")
    );
    (subject, text)
}

/// One email a day to the administrators of each customer with a mailbox that has passed a
/// level since their last one.
pub async fn tell_administrators_of_full(emails: &AccountEmails) -> Result<bool, MailboxError> {
    for _ in 0..AT_ONCE {
        if !tell_one_customer(emails).await? {
            break;
        }
    }
    Ok(false)
}

async fn tell_one_customer(emails: &AccountEmails) -> Result<bool, MailboxError> {
    let mut tx = emails.db().begin_system().await?;
    let customer = sqlx::query_scalar!(
        "SELECT c.id FROM customer.customers c
         WHERE c.id IN (SELECT customer_id FROM mail.mailboxes WHERE full_untold)
           AND (c.full_told_at IS NULL OR c.full_told_at <= now() - interval '1 day')
           AND infrastructure.time_is_sure()
         LIMIT 1 FOR NO KEY UPDATE SKIP LOCKED"
    )
    .fetch_optional(tx.conn())
    .await?;
    let Some(customer) = customer else {
        return Ok(false);
    };
    sqlx::query!(
        "UPDATE mail.mailboxes SET full_untold = false WHERE customer_id = $1 AND full_untold",
        customer
    )
    .execute(tx.conn())
    .await?;
    let rows = sqlx::query!(
        r#"SELECT m.id, m.kind, v.address AS "address!", m.used_bytes AS "used!",
               m.quota_bytes AS quota, count(*) OVER () AS "all!"
           FROM mail.mailboxes m JOIN mail.mailbox_details v ON v.id = m.id
           WHERE m.customer_id = $1 AND m.state = 'active' AND m.full_level > 0
             AND m.used_bytes IS NOT NULL AND v.access IN ('full', 'no_sending')
             AND NOT v.domain_suspended
           ORDER BY m.used_bytes::numeric / m.quota_bytes DESC, 3 LIMIT $2"#,
        customer,
        i64::try_from(NAMED).unwrap_or(i64::MAX)
    )
    .fetch_all(tx.conn())
    .await?;
    // None: closed since.
    if let Some(all) = rows.first().map(|row| row.all) {
        let lines: Vec<Full> = rows
            .into_iter()
            .map(|row| Full {
                id: row.id,
                customer,
                kind: row.kind,
                address: row.address,
                used: row.used,
                quota: row.quota,
            })
            .collect();
        let (subject, text) = overview(&lines, all);
        tell_administrators_by(tx.conn(), emails, customer, &subject, &text, "/mailboxes").await?;
        sqlx::query!(
            "UPDATE customer.customers SET full_told_at = now() WHERE id = $1",
            customer
        )
        .execute(tx.conn())
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: i64 = 1024 * 1024 * 1024;

    fn full(used: i64, quota: i64) -> Full {
        Full {
            id: Uuid::nil(),
            customer: Uuid::nil(),
            kind: "person".into(),
            address: "anna@example.com".into(),
            used,
            quota,
        }
    }

    #[test]
    fn says_how_full_it_is() {
        let (subject, text) = warning(&full(GIB * 21 / 5, 5 * GIB), false);
        assert_eq!(subject, "Your mailbox is 83% full");
        assert!(text.starts_with(
            "Your mailbox anna@example.com is 83% full: 4.1 GB of 5 GB are used.\n\n"
        ));
        let (subject, text) = warning(&full(GIB, GIB), true);
        assert_eq!(subject, "The shared mailbox is full");
        assert!(text.contains("gone for all its members"), "{text}");
        assert!(!text.contains("http") && !text.contains("  "), "{text}");
        assert_eq!(size(10 * 1024 * 1024), "10 MB");
        assert_eq!(size(-1), "0 MB");
        assert_eq!(percent(i64::MAX, 0), i128::from(i64::MAX) * 100);
    }

    #[test]
    fn a_long_list_is_cut() {
        let lines: Vec<Full> = (0..3).map(|_| full(GIB * 9 / 10, GIB)).collect();
        let (subject, text) = overview(&lines, 60);
        assert_eq!(subject, "60 mailboxes are nearly full");
        assert!(
            text.contains("anna@example.com: 89% full (1 GB)\nand 57 more\n"),
            "{text}"
        );
        assert_eq!(overview(&lines[..1], 1).0, "A mailbox is nearly full");
    }
}
