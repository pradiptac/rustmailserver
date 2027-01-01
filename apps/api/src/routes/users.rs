use axum::{extract::State, http::StatusCode};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_auth::Confirm;
use resellermail_core::UserId;
use resellermail_rbac::{Permission, Role};
use resellermail_tenants::TenantRef;
use resellermail_users::{
    GrantableRole, Invitation, User, UserFilter, UserPermissions, UserStatus,
};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use super::account::Ended;
use crate::{
    app::AppState,
    confirm::{OnlyConfirm, confirmed},
    error::Result,
    extract::{Body, ClientInfo, Id, MaybeBody, Params, SignedIn, page_request},
    limits,
};

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    status: Option<UserStatus>,
    /// Only users of this reseller, without those of its customers.
    reseller: Option<Uuid>,
    /// Only users of this customer.
    customer: Option<Uuid>,
    role: Option<Role>,
    /// Part of the address or the name, in any case.
    search: Option<String>,
}

/// Users in your scope, newest first.
#[utoipa::path(get, path = "/api/v1/users", tag = "users", params(ListParams),
    security(("access_token" = [])),
    responses((status = 200, body = ListResponse<User>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError)))]
pub async fn list(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Params(params): Params<ListParams>,
) -> Result<ListResponse<User>> {
    let who = actor.user_id.to_string();
    state
        .limits
        .check(limits::reading(params.search.as_deref()), &who)
        .await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = UserFilter {
        status: params.status,
        role: params.role,
        reseller: params.reseller,
        customer: params.customer,
        search: params.search.filter(|text| !text.is_empty()),
    };
    let page = state.users.list(&actor, &filter, page).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

#[derive(Deserialize, ToSchema)]
pub struct InviteUser {
    email: String,
    display_name: String,
    role: Role,
    /// Your own tenant if absent.
    tenant: Option<TenantRef>,
    /// Your own password, see `CONFIRMATION_NEEDED`. Not needed for ten minutes after the last
    /// time.
    confirm: Option<Confirm>,
}

/// Invite a user by email.
#[utoipa::path(post, path = "/api/v1/users", tag = "users", request_body = InviteUser,
    security(("access_token" = [])),
    responses((status = 201, body = ApiResponse<User>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn invite(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Body(body): Body<InviteUser>,
) -> Result<(StatusCode, ApiResponse<User>)> {
    let given = body.confirm.as_ref();
    confirmed(&state, &actor, Permission::UsersManage, given, &client).await?;
    let who = actor.user_id.to_string();
    state.limits.check(limits::INVITE, &who).await?;
    let invitation = Invitation {
        email: body.email,
        display_name: body.display_name,
        role: body.role,
        tenant: body.tenant,
    };
    let user = state.users.invite(&actor, invitation, &client).await?;
    Ok((StatusCode::CREATED, ApiResponse { data: user }))
}

/// One user.
#[utoipa::path(get, path = "/api/v1/users/{id}", tag = "users", params(("id" = Uuid, Path)),
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<User>), (status = 404, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Id(id): Id,
) -> Result<ApiResponse<User>> {
    let user = state.users.get(&actor, UserId::from_uuid(id)).await?;
    Ok(ApiResponse { data: user })
}

#[derive(Deserialize, ToSchema)]
pub struct RenameUser {
    display_name: String,
}

/// Rename a user.
#[utoipa::path(patch, path = "/api/v1/users/{id}", tag = "users", params(("id" = Uuid, Path)),
    request_body = RenameUser, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<User>), (status = 404, body = ApiError)))]
pub async fn rename(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<RenameUser>,
) -> Result<ApiResponse<User>> {
    let id = UserId::from_uuid(id);
    let user = state
        .users
        .rename(&actor, id, &body.display_name, &client)
        .await?;
    Ok(ApiResponse { data: user })
}

/// Cancel an invitation that was not accepted. Deletes the user, so that the
/// address can be invited again.
#[utoipa::path(delete, path = "/api/v1/users/{id}", tag = "users", params(("id" = Uuid, Path)),
    security(("access_token" = [])),
    responses((status = 204), (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn cancel_invitation(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<StatusCode> {
    state
        .users
        .cancel_invitation(&actor, UserId::from_uuid(id), &client)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
pub struct SetPermissions {
    /// Everything this person gets on top of the role. An empty list removes all.
    permissions: Vec<Permission>,
    /// Your own password, see `CONFIRMATION_NEEDED`. Not needed for ten minutes after the last
    /// time.
    confirm: Option<Confirm>,
}

/// Set the permissions of a staff member.
/// What this person was given on top of the role, and what you could give.
#[utoipa::path(get, path = "/api/v1/users/{id}/permissions", tag = "users",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<UserPermissions>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn permissions(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Id(id): Id,
) -> Result<ApiResponse<UserPermissions>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let id = UserId::from_uuid(id);
    let data = state.users.permissions(&actor, id).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct RoleParams {
    /// For users of this reseller. Your own tenant without both.
    reseller: Option<Uuid>,
    /// For users of this customer.
    customer: Option<Uuid>,
}

/// The roles that you can give in a tenant, by invitation or by change.
#[utoipa::path(get, path = "/api/v1/roles", tag = "users", params(RoleParams),
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Vec<GrantableRole>>),
              (status = 401, body = ApiError), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn roles(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Params(params): Params<RoleParams>,
) -> Result<ApiResponse<Vec<GrantableRole>>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let tenant = (params.reseller, params.customer);
    let data = state.users.roles(&actor, tenant).await?;
    Ok(ApiResponse { data })
}

/// Set the personal permissions of a user.
#[utoipa::path(put, path = "/api/v1/users/{id}/permissions", tag = "users",
    params(("id" = Uuid, Path)), request_body = SetPermissions, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<User>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 422, body = ApiError)))]
