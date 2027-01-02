use std::{borrow::Cow, collections::BTreeMap};

use axum::{
    Json,
    http::{HeaderValue, StatusCode, header},
    response::IntoResponse,
};
use serde::Serialize;

/// Stable, machine-readable error codes. Clients may match on these.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    ValidationFailed,
    Unauthenticated,
    /// Signed in, but your company does not allow the portal from where you are. A new sign-in
    /// does not help.
    NetworkNotAllowed,
    InvalidCredentials,
    /// A code from the authenticator app or a recovery code.
    InvalidCode,
    /// A link from an email that is wrong, used or expired.
    InvalidLink,
    /// The sign-in is not finished: the second factor is missing.
    MfaRequired,
    /// Send your own password, and a code if you have two-step sign-in, in `confirm`. `fields`
    /// says for `password` and `code` what is missing or wrong.
    ConfirmationNeeded,
    Forbidden,
    NotFound,
    MethodNotAllowed,
    Conflict,
    /// Somebody else has the old address of a deleted mailbox. It can come back with another one.
    AddressTaken,
    /// The plan does not allow that many or that much. `fields` names the limit.
    LimitReached,
    /// More is in use than the new plan allows. Nothing was changed. `fields` names the limits.
    DoesNotFit,
    /// The customer is blocked because of an unpaid bill, so nothing can be added.
    Unpaid,
    /// The customer has no plan yet, or the reseller no total.
    NoPlan,
    /// Another portal sells and bills, so this does not exist here.
    BillingElsewhere,
    RateLimited,
    ServiceUnavailable,
    Internal,
}

impl ErrorCode {
    pub const fn status(self) -> StatusCode {
        match self {
            Self::ValidationFailed | Self::InvalidCode | Self::InvalidLink => {
                StatusCode::UNPROCESSABLE_ENTITY
            }
            Self::Unauthenticated | Self::NetworkNotAllowed | Self::InvalidCredentials => {
                StatusCode::UNAUTHORIZED
            }
            Self::Forbidden | Self::MfaRequired | Self::ConfirmationNeeded => StatusCode::FORBIDDEN,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::MethodNotAllowed => StatusCode::METHOD_NOT_ALLOWED,
            Self::Conflict
            | Self::AddressTaken
            | Self::LimitReached
            | Self::DoesNotFit
            | Self::Unpaid
            | Self::NoPlan
            | Self::BillingElsewhere => StatusCode::CONFLICT,
            Self::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            Self::ServiceUnavailable => StatusCode::SERVICE_UNAVAILABLE,
            Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
    /// One message per invalid field. In an import the names are `row.column`.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    #[schema(value_type = BTreeMap<String, String>)]
    pub fields: BTreeMap<Cow<'static, str>, String>,
}

/// Error envelope: `{"error": {"code": "...", "message": "..."}}`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct ApiError {
    pub error: ErrorBody,
    /// Seconds, sent as the `Retry-After` header.
    #[serde(skip)]
    pub retry_after: Option<u64>,
}

impl ApiError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            error: ErrorBody {
                code,
                message: message.into(),
                fields: BTreeMap::new(),
            },
            retry_after: None,
        }
    }

    pub fn invalid(field: &'static str, message: impl Into<String>) -> Self {
        Self::invalid_fields([(field, message)])
    }

    pub fn invalid_fields<F, M>(fields: impl IntoIterator<Item = (F, M)>) -> Self
    where
        F: Into<Cow<'static, str>>,
        M: Into<String>,
    {
        let mut error = Self::new(ErrorCode::ValidationFailed, "Check the marked fields.");
        error.error.fields = fields
            .into_iter()
            .map(|(field, message)| (field.into(), message.into()))
            .collect();
        error
    }

    /// For another reason than an invalid request, with what each field has to do with it.
    pub fn with_fields<F, M>(
        code: ErrorCode,
        message: impl Into<String>,
        fields: impl IntoIterator<Item = (F, M)>,
    ) -> Self
    where
        F: Into<Cow<'static, str>>,
        M: Into<String>,
    {
        let mut error = Self::new(code, message);
        error.error.fields = fields
            .into_iter()
            .map(|(field, text)| (field.into(), text.into()))
            .collect();
        error
    }

    pub fn rate_limited(retry_after: u64) -> Self {
        let mut error = Self::new(
            ErrorCode::RateLimited,
            format!("Too many attempts. Try again in {retry_after} seconds."),
        );
        error.retry_after = Some(retry_after);
        error
    }

    /// Logs the cause and returns a response that does not reveal it.
    pub fn internal(cause: impl std::fmt::Display) -> Self {
        tracing::error!(error = %cause, "internal error");
        Self::new(ErrorCode::Internal, "An internal error occurred.")
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> axum::response::Response {
        let retry_after = self.retry_after;
        let mut response = (self.error.code.status(), Json(self)).into_response();
        if let Some(seconds) = retry_after {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
        }
        response
    }
}

pub async fn not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "No such endpoint.")
}

pub async fn method_not_allowed() -> ApiError {
    ApiError::new(
        ErrorCode::MethodNotAllowed,
        "Method not allowed on this endpoint.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_errors_do_not_leak_the_cause() {
        let body = serde_json::to_string(&ApiError::internal("password=hunter2")).unwrap();
        assert!(!body.contains("hunter2"));
        assert!(body.contains("\"INTERNAL\""));
    }
}
