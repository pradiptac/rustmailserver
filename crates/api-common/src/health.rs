//! Liveness says the process runs; readiness says its dependencies answer.
//! These endpoints are unauthenticated, so they expose names and up/down only.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use axum::{Json, Router, extract::State, http::StatusCode, response::IntoResponse, routing::get};
use serde::Serialize;

const CHECK_TIMEOUT: Duration = Duration::from_secs(3);

#[async_trait::async_trait]
pub trait HealthCheck: Send + Sync {
    fn name(&self) -> &'static str;
    /// Whether the process is of no use without it. One that is not needed is shown when it
    /// is down, and the process stays ready.
    fn needed(&self) -> bool {
        true
    }
    /// `Err` carries a description for the log, never for the response.
    async fn check(&self) -> Result<(), String>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum HealthStatus {
    Up,
    Down,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct HealthReport {
    pub status: HealthStatus,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub components: BTreeMap<&'static str, HealthStatus>,
}

pub type Checks = Arc<Vec<Box<dyn HealthCheck>>>;

pub fn router(checks: Checks) -> Router {
    Router::new()
        .route("/health/live", get(live))
        .route("/health/ready", get(ready))
        .with_state(checks)
}

/// The process runs.
#[utoipa::path(get, path = "/health/live", tag = "health",
    responses((status = 200, description = "Process is running", body = HealthReport)))]
pub async fn live() -> impl IntoResponse {
    Json(HealthReport {
        status: HealthStatus::Up,
        components: BTreeMap::new(),
    })
}

/// Every check with its result.
pub async fn evaluate(checks: &Checks) -> BTreeMap<&'static str, HealthStatus> {
    let mut tasks = tokio::task::JoinSet::new();
    for index in 0..checks.len() {
        let checks = Arc::clone(checks);
        tasks.spawn(async move {
            let check = &checks[index];
            let result = match tokio::time::timeout(CHECK_TIMEOUT, check.check()).await {
                Ok(result) => result,
                Err(_) => Err("timed out".to_owned()),
            };
            if let Err(error) = &result {
                tracing::warn!(component = check.name(), %error, "health check failed");
            }
            (check.name(), result.is_ok())
        });
    }

    // Anything that does not report back, such as a panicked check, stays down.
    let mut components: BTreeMap<_, _> = checks
        .iter()
        .map(|check| (check.name(), HealthStatus::Down))
        .collect();
    while let Some(finished) = tasks.join_next().await {
        if let Ok((name, true)) = finished {
            components.insert(name, HealthStatus::Up);
        }
    }
    components
}

/// The parts that the API needs answer, each with its state.
#[utoipa::path(get, path = "/health/ready", tag = "health",
    responses(
        (status = 200, description = "Everything answers that this process needs. A component can be down that it can do without: Redis", body = HealthReport),
        (status = 503, description = "Something is down that this process needs", body = HealthReport)))]
pub async fn ready(State(checks): State<Checks>) -> impl IntoResponse {
    let components = evaluate(&checks).await;
    let healthy = checks
        .iter()
        .filter(|check| check.needed())
        .all(|check| components.get(check.name()) == Some(&HealthStatus::Up));
    let (code, status) = if healthy {
        (StatusCode::OK, HealthStatus::Up)
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, HealthStatus::Down)
    };
    (code, Json(HealthReport { status, components }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    /// The second one: whether it is needed.
    struct Fake(&'static str, bool, Result<(), String>);

    #[async_trait::async_trait]
    impl HealthCheck for Fake {
        fn name(&self) -> &'static str {
            self.0
        }
        fn needed(&self) -> bool {
            self.1
        }
        async fn check(&self) -> Result<(), String> {
            self.2.clone()
        }
    }

    async fn get_ready(checks: Vec<Box<dyn HealthCheck>>) -> (StatusCode, String) {
        let response = router(Arc::new(checks))
            .oneshot(Request::get("/health/ready").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn ready_when_all_checks_pass() {
        let (status, _) = get_ready(vec![Box::new(Fake("a", true, Ok(())))]).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn stays_ready_without_what_it_can_do_without() {
        let (status, body) = get_ready(vec![
            Box::new(Fake("redis", false, Err("refused".into()))),
            Box::new(Fake("postgres", true, Ok(()))),
        ])
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains(r#""status":"up""#), "{body}");
        assert!(body.contains(r#""redis":"down""#), "{body}");
    }

    #[tokio::test]
    async fn names_the_failed_component_without_its_error() {
        let (status, body) = get_ready(vec![
            Box::new(Fake("redis", false, Ok(()))),
            Box::new(Fake("postgres", true, Err("secret-host refused".into()))),
        ])
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(body.contains(r#""postgres":"down""#), "{body}");
        assert!(body.contains(r#""redis":"up""#), "{body}");
        assert!(!body.contains("secret-host"), "{body}");
    }
}
