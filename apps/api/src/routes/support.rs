use axum::{extract::State, http::StatusCode};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_tenants::{NameFilter, SupportGrant, SupportName, TenantStatus};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::{
    app::AppState,
    error::Result,
    extract::{Body, ClientInfo, Id, Params, SignedIn, page_request},
    limits,
};

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct NameParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    status: Option<TenantStatus>,
    /// Only those directly under this reseller.
    reseller: Option<Uuid>,
    /// Part of the name, in any case.
    search: Option<String>,
}

impl NameParams {
    fn filter(self) -> NameFilter {
        NameFilter {
            status: self.status,
            reseller: self.reseller,
            search: self.search.filter(|text| !text.is_empty()),
        }
    }
}

/// The names of all customers, newest first, for support staff.
#[utoipa::path(get, path = "/api/v1/support/customers", tag = "support", params(NameParams),
    security(("access_token" = [])),
    responses((status = 200, body = ListResponse<SupportName>), (status = 403, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError)))]
pub async fn customers(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Params(params): Params<NameParams>,
) -> Result<ListResponse<SupportName>> {
    let limit = limits::reading(params.search.as_deref());
    state
        .limits
        .check(limit, &actor.user_id.to_string())
        .await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = params.filter();
    let page = state
        .tenants
        .support_customers(&actor, &filter, page)
        .await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

/// The names of all resellers, newest first, for support staff.
#[utoipa::path(get, path = "/api/v1/support/resellers", tag = "support", params(NameParams),
    security(("access_token" = [])),
    responses((status = 200, body = ListResponse<SupportName>), (status = 403, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError)))]
pub async fn resellers(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Params(params): Params<NameParams>,
) -> Result<ListResponse<SupportName>> {
    let limit = limits::reading(params.search.as_deref());
    state
        .limits
        .check(limit, &actor.user_id.to_string())
        .await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = params.filter();
    let page = state
        .tenants
        .support_resellers(&actor, &filter, page)
        .await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct GrantParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    customer: Option<Uuid>,
}

/// Support access that was opened, newest first: your own, or all for administrators of
/// the platform.
#[utoipa::path(get, path = "/api/v1/support-grants", tag = "support", params(GrantParams),
    security(("access_token" = [])),
    responses((status = 200, body = ListResponse<SupportGrant>), (status = 403, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError)))]
pub async fn list(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Params(params): Params<GrantParams>,
) -> Result<ListResponse<SupportGrant>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let page = page_request(params.limit, params.cursor)?;
    let page = state
        .tenants
        .support_grants(&actor, params.customer, page)
        .await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

#[derive(Deserialize, ToSchema)]
pub struct OpenSupport {
    customer_id: Uuid,
    /// 10 to 500 characters. The customer and its resellers can read it.
    reason: String,
}

/// Look at one customer for an hour, without changing anything.
///
/// Send the `id` as `X-Support-Grant` with each request about this customer. The answers
/// are then those that a person of the customer gets. It ends with your session, with a
/// new password, and when the customer is closed.
#[utoipa::path(post, path = "/api/v1/support-grants", tag = "support",
    request_body = OpenSupport, security(("access_token" = [])),
    responses((status = 201, body = ApiResponse<SupportGrant>), (status = 403, body = ApiError),
              (status = 404, body = ApiError),
              (status = 409, body = ApiError, description = "Closed, or enough for today"),
              (status = 422, body = ApiError)))]
pub async fn open(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Body(body): Body<OpenSupport>,
) -> Result<(StatusCode, ApiResponse<SupportGrant>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::SUPPORT, &who).await?;
    let per_day = state.support_grants_per_day;
    let data = state
        .tenants
        .open_support(&actor, body.customer_id, &body.reason, per_day, &client)
        .await?;
    Ok((StatusCode::CREATED, ApiResponse { data }))
}

/// End support access before the hour is over: your own, or as an administrator of the
/// platform that of anybody.
#[utoipa::path(delete, path = "/api/v1/support-grants/{id}", tag = "support",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 204), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
pub async fn end(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<StatusCode> {
    state.tenants.end_support(&actor, id, &client).await?;
    Ok(StatusCode::NO_CONTENT)
}
