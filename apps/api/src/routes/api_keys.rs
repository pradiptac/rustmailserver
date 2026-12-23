use axum::{extract::State, http::StatusCode};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_auth::{ApiKey, NewApiKey};
use resellermail_core::ApiKeyId;
use resellermail_rbac::Permission;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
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
pub struct ListParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    /// Keys of this user, whom you manage. Your own if absent.
    user: Option<Uuid>,
}

/// API keys, newest first, also expired and revoked ones.
#[utoipa::path(get, path = "/api/v1/api-keys", tag = "api keys", params(ListParams),
    security(("access_token" = [])),
    responses((status = 200, body = ListResponse<ApiKey>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn list(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Params(params): Params<ListParams>,
) -> Result<ListResponse<ApiKey>> {
    let page = page_request(params.limit, params.cursor)?;
    let page = state.auth.api_keys(&actor, params.user, page).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

#[derive(Deserialize, ToSchema)]
pub struct CreateApiKey {
    name: String,
    /// Not possible: users, API keys, the mail queue, and changing prices,
    /// wallets or subscriptions.
    permissions: Vec<Permission>,
    /// At most 20 addresses or networks, such as `192.0.2.7` or `2001:db8::/32`.
    /// Usable from everywhere if empty.
    #[serde(default)]
    networks: Vec<String>,
    /// At most one year from now.
    #[serde(with = "time::serde::rfc3339")]
    expires_at: time::OffsetDateTime,
    /// Your own password.
    #[schema(value_type = String, format = Password)]
    password: SecretString,
    /// Needed if you use two-step verification.
    code: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct CreatedApiKey {
    /// Shown only now. Send it as `Authorization: Bearer rm_live_...`.
    key: String,
    #[serde(flatten)]
    info: ApiKey,
}

/// Create an API key that acts for you.
///
/// It can do what you choose here and what you may do yourself at the time. It
/// never works for your own account, passwords of existing mailboxes, users,
/// other API keys or money. All your keys are revoked when your password changes
/// or your two-step verification is reset. Customers need a plan with API access.
#[utoipa::path(post, path = "/api/v1/api-keys", tag = "api keys", request_body = CreateApiKey,
    security(("access_token" = [])),
    responses((status = 201, body = ApiResponse<CreatedApiKey>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn create(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Body(body): Body<CreateApiKey>,
) -> Result<(StatusCode, ApiResponse<CreatedApiKey>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::CONFIRM, &who).await?;
    let new = NewApiKey {
        name: body.name,
        permissions: body.permissions,
        networks: body.networks,
        expires_at: body.expires_at,
        password: body.password,
        code: body.code,
    };
    let (info, key) = state.auth.create_api_key(&actor, &new, &client).await?;
    let data = CreatedApiKey {
        key: key.expose_secret().to_owned(),
        info,
    };
    Ok((StatusCode::CREATED, ApiResponse { data }))
}

/// Revoke an API key of your own or of a user you manage. Works at once and
/// cannot be undone.
#[utoipa::path(delete, path = "/api/v1/api-keys/{id}", tag = "api keys",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 204), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
pub async fn revoke(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<StatusCode> {
    let id = ApiKeyId::from_uuid(id);
    state.auth.revoke_api_key(&actor, id, &client).await?;
    Ok(StatusCode::NO_CONTENT)
}
