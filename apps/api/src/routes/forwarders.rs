use axum::{extract::State, http::StatusCode};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_auth::Confirm;
use resellermail_mailboxes::{Forwarder, ForwarderFilter, ForwarderKind, NewForwarder};
use resellermail_rbac::Permission;
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::{
    app::AppState,
    confirm::{OnlyConfirm, confirmed_by_people},
    error::Result,
    extract::{Body, Caller, ClientInfo, Id, IdempotencyKey, MaybeBody, Params, page_request},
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
    /// Lists have a page of their own, but `/lists` shows their members.
    kind: Option<ForwarderKind>,
    /// Part of the address, in any case.
    search: Option<String>,
}

/// Forwarding addresses and lists in your scope, newest first.
#[utoipa::path(get, path = "/api/v1/forwarders", tag = "forwarders", params(ListParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<Forwarder>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn list(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Params(params): Params<ListParams>,
) -> Result<ListResponse<Forwarder>> {
    let who = actor.user_id.to_string();
    state
        .limits
        .check(limits::reading(params.search.as_deref()), &who)
        .await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = ForwarderFilter {
        kind: params.kind,
        customer: params.customer,
        reseller: params.reseller,
        domain: params.domain,
        search: params.search.filter(|text| !text.is_empty()),
    };
    let page = state.mailboxes.forwarders(&actor, &filter, page).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

#[derive(Deserialize, ToSchema)]
pub struct CreateForwarder {
    /// Complete address in an active domain. It has no mailbox of its own.
    address: String,
    /// One to five complete addresses, here or elsewhere. None may be a
    /// forwarding address of the same customer.
    destinations: Vec<String>,
    /// Your own password, see `CONFIRMATION_NEEDED`. Not needed for ten minutes after the last
    /// time, nor with an API key.
    confirm: Option<Confirm>,
}

/// Create a forwarding address.
///
/// `Idempotency-Key` works as for mailboxes.
#[utoipa::path(post, path = "/api/v1/forwarders", tag = "forwarders",
    params(("Idempotency-Key" = Option<String>, Header)), request_body = CreateForwarder,
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 202, body = ApiResponse<Forwarder>), (status = 403, body = ApiError),
              (status = 409, body = ApiError), (status = 422, body = ApiError)))]
pub async fn create(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    IdempotencyKey(key): IdempotencyKey,
    Body(body): Body<CreateForwarder>,
) -> Result<(StatusCode, ApiResponse<Forwarder>)> {
    confirmed_by_people(
        &state,
        &actor,
        Permission::MailboxesManage,
        body.confirm.as_ref(),
        &client,
    )
    .await?;
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX, &who).await?;
    let new = NewForwarder {
        address: body.address,
        destinations: body.destinations,
    };
    let data = state
        .mailboxes
        .create_forwarder(&actor, new, key.as_deref(), &client)
        .await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

/// One forwarding address.
#[utoipa::path(get, path = "/api/v1/forwarders/{id}", tag = "forwarders",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Forwarder>), (status = 404, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<Forwarder>> {
    let data = state.mailboxes.forwarder(&actor, id).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct ChangeForwarder {
    /// Replaces all destinations.
    destinations: Vec<String>,
    /// Your own password, see `CONFIRMATION_NEEDED`. Needed to add one, except with an API key
    /// or within ten minutes after the last time.
    confirm: Option<Confirm>,
}

/// Change where a forwarding address sends mail. A list is changed under `/lists`.
#[utoipa::path(patch, path = "/api/v1/forwarders/{id}", tag = "forwarders",
    params(("id" = Uuid, Path)), request_body = ChangeForwarder, security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Forwarder>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn change(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<ChangeForwarder>,
) -> Result<ApiResponse<Forwarder>> {
    let mailboxes = &state.mailboxes;
    if mailboxes
        .adds_destinations(&actor, id, &body.destinations)
        .await?
    {
        let given = body.confirm.as_ref();
        confirmed_by_people(&state, &actor, Permission::MailboxesManage, given, &client).await?;
    }
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let data = state
        .mailboxes
        .set_destinations(&actor, id, &body.destinations, &client)
        .await?;
    Ok(ApiResponse { data })
}

/// Delete a forwarding address.
///
/// It is `deleting` until the mail server has removed it.
#[utoipa::path(delete, path = "/api/v1/forwarders/{id}", tag = "forwarders",
    params(("id" = Uuid, Path)), request_body = Option<OnlyConfirm>, security(("access_token" = []), ("api_key" = [])),
    responses((status = 204), (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 409, body = ApiError)))]
pub async fn delete(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    MaybeBody(body): MaybeBody<OnlyConfirm>,
) -> Result<StatusCode> {
    let given = body.and_then(|body| body.confirm);
    confirmed_by_people(
        &state,
        &actor,
        Permission::MailboxesManage,
        given.as_ref(),
        &client,
    )
    .await?;
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    state
        .mailboxes
        .delete_forwarder(&actor, id, &client)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
