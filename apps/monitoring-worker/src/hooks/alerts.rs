//! The history of alarms. The Alertmanager reports each alarm when it begins, every hour
//! while it lasts, and when it is over.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use axum::{Router, body::Bytes, http::StatusCode};
use resellermail_metrics::Job;
use resellermail_monitoring::{Report, Severity, clean_up, store_alerts};
use resellermail_rbac::Db;
use secrecy::SecretString;
use serde::Deserialize;
use serde_json::Value;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::sync::Mutex;

use super::{Proof, hook};

const MAX_BODY: usize = 1024 * 1024;
const MAX_WAITING: usize = 1000;
const EVERY: Duration = Duration::from_secs(60);
/// Names and texts, as the table takes them.
const MAX_NAME: usize = 100;
const MAX_TEXT: usize = 1000;
/// Say nothing about what the alarm is about.
const OWN_LABELS: [&str; 4] = ["alertname", "severity", "hidden_by", "causes"];

#[derive(Deserialize)]
struct Message {
    alerts: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Alert {
    status: Status,
    labels: BTreeMap<String, String>,
    #[serde(default)]
    annotations: BTreeMap<String, String>,
    starts_at: String,
    ends_at: String,
    fingerprint: String,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Status {
    Firing,
    Resolved,
}

/// Keeps what cannot be stored now: the Alertmanager does not repeat an alarm that is
/// over, so an outage of the database would be missing in the history.
#[derive(Clone)]
pub struct Inbox {
    db: Db,
    waiting: Arc<Mutex<Vec<Report>>>,
}

impl Inbox {
    pub fn new(db: Db) -> Self {
        Self {
            db,
            waiting: Arc::default(),
        }
    }

    async fn add(&self, reports: Vec<Report>) {
        let mut waiting = self.waiting.lock().await;
        for report in reports {
            let same = waiting.iter().position(|known| {
                known.fingerprint == report.fingerprint && known.started_at == report.started_at
            });
            match same {
                Some(at) if waiting[at].ended_at.is_none() => waiting[at] = report,
                Some(_) => {}
                None if waiting.len() < MAX_WAITING => waiting.push(report),
                None => tracing::error!(alarm = report.name, "too many alarms wait, one is lost"),
            }
        }
    }

    /// Stores everything that waits, or nothing.
    pub async fn store(&self) -> Result<(), sqlx::Error> {
        let mut waiting = self.waiting.lock().await;
        if !waiting.is_empty() {
            store_alerts(&self.db, &waiting).await?;
            waiting.clear();
        }
        Ok(())
    }

    async fn take(&self, body: Bytes) -> StatusCode {
        let Ok(message) = serde_json::from_slice::<Message>(&body) else {
            tracing::error!("a report of alarms that cannot be read");
            return StatusCode::BAD_REQUEST;
        };
        let sent = message.alerts.len();
        let read: Vec<Option<Report>> = message.alerts.into_iter().filter_map(read).collect();
        if read.len() < sent {
            tracing::error!(sent, read = read.len(), "alarms that cannot be read");
            if read.is_empty() {
                return StatusCode::BAD_REQUEST;
            }
        }
        self.add(read.into_iter().flatten().collect()).await;
        match self.store().await {
            Ok(()) => StatusCode::NO_CONTENT,
            Err(error) => {
                tracing::error!(%error, "cannot store alarms, they wait");
                StatusCode::SERVICE_UNAVAILABLE
            }
        }
    }

    /// Never ends.
    pub async fn keep_storing(&self) {
        let job = Job::new("alert_history", EVERY);
        let mut ticks = crate::ticks(EVERY);
        loop {
            ticks.tick().await;
            let done = async {
                self.store().await?;
                clean_up(&self.db).await
            };
            match done.await {
                Ok(()) => job.succeeded(),
                Err(error) => {
                    job.failed();
                    tracing::error!(%error, "cannot write the history of alarms");
                }
            }
        }
    }
}

/// `Some(None)`: an alarm that nobody is told, such as the sign of life.
fn read(alert: Value) -> Option<Option<Report>> {
    let mut alert: Alert = serde_json::from_value(alert).ok()?;
    let time = |text: &str| OffsetDateTime::parse(text, &Rfc3339).ok();
    let name = alert.labels.get("alertname")?;
    let Some(severity) = alert
        .labels
        .get("severity")
        .and_then(|s| Severity::parse(s))
    else {
        return Some(None);
    };
    let text = |name| {
        short(
            alert.annotations.get(name).map_or("", String::as_str),
            MAX_TEXT,
        )
    };
    let report = Report {
        fingerprint: short(&alert.fingerprint, MAX_NAME),
        name: short(name, MAX_NAME),
        severity,
        summary: text("summary"),
        action: text("action"),
        started_at: time(&alert.starts_at)?,
        ended_at: match alert.status {
            Status::Firing => None,
            Status::Resolved => Some(time(&alert.ends_at)?),
        },
        labels: BTreeMap::new(),
    };
    if report.fingerprint.is_empty() || report.name.is_empty() {
        return None;
    }
    alert
        .labels
        .retain(|label, _| !OWN_LABELS.contains(&label.as_str()));
    let labels = alert.labels.iter();
    Some(Some(Report {
        labels: labels
            .map(|(label, value)| (short(label, MAX_NAME), short(value, MAX_NAME)))
            .collect(),
        ..report
    }))
}

/// PostgreSQL takes no zero bytes.
fn short(text: &str, max: usize) -> String {
    text.chars().filter(|c| *c != '\0').take(max).collect()
}

pub fn router(inbox: Inbox, secret: SecretString) -> Router {
    hook(
        "/hooks/alerts",
        Proof::Bearer(secret),
        MAX_BODY,
        move |body| {
            let inbox = inbox.clone();
            async move { inbox.take(body).await }
        },
    )
}
