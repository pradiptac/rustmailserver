use axum::{extract::State, http::StatusCode};
use resellermail_api_common::{ApiError, ApiResponse};
use resellermail_auth::Confirm;
use resellermail_core::Client;
use resellermail_rbac::{Identity, Permission};
use resellermail_users::{NewTenant, User};
use serde::Deserialize;
use utoipa::ToSchema;

use crate::{
    app::AppState,
    confirm::confirmed_by_people,
    error::Result,
    extract::{Body, Caller, ClientInfo, Id},
    limits,
};

#[derive(Deserialize, ToSchema)]
pub struct FirstAdministrator {
    email: String,
    /// What stands before the `@` if absent.
    display_name: Option<String>,
    /// Your own password, see `CONFIRMATION_NEEDED`. Not with an API key.
    confirm: Option<Confirm>,
}

/// Invite the one who will administer a new customer.
///
/// Only while nobody administers it yet. The same address again gets a new link and the answer
/// is `200`; another address takes the place of an invitation that nobody has accepted. Also for
/// API keys that may give plans, which can do nothing else with users.
#[utoipa::path(post, path = "/api/v1/customers/{id}/first-administrator", tag = "customers",
    params(("id" = Uuid, Path)), request_body = FirstAdministrator,
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 201, body = ApiResponse<User>), (status = 200, body = ApiResponse<User>),
              (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 409, body = ApiError), (status = 422, body = ApiError)))]
pub async fn of_customer(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<FirstAdministrator>,
) -> Result<(StatusCode, ApiResponse<User>)> {
    invite(&state, &actor, NewTenant::Customer(id), body, &client).await
}

/// Invite the one who will administer a new reseller. As for a customer.
#[utoipa::path(post, path = "/api/v1/resellers/{id}/first-administrator", tag = "resellers",
    params(("id" = Uuid, Path)), request_body = FirstAdministrator,
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 201, body = ApiResponse<User>), (status = 200, body = ApiResponse<User>),
              (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 409, body = ApiError), (status = 422, body = ApiError)))]
pub async fn of_reseller(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<FirstAdministrator>,
) -> Result<(StatusCode, ApiResponse<User>)> {
    invite(&state, &actor, NewTenant::Reseller(id), body, &client).await
}

async fn invite(
    state: &AppState,
    actor: &Identity,
    tenant: NewTenant,
    body: FirstAdministrator,
    client: &Client,
) -> Result<(StatusCode, ApiResponse<User>)> {
    let given = body.confirm.as_ref();
    confirmed_by_people(state, actor, Permission::PlansAssign, given, client).await?;
    let who = actor.user_id.to_string();
    state.limits.check(limits::INVITE, &who).await?;
    let name = body.display_name.as_deref();
    let (user, new) = state
        .users
        .first_administrator(actor, tenant, &body.email, name, client)
        .await?;
    let status = if new {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, ApiResponse { data: user }))
}
