use std::{collections::BTreeMap, time::Duration};

use reqwest::{Client, redirect};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use tokio::task::JoinSet;
use url::Url;

use crate::MonitoringError;

const TIMEOUT: Duration = Duration::from_secs(5);
/// A line has about a hundred values.
const MAX_ANSWER: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[schema(as = FigureRange)]
pub enum Range {
    #[serde(rename = "24h")]
    Day,
    #[serde(rename = "7d")]
    Week,
    #[serde(rename = "30d")]
    Month,
}

impl Range {
    const fn seconds(self) -> i64 {
        match self {
            Self::Day => 86_400,
            Self::Week => 7 * 86_400,
            Self::Month => 30 * 86_400,
        }
    }

    /// Between 84 and 96 values, enough for a small chart.
    const fn step(self) -> i64 {
        match self {
            Self::Day => 900,
            Self::Week => 7200,
            Self::Month => 28_800,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = FigureUnit)]
pub enum Unit {
    Messages,
    MessagesPerHour,
    AttemptsPerHour,
    /// 0 to 100.
    Percent,
    RequestsPerMinute,
}

struct Definition {
    name: &'static str,
    unit: Unit,
    /// The label that tells the lines apart.
    label: &'static str,
    /// `$window` is replaced.
    query: &'static str,
}

const fn of(
    name: &'static str,
    unit: Unit,
    label: &'static str,
    query: &'static str,
) -> Definition {
    Definition {
        name,
        unit,
        label,
        query,
    }
}

/// All that the portal can show. The names of metrics are checked against a running
/// Prometheus by `scripts/test-monitoring.py`.
const FIGURES: [Definition; 10] = [
    of(
        "mail_queue",
        Unit::Messages,
        "node",
        "max by (node) (resellermail_mail_queue_length)",
    ),
    of(
        "mail_delivered",
        Unit::MessagesPerHour,
        "node",
        "3600 * sum by (node) (rate(stalwart_delivery_delivered_total[$window]))",
    ),
    of(
        "mail_refused",
        Unit::MessagesPerHour,
        "node",
        "3600 * sum by (node) (rate(\
         {__name__=~\"stalwart_delivery_(mail_from|rcpt_to|message)_rejected_total\"}[$window]))",
    ),
    of(
        "mail_sign_ins_failed",
        Unit::AttemptsPerHour,
        "node",
        "3600 * sum by (node) (rate(stalwart_auth_failed_total[$window]))",
    ),
    of(
        "cpu",
        Unit::Percent,
        "host",
        "100 * (1 - avg by (host) (rate(node_cpu_seconds_total{mode=\"idle\"}[$window])))",
    ),
    of(
        "memory",
        Unit::Percent,
        "host",
        "100 * (1 - max by (host) (node_memory_MemAvailable_bytes / node_memory_MemTotal_bytes))",
    ),
    of(
        "disk",
        Unit::Percent,
        "host",
        "100 * max by (host) (1 - node_filesystem_avail_bytes / node_filesystem_size_bytes)",
    ),
    of(
        "database_connections",
        Unit::Percent,
        "database",
        "100 * sum by (database) (pg_stat_activity_count) \
         / max by (database) (pg_settings_max_connections)",
    ),
    of(
        "api_requests",
        Unit::RequestsPerMinute,
        "",
        "60 * sum(rate(resellermail_http_request_duration_seconds_count{route!~\"/health.*\"}[$window]))",
    ),
    of(
        "api_errors",
        Unit::RequestsPerMinute,
        "",
        "60 * sum(rate(resellermail_http_request_duration_seconds_count{status=\"5xx\"}[$window]))",
    ),
];

/// Values for small charts, each with the same times.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Figures {
    /// `false`: there is no Prometheus, or it does not answer. `figures` is then empty.
    pub available: bool,
    pub range: Range,
    /// Time of the first value of every line.
    #[serde(with = "time::serde::rfc3339")]
    pub from: OffsetDateTime,
    /// Between two values.
    pub step_seconds: i64,
    /// Always the same ones in the same order.
    pub figures: Vec<Figure>,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Figure {
    /// For example `mail_queue`.
    pub name: &'static str,
    pub unit: Unit,
    /// Absent: this one could not be read. Empty: nothing was measured.
    pub lines: Option<Vec<Line>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, utoipa::ToSchema)]
