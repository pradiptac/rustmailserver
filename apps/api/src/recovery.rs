//! After a restore, the platform must not change what `after-restore` has not looked at.

use axum::{
    extract::{Request, State},
    http::Method,
    middleware::Next,
    response::{IntoResponse, Response},
};
use resellermail_api_common::{ApiError, ErrorCode};

use crate::app::AppState;

/// What stays possible: signing in, the own account, users and their keys. And Razorpay
/// can report payments: that is only stored, and looked at later.
const OPEN: [&str; 5] = [
    "/api/v1/auth",
    "/api/v1/me",
    "/api/v1/users",
    "/api/v1/api-keys",
    "/api/v1/webhooks",
];

fn is_open(method: &Method, path: &str) -> bool {
    method.is_safe()
        || OPEN.iter().any(|open| {
            path.strip_prefix(open)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
}

/// Asks before every change, so that nothing slips through after a restore.
pub async fn refuse_changes(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    if is_open(request.method(), request.uri().path()) {
        return next.run(request).await;
    }
    match state.auth.db().recovery_needed().await {
        Ok(servers) if servers.is_empty() => next.run(request).await,
        Ok(_) => ApiError::new(
            ErrorCode::ServiceUnavailable,
            "The platform is being restored from a backup. Nothing can be changed until that is \
             finished. Try again later.",
        )
        .into_response(),
        Err(error) => ApiError::internal(error).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_accounts_stay_open() {
        for path in ["/api/v1/me", "/api/v1/me/password", "/api/v1/auth/login"] {
            assert!(is_open(&Method::POST, path), "{path}");
        }
        for path in [
            "/api/v1/mailboxes",
            "/api/v1/wallets/x/entries",
            "/api/v1/mail-moves",
        ] {
            assert!(!is_open(&Method::POST, path), "{path}");
            assert!(!is_open(&Method::DELETE, path), "{path}");
            assert!(is_open(&Method::GET, path), "{path}");
        }
    }
}
