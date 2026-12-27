use axum::{extract::State, http::StatusCode};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_mailboxes::{ChangeList, ForwarderFilter, List, ListMembers, NewList};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use super::mailboxes::ChangeMembers;
use crate::{
    app::AppState,
    error::Result,
    extract::{Body, Caller, ClientInfo, Id, IdempotencyKey, Params, page_request},
    limits,
};

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    customer: Option<Uuid>,
    /// Its customers and those of all resellers below it.
    reseller: Option<Uuid>,
    domain: Option<Uuid>,
    /// Part of the address, in any case.
    search: Option<String>,
}

/// Lists in your scope, newest first.
#[utoipa::path(get, path = "/api/v1/lists", tag = "lists", params(ListParams),
    operation_id = "lists", security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<List>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn list(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Params(params): Params<ListParams>,
) -> Result<ListResponse<List>> {
    let who = actor.user_id.to_string();
    state
        .limits
        .check(limits::reading(params.search.as_deref()), &who)
        .await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = ForwarderFilter {
        kind: None,
        customer: params.customer,
        reseller: params.reseller,
        domain: params.domain,
        search: params.search.filter(|text| !text.is_empty()),
    };
    let page = state.mailboxes.lists(&actor, &filter, page).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

#[derive(Deserialize, ToSchema)]
pub struct CreateList {
    /// Complete address in an active domain. It has no mailbox of its own.
    address: String,
    /// Every mailbox of a person in the domain is a member, also those made later.
    #[serde(default)]
    everyone: bool,
    /// Only people of this customer may write to it. If absent: on with `everyone`, else off.
    internal_only: Option<bool>,
    /// Up to 500 mailboxes of the same domain. Not together with `everyone`.
    #[serde(default)]
    members: Vec<Uuid>,
    /// Up to five complete addresses elsewhere. None may be a list or a forwarding address
    /// of the same customer.
    #[serde(default)]
    destinations: Vec<String>,
}

/// Create a list: one address whose mail every member gets.
///
/// It counts as a forwarding address of its domain. `Idempotency-Key` works as for mailboxes.
#[utoipa::path(post, path = "/api/v1/lists", tag = "lists", operation_id = "create_list",
    params(("Idempotency-Key" = Option<String>, Header)), request_body = CreateList,
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 202, body = ApiResponse<List>), (status = 403, body = ApiError),
              (status = 409, body = ApiError), (status = 422, body = ApiError)))]
pub async fn create(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    IdempotencyKey(key): IdempotencyKey,
    Body(body): Body<CreateList>,
) -> Result<(StatusCode, ApiResponse<List>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX, &who).await?;
    let new = NewList {
        address: body.address,
        everyone: body.everyone,
        internal_only: body.internal_only,
        members: body.members,
        destinations: body.destinations,
    };
    let data = state
        .mailboxes
        .create_list(&actor, new, key.as_deref(), &client)
        .await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

/// One list.
#[utoipa::path(get, path = "/api/v1/lists/{id}", tag = "lists", operation_id = "list",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<List>), (status = 404, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<List>> {
    let data = state.mailboxes.mailing_list(&actor, id).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct ChangeListSettings {
    /// While it is on, the chosen members are kept, and they come back with `false`.
    everyone: Option<bool>,
    internal_only: Option<bool>,
    /// Replaces all addresses elsewhere.
    destinations: Option<Vec<String>>,
    /// Replaces all chosen members. Not while `everyone` is on or switched on.
    members: Option<Vec<Uuid>>,
}

/// Change the settings of a list. What is absent stays as it is.
#[utoipa::path(patch, path = "/api/v1/lists/{id}", tag = "lists", operation_id = "change_list",
    params(("id" = Uuid, Path)), request_body = ChangeListSettings,
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<List>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn change(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<ChangeListSettings>,
) -> Result<ApiResponse<List>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let changes = ChangeList {
        everyone: body.everyone,
        internal_only: body.internal_only,
        destinations: body.destinations,
        members: body.members,
    };
    let data = state
        .mailboxes
        .change_list(&actor, id, changes, &client)
        .await?;
    Ok(ApiResponse { data })
}

/// Delete a list. No mailbox is touched.
///
/// It is `deleting` until the mail server has removed it.
#[utoipa::path(delete, path = "/api/v1/lists/{id}", tag = "lists", operation_id = "delete_list",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 204), (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 409, body = ApiError)))]
pub async fn delete(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<StatusCode> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    state.mailboxes.delete_list(&actor, id, &client).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Mailboxes that get the mail of a list, by address.
#[utoipa::path(get, path = "/api/v1/lists/{id}/members", tag = "lists",
    operation_id = "list_members", params(("id" = Uuid, Path)),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<ListMembers>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn members(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<ListMembers>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let data = state.mailboxes.list_members(&actor, id).await?;
    Ok(ApiResponse { data })
}

/// Choose the mailboxes that get the mail of a list. Not while everybody does.
#[utoipa::path(put, path = "/api/v1/lists/{id}/members", tag = "lists",
    operation_id = "set_list_members", params(("id" = Uuid, Path)), request_body = ChangeMembers,
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<ListMembers>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn set_members(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<ChangeMembers>,
) -> Result<ApiResponse<ListMembers>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let data = state
        .mailboxes
        .set_list_members(&actor, id, &body.members, &client)
        .await?;
    Ok(ApiResponse { data })
}
