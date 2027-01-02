use axum::{extract::State, http::StatusCode};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_core::CustomerId;
use resellermail_tenants::{Customer, CustomerFilter, NewCustomer, TenantStatus};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use super::resellers::{ChangeTenant, Suspend};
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
    status: Option<TenantStatus>,
    /// Only customers directly under this reseller.
    reseller: Option<Uuid>,
    /// Part of the name, in any case.
    search: Option<String>,
    /// Exactly this number of another portal. Only for the platform.
    external_id: Option<String>,
}

/// Customers in your scope, newest first.
#[utoipa::path(get, path = "/api/v1/customers", tag = "customers", params(ListParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<Customer>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn list(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Params(params): Params<ListParams>,
) -> Result<ListResponse<Customer>> {
    let who = actor.user_id.to_string();
    state
        .limits
        .check(limits::reading(params.search.as_deref()), &who)
        .await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = CustomerFilter {
        status: params.status,
        reseller: params.reseller,
        search: params.search.filter(|text| !text.is_empty()),
        external_id: params.external_id,
    };
    let page = state.tenants.customers(&actor, &filter, page).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

#[derive(Deserialize, ToSchema)]
pub struct CreateCustomer {
    /// Your own tenant if absent.
    reseller: Option<Uuid>,
    name: String,
    contact_email: Option<String>,
    contact_phone: Option<String>,
    /// Your own number for it, only for the platform: 1 to 100 letters, digits and signs. A
    /// second request with the same one makes no second customer: `409`, and
    /// `fields.external_id` is the ID of the first.
    external_id: Option<String>,
}

/// Create a customer.
#[utoipa::path(post, path = "/api/v1/customers", tag = "customers", request_body = CreateCustomer,
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 201, body = ApiResponse<Customer>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn create(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Body(body): Body<CreateCustomer>,
) -> Result<(StatusCode, ApiResponse<Customer>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::CREATE, &who).await?;
    let new = NewCustomer {
        reseller: body.reseller,
        name: body.name,
        contact_email: body.contact_email,
        contact_phone: body.contact_phone,
        external_id: body.external_id,
    };
    let data = state.tenants.create_customer(&actor, new, &client).await?;
    Ok((StatusCode::CREATED, ApiResponse { data }))
}

/// One customer.
#[utoipa::path(get, path = "/api/v1/customers/{id}", tag = "customers",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Customer>), (status = 404, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<Customer>> {
    let id = CustomerId::from_uuid(id);
    let data = state.tenants.customer(&actor, id).await?;
    Ok(ApiResponse { data })
}

/// Change name or contact. Absent fields stay as they are.
#[utoipa::path(patch, path = "/api/v1/customers/{id}", tag = "customers",
    params(("id" = Uuid, Path)), request_body = ChangeTenant, security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Customer>), (status = 404, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn change(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<ChangeTenant>,
) -> Result<ApiResponse<Customer>> {
    let id = CustomerId::from_uuid(id);
    let data = state
        .tenants
        .change_customer(&actor, id, body.into(), &client)
        .await?;
    Ok(ApiResponse { data })
}

/// Stop sign-in for the customer's users.
#[utoipa::path(post, path = "/api/v1/customers/{id}/suspend", tag = "customers",
    params(("id" = Uuid, Path)), request_body = Suspend, security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Customer>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn suspend(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<Suspend>,
) -> Result<ApiResponse<Customer>> {
    let id = CustomerId::from_uuid(id);
    let data = state
        .tenants
        .suspend_customer(&actor, id, body.reason, &client)
        .await?;
    Ok(ApiResponse { data })
}

/// Undo a suspension or closure.
#[utoipa::path(post, path = "/api/v1/customers/{id}/restore", tag = "customers",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Customer>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn restore(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<ApiResponse<Customer>> {
    let id = CustomerId::from_uuid(id);
    let data = state.tenants.restore_customer(&actor, id, &client).await?;
    Ok(ApiResponse { data })
}

/// Close a customer. Keeps all data, but ends the plan or subscription.
///
/// With an API key only if another portal sells and bills, because what was paid is lost.
/// Restoring does not bring the plan back.
#[utoipa::path(post, path = "/api/v1/customers/{id}/close", tag = "customers",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Customer>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn close(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<ApiResponse<Customer>> {
    let id = CustomerId::from_uuid(id);
    let data = state.tenants.close_customer(&actor, id, &client).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct EraseCustomer {
    /// Its name exactly as shown, to be sure.
    name: String,
    /// For the audit log, 10 to 500 characters. It stays, so it names nobody.
    reason: String,
}

/// Erase the personal data of a closed customer. Only for the platform, and for good.
///
/// Its name, contact, users and their sign-ins go, and the names in the audit log. Invoices,
/// payments and the addresses on them stay, because the law wants them kept. The customer
/// must have no domain, mailbox or forwarding address any more. It is done within minutes:
/// `erased_at` says when.
#[utoipa::path(post, path = "/api/v1/customers/{id}/erase", tag = "customers",
    params(("id" = Uuid, Path)), request_body = EraseCustomer, security(("access_token" = [])),
    responses((status = 202, body = ApiResponse<Customer>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn erase(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<EraseCustomer>,
) -> Result<(StatusCode, ApiResponse<Customer>)> {
    let id = CustomerId::from_uuid(id);
    let data = state
        .tenants
        .erase_customer(&actor, id, &body.name, &body.reason, &client)
        .await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

#[derive(Deserialize, ToSchema)]
pub struct MoveCustomer {
    /// New reseller, or `null` for the platform. Must be present, so that a
    /// forgotten field does not move anything.
    #[serde(deserialize_with = "Option::deserialize")]
    #[schema(required)]
    reseller: Option<Uuid>,
}

/// Give a customer to another reseller, with users and history. The previous
/// reseller loses access at once.
#[utoipa::path(post, path = "/api/v1/customers/{id}/move", tag = "customers",
    params(("id" = Uuid, Path)), request_body = MoveCustomer, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Customer>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn move_to(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<MoveCustomer>,
) -> Result<ApiResponse<Customer>> {
    let id = CustomerId::from_uuid(id);
    let data = state
        .tenants
        .move_customer(&actor, id, body.reseller, &client)
        .await?;
    Ok(ApiResponse { data })
}
