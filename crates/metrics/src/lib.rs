//! Figures for Prometheus. A metric is a `static` where it is measured:
//!
//! ```
//! use std::sync::LazyLock;
//! use resellermail_metrics::Counters;
//!
//! static REFUSED: LazyLock<Counters> =
//!     LazyLock::new(|| Counters::new("resellermail_refused_total", "Refused links", &["kind"]));
//! REFUSED.add(&["expired"]);
//! ```
//!
//! Label values are few and known: never a customer, domain, address or anything else
//! about a person.
//!
//! Measuring must not break what is measured. A wrong name or label is logged and the
//! figure is missing; nothing fails.

mod job;

use prometheus::{
    CounterVec, Encoder, GaugeVec, HistogramOpts, HistogramVec, Opts, TextEncoder, core::Collector,
};

pub use job::Job;

fn register<T: Collector + Clone + 'static>(
    name: &str,
    metric: prometheus::Result<T>,
) -> Option<T> {
    let registered = metric.and_then(|metric| {
        prometheus::default_registry().register(Box::new(metric.clone()))?;
        Ok(metric)
    });
    registered
        .inspect_err(|error| tracing::error!(name, %error, "the metric is missing"))
        .ok()
}

fn labelled<T>(result: prometheus::Result<T>) -> Option<T> {
    result
        .inspect_err(|error| tracing::error!(%error, "wrong labels of a metric"))
        .ok()
}

/// Goes up and down.
pub struct Gauges(Option<GaugeVec>);

impl Gauges {
    pub fn new(name: &str, help: &str, labels: &[&str]) -> Self {
        Self(register(name, GaugeVec::new(Opts::new(name, help), labels)))
    }

    pub fn set(&self, labels: &[&str], value: f64) {
        let gauge = self.0.as_ref();
        if let Some(gauge) = gauge.and_then(|g| labelled(g.get_metric_with_label_values(labels))) {
            gauge.set(value);
        }
    }

    /// Forgets all values. An old one would look as if it were true now.
    pub fn clear(&self) {
        if let Some(gauge) = &self.0 {
            gauge.reset();
        }
    }
}

/// Only goes up, and starts at zero with the process.
pub struct Counters(Option<CounterVec>);

impl Counters {
    pub fn new(name: &str, help: &str, labels: &[&str]) -> Self {
        Self(register(
            name,
            CounterVec::new(Opts::new(name, help), labels),
        ))
    }

    pub fn add(&self, labels: &[&str]) {
        self.add_many(labels, 1);
    }

    /// Zero makes the metric appear, so that a first increase is seen.
    pub fn add_many(&self, labels: &[&str], number: u32) {
        let counter = self.0.as_ref();
        if let Some(counter) =
            counter.and_then(|c| labelled(c.get_metric_with_label_values(labels)))
        {
            counter.inc_by(f64::from(number));
        }
    }
}

/// How long something takes.
pub struct Durations(Option<HistogramVec>);

impl Durations {
    pub fn new(name: &str, help: &str, labels: &[&str], buckets: &[f64]) -> Self {
        let options = HistogramOpts::new(name, help).buckets(buckets.to_vec());
        Self(register(name, HistogramVec::new(options, labels)))
    }

    pub fn observe(&self, labels: &[&str], duration: std::time::Duration) {
        let histogram = self.0.as_ref();
        if let Some(histogram) =
            histogram.and_then(|h| labelled(h.get_metric_with_label_values(labels)))
        {
            histogram.observe(duration.as_secs_f64());
        }
    }
}

/// Everything that was measured, in the text format of Prometheus.
pub fn text() -> String {
    let mut buffer = Vec::new();
    if let Err(error) = TextEncoder::new().encode(&prometheus::gather(), &mut buffer) {
        tracing::error!(%error, "cannot write the metrics");
    }
    String::from_utf8_lossy(&buffer).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_appear_and_disappear() {
        let gauges = Gauges::new("test_waiting", "Waiting", &["kind"]);
        gauges.set(&["a"], 3.0);
        assert!(
            text().contains("test_waiting{kind=\"a\"} 3\n"),
            "{}",
            text()
        );
        gauges.clear();
        assert!(!text().contains("test_waiting{"), "{}", text());

        let counters = Counters::new("test_done_total", "Done", &["kind"]);
        counters.add_many(&["b"], 0);
        assert!(text().contains("test_done_total{kind=\"b\"} 0\n"));
        counters.add(&["b"]);
        assert!(text().contains("test_done_total{kind=\"b\"} 1\n"));
    }

    #[test]
    fn a_mistake_breaks_nothing() {
        let gauges = Gauges::new("test_twice", "First", &["kind"]);
        let again = Gauges::new("test_twice", "Second", &["kind"]);
        let wrong = Gauges::new("not a name", "Wrong", &[]);
        gauges.set(&["a", "one too many"], 1.0);
        gauges.set(&["a"], 1.0);
        again.set(&["a"], 2.0);
        wrong.set(&[], 1.0);
        assert!(text().contains("test_twice{kind=\"a\"} 1\n"), "{}", text());
        assert!(!text().contains("not a name"));
    }
}
