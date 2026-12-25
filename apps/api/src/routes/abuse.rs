use axum::{extract::State, http::StatusCode};
use resellermail_abuse::{
    BlocklistEntry, Case, CaseChange, CaseDetail, CaseFilter, CaseKind, CaseState, DmarcDay,
    NewBlock, Sending, Severity,
};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use crate::{
    app::AppState,
    error::Result,
    extract::{Body, Caller, ClientInfo, Id, Params, SignedIn, page_request},
    limits,
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list))
        .routes(routes!(get, change))
        .routes(routes!(close))
        .routes(routes!(block, lift))
        .routes(routes!(block_customer, lift_customer))
        .routes(routes!(sending))
        .routes(routes!(dmarc))
        .routes(routes!(blocklists))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    state: Option<CaseState>,
    kind: Option<CaseKind>,
    severity: Option<Severity>,
    customer: Option<Uuid>,
    /// Its customers and those of all resellers below it.
    reseller: Option<Uuid>,
    mailbox: Option<Uuid>,
}

/// Cases of abuse in your scope, newest first. Customers have no access.
#[utoipa::path(get, path = "/api/v1/abuse-cases", tag = "abuse", params(ListParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<Case>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn list(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Params(params): Params<ListParams>,
) -> Result<ListResponse<Case>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = CaseFilter {
        state: params.state,
        kind: params.kind,
        severity: params.severity,
        customer: params.customer,
        reseller: params.reseller,
        mailbox: params.mailbox,
    };
    let page = state.abuse.list(&actor, &filter, page).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

/// A case with its history and the figures of the mailbox.
#[utoipa::path(get, path = "/api/v1/abuse-cases/{id}", tag = "abuse",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<CaseDetail>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<CaseDetail>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let data = state.abuse.get(&actor, id).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct ChangeAbuseCase {
    /// Added to the history, 1 to 2000 characters. Whoever sees the case sees it.
    note: Option<String>,
    /// Whether only the platform can end the block. Only the platform decides that.
    platform_only: Option<bool>,
}

/// Add a note to a case, or decide who can end the block.
#[utoipa::path(patch, path = "/api/v1/abuse-cases/{id}", tag = "abuse",
    params(("id" = Uuid, Path)), request_body = ChangeAbuseCase,
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<CaseDetail>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn change(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<ChangeAbuseCase>,
) -> Result<ApiResponse<CaseDetail>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::ABUSE, &who).await?;
    let change = CaseChange {
        note: body.note,
        platform_only: body.platform_only,
    };
    let data = state.abuse.change(&actor, id, change, &client).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct CloseAbuseCase {
    /// What you found out, 1 to 2000 characters.
    note: Option<String>,
}

/// Close a case that needs nothing more.
///
/// What was counted until now opens no new one. The case of a blocked mailbox ends when
/// the mailbox is allowed to send again.
#[utoipa::path(post, path = "/api/v1/abuse-cases/{id}/close", tag = "abuse",
    params(("id" = Uuid, Path)), request_body = CloseAbuseCase,
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<CaseDetail>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn close(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<CloseAbuseCase>,
) -> Result<ApiResponse<CaseDetail>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::ABUSE, &who).await?;
    let data = state
        .abuse
        .close(&actor, id, body.note.as_deref(), &client)
        .await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct BlockSending {
    /// For the history of the case, 1 to 2000 characters. The customer does not see it.
    reason: String,
    /// Only the platform can end the block. Only the platform can ask for that.
    #[serde(default)]
    platform_only: bool,
}

/// Stop a mailbox from sending, because somebody else may be using it.
///
/// Mail still arrives and can be read. App passwords end, and waiting mail is cancelled.
/// The administrators of the customer and of its reseller get an email.
#[utoipa::path(post, path = "/api/v1/mailboxes/{id}/sending-block", tag = "abuse",
    params(("id" = Uuid, Path)), request_body = BlockSending,
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<CaseDetail>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn block(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<BlockSending>,
) -> Result<ApiResponse<CaseDetail>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::ABUSE, &who).await?;
    let new = NewBlock {
        reason: body.reason,
        platform_only: body.platform_only,
    };
    let data = state.abuse.block(&actor, id, new, &client).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct LiftParams {
    /// For the history of the case, up to 2000 characters.
    reason: Option<String>,
}

