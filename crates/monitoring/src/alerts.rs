use std::collections::BTreeMap;

use resellermail_core::{Page, PageRequest};
use resellermail_rbac::{Db, ScopedTx};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::MonitoringError;

/// The Alertmanager repeats each alarm every five minutes (scripts/render-monitoring.py). One
/// that is not heard of for so long is over, although nobody said so.
const SILENT_HOURS: i32 = 3;
const KEEP_DAYS: i32 = 365;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = AlertSeverity)]
pub enum Severity {
    /// Somebody is called.
    Urgent,
    /// Somebody gets an email.
    Important,
}

impl Severity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Urgent => "urgent",
            Self::Important => "important",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "urgent" => Some(Self::Urgent),
            "important" => Some(Self::Important),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum AlertState {
    Open,
    Over,
}

/// What the Alertmanager says about one alarm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub fingerprint: String,
    pub name: String,
    pub severity: Severity,
    pub summary: String,
    pub action: String,
    pub labels: BTreeMap<String, String>,
    pub started_at: OffsetDateTime,
    /// `None`: it is on.
    pub ended_at: Option<OffsetDateTime>,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct ServiceAlert {
    pub id: Uuid,
    /// For example `MailServerDown`.
    pub name: String,
    pub severity: Severity,
    /// What is wrong, in one sentence.
    pub summary: String,
    /// What to do first.
    pub action: String,
    /// What it is about, for example `{"node": "node01"}`.
    pub labels: BTreeMap<String, String>,
    #[serde(with = "time::serde::rfc3339")]
    pub started_at: OffsetDateTime,
    /// Absent while it is open.
    #[serde(with = "time::serde::rfc3339::option")]
    pub resolved_at: Option<OffsetDateTime>,
    /// Nobody reported the end. `resolved_at` is then the last time that it was on.
    pub end_unknown: bool,
}

#[derive(Clone, Debug, Default)]
pub struct AlertFilter {
    pub state: Option<AlertState>,
    pub severity: Option<Severity>,
    pub name: Option<String>,
}

/// Can be repeated, and comes late or out of order after an outage.
pub async fn store(db: &Db, reports: &[Report]) -> Result<(), sqlx::Error> {
    let mut tx = db.begin_system().await?;
    for report in reports {
        match report.ended_at {
            Some(ended) => end(tx.conn(), report, ended).await?,
            None => begin(tx.conn(), report).await?,
        }
    }
    tx.commit().await
}

async fn begin(conn: &mut sqlx::PgConnection, report: &Report) -> Result<(), sqlx::Error> {
    // After a restart of both, Prometheus and the Alertmanager name a later start of an
    // alarm that was on all the time.
    let known = sqlx::query!(
        "UPDATE monitoring.service_alerts SET seen_at = now(), summary = $2, action = $3
         WHERE fingerprint = $1 AND resolved_at IS NULL",
        report.fingerprint,
        report.summary,
        report.action
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if known == 0 {
        insert(conn, report, None).await?;
    }
    Ok(())
}

async fn end(
    conn: &mut sqlx::PgConnection,
    report: &Report,
    ended: OffsetDateTime,
) -> Result<(), sqlx::Error> {
    // An old report must not end what began after it.
    let known = sqlx::query!(
        "UPDATE monitoring.service_alerts
         SET resolved_at = greatest($3, started_at), seen_at = now(), end_unknown = false
         WHERE fingerprint = $1 AND started_at <= $3
           AND (resolved_at IS NULL OR (end_unknown AND started_at = $2))",
        report.fingerprint,
        report.started_at,
        ended
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if known == 0 {
        insert(conn, report, Some(ended)).await?;
    }
    Ok(())
}

/// One that is known with this start only opens again if its end was a guess.
async fn insert(
    conn: &mut sqlx::PgConnection,
    report: &Report,
    ended: Option<OffsetDateTime>,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO monitoring.service_alerts AS known
             (id, fingerprint, name, severity, summary, action, labels, started_at, resolved_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8,
                 CASE WHEN $9::timestamptz IS NOT NULL
                      THEN greatest($9::timestamptz, $8::timestamptz) END)
         ON CONFLICT (fingerprint, started_at) DO UPDATE
         SET resolved_at = NULL, end_unknown = false, seen_at = now()
         WHERE known.end_unknown AND excluded.resolved_at IS NULL",
        Uuid::now_v7(),
        report.fingerprint,
        report.name,
        report.severity.as_str(),
        report.summary,
        report.action,
        Json(&report.labels) as _,
        report.started_at,
        ended
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Ends alarms that nobody reports any more, and forgets old ones.
pub async fn clean_up(db: &Db) -> Result<(), sqlx::Error> {
    let mut tx = db.begin_system().await?;
    sqlx::query!(
        "UPDATE monitoring.service_alerts
         SET resolved_at = greatest(seen_at, started_at), end_unknown = true
         WHERE resolved_at IS NULL AND seen_at < now() - make_interval(hours => $1)",
        SILENT_HOURS
    )
    .execute(tx.conn())
    .await?;
    sqlx::query!(
        "DELETE FROM monitoring.service_alerts
         WHERE resolved_at IS NOT NULL AND seen_at < now() - make_interval(days => $1)
           AND (SELECT infrastructure.time_is_sure())",
        KEEP_DAYS
    )
    .execute(tx.conn())
    .await?;
    tx.commit().await
}

struct Row {
    id: Uuid,
    name: String,
    severity: String,
    summary: String,
    action: String,
    labels: Json<BTreeMap<String, String>>,
    started_at: OffsetDateTime,
    resolved_at: Option<OffsetDateTime>,
    end_unknown: bool,
}

/// Open ones first, then the newest.
pub(crate) async fn list(
    tx: &mut ScopedTx,
    filter: &AlertFilter,
    page: PageRequest,
) -> Result<Page<ServiceAlert>, MonitoringError> {
    let scope = tx.scope().filter();
    let rows = sqlx::query_as!(
        Row,
        r#"SELECT a.id, a.name, a.severity, a.summary, a.action,
                  a.labels AS "labels: Json<BTreeMap<String, String>>",
                  a.started_at, a.resolved_at, a.end_unknown
           FROM monitoring.service_alerts a
           LEFT JOIN monitoring.service_alerts last ON last.id = $5
           WHERE $1
             AND ($2::boolean IS NULL OR (a.resolved_at IS NULL) = $2)
             AND ($3::text IS NULL OR a.severity = $3)
             AND ($4::text IS NULL OR a.name = $4)
             AND ($5::uuid IS NULL
                  OR (a.resolved_at IS NULL, a.id) < (last.resolved_at IS NULL, last.id))
           ORDER BY a.resolved_at IS NULL DESC, a.id DESC LIMIT $6"#,
        scope.all,
        filter.state.map(|state| state == AlertState::Open),
        filter.severity.map(Severity::as_str),
        filter.name,
        page.before,
        page.limit + 1
    )
    .fetch_all(tx.conn())
    .await?;
    let alerts = rows
        .into_iter()
        .map(|row| {
            Ok(ServiceAlert {
                id: row.id,
                name: row.name,
                severity: Severity::parse(&row.severity)
                    .ok_or(MonitoringError::Data("severity of an alarm"))?,
                summary: row.summary,
                action: row.action,
                labels: row.labels.0,
                started_at: row.started_at,
                resolved_at: row.resolved_at,
                end_unknown: row.end_unknown,
            })
        })
        .collect::<Result<Vec<_>, MonitoringError>>()?;
    Ok(Page::from_rows(alerts, page.limit, |alert| alert.id))
}
