use axum::{extract::State, http::StatusCode};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_payments::{
    Outcome, Payment, PaymentFilter, PaymentRequest, Refund, RefundOrder, RequestStatus,
};
use serde::Deserialize;
use time::OffsetDateTime;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::{
    app::AppState,
    error::Result,
    extract::{Body, Caller, ClientInfo, Id, IdempotencyKey, Params, SignedIn, page_request},
    limits,
};

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    outcome: Option<Outcome>,
    /// Only what this reseller paid.
    reseller: Option<Uuid>,
    /// Only what this customer paid.
    customer: Option<Uuid>,
    /// RFC 3339, inclusive.
    #[serde(default, with = "time::serde::rfc3339::option")]
    from: Option<OffsetDateTime>,
    /// RFC 3339, exclusive.
    #[serde(default, with = "time::serde::rfc3339::option")]
    to: Option<OffsetDateTime>,
}

/// Online payments of buyers in your scope, newest first.
///
/// Resellers do not see what a customer paid the platform directly.
#[utoipa::path(get, path = "/api/v1/payments", tag = "payments", params(ListParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<Payment>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 429, body = ApiError)))]
pub async fn list(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Params(params): Params<ListParams>,
) -> Result<ListResponse<Payment>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = PaymentFilter {
        id: None,
        outcome: params.outcome,
        reseller: params.reseller,
        customer: params.customer,
        from: params.from,
        to: params.to,
    };
    let page = state.payments.list(&actor, filter, page).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

/// One payment.
#[utoipa::path(get, path = "/api/v1/payments/{id}", tag = "payments",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Payment>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<Payment>> {
    let data = state.payments.get(&actor, id).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct RefundPayment {
    /// In paise. All that is left of the payment and of the balance if absent.
    amount_minor: Option<i64>,
    /// Shown to nobody outside the platform.
    note: Option<String>,
}

/// Pay back a top-up.
///
/// Only the platform can do this, and only with money that is still in the
/// wallet. The amount leaves the wallet at once. If the payment provider refuses,
/// it returns; the refund is then `refused`.
#[utoipa::path(post, path = "/api/v1/payments/{id}/refund", tag = "payments",
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header)),
    request_body = RefundPayment, security(("access_token" = [])),
    responses((status = 202, body = ApiResponse<Refund>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn refund(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    IdempotencyKey(key): IdempotencyKey,
    Body(body): Body<RefundPayment>,
) -> Result<(StatusCode, ApiResponse<Refund>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::REFUND, &who).await?;
    let order = RefundOrder {
        amount: body.amount_minor,
        note: body.note.as_deref(),
        key: key.as_deref().unwrap_or_default(),
    };
    let data = state.payments.refund(&actor, id, &order, &client).await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct RequestParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    status: Option<RequestStatus>,
}

/// What buyers in your scope were asked to pay online, newest first.
///
/// The page for paying is made in the background: `url` is there once the
/// request is `open`.
#[utoipa::path(get, path = "/api/v1/payment-requests", tag = "payments", params(RequestParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<PaymentRequest>), (status = 403, body = ApiError)))]
pub async fn requests(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Params(params): Params<RequestParams>,
) -> Result<ListResponse<PaymentRequest>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let page = page_request(params.limit, params.cursor)?;
    let page = state
        .payments
        .requests(&actor, None, params.status, page)
        .await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

/// One request for money, and whether it was paid.
#[utoipa::path(get, path = "/api/v1/payment-requests/{id}", tag = "payments",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<PaymentRequest>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn request(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<PaymentRequest>> {
    let data = state.payments.request(&actor, id).await?;
    Ok(ApiResponse { data })
}