pub async fn set_permissions(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<SetPermissions>,
) -> Result<ApiResponse<User>> {
    let given = body.confirm.as_ref();
    confirmed(&state, &actor, Permission::UsersManage, given, &client).await?;
    let id = UserId::from_uuid(id);
    let user = state
        .users
        .set_permissions(&actor, id, &body.permissions, &client)
        .await?;
    Ok(ApiResponse { data: user })
}

#[derive(Deserialize, ToSchema)]
pub struct SetRole {
    role: Role,
    /// Your own password, see `CONFIRMATION_NEEDED`. Not needed for ten minutes after the last
    /// time.
    confirm: Option<Confirm>,
}

/// Change a user's role. Ends the user's sessions.
#[utoipa::path(put, path = "/api/v1/users/{id}/role", tag = "users", params(("id" = Uuid, Path)),
    request_body = SetRole, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<User>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn set_role(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<SetRole>,
) -> Result<ApiResponse<User>> {
    let given = body.confirm.as_ref();
    confirmed(&state, &actor, Permission::UsersManage, given, &client).await?;
    let id = UserId::from_uuid(id);
    let user = state.users.set_role(&actor, id, body.role, &client).await?;
    Ok(ApiResponse { data: user })
}

/// Block a user at once and end their sessions.
#[utoipa::path(post, path = "/api/v1/users/{id}/block", tag = "users",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<User>), (status = 404, body = ApiError),
              (status = 409, body = ApiError)))]
pub async fn block(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<ApiResponse<User>> {
    let user = state
        .users
        .block(&actor, UserId::from_uuid(id), &client)
        .await?;
    Ok(ApiResponse { data: user })
}

/// Let a blocked user sign in again.
#[utoipa::path(post, path = "/api/v1/users/{id}/restore", tag = "users",
    params(("id" = Uuid, Path)), request_body = Option<OnlyConfirm>, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<User>), (status = 404, body = ApiError)))]
pub async fn restore(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    MaybeBody(body): MaybeBody<OnlyConfirm>,
) -> Result<ApiResponse<User>> {
    let given = body.and_then(|body| body.confirm);
    let needs = Permission::UsersManage;
    confirmed(&state, &actor, needs, given.as_ref(), &client).await?;
    let user = state
        .users
        .restore(&actor, UserId::from_uuid(id), &client)
        .await?;
    Ok(ApiResponse { data: user })
}

/// Send a new invitation; the old link stops working.
#[utoipa::path(post, path = "/api/v1/users/{id}/invitation", tag = "users",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 202), (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn invite_again(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<StatusCode> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::INVITE, &who).await?;
    state
        .users
        .invite_again(&actor, UserId::from_uuid(id), &client)
        .await?;
    Ok(StatusCode::ACCEPTED)
}

/// Remove a user's second factor, for example after a lost phone.
#[utoipa::path(post, path = "/api/v1/users/{id}/mfa/reset", tag = "users",
    params(("id" = Uuid, Path)), request_body = Option<OnlyConfirm>,
    security(("access_token" = [])),
    responses((status = 204), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
pub async fn reset_mfa(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    MaybeBody(body): MaybeBody<OnlyConfirm>,
) -> Result<StatusCode> {
    let given = body.and_then(|body| body.confirm);
    confirmed(
        &state,
        &actor,
        Permission::UsersSupport,
        given.as_ref(),
        &client,
    )
    .await?;
    state
        .users
        .reset_mfa(&actor, UserId::from_uuid(id), &client)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// End all sessions of a user.
#[utoipa::path(delete, path = "/api/v1/users/{id}/sessions", tag = "users",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Ended>), (status = 404, body = ApiError)))]
pub async fn end_sessions(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<ApiResponse<Ended>> {
    let ended = state
        .users
        .end_sessions(&actor, UserId::from_uuid(id), &client)
        .await?;
    Ok(ApiResponse {
        data: Ended { ended },
    })
}
