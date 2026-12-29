//! What a company asks of its people when they sign in to a portal.

use axum::extract::State;
use resellermail_api_common::{ApiError, ApiResponse};
use resellermail_auth::Confirm;
use resellermail_core::Client;
use resellermail_rbac::{Identity, Permission};
use resellermail_users::{NewPortalRules, PortalRules, RulesOf, TwoStep};
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    app::AppState,
    confirm::confirmed,
    error::Result,
    extract::{Body, ClientInfo, Id, SignedIn},
    limits,
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(of_customer, set_of_customer))
        .routes(routes!(of_reseller, set_of_reseller))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SetPortalRules {
    two_step: TwoStep,
    /// At most 20 networks or addresses, with yours unless you are above the company. Empty:
    /// from everywhere.
    networks: Vec<String>,
    /// Your own password, see `CONFIRMATION_NEEDED`. Not needed for ten minutes after the last
    /// time.
    confirm: Option<Confirm>,
}

async fn show(
    state: &AppState,
    actor: &Identity,
    of: RulesOf,
    client: &Client,
) -> Result<ApiResponse<PortalRules>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let data = state.users.portal_rules(actor, of, client).await?;
    Ok(ApiResponse { data })
}

async fn set(
    state: &AppState,
    actor: &Identity,
    of: RulesOf,
    body: SetPortalRules,
    client: &Client,
) -> Result<ApiResponse<PortalRules>> {
    let given = body.confirm.as_ref();
    confirmed(state, actor, Permission::UsersManage, given, client).await?;
    let who = actor.user_id.to_string();
    state.limits.check(limits::OWN_DATA, &who).await?;
    let new = NewPortalRules {
        two_step: body.two_step,
        networks: body.networks,
    };
    let data = state
        .users
        .set_portal_rules(actor, of, &new, client)
        .await?;
    Ok(ApiResponse { data })
}

/// How the people of a customer sign in to the portal.
#[utoipa::path(get, path = "/api/v1/customers/{id}/sign-in-rules/portal", tag = "customers",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<PortalRules>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn of_customer(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<ApiResponse<PortalRules>> {
    show(&state, &actor, RulesOf::Customer(id), &client).await
}

/// Require two-step sign-in or certain networks from the people of a customer.
///
/// Works at once, also for open sessions and API keys. Never for people above the customer.
/// Needs an administrator of the customer, or somebody above it.
#[utoipa::path(put, path = "/api/v1/customers/{id}/sign-in-rules/portal", tag = "customers",
    params(("id" = Uuid, Path)), request_body = SetPortalRules, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<PortalRules>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn set_of_customer(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<SetPortalRules>,
) -> Result<ApiResponse<PortalRules>> {
    set(&state, &actor, RulesOf::Customer(id), body, &client).await
}

/// How the people of a reseller sign in to the portal.
///
/// Its customers and the resellers below it have rules of their own.
#[utoipa::path(get, path = "/api/v1/resellers/{id}/sign-in-rules/portal", tag = "resellers",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<PortalRules>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn of_reseller(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<ApiResponse<PortalRules>> {
    show(&state, &actor, RulesOf::Reseller(id), &client).await
}

/// Require two-step sign-in or certain networks from the people of a reseller.
///
/// Works at once, also for open sessions and API keys. Never for people above the reseller.
/// Needs an administrator of the reseller, or somebody above it.
#[utoipa::path(put, path = "/api/v1/resellers/{id}/sign-in-rules/portal", tag = "resellers",
    params(("id" = Uuid, Path)), request_body = SetPortalRules, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<PortalRules>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn set_of_reseller(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<SetPortalRules>,
) -> Result<ApiResponse<PortalRules>> {
    set(&state, &actor, RulesOf::Reseller(id), body, &client).await
}