#[schema(as = FigureLine)]
pub struct Line {
    /// The mail server, host or database. Absent if there is only one line.
    pub name: Option<String>,
    /// `null` where nothing was measured.
    pub values: Vec<Option<f64>>,
}

impl Figures {
    fn new(range: Range, figures: Vec<Figure>) -> Self {
        let (from, _) = times(range, OffsetDateTime::now_utc());
        Self {
            available: !figures.is_empty(),
            range,
            from,
            step_seconds: range.step(),
            figures,
        }
    }

    pub(crate) fn unavailable(range: Range) -> Self {
        Self::new(range, Vec::new())
    }
}

/// The first and the last value. At full steps, so that a chart does not wobble when it
/// is loaded again.
fn times(range: Range, now: OffsetDateTime) -> (OffsetDateTime, OffsetDateTime) {
    let step = range.step();
    let last = now.unix_timestamp() / step * step;
    let time = |seconds| OffsetDateTime::from_unix_timestamp(seconds).unwrap_or(now);
    (time(last - range.seconds() + step), time(last))
}

#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error("no answer: {0}")]
    Unreachable(&'static str),
    #[error("status {0}")]
    Refused(u16),
    #[error("not the documented answer")]
    Unclear,
}

impl From<reqwest::Error> for Failure {
    fn from(error: reqwest::Error) -> Self {
        Self::Unreachable(if error.is_timeout() {
            "timed out"
        } else {
            "connection failed"
        })
    }
}

#[derive(Deserialize)]
struct Answer {
    data: Data,
}

#[derive(Deserialize)]
struct Data {
    result: Vec<Series>,
}

#[derive(Deserialize)]
struct Series {
    metric: BTreeMap<String, String>,
    /// Time and value; the value is text because of `NaN`.
    values: Vec<(serde_json::Number, String)>,
}

#[derive(Clone)]
pub struct Prometheus {
    http: Client,
    url: Url,
}

