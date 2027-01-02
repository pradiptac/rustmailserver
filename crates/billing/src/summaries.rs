//! One email for many subscriptions. A reseller with a thousand customers is
//! told once a day what is renewed soon, not a thousand times.
//!
//! What happens to a subscription is noted in the transaction in which it
//! happens. Later one transaction turns all notes of a reseller about the same
//! thing into one email and marks them. So nothing is lost or sent twice,
//! wherever a worker stops.

use resellermail_rbac::Db;
use sqlx::{PgConnection, types::Json};
use uuid::Uuid;

use crate::{
    BillingError,
    charge::Buyer,
    emails::{Emails, Notice, date},
};

/// Notes of one kind leave together once nothing new has come for so long, or
/// when the first of them has waited for the longest time. In minutes.
const CALM: i32 = 10;
const LONGEST: i32 = 60;
/// The same for what cannot wait.
const URGENT_CALM: i32 = 2;
const URGENT_LONGEST: i32 = 10;
/// Later on the same day there can be another email about these. Everything else
/// waits for the next day, because one a day is enough.
const URGENT: [&str; 3] = ["ending_tomorrow", "last_day", "blocked"];
/// Notes that were sent are erased after this time.
const KEEP_DAYS: i32 = 30;

const fn kind(notice: &Notice) -> &'static str {
    match notice {
        Notice::Ending { tomorrow: true, .. } => "ending_tomorrow",
        Notice::Ending { .. } => "ending",
        Notice::Failed { .. } => "failed",
        Notice::LastDay { .. } => "last_day",
        Notice::Blocked { .. } => "blocked",
        Notice::Renewed { .. } => "renewed",
        Notice::ChangeNotPossible => "change",
    }
}

