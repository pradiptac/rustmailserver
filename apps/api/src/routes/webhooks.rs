use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, State, rejection::BytesRejection},
    http::HeaderMap,
    response::{IntoResponse, Response},
};
use resellermail_api_common::{ApiError, ErrorCode};
use resellermail_payments::Refusal;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    app::AppState,
    error::{Result, not_found},
    extract::ClientInfo,
    limits,
};

/// Real ones have about 4 KiB.
const MAX_BODY: usize = 256 * 1024;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(razorpay))
        .layer(DefaultBodyLimit::max(MAX_BODY))
}

/// Notifications of Razorpay.
///
/// Not for clients: Razorpay signs each one with the secret of the webhook. It
/// is stored and answered at once.
#[utoipa::path(post, path = "/api/v1/webhooks/razorpay", tag = "payments",
    params(("X-Razorpay-Signature" = String, Header)),
    request_body(content = Object, content_type = "application/json"),
    responses((status = 204), (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 413)))]
pub async fn razorpay(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    headers: HeaderMap,
    body: std::result::Result<Bytes, BytesRejection>,
) -> Result<Response> {
    state.limits.check_ip(limits::WEBHOOK, client.ip).await?;
    let body = match body {
        Ok(body) => body,
        Err(rejection) => return Ok(rejection.into_response()),
    };
    let text = |name| headers.get(name).and_then(|value| value.to_str().ok());
    match state
        .payments
        .receive(&body, text("x-razorpay-signature"))
        .await
    {
        Ok(()) => Ok(axum::http::StatusCode::NO_CONTENT.into_response()),
        Err(Refusal::Off) => Err(not_found().into()),
        Err(Refusal::Forged) => {
            tracing::warn!(ip = %client.ip, "payment notification with a wrong signature");
            Err(ApiError::new(ErrorCode::Forbidden, "The signature is wrong.").into())
        }
        Err(error) => Err(ApiError::internal(error).into()),
    }
}
