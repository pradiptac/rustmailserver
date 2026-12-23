use axum::{extract::State, http::StatusCode};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_core::MailNodeId;
use resellermail_nodes::{MailNode, Queue, QueueFilter};
use serde::Deserialize;
use utoipa::IntoParams;

use crate::{
    app::AppState,
    error::Result,
    extract::{Caller, ClientInfo, Id, Params, QueuedId, SignedIn, page_request},
    limits,
};

/// All mail servers and their state, by name. Always one page.
#[utoipa::path(get, path = "/api/v1/mail-nodes", tag = "mail nodes",
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<MailNode>), (status = 403, body = ApiError)))]
pub async fn list(
    State(state): State<AppState>,
    Caller(actor): Caller,
) -> Result<ListResponse<MailNode>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::SEARCH, &who).await?;
    Ok(ListResponse {
        data: state.nodes.list(&actor).await?,
        page: PageInfo { next_cursor: None },
    })
}

#[utoipa::path(get, path = "/api/v1/mail-nodes/{id}", tag = "mail nodes",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<MailNode>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<MailNode>> {
    let data = state.nodes.get(&actor, MailNodeId::from_uuid(id)).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct QueueParams {
    /// 1 to 200, 50 by default.
    limit: Option<i64>,
    /// Part of the address of the sender or of a recipient, in any case.
    address: Option<String>,
}

/// Messages waiting for delivery, without subject and content.
///
/// The messages whose next attempt comes first are returned, at most `limit`.
/// There is no cursor, because the queue changes all the time: use `address` to
/// narrow the result. `total` counts all matching messages. Each call is written
/// to the audit log.
#[utoipa::path(get, path = "/api/v1/mail-nodes/{id}/queue", tag = "mail nodes",
    params(("id" = Uuid, Path), QueueParams), security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Queue>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError), (status = 503, body = ApiError)))]
pub async fn queue(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Params(params): Params<QueueParams>,
) -> Result<ApiResponse<Queue>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::QUEUE, &who).await?;
    let filter = QueueFilter {
        address: params.address,
        limit: page_request(params.limit, None)?.limit,
    };
    let id = MailNodeId::from_uuid(id);
    let data = state.nodes.queue(&actor, id, filter, &client).await?;
    Ok(ApiResponse { data })
}

/// Try to deliver a waiting message now.
#[utoipa::path(post, path = "/api/v1/mail-nodes/{id}/queue/{message}/retry", tag = "mail nodes",
    params(("id" = Uuid, Path), ("message" = String, Path)), security(("access_token" = [])),
    responses((status = 204), (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 409, body = ApiError), (status = 503, body = ApiError)))]
pub async fn retry(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    QueuedId(id, message): QueuedId,
) -> Result<StatusCode> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::QUEUE, &who).await?;
    let id = MailNodeId::from_uuid(id);
    state.nodes.retry(&actor, id, &message, &client).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Remove a waiting message for good. Its sender is not told.
#[utoipa::path(delete, path = "/api/v1/mail-nodes/{id}/queue/{message}", tag = "mail nodes",
    params(("id" = Uuid, Path), ("message" = String, Path)), security(("access_token" = [])),
    responses((status = 204), (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 409, body = ApiError), (status = 503, body = ApiError)))]
pub async fn cancel(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    QueuedId(id, message): QueuedId,
) -> Result<StatusCode> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::QUEUE, &who).await?;
    let id = MailNodeId::from_uuid(id);
    state.nodes.cancel(&actor, id, &message, &client).await?;
    Ok(StatusCode::NO_CONTENT)
}
