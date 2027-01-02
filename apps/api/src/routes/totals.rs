//! What resellers may divide among their customers, if another portal sells.

use axum::{extract::State, http::StatusCode};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_billing::{
    given::GivenPlan,
    totals::{Amount, NewTotal, ResellerTotal, Share},
};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::{
    app::AppState,
    error::Result,
    extract::{Body, Caller, ClientInfo, Id, Params, page_request},
    limits,
};

/// What a reseller may divide, and how much of it is given away.
#[utoipa::path(get, path = "/api/v1/resellers/{id}/total", tag = "resellers",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<ResellerTotal>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<ResellerTotal>> {
    let data = state.billing.reseller_total(&actor, id).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct SetTotal {
    /// Says what else each customer gets: the largest mailbox, domains, aliases and so on. Only
    /// a master can leave it out; then it is the plan of its own total.
    plan: Option<Uuid>,
    /// For all customers and resellers below together.
    mailboxes: i64,
    storage_bytes: i64,
}

/// Give a reseller a total to divide, or change it. At once, in both directions.
///
/// The platform does it for every reseller (`plans:assign`), a master for a reseller right below
/// it and out of its own total. Another plan also goes to all shares. Less than what was given
/// away is `DOES_NOT_FIT`, more than the master has left is `LIMIT_REACHED`; `fields` has the
/// numbers. Only with `BILLING_ELSEWHERE=on`.
#[utoipa::path(put, path = "/api/v1/resellers/{id}/total", tag = "resellers",
    params(("id" = Uuid, Path)), request_body = SetTotal,
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<ResellerTotal>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn set(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<SetTotal>,
) -> Result<ApiResponse<ResellerTotal>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::SHARES, &who).await?;
    let wanted = NewTotal {
        plan: body.plan,
        mailboxes: body.mailboxes,
        storage_bytes: body.storage_bytes,
    };
    let data = state
        .billing
        .set_total(&actor, id, &wanted, &client)
        .await?;
    Ok(ApiResponse { data })
}

/// Take the total of a reseller away. Only while nobody has a part of it.
#[utoipa::path(delete, path = "/api/v1/resellers/{id}/total", tag = "resellers",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 204), (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 409, body = ApiError)))]
pub async fn end(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<StatusCode> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::SHARES, &who).await?;
    state.billing.end_total(&actor, id, &client).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SharesParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
}

/// Who has which part of a reseller's total: its customers and the resellers right below it,
/// newest first.
#[utoipa::path(get, path = "/api/v1/resellers/{id}/shares", tag = "resellers",
    params(("id" = Uuid, Path), SharesParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<Share>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn shares(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
    Params(params): Params<SharesParams>,
) -> Result<ListResponse<Share>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let page = page_request(params.limit, params.cursor)?;
    let page = state.billing.shares(&actor, id, page).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

#[derive(Deserialize, ToSchema)]
pub struct SetShare {
    /// All of them, not in addition to those of the plan.
    mailboxes: i64,
    /// Of all mailboxes together.
    storage_bytes: i64,
}

/// Give a customer a share of its reseller's total, or change it. At once, in both directions.
///
/// Its plan is then the one of that total. More than the total has left is `LIMIT_REACHED`, less
/// than the customer uses is `DOES_NOT_FIT`; `fields` has the numbers. While the total is not
/// paid, a share can only become smaller (`UNPAID`). The first share ends an open subscription
/// and a block for not paying, except one that the platform set. Only with
/// `BILLING_ELSEWHERE=on`.
#[utoipa::path(put, path = "/api/v1/customers/{id}/share", tag = "customers",
    params(("id" = Uuid, Path)), request_body = SetShare,
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<GivenPlan>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn set_share(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<SetShare>,
) -> Result<ApiResponse<GivenPlan>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::SHARES, &who).await?;
    let share = Amount {
        mailboxes: body.mailboxes,
        storage_bytes: body.storage_bytes,
    };
    let data = state.billing.set_share(&actor, id, share, &client).await?;
    Ok(ApiResponse { data })
}

/// Take the share of a customer away. It cannot send then; its mail is kept and still arrives.
#[utoipa::path(delete, path = "/api/v1/customers/{id}/share", tag = "customers",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 204), (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 409, body = ApiError)))]
pub async fn end_share(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<StatusCode> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::SHARES, &who).await?;
    state.billing.end_share(&actor, id, &client).await?;
    Ok(StatusCode::NO_CONTENT)
}