impl Prometheus {
    /// `url` such as `http://prometheus:9090`, always in our own network.
    pub fn new(url: &str) -> Result<Self, MonitoringError> {
        let mut url = Url::parse(url).map_err(|_| MonitoringError::Address)?;
        url.path_segments_mut()
            .map_err(|()| MonitoringError::Address)?
            .pop_if_empty()
            .extend(["api", "v1", "query_range"]);
        let http = Client::builder()
            .timeout(TIMEOUT)
            .redirect(redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(|_| MonitoringError::Address)?;
        Ok(Self { http, url })
    }

    pub(crate) async fn figures(&self, range: Range) -> Figures {
        let now = OffsetDateTime::now_utc();
        let mut tasks = JoinSet::new();
        for (index, definition) in FIGURES.iter().enumerate() {
            let prometheus = self.clone();
            tasks.spawn(async move { (index, prometheus.lines(definition, range, now).await) });
        }
        let mut read: BTreeMap<usize, Vec<Line>> = BTreeMap::new();
        while let Some(done) = tasks.join_next().await {
            match done {
                Ok((index, Ok(lines))) => {
                    read.insert(index, lines);
                }
                Ok((index, Err(error))) => {
                    tracing::warn!(figure = FIGURES[index].name, %error, "cannot read a figure");
                }
                Err(error) => tracing::error!(%error, "reading a figure stopped"),
            }
        }
        if read.is_empty() {
            return Figures::unavailable(range);
        }
        let figures = FIGURES
            .iter()
            .enumerate()
            .map(|(index, definition)| Figure {
                name: definition.name,
                unit: definition.unit,
                lines: read.remove(&index),
            });
        Figures {
            from: times(range, now).0,
            ..Figures::new(range, figures.collect())
        }
    }

    async fn lines(
        &self,
        figure: &Definition,
        range: Range,
        now: OffsetDateTime,
    ) -> Result<Vec<Line>, Failure> {
        let (from, to) = times(range, now);
        let step = range.step();
        let query = figure.query.replace("$window", &format!("{step}s"));
        let mut url = self.url.clone();
        url.query_pairs_mut()
            .append_pair("query", &query)
            .append_pair("start", &from.unix_timestamp().to_string())
            .append_pair("end", &to.unix_timestamp().to_string())
            .append_pair("step", &step.to_string());
        let mut response = self.http.get(url).send().await?;
        if !response.status().is_success() {
            return Err(Failure::Refused(response.status().as_u16()));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if body.len() + chunk.len() > MAX_ANSWER {
                return Err(Failure::Unclear);
            }
            body.extend_from_slice(&chunk);
        }
        let answer: Answer = serde_json::from_slice(&body).map_err(|_| Failure::Unclear)?;
        let mut lines: Vec<Line> = answer
            .data
            .result
            .into_iter()
            .map(|series| line(series, figure.label, from, to, step))
            .collect();
        lines.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(lines)
    }
}

/// Prometheus leaves out times without a value.
fn line(series: Series, label: &str, from: OffsetDateTime, to: OffsetDateTime, step: i64) -> Line {
    let mut measured: BTreeMap<i64, f64> = BTreeMap::new();
    for (at, value) in series.values {
        // We ask for whole seconds.
        let value = value.parse().ok().filter(|value: &f64| value.is_finite());
        if let (Some(at), Some(value)) = (at.as_i64(), value) {
            measured.insert(at, value);
        }
    }
    let mut values = Vec::new();
    let mut at = from.unix_timestamp();
    while at <= to.unix_timestamp() {
        values.push(measured.get(&at).copied());
        at += step;
    }
    let mut metric = series.metric;
    Line {
        name: metric.remove(label),
        values,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;

    #[test]
    fn times_are_at_full_steps() {
        let now = OffsetDateTime::from_unix_timestamp(1_800_000_123).unwrap();
        for range in [Range::Day, Range::Week, Range::Month] {
            let (from, to) = times(range, now);
            let (from, to) = (from.unix_timestamp(), to.unix_timestamp());
            assert_eq!((from % range.step(), to % range.step()), (0, 0));
            assert!(to <= 1_800_000_123 && to > 1_800_000_123 - range.step());
            let values = (to - from) / range.step() + 1;
            assert!((84..=96).contains(&values), "{values}");
        }
    }

    #[test]
    fn gaps_stay_gaps() {
        let time = |seconds| OffsetDateTime::from_unix_timestamp(seconds).unwrap();
        let series = json!({"metric": {"node": "node01", "other": "x"},
            "values": [[100, "1.5"], [120, "NaN"], [130, "2"]]});
        let read = |label| {
            let series = serde_json::from_value(series.clone()).unwrap();
            line(series, label, time(100), time(130), 10)
        };
        assert_eq!(read("node").values, [Some(1.5), None, None, Some(2.0)]);
        assert_eq!(read("node").name.as_deref(), Some("node01"));
        assert_eq!(read("").name, None);
    }

    /// Answers every request with this, and counts them.
    async fn server(status: &'static str, body: String) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let answer = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                tokio::spawn(async move {
                    let _ = stream.read(&mut [0; 4096]).await;
                    let _ = stream.write_all(answer.as_bytes()).await;
                });
            }
        });
        format!("http://{address}/")
    }

    #[tokio::test]
    async fn without_an_answer_nothing_is_available() {
        for (status, body) in [("503 No", ""), ("200 OK", "no JSON"), ("200 OK", "{}")] {
            let url = server(status, body.into()).await;
            let figures = Prometheus::new(&url).unwrap().figures(Range::Day).await;
            assert!(!figures.available, "{body}");
            assert!(figures.figures.is_empty());
        }
        let gone = Prometheus::new("http://127.0.0.1:1").unwrap();
        assert!(!gone.figures(Range::Week).await.available);
        assert!(Prometheus::new("prometheus").is_err());
    }

    #[tokio::test]
    async fn every_figure_is_there_in_order() {
        let body = json!({"status": "success", "data": {"resultType": "matrix", "result": [
            {"metric": {"node": "b"}, "values": []}, {"metric": {"node": "a"}, "values": []}]}});
        let url = server("200 OK", body.to_string()).await;
        let figures = Prometheus::new(&url).unwrap().figures(Range::Day).await;
        assert!(figures.available);
        let names: Vec<_> = figures.figures.iter().map(|figure| figure.name).collect();
        assert_eq!(names, FIGURES.map(|figure| figure.name));
        let lines = figures.figures[0].lines.as_ref().unwrap();
        assert_eq!(lines[0].name.as_deref(), Some("a"));
        assert_eq!(lines[0].values, [None; 96]);
    }
}
