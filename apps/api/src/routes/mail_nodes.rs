use axum::{extract::State, http::StatusCode};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_core::MailNodeId;
use resellermail_nodes::{MailNode, NodeChange, NodeStatus, Queue, QueueFilter};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};

use crate::{
    app::AppState,
    error::Result,
    extract::{Body, Caller, ClientInfo, Id, Params, QueuedId, SignedIn, page_request, present},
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
    state.limits.check(limits::LIST, &who).await?;
    Ok(ListResponse {
        data: state.nodes.list(&actor).await?,
        page: PageInfo { next_cursor: None },
    })
}

/// One mail server.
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

/// Absent fields stay as they are, `null` empties one.
#[derive(Deserialize, ToSchema)]
pub struct ChangeMailNode {
    /// 1 to 100 characters.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>)]
    region: Option<Option<String>>,
    /// In production only a public address.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>)]
    ipv4: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>)]
    ipv6: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<i32>, minimum = 0)]
    max_domains: Option<Option<i32>>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<i32>, minimum = 0)]
    max_mailboxes: Option<Option<i32>>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<i64>, minimum = 1)]
    storage_bytes: Option<Option<i64>>,
    /// `new` to `active`, and between `active`, `maintenance` and `draining` one
    /// step at a time.
    status: Option<NodeStatus>,
}

/// Describe a mail server, set its limits, or change what it is used for.
#[utoipa::path(patch, path = "/api/v1/mail-nodes/{id}", tag = "mail nodes",
    params(("id" = Uuid, Path)), request_body = ChangeMailNode, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<MailNode>), (status = 400, body = ApiError),
              (status = 401, body = ApiError), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError),
              (status = 503, body = ApiError)))]
pub async fn change(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<ChangeMailNode>,
) -> Result<ApiResponse<MailNode>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAIL_NODE, &who).await?;
    let change = NodeChange {
        region: body.region,
        ipv4: body.ipv4,
        ipv6: body.ipv6,
        max_domains: body.max_domains,
        max_mailboxes: body.max_mailboxes,
        storage_bytes: body.storage_bytes,
        status: body.status,
    };
    let id = MailNodeId::from_uuid(id);
    let data = state.nodes.change(&actor, id, change, &client).await?;
    Ok(ApiResponse { data })
}

/// Remove a mail server for good. Its history stays.
///
/// Only a server that is `draining` or `new`, without domains and unfinished moves,
/// and whose latest check is recent and found an empty mail queue. The name cannot
/// be used again.
#[utoipa::path(delete, path = "/api/v1/mail-nodes/{id}", tag = "mail nodes",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 204), (status = 401, body = ApiError), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 429, body = ApiError), (status = 503, body = ApiError)))]
pub async fn remove(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<StatusCode> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAIL_NODE, &who).await?;
    let id = MailNodeId::from_uuid(id);
    state.nodes.remove(&actor, id, &client).await?;
    Ok(StatusCode::NO_CONTENT)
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
