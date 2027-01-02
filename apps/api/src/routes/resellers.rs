use axum::{extract::State, http::StatusCode};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_core::ResellerId;
use resellermail_tenants::{
    Changes, NewReseller, Reseller, ResellerFilter, ResellerKind, SuspensionReason, TenantStatus,
};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::{
    app::AppState,
    error::Result,
    extract::{Body, Caller, ClientInfo, Id, Params, page_request, present},
    limits,
};

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    status: Option<TenantStatus>,
    /// Only resellers below this master reseller.
    parent: Option<Uuid>,
    /// Part of the name, in any case.
    search: Option<String>,
    /// Exactly this number of another portal. Only for the platform.
    external_id: Option<String>,
}

/// Resellers in your scope, newest first.
#[utoipa::path(get, path = "/api/v1/resellers", tag = "resellers", params(ListParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<Reseller>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn list(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Params(params): Params<ListParams>,
) -> Result<ListResponse<Reseller>> {
    let who = actor.user_id.to_string();
    state
        .limits
        .check(limits::reading(params.search.as_deref()), &who)
        .await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = ResellerFilter {
        status: params.status,
        parent: params.parent,
        search: params.search.filter(|text| !text.is_empty()),
        external_id: params.external_id,
    };
    let page = state.tenants.resellers(&actor, &filter, page).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

#[derive(Deserialize, ToSchema)]
pub struct CreateReseller {
    kind: ResellerKind,
    /// Master reseller above. A master's own users may leave it out.
    parent: Option<Uuid>,
    name: String,
    contact_email: Option<String>,
    contact_phone: Option<String>,
    /// Your own number for it, only for the platform: 1 to 100 letters, digits and signs. A
    /// second request with the same one makes no second reseller: `409`, and
    /// `fields.external_id` is the ID of the first.
    external_id: Option<String>,
}

/// Create a reseller.
#[utoipa::path(post, path = "/api/v1/resellers", tag = "resellers", request_body = CreateReseller,
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 201, body = ApiResponse<Reseller>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn create(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Body(body): Body<CreateReseller>,
) -> Result<(StatusCode, ApiResponse<Reseller>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::CREATE, &who).await?;
    let new = NewReseller {
        kind: body.kind,
        parent: body.parent,
        name: body.name,
        contact_email: body.contact_email,
        contact_phone: body.contact_phone,
        external_id: body.external_id,
    };
    let data = state.tenants.create_reseller(&actor, new, &client).await?;
    Ok((StatusCode::CREATED, ApiResponse { data }))
}

/// One reseller.
#[utoipa::path(get, path = "/api/v1/resellers/{id}", tag = "resellers",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Reseller>), (status = 404, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<Reseller>> {
    let id = ResellerId::from_uuid(id);
    let data = state.tenants.reseller(&actor, id).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct ChangeTenant {
    name: Option<String>,
    /// Empty text removes it.
    contact_email: Option<String>,
    /// Empty text removes it.
    contact_phone: Option<String>,
    /// Your own number for it, only for the platform. `null` removes it.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>)]
    external_id: Option<Option<String>>,
}

impl From<ChangeTenant> for Changes {
    fn from(body: ChangeTenant) -> Self {
        Self {
            name: body.name,
            contact_email: body.contact_email,
            contact_phone: body.contact_phone,
            external_id: body.external_id,
        }
    }
}

/// Change name or contact. Absent fields stay as they are.
#[utoipa::path(patch, path = "/api/v1/resellers/{id}", tag = "resellers",
    params(("id" = Uuid, Path)), request_body = ChangeTenant, security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Reseller>), (status = 404, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn change(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<ChangeTenant>,
) -> Result<ApiResponse<Reseller>> {
    let id = ResellerId::from_uuid(id);
    let data = state
        .tenants
        .change_reseller(&actor, id, body.into(), &client)
        .await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct Suspend {
    pub reason: SuspensionReason,
}

/// Stop sign-in for everyone in and below the reseller.
#[utoipa::path(post, path = "/api/v1/resellers/{id}/suspend", tag = "resellers",
    params(("id" = Uuid, Path)), request_body = Suspend, security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Reseller>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn suspend(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<Suspend>,
) -> Result<ApiResponse<Reseller>> {
    let id = ResellerId::from_uuid(id);
    let data = state
        .tenants
        .suspend_reseller(&actor, id, body.reason, &client)
        .await?;
    Ok(ApiResponse { data })
}

/// Undo a suspension or closure.
#[utoipa::path(post, path = "/api/v1/resellers/{id}/restore", tag = "resellers",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Reseller>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn restore(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<ApiResponse<Reseller>> {
    let id = ResellerId::from_uuid(id);
    let data = state.tenants.restore_reseller(&actor, id, &client).await?;
    Ok(ApiResponse { data })
}

/// Close a reseller that has no open customers or resellers. Keeps all data.
///
/// With an API key only if another portal sells and bills. Ends its total, which restoring does
/// not bring back.
#[utoipa::path(post, path = "/api/v1/resellers/{id}/close", tag = "resellers",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Reseller>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn close(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<ApiResponse<Reseller>> {
    let id = ResellerId::from_uuid(id);
    let data = state.tenants.close_reseller(&actor, id, &client).await?;
    Ok(ApiResponse { data })
}