/// `customer` is the name of the customer that the subscription is for.
pub(crate) async fn note(
    conn: &mut PgConnection,
    reseller: Uuid,
    subscription: Uuid,
    customer: &str,
    notice: &Notice,
) -> Result<(), BillingError> {
    sqlx::query!(
        "INSERT INTO billing.summary_entries (id, reseller_id, kind, subscription_id,
             customer_name, notice)
         VALUES ($1, $2, $3, $4, $5, $6)",
        Uuid::now_v7(),
        reseller,
        kind(notice),
        subscription,
        customer,
        Json(notice) as _
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Another portal bills now, so what still waits would be wrong: nothing is renewed or blocked.
pub(crate) async fn forget_waiting(db: &Db) -> Result<bool, BillingError> {
    let mut tx = db.begin_system().await?;
    let gone = sqlx::query!("DELETE FROM billing.summary_entries WHERE sent_at IS NULL")
        .execute(tx.conn())
        .await?
        .rows_affected();
    // Nobody tries these again, so the alarm about them would never end.
    sqlx::query!("UPDATE billing.subscriptions SET failures = 0 WHERE failures > 0")
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    if gone > 0 {
        tracing::info!(count = gone, "not told, because another portal bills now");
    }
    Ok(false)
}

struct Entry {
    id: Uuid,
    customer: String,
    notice: Json<Notice>,
    /// A warning about something that was paid or has ended meanwhile is wrong.
    still_true: bool,
}

/// Sends one summary. `false` if none is due.
pub(crate) async fn send(db: &Db, emails: &Emails) -> Result<bool, BillingError> {
    let mut tx = db.begin_system().await?;
    let conn = tx.conn();
    // One worker at a time, or two of them would send a half each.
    let first = sqlx::query_scalar!(
        r#"SELECT pg_try_advisory_xact_lock(hashtextextended('billing.summaries', 0)) AS "first!""#
    )
    .fetch_one(&mut *conn)
    .await?;
    if !first {
        return Ok(false);
    }
    let due = sqlx::query!(
        r#"SELECT e.reseller_id, e.kind FROM billing.summary_entries e
           WHERE e.sent_at IS NULL
           GROUP BY e.reseller_id, e.kind
           HAVING CASE WHEN e.kind = ANY($1)
                  THEN max(e.created_at) <= now() - make_interval(mins => $2)
                      OR min(e.created_at) <= now() - make_interval(mins => $3)
                  ELSE (max(e.created_at) <= now() - make_interval(mins => $4)
                        OR min(e.created_at) <= now() - make_interval(mins => $5))
                      AND NOT EXISTS (
                          SELECT 1 FROM billing.summary_entries s
                          WHERE s.reseller_id = e.reseller_id AND s.kind = e.kind
                            AND s.sent_at >= billing.today()::timestamp AT TIME ZONE 'Asia/Kolkata')
                  END
           ORDER BY min(e.created_at) LIMIT 1"#,
        &URGENT as _,
        URGENT_CALM,
        URGENT_LONGEST,
        CALM,
        LONGEST
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(due) = due else { return Ok(false) };
    let entries = sqlx::query_as!(
        Entry,
        r#"SELECT e.id, e.customer_name AS customer, e.notice AS "notice: Json<Notice>",
                  CASE WHEN e.kind IN ('failed', 'last_day') THEN s.status = 'grace'
                       WHEN e.kind IN ('ending', 'ending_tomorrow') THEN s.status <> 'ended'
                       ELSE true END AS "still_true!"
           FROM billing.summary_entries e JOIN billing.subscriptions s ON s.id = e.subscription_id
           WHERE e.reseller_id = $1 AND e.kind = $2 AND e.sent_at IS NULL
           ORDER BY e.customer_name, e.id"#,
        due.reseller_id,
        due.kind
    )
    .fetch_all(&mut *conn)
    .await?;
    let (entries, outdated): (Vec<_>, Vec<_>) =
        entries.into_iter().partition(|entry| entry.still_true);
    let outdated: Vec<Uuid> = outdated.iter().map(|entry| entry.id).collect();
    if !outdated.is_empty() {
        tracing::info!(reseller_id = %due.reseller_id, kind = due.kind, count = outdated.len(),
            "not told, because it is no longer true");
    }
    sqlx::query!(
        "DELETE FROM billing.summary_entries
         WHERE id = ANY($1) OR (reseller_id = $2 AND sent_at < now() - make_interval(days => $3)
                                AND (SELECT infrastructure.time_is_sure()))",
        &outdated,
        due.reseller_id,
        KEEP_DAYS
    )
    .execute(&mut *conn)
    .await?;
    let receiver = Buyer::Reseller(due.reseller_id);
    match entries.as_slice() {
        [] => {}
        [only] => {
            emails
                .tell(conn, receiver, &only.customer, &only.notice)
                .await?;
        }
        many => {
            let (subject, text) = summary(many);
            emails.tell_all(conn, receiver, &subject, &text).await?;
        }
    }
    let sent: Vec<Uuid> = entries.iter().map(|entry| entry.id).collect();
    sqlx::query!(
        "UPDATE billing.summary_entries SET sent_at = now() WHERE id = ANY($1)",
        &sent
    )
    .execute(conn)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// What several notes have in common, and what differs.
fn line(notice: &Notice) -> (String, Option<String>) {
    match notice {
        Notice::Ending {
            on,
            cancelled: true,
            ..
        } => (
            "Cancelled. They end on this day, and from then on the mailboxes are blocked. Incoming \
             mail is still stored."
                .to_owned(),
            Some(date(*on)),
        ),
        Notice::Ending { on, .. } => (
            "Renewed on this day. Please make sure that the balance of your wallet covers them."
                .to_owned(),
            Some(date(*on)),
        ),
        Notice::Failed {
            problem,
            blocked_on,
        } => (
            format!(
                "{} Everything keeps working for now. What is still unpaid on this day is blocked.",
                problem.text()
            ),
            Some(date(*blocked_on)),
        ),
        Notice::LastDay { problem } => (
            format!(
                "{} This is the last day: after it nobody can use the mailboxes. Incoming mail is \
                 still stored.",
                problem.text()
            ),
            None,
        ),
        Notice::Blocked { problem } => (
            format!(
                "{} Incoming mail is still stored and nothing is deleted. The mailboxes open again \
                 once the subscription is paid.",
                problem.text()
            ),
            None,
        ),
        Notice::Renewed { until } => (
            "Paid again until this day.".to_owned(),
            Some(date(*until)),
        ),
        Notice::ChangeNotPossible => (
            "More is in use than the new plan allows, or it is no longer for sale. They are \
             renewed with the present plan."
                .to_owned(),
            None,
        ),
    }
}

/// All entries are of the same kind.
fn summary(entries: &[Entry]) -> (String, String) {
    let count = entries.len();
    let subject = match entries.first().map(|entry| kind(&entry.notice)) {
        Some("ending") => format!("{count} mail subscriptions are renewed or end soon"),
        Some("ending_tomorrow") => {
            format!("{count} mail subscriptions are renewed or end tomorrow")
        }
        Some("failed") => format!("{count} mail subscriptions could not be renewed"),
        Some("last_day") => format!("The mailboxes of {count} customers are blocked tomorrow"),
        Some("blocked") => format!("The mailboxes of {count} customers were blocked"),
        Some("renewed") => format!("{count} mail subscriptions were renewed"),
        _ => format!("{count} changes of plan were not possible"),
    };
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for entry in entries {
        let (text, day) = line(&entry.notice);
        let name = match day {
            Some(day) => format!("- {}: {day}", entry.customer),
            None => format!("- {}", entry.customer),
        };
        match groups.iter_mut().find(|group| group.0 == text) {
            Some(group) => group.1.push(name),
            None => groups.push((text, vec![name])),
        }
    }
    let text: Vec<String> = groups
        .into_iter()
        .map(|(text, names)| format!("{text}\n\n{}", names.join("\n")))
        .collect();
    (
        subject.clone(),
        format!("{subject}.\n\n{}", text.join("\n\n")),
    )
}