/// Allow a mailbox to send again and close its case.
///
/// Only after it got a new password. If the platform has kept the decision for itself, or
/// at the third block within 30 days, only the platform can do it.
#[utoipa::path(delete, path = "/api/v1/mailboxes/{id}/sending-block", tag = "abuse",
    params(("id" = Uuid, Path), LiftParams), security(("access_token" = [])),
    responses((status = 204), (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 409, body = ApiError), (status = 422, body = ApiError)))]
pub async fn lift(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Params(params): Params<LiftParams>,
) -> Result<StatusCode> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::ABUSE, &who).await?;
    state
        .abuse
        .lift(&actor, id, params.reason.as_deref(), &client)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
pub struct BlockCustomerSending {
    /// For the history of the case, 1 to 2000 characters. The customer does not see it.
    reason: String,
}

/// Stop everything that leaves a customer. Only for the platform.
///
/// None of its mailboxes can send, and its forwarding addresses do not pass mail on. Mail
/// still arrives, and people can sign in. It also happens automatically when several of
/// its mailboxes look stolen. The administrators of the customer and of its reseller get
/// an email.
#[utoipa::path(post, path = "/api/v1/customers/{id}/sending-block", tag = "abuse",
    params(("id" = Uuid, Path)), request_body = BlockCustomerSending,
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<CaseDetail>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn block_customer(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<BlockCustomerSending>,
) -> Result<ApiResponse<CaseDetail>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::ABUSE, &who).await?;
    let data = state
        .abuse
        .block_customer(&actor, id, &body.reason, &client)
        .await?;
    Ok(ApiResponse { data })
}

/// Allow a customer to send again and close the case. Only for the platform.
///
/// Mailboxes with a block of their own stay blocked.
#[utoipa::path(delete, path = "/api/v1/customers/{id}/sending-block", tag = "abuse",
    params(("id" = Uuid, Path), LiftParams), security(("access_token" = [])),
    responses((status = 204), (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 409, body = ApiError), (status = 422, body = ApiError)))]
pub async fn lift_customer(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Params(params): Params<LiftParams>,
) -> Result<StatusCode> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::ABUSE, &who).await?;
    state
        .abuse
        .lift_customer(&actor, id, params.reason.as_deref(), &client)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// How much a mailbox sent: the last 24 hours, and the last 30 days.
#[utoipa::path(get, path = "/api/v1/mailboxes/{id}/sending", tag = "mailboxes",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Sending>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn sending(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<Sending>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let data = state.abuse.sending(&actor, id).await?;
    Ok(ApiResponse { data })
}

/// What other mail providers report about mail with this domain as its sender.
///
/// The last 90 days, oldest first, as one page. Anybody can send such reports, so the
/// figures are a hint.
#[utoipa::path(get, path = "/api/v1/domains/{id}/dmarc", tag = "domains",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<DmarcDay>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn dmarc(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ListResponse<DmarcDay>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    Ok(ListResponse {
        data: state.abuse.dmarc(&actor, id).await?,
        page: PageInfo { next_cursor: None },
    })
}

/// What blocklists say about the addresses of the mail servers.
///
/// What is true now comes first, then what was. Always one page. Only for the platform.
#[utoipa::path(get, path = "/api/v1/blocklists", tag = "abuse",
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<BlocklistEntry>),
              (status = 403, body = ApiError)))]
pub async fn blocklists(
    State(state): State<AppState>,
    Caller(actor): Caller,
) -> Result<ListResponse<BlocklistEntry>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    Ok(ListResponse {
        data: state.abuse.blocklists(&actor).await?,
        page: PageInfo { next_cursor: None },
    })
}
