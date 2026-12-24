use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, PoisonError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::{Counters, Gauges};

const LABELS: [&str; 2] = ["job", "lane"];

static SUCCESS: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_job_last_success_timestamp_seconds",
        "When a repeated job last ended without an error, also if there was nothing to do",
        &LABELS,
    )
});
static EVERY: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_job_interval_seconds",
        "How long the job waits when it has nothing to do",
        &LABELS,
    )
});
static FAILED: LazyLock<Counters> = LazyLock::new(|| {
    Counters::new(
        "resellermail_job_failures_total",
        "Errors of a repeated job",
        &["job"],
    )
});
static LANES: LazyLock<Mutex<HashMap<&'static str, usize>>> = LazyLock::new(Mutex::default);

/// A job that a process repeats for as long as it runs. One that hangs or always fails
/// is noticed by the age of its last success, although its process still looks healthy.
pub struct Job {
    name: &'static str,
    /// Several loops can do the same job. Each has its own, or one that hangs would be
    /// hidden by the others.
    lane: String,
}

impl Job {
    /// Counts as a success: until the first run, nothing is late.
    pub fn new(name: &'static str, every: Duration) -> Self {
        let mut lanes = LANES.lock().unwrap_or_else(PoisonError::into_inner);
        let lane = lanes.entry(name).or_default();
        *lane += 1;
        let job = Self {
            name,
            lane: lane.to_string(),
        };
        EVERY.set(&[job.name, &job.lane], every.as_secs_f64());
        FAILED.add_many(&[name], 0);
        job.succeeded();
        job
    }

    pub fn succeeded(&self) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        SUCCESS.set(&[self.name, &self.lane], now.as_secs_f64());
    }

    pub fn failed(&self) {
        FAILED.add(&[self.name]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text;

    fn value(line: &str) -> f64 {
        let text = text();
        let found = text.lines().find_map(|l| l.strip_prefix(line));
        found
            .unwrap_or_else(|| panic!("{line} in {text}"))
            .trim()
            .parse()
            .unwrap()
    }

    #[test]
    fn each_lane_has_its_own_success() {
        let first = Job::new("test", Duration::from_secs(2));
        let _hangs = Job::new("test", Duration::from_secs(2));
        let success = |lane: u8| {
            value(&format!(
                "resellermail_job_last_success_timestamp_seconds{{job=\"test\",lane=\"{lane}\"}}"
            ))
        };
        let (before, hanging) = (success(1), success(2));
        std::thread::sleep(Duration::from_millis(20));
        first.succeeded();
        assert!(success(1) > before);
        assert_eq!(success(2), hanging);
        assert_eq!(
            value("resellermail_job_interval_seconds{job=\"test\",lane=\"1\"}"),
            2.0
        );

        assert_eq!(value("resellermail_job_failures_total{job=\"test\"}"), 0.0);
        first.failed();
        assert_eq!(value("resellermail_job_failures_total{job=\"test\"}"), 1.0);
    }
}
