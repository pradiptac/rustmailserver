use resellermail_api_common::{ApiError, ErrorCode};
use resellermail_auth::AuthError;
use resellermail_mail_engine::MailError;
use resellermail_nodes::NodeError;
use resellermail_rbac::RbacError;
use resellermail_tenants::TenantError;
use resellermail_users::UserError;

/// Handler error. Converts every domain error into the public envelope;
/// anything unexpected is logged and answered without details.
pub struct Failure(pub ApiError);

pub type Result<T> = std::result::Result<T, Failure>;

impl axum::response::IntoResponse for Failure {
    fn into_response(self) -> axum::response::Response {
        self.0.into_response()
    }
}

impl From<ApiError> for Failure {
    fn from(error: ApiError) -> Self {
        Self(error)
    }
}

impl From<RbacError> for Failure {
    fn from(error: RbacError) -> Self {
        Self(match error {
            RbacError::MissingPermission(_) => ApiError::new(
                ErrorCode::Forbidden,
                "You do not have permission to do this.",
            ),
            other => ApiError::internal(other),
        })
    }
}

impl From<AuthError> for Failure {
    fn from(error: AuthError) -> Self {
        let new = ApiError::new;
        Self(match error {
            AuthError::InvalidCredentials => new(
                ErrorCode::InvalidCredentials,
                "The address or password is wrong.",
            ),
            AuthError::InvalidCode => new(
                ErrorCode::InvalidCode,
                "This code is wrong or was already used.",
            ),
            AuthError::InvalidLink => new(
                ErrorCode::InvalidLink,
                "This link was already used or has expired. Ask for a new one.",
            ),
            AuthError::Delayed { retry_after } => ApiError::rate_limited(retry_after),
            AuthError::SessionEnded => new(
                ErrorCode::Unauthenticated,
                "Your session has ended. Sign in again.",
            ),
            AuthError::WeakPassword(message) => ApiError::invalid("password", message),
            AuthError::NotAllowed(message) => new(ErrorCode::Forbidden, message),
            AuthError::NotFound => not_found(),
            AuthError::Busy => new(
                ErrorCode::ServiceUnavailable,
                "The service is busy. Try again in a moment.",
            ),
            AuthError::Rbac(error) => return error.into(),
            other => ApiError::internal(other),
        })
    }
}

impl From<UserError> for Failure {
    fn from(error: UserError) -> Self {
        Self(match error {
            UserError::NotFound => not_found(),
            UserError::Forbidden(message) => ApiError::new(ErrorCode::Forbidden, message),
            UserError::Conflict(message) => ApiError::new(ErrorCode::Conflict, message),
            UserError::Invalid { field, message } => ApiError::invalid(field, message),
            UserError::Auth(error) => return error.into(),
            UserError::Rbac(error) => return error.into(),
            other => ApiError::internal(other),
        })
    }
}

impl From<TenantError> for Failure {
    fn from(error: TenantError) -> Self {
        UserError::from(error).into()
    }
}

impl From<NodeError> for Failure {
    fn from(error: NodeError) -> Self {
        Self(match error {
            NodeError::NotFound | NodeError::Mail(MailError::NotFound) => not_found(),
            NodeError::Conflict(message) => ApiError::new(ErrorCode::Conflict, message),
            NodeError::Invalid { field, message } => ApiError::invalid(field, message),
            NodeError::Rbac(error) => return error.into(),
            NodeError::Mail(MailError::Busy) => ApiError::new(
                ErrorCode::Conflict,
                "The mail server is delivering this message right now. Try again in a moment.",
            ),
            NodeError::Mail(error @ MailError::Unavailable(_)) => {
                tracing::warn!(%error, "mail queue");
                ApiError::new(
                    ErrorCode::ServiceUnavailable,
                    "The mail server does not answer. Try again in a few minutes.",
                )
            }
            other => ApiError::internal(other),
        })
    }
}

/// Also the answer for things that exist outside the caller's scope.
pub fn not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "Not found.")
}
