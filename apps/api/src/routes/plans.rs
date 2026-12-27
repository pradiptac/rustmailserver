use axum::{extract::State, http::StatusCode};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_billing::plans::{Contents, NewPlan, Plan, PlanFilter, PlanStatus};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::{
    app::AppState,
    error::Result,
    extract::{Body, Caller, ClientInfo, Id, Params, SignedIn, page_request},
    limits,
};

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    /// Only the platform sees retired ones.
    status: Option<PlanStatus>,
    /// Part of the name, in any case.
    search: Option<String>,
}

/// What you can buy, newest first. The platform sees all plans.
#[utoipa::path(get, path = "/api/v1/plans", tag = "billing", params(ListParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<Plan>), (status = 403, body = ApiError)))]
pub async fn list(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Params(params): Params<ListParams>,
) -> Result<ListResponse<Plan>> {
    let who = actor.user_id.to_string();
    state
        .limits
        .check(limits::reading(params.search.as_deref()), &who)
        .await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = PlanFilter {
        status: params.status,
        search: params.search.filter(|text| !text.is_empty()),
    };
    let page = state.billing.plans(&actor, &filter, page).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

/// One plan.
#[utoipa::path(get, path = "/api/v1/plans/{id}", tag = "billing",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Plan>), (status = 404, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<Plan>> {
    let data = state.billing.plan(&actor, id).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct CreatePlan {
    name: String,
    description: Option<String>,
    #[serde(flatten)]
    contents: Contents,
}

/// Create a plan. Only the platform can.
///
/// What it includes can never be changed. For a different offer, retire it and
/// create another. It is for sale once it has a price.
#[utoipa::path(post, path = "/api/v1/plans", tag = "billing", request_body = CreatePlan,
    security(("access_token" = [])),
    responses((status = 201, body = ApiResponse<Plan>), (status = 403, body = ApiError),
              (status = 409, body = ApiError), (status = 422, body = ApiError)))]
pub async fn create(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Body(body): Body<CreatePlan>,
) -> Result<(StatusCode, ApiResponse<Plan>)> {
    let new = NewPlan {
        name: body.name,
        description: body.description,
        contents: body.contents,
    };
    let data = state.billing.create_plan(&actor, new, &client).await?;
    Ok((StatusCode::CREATED, ApiResponse { data }))
}

#[derive(Deserialize, ToSchema)]
pub struct ChangePlan {
    name: Option<String>,
    /// Empty to remove it.
    description: Option<String>,
    /// `retired`: no new subscriptions; running ones go on.
    status: Option<PlanStatus>,
}

/// Rename, describe or retire a plan. Only the platform can.
#[utoipa::path(patch, path = "/api/v1/plans/{id}", tag = "billing",
    params(("id" = Uuid, Path)), request_body = ChangePlan, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Plan>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn change(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<ChangePlan>,
) -> Result<ApiResponse<Plan>> {
    let (name, description) = (body.name.as_deref(), body.description.as_deref());
    let data = state
        .billing
        .change_plan(&actor, id, name, description, body.status, &client)
        .await?;
    Ok(ApiResponse { data })
}
