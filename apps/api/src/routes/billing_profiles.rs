use axum::extract::State;
use resellermail_api_common::{ApiError, ApiResponse};
use resellermail_billing::{gstin::Party, profiles};

use crate::{
    app::AppState,
    error::Result,
    extract::{Body, Caller, ClientInfo, Id, SignedIn},
    limits,
};

/// Name, address and GSTIN for the invoices of a reseller or a customer. The ID
/// is the one of the reseller or customer. `null` until someone has entered it.
#[utoipa::path(get, path = "/api/v1/billing-profiles/{id}", tag = "billing",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Option<Party>>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<Option<Party>>> {
    let data = profiles::get(state.auth.db(), &actor, id).await?;
    Ok(ApiResponse { data })
}

/// Enter or replace name, address and GSTIN.
///
/// A GSTIN must be from the given state. Another state changes the tax of what
/// is charged from then on; existing charges and documents stay as they are.
#[utoipa::path(put, path = "/api/v1/billing-profiles/{id}", tag = "billing",
    params(("id" = Uuid, Path)), request_body = Party, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Party>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 422, body = ApiError)))]
pub async fn put(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<Party>,
) -> Result<ApiResponse<Party>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::CREATE, &who).await?;
    let data = profiles::put(state.auth.db(), &actor, id, body, &client).await?;
    Ok(ApiResponse { data })
}
