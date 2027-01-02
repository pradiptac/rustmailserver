use axum::{extract::State, http::StatusCode};
use resellermail_api_common::{ApiError, ApiResponse};
use resellermail_billing::{elsewhere::GivePlan, given::GivenPlan};
use resellermail_core::{CustomerId, ResellerId};
use resellermail_rbac::Identity;
use resellermail_tenants::{Customer, Reseller};
use serde::Deserialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    app::AppState,
    error::Result,
    extract::{Body, Caller, ClientInfo, Id},
};

#[derive(Deserialize, ToSchema)]
pub struct PlanToGive {
    plan: Uuid,
    /// Beyond those of the plan, 0 to 10000. None if absent.
    #[serde(default)]
    extra_mailboxes: i64,
    /// What all mailboxes may hold together. Absent: only each mailbox has a limit, that of the
    /// plan.
    storage_bytes: Option<i64>,
}

/// The plan that a customer was given from elsewhere.
///
/// By another portal, or by its reseller out of its total. `404` if there is none; a
/// subscription of this platform is not shown here.
#[utoipa::path(get, path = "/api/v1/customers/{id}/plan", tag = "plans from elsewhere",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<GivenPlan>), (status = 404, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<GivenPlan>> {
    let data = state.billing.given_plan(&actor, id).await?;
    Ok(ApiResponse { data })
}

/// Give a customer a plan, or change it.
///
/// Only if another portal sells and bills. Works at once, in both directions, and the same again
/// changes nothing. The first plan also ends a block for not paying. `DOES_NOT_FIT` if the
/// customer uses more than that; `fields` says of what, and nothing was changed.
#[utoipa::path(put, path = "/api/v1/customers/{id}/plan", tag = "plans from elsewhere",
    params(("id" = Uuid, Path)), request_body = PlanToGive,
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<GivenPlan>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn put(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<PlanToGive>,
) -> Result<ApiResponse<GivenPlan>> {
    let wanted = GivePlan {
        plan: body.plan,
        extra_mailboxes: body.extra_mailboxes,
        storage_bytes: body.storage_bytes,
    };
    let data = state.billing.give_plan(&actor, id, wanted, &client).await?;
    Ok(ApiResponse { data })
}

/// End the plan of a customer.
///
/// Nobody there can send then, and all mail stays. Also ends a subscription of this platform.
/// Without effect if there is nothing to end.
#[utoipa::path(delete, path = "/api/v1/customers/{id}/plan", tag = "plans from elsewhere",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 204), (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 409, body = ApiError)))]
pub async fn end(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<StatusCode> {
    state.billing.end_plan(&actor, id, &client).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Block a customer that has not paid elsewhere.
///
/// Nobody there can send or add anything, and mail still arrives.
#[utoipa::path(put, path = "/api/v1/customers/{id}/billing-block", tag = "plans from elsewhere",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Customer>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn block_customer(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<ApiResponse<Customer>> {
    state.billing.block_customer(&actor, id, &client).await?;
    customer(&state, &actor, id).await
}

/// End the block of a customer that has paid.
///
/// Never ends a suspension, which has another reason. `NO_PLAN` if it has nothing that could be
/// paid: give it a plan, which also ends the block.
#[utoipa::path(delete, path = "/api/v1/customers/{id}/billing-block", tag = "plans from elsewhere",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Customer>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn free_customer(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<ApiResponse<Customer>> {
    state.billing.free_customer(&actor, id, &client).await?;
    customer(&state, &actor, id).await
}

/// Block the total of a reseller that has not paid elsewhere.
///
/// It can give away nothing more then. Its customers go on. `NO_PLAN` if it has no total.
#[utoipa::path(put, path = "/api/v1/resellers/{id}/billing-block", tag = "plans from elsewhere",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Reseller>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn block_reseller(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<ApiResponse<Reseller>> {
    let billing = &state.billing;
    billing.block_reseller(&actor, id, true, &client).await?;
    reseller(&state, &actor, id).await
}

/// End the block of a reseller that has paid.
#[utoipa::path(delete, path = "/api/v1/resellers/{id}/billing-block", tag = "plans from elsewhere",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Reseller>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn free_reseller(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<ApiResponse<Reseller>> {
    let billing = &state.billing;
    billing.block_reseller(&actor, id, false, &client).await?;
    reseller(&state, &actor, id).await
}

async fn customer(state: &AppState, actor: &Identity, id: Uuid) -> Result<ApiResponse<Customer>> {
    let id = CustomerId::from_uuid(id);
    let data = state.tenants.customer_with_plan(actor, id).await?;
    Ok(ApiResponse { data })
}

async fn reseller(state: &AppState, actor: &Identity, id: Uuid) -> Result<ApiResponse<Reseller>> {
    let id = ResellerId::from_uuid(id);
    let data = state.tenants.reseller_with_total(actor, id).await?;
    Ok(ApiResponse { data })
}
