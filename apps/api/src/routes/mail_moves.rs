use axum::{extract::State, http::StatusCode};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_mail_moves::{Drain, Drained, Move, MoveDetail, MoveFilter, MoveStatus, NewMove};
use serde::Deserialize;
use time::OffsetDateTime;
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
    status: Option<MoveStatus>,
    /// The old or the new mail server.
    node: Option<Uuid>,
    domain: Option<Uuid>,
    /// Part of the name of the domain, in any case.
    search: Option<String>,
}

/// Moves of domains between mail servers, newest first.
#[utoipa::path(get, path = "/api/v1/mail-moves", tag = "mail moves", params(ListParams),
    security(("access_token" = [])),
    responses((status = 200, body = ListResponse<Move>), (status = 403, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn list(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Params(params): Params<ListParams>,
) -> Result<ListResponse<Move>> {
    let who = actor.user_id.to_string();
    state
        .limits
        .check(limits::reading(params.search.as_deref()), &who)
        .await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = MoveFilter {
        status: params.status,
        node: params.node,
        domain: params.domain,
        search: params.search.filter(|text| !text.is_empty()),
    };
    let page = state.moves.list(&actor, &filter, page).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

#[derive(Deserialize, ToSchema)]
#[schema(as = NewMailMove)]
pub struct Plan {
    domain: Uuid,
    /// Where it goes.
    mail_node: Uuid,
    /// RFC 3339. From then on nobody can use the mailboxes for up to an hour. At
    /// least 24 hours from now.
    #[serde(with = "time::serde::rfc3339")]
    close_at: OffsetDateTime,
    /// The customer agreed to less than 24 hours of notice.
    #[serde(default)]
    short_notice: bool,
}

/// Plan the move of a domain to another mail server.
///
/// The administrators of the customer receive an email with the time. The move
/// worker has to run then. 409 says what is missing: the domain must be active,
/// the new server in use and with room, and the DNS of the customer must show the
/// permanent mail names.
#[utoipa::path(post, path = "/api/v1/mail-moves", tag = "mail moves", request_body = Plan,
    security(("access_token" = [])),
    responses((status = 201, body = ApiResponse<MoveDetail>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn plan(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Body(body): Body<Plan>,
) -> Result<(StatusCode, ApiResponse<MoveDetail>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MOVE, &who).await?;
    let new = NewMove {
        domain: body.domain,
        mail_node: body.mail_node,
        close_at: body.close_at,
        short_notice: body.short_notice,
    };
    let data = state.moves.plan(&actor, new, &client).await?;
    Ok((StatusCode::CREATED, ApiResponse { data }))
}

/// One move with its progress and the result of the comparison.
#[utoipa::path(get, path = "/api/v1/mail-moves/{id}", tag = "mail moves",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<MoveDetail>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Id(id): Id,
) -> Result<ApiResponse<MoveDetail>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let data = state.moves.get(&actor, id).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
#[schema(as = ChangeMailMove)]
pub struct Change {
    #[serde(with = "time::serde::rfc3339")]
    close_at: OffsetDateTime,
    /// The customer agreed to less than 24 hours of notice.
    #[serde(default)]
    short_notice: bool,
}

/// Another time for a move that has not closed the domain yet.
///
/// The administrators of the customer receive another email.
#[utoipa::path(patch, path = "/api/v1/mail-moves/{id}", tag = "mail moves",
    params(("id" = Uuid, Path)), request_body = Change, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<MoveDetail>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn change(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<Change>,
) -> Result<ApiResponse<MoveDetail>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MOVE, &who).await?;
    let (close_at, short_notice) = (body.close_at, body.short_notice);
    let data = state
        .moves
        .change(&actor, id, close_at, short_notice, &client)
        .await?;
    Ok(ApiResponse { data })
}

/// Cancel a move.
///
/// Possible while its status is `planned`, `copying` or `closing`. The mailboxes
/// open again at once on the old server.
#[utoipa::path(post, path = "/api/v1/mail-moves/{id}/cancel", tag = "mail moves",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<MoveDetail>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn cancel(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<ApiResponse<MoveDetail>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::CANCEL_MOVE, &who).await?;
    let data = state.moves.cancel(&actor, id, &client).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct DrainMailNode {
    /// Mail servers that take the domains, wherever there is room.
    mail_nodes: Vec<Uuid>,
    /// When the first domains move. The others follow a day later each.
    #[serde(with = "time::serde::rfc3339")]
    close_at: OffsetDateTime,
    /// How many domains move on one day.
    per_day: u32,
    /// The customers agreed to less than 24 hours of notice.
    #[serde(default)]
    short_notice: bool,
}

/// Plan the move of all domains of a mail server that is draining.
///
/// Plans up to 200 domains; `more` says whether to repeat the request. Domains
/// that have a move already are left out. `left` lists those that cannot move, and
/// why.
#[utoipa::path(post, path = "/api/v1/mail-nodes/{id}/drain", tag = "mail moves",
    params(("id" = Uuid, Path)), request_body = DrainMailNode, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Drained>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn drain(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<DrainMailNode>,
) -> Result<ApiResponse<Drained>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MOVE, &who).await?;
    let drain = Drain {
        mail_nodes: body.mail_nodes,
        close_at: body.close_at,
        per_day: body.per_day,
        short_notice: body.short_notice,
    };
    let data = state.moves.drain(&actor, id, drain, &client).await?;
    Ok(ApiResponse { data })
}
