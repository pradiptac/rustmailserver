//! Takes in what others report about mail from our domains. Anybody can invent such a
//! report, so it is a hint for people and never blocks anything.

use std::net::IpAddr;

use ipnetwork::IpNetwork;
use resellermail_mail_engine::{
    DmarcSource, ExternalReport, MailError, MailReports, ReportAbout, ReportId,
};
use resellermail_metrics::Counters;
use resellermail_rbac::{Db, SystemTx};
use serde_json::json;
use std::sync::LazyLock;
use time::{Date, Duration, OffsetDateTime};
use uuid::Uuid;

use crate::block::{Entry, note};

/// More complaints than this about one mailbox are counted, but not listed.
const LISTED_COMPLAINTS: i64 = 50;
/// More is no figure of a real report. Its sender decides about the number.
const MOST_MESSAGES: u64 = 1_000_000_000;
/// The mail server deletes reports after 30 days by itself.
const REMEMBER: Duration = Duration::days(40);

static REPORTS: LazyLock<Counters> = LazyLock::new(|| {
    Counters::new(
        "resellermail_abuse_reports_total",
        "Reports of others: taken in, or not about a domain or a server of ours",
        &["result"],
    )
});

#[derive(Debug, thiserror::Error)]
pub enum ReportsError {
    #[error(transparent)]
    Mail(#[from] MailError),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
}

/// Stores the waiting reports of a server and deletes them there. True if there may be
/// more.
pub async fn read_reports(
    db: &Db,
    node: &str,
    reports: &dyn MailReports,
) -> Result<bool, ReportsError> {
    let waiting = reports.waiting().await?;
    for report in &waiting {
        let mut tx = db.begin_system().await?;
        // It is still there if we stopped before it was deleted.
        if is_new(&mut tx, node, &report.id).await? {
            let ours = take(&mut tx, report).await?;
            REPORTS.add(&[if ours { "taken" } else { "not_ours" }]);
        }
        tx.commit().await?;
        reports.delete(&report.id).await?;
    }
    Ok(!waiting.is_empty())
}

async fn is_new(tx: &mut SystemTx, node: &str, id: &ReportId) -> Result<bool, sqlx::Error> {
    let id = match id {
        ReportId::Complaint(id) => format!("complaint/{id}"),
        ReportId::Dmarc(id) => format!("dmarc/{id}"),
    };
    let added = sqlx::query!(
        "INSERT INTO abuse.seen (mail_node_id, id, forget_at)
         SELECT id, $2, $3 FROM infrastructure.mail_nodes WHERE name = $1
         ON CONFLICT DO NOTHING",
        node,
        id,
        OffsetDateTime::now_utc() + REMEMBER
    )
    .execute(tx.conn())
    .await?;
    Ok(added.rows_affected() > 0)
}

async fn take(tx: &mut SystemTx, report: &ExternalReport) -> Result<bool, sqlx::Error> {
    match &report.about {
        ReportAbout::Complaint {
            sender,
            domains,
            source,
        } => complaint(tx, sender.as_deref(), domains, *source).await,
        ReportAbout::Dmarc {
            domain,
            day,
            sources,
        } => dmarc(tx, domain, *day, sources).await,
        ReportAbout::Other => Ok(false),
    }
}

/// Public addresses of all our mail servers.
async fn our_addresses(tx: &mut SystemTx) -> Result<Vec<IpAddr>, sqlx::Error> {
    let found = sqlx::query_scalar!(
        r#"SELECT a.address AS "address!: IpNetwork"
           FROM infrastructure.mail_nodes n CROSS JOIN LATERAL (VALUES (n.ipv4), (n.ipv6)) AS a (address)
           WHERE a.address IS NOT NULL"#
    )
    .fetch_all(tx.conn())
    .await?;
    Ok(found
        .into_iter()
        .map(|address| address.ip().to_canonical())
        .collect())
}

async fn complaint(
    tx: &mut SystemTx,
    sender: Option<&str>,
    domains: &[String],
    source: Option<IpAddr>,
) -> Result<bool, sqlx::Error> {
    // Somebody else has used a name of ours.
    let ours = our_addresses(tx).await?;
    if source.is_some_and(|source| !ours.is_empty() && !ours.contains(&source.to_canonical())) {
        return Ok(false);
    }
    let sender = sender.and_then(crate::events::split);
    let (local, domain) = sender.unzip();
    let mut names: Vec<String> = domains.iter().map(|name| name.to_lowercase()).collect();
    names.extend(domain.clone());
    let found = sqlx::query!(
        r#"SELECT d.customer_id, m.id AS "mailbox_id?" FROM mail.domains d
           LEFT JOIN mail.addresses a ON a.domain_id = d.id AND a.local_part = $1 AND d.name = $2
           LEFT JOIN mail.mailboxes m ON m.id = a.mailbox_id
           WHERE d.name = ANY($3) AND d.status = 'active'
           ORDER BY m.id NULLS LAST, d.name LIMIT 1"#,
        local,
        domain,
        &names
    )
    .fetch_optional(tx.conn())
    .await?;
    let Some(found) = found else {
        return Ok(false);
    };
    count_complaint(tx, found.customer_id, found.mailbox_id).await?;
    Ok(true)
}

async fn count_complaint(
    tx: &mut SystemTx,
    customer: Uuid,
    mailbox: Option<Uuid>,
) -> Result<(), sqlx::Error> {
    // Two servers can have a complaint about the same mailbox.
    sqlx::query!(
        "SELECT 1 AS one FROM customer.customers WHERE id = $1 FOR UPDATE",
        customer
    )
    .fetch_one(tx.conn())
    .await?;
    let open = sqlx::query!(
        r#"UPDATE abuse.cases SET updated_at = now(),
               signs = jsonb_build_object('complaints', (signs->>'complaints')::bigint + 1),
               severity = CASE WHEN (signs->>'complaints')::bigint >= 2 THEN 'medium' ELSE severity END
           WHERE customer_id = $1 AND mailbox_id IS NOT DISTINCT FROM $2 AND kind = 'complaint'
             AND state <> 'closed'
           RETURNING id, (signs->>'complaints')::bigint AS "complaints!""#,
        customer,
        mailbox
    )
    .fetch_optional(tx.conn())
    .await?;
    let (case, complaints) = match open {
        Some(open) => (open.id, open.complaints),
        None => {
            let id = Uuid::now_v7();
            sqlx::query!(
                "INSERT INTO abuse.cases (id, customer_id, mailbox_id, kind, severity, state, signs)
                 VALUES ($1, $2, $3, 'complaint', 'low', 'open', '{\"complaints\": 1}')",
                id,
                customer,
                mailbox
            )
            .execute(tx.conn())
            .await?;
            (id, 1)
        }
    };
    if complaints > LISTED_COMPLAINTS {
        return Ok(());
    }
    let signs = json!({ "complaints": complaints });
    let entry = Entry {
        case,
        customer,
        kind: "complaint",
        actor: None,
        text: None,
        signs: Some(&signs),
    };
    note(tx.conn(), entry).await
}

async fn dmarc(
    tx: &mut SystemTx,
    domain: &str,
    day: Date,
    sources: &[DmarcSource],
) -> Result<bool, sqlx::Error> {
    let today = OffsetDateTime::now_utc().date();
    if day > today || day < today - Duration::days(60) {
        return Ok(false);
    }
    let addresses = our_addresses(tx).await?;
    let [mut ours, mut ours_failed, mut others, mut others_failed] = [0_i64; 4];
    for source in sources {
        let messages = i64::try_from(source.messages.min(MOST_MESSAGES)).unwrap_or_default();
        let is_ours = source
            .address
            .is_some_and(|address| addresses.contains(&address.to_canonical()));
        let (all, failed) = if is_ours {
            (&mut ours, &mut ours_failed)
        } else {
            (&mut others, &mut others_failed)
        };
        *all = all.saturating_add(messages);
        if !source.passed {
            *failed = failed.saturating_add(messages);
        }
    }
    let stored = sqlx::query!(
        "INSERT INTO abuse.dmarc_days AS t
             (domain_id, customer_id, day, ours, ours_failed, others, others_failed)
         SELECT id, customer_id, $2, $3, $4, $5, $6 FROM mail.domains
         WHERE name = $1 AND status = 'active'
         ON CONFLICT (domain_id, day) DO UPDATE SET
             ours = t.ours + excluded.ours,
             ours_failed = t.ours_failed + excluded.ours_failed,
             others = t.others + excluded.others,
             others_failed = t.others_failed + excluded.others_failed",
        domain.to_lowercase(),
        day,
        ours,
        ours_failed,
        others,
        others_failed
    )
    .execute(tx.conn())
    .await?;
    Ok(stored.rows_affected() > 0)
}
