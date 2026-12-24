//! How many requests a service answers, and how fast.

use std::{sync::LazyLock, time::Instant};

use axum::{
    extract::{MatchedPath, Request},
    http::Method,
    middleware::Next,
    response::Response,
};
use resellermail_metrics::Durations;

static REQUESTS: LazyLock<Durations> = LazyLock::new(|| {
    Durations::new(
        "resellermail_http_request_duration_seconds",
        "Requests by route, not by path",
        &["method", "route", "status"],
        &[0.01, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0],
    )
});

/// Measures a request. The outermost layer, for `axum::middleware::from_fn`.
///
/// Only the pattern of a route is kept, such as `/domains/{id}`. What a stranger makes up
/// counts as `unmatched` and `other`, so that nobody can fill the memory with names.
pub async fn measure(request: Request, next: Next) -> Response {
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or_else(|| "unmatched".to_owned(), |path| path.as_str().to_owned());
    let method = match *request.method() {
        Method::GET => "GET",
        Method::POST => "POST",
        Method::PUT => "PUT",
        Method::PATCH => "PATCH",
        Method::DELETE => "DELETE",
        Method::HEAD => "HEAD",
        Method::OPTIONS => "OPTIONS",
        _ => "other",
    };
    let started = Instant::now();
    let response = next.run(request).await;
    let status = match response.status().as_u16() {
        ..200 => "1xx",
        200..300 => "2xx",
        300..400 => "3xx",
        400..500 => "4xx",
        _ => "5xx",
    };
    REQUESTS.observe(&[method, &route, status], started.elapsed());
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, body::Body, http::StatusCode, middleware::from_fn, routing::get};
    use tower::ServiceExt;

    #[tokio::test]
    async fn requests_count_by_route_and_never_by_path() {
        let router = Router::new()
            .route("/things/{id}", get(async || "x"))
            .route("/fails", get(async || StatusCode::BAD_GATEWAY))
            .layer(from_fn(measure));
        for (method, path) in [
            ("GET", "/things/anna@example.com"),
            ("GET", "/things/2"),
            ("GET", "/fails"),
            ("GET", "/secret-path"),
            ("MADEUP", "/fails"),
        ] {
            let request = Request::builder().method(method).uri(path);
            let request = request.body(Body::empty()).unwrap();
            router.clone().oneshot(request).await.unwrap();
        }
        let text = resellermail_metrics::text();
        for line in [
            r#"{method="GET",route="/things/{id}",status="2xx"} 2"#,
            r#"{method="GET",route="/fails",status="5xx"} 1"#,
            r#"{method="GET",route="unmatched",status="4xx"} 1"#,
            r#"{method="other",route="/fails",status="4xx"} 1"#,
        ] {
            let line = format!("resellermail_http_request_duration_seconds_count{line}\n");
            assert!(text.contains(&line), "{line}{text}");
        }
        for never in ["anna", "secret-path", "MADEUP"] {
            assert!(!text.contains(never), "{text}");
        }
    }
}
