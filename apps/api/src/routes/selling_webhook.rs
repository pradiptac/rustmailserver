//! The address that the selling portal gives us for messages about what happened here. Only for
//! people: whoever has stolen an API key must not lead the messages elsewhere.

use axum::{
    extract::State,
    http::StatusCode,
};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_auth::Confirm;
use resellermail_notifications::webhooks::{Delivery, Receiver, SellingWebhook, State as Progress};
use resellermail_rbac::Permission;
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use crate::{
    app::AppState,
    confirm::{OnlyConfirm, confirmed},
    error::Result,
    extract::{Body, ClientInfo, Id, MaybeBody, Params, SignedIn, page_request},
    limits,
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(get, set, remove))
        .routes(routes!(change_secret))
        .routes(routes!(test))
        .routes(routes!(deliveries))
        .routes(routes!(again))
}

/// Where the selling portal is told what happened here, and how that goes.
///
/// `receiver` is `null` as long as nobody has entered an address. Only for super administrators
/// who are signed in, as all routes of this address: API keys get `403`.
#[utoipa::path(get, path = "/api/v1/selling-webhook", tag = "selling portal",
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<SellingWebhook>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 429, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
) -> Result<ApiResponse<SellingWebhook>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let data = state.webhooks().get(&actor).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct SetWebhook {
    /// With https and a name, no numbers. It must lead to a public address.
    url: String,
    /// Absent: all kinds, see `events` of the answer of `GET`.
    events: Option<Vec<String>>,
    confirm: Option<Confirm>,
}

#[derive(Serialize, ToSchema)]
pub struct WebhookSet {
    receiver: Receiver,
    /// Only the first time, and never again. The other portal checks with it that a message is
    /// from us.
    secret: Option<String>,
}

/// Enter the address, or change it or the kinds of messages.
///
/// `201` the first time, with the secret. Later `200`, and the secret stays; what waits goes to
/// the new address.
#[utoipa::path(put, path = "/api/v1/selling-webhook", tag = "selling portal",
    request_body = SetWebhook, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<WebhookSet>),
              (status = 201, body = ApiResponse<WebhookSet>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError)))]
pub async fn set(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Body(body): Body<SetWebhook>,
) -> Result<(StatusCode, ApiResponse<WebhookSet>)> {
    let needs = Permission::PlansAssign;
    confirmed(&state, &actor, needs, body.confirm.as_ref(), &client).await?;
    let changed = state
        .webhooks()
        .set(&actor, &body.url, body.events.as_deref(), &client)
        .await?;
    let status = match changed.secret {
        Some(_) => StatusCode::CREATED,
        None => StatusCode::OK,
    };
    let data = WebhookSet {
        receiver: changed.receiver,
        secret: changed.secret.map(|secret| secret.expose_secret().into()),
    };
    Ok((status, ApiResponse { data }))
}

/// Remove the address. What waits is not sent any more.
#[utoipa::path(delete, path = "/api/v1/selling-webhook", tag = "selling portal",
    request_body = Option<OnlyConfirm>, security(("access_token" = [])),
    responses((status = 204), (status = 401, body = ApiError), (status = 403, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError)))]
pub async fn remove(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    MaybeBody(body): MaybeBody<OnlyConfirm>,
) -> Result<StatusCode> {
    let given = body.and_then(|body| body.confirm);
    let needs = Permission::PlansAssign;
    confirmed(&state, &actor, needs, given.as_ref(), &client).await?;
    state.webhooks().remove(&actor, &client).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize, ToSchema)]
pub struct WebhookSecret {
    /// Shown only now.
    secret: String,
    /// Until then messages have a signature with the former secret as well.
    #[serde(with = "time::serde::rfc3339")]
    former_secret_until: OffsetDateTime,
}

/// Make a new secret.
///
/// For 24 hours messages have two signatures, one with each. Once more in that time: the oldest
/// ends at once.
#[utoipa::path(post, path = "/api/v1/selling-webhook/secret", tag = "selling portal",
    request_body = Option<OnlyConfirm>, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<WebhookSecret>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError)))]
pub async fn change_secret(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    MaybeBody(body): MaybeBody<OnlyConfirm>,
) -> Result<ApiResponse<WebhookSecret>> {
    let given = body.and_then(|body| body.confirm);
    let needs = Permission::PlansAssign;
    confirmed(&state, &actor, needs, given.as_ref(), &client).await?;
    let new = state.webhooks().change_secret(&actor, &client).await?;
    Ok(ApiResponse {
        data: WebhookSecret {
            secret: new.secret.expose_secret().into(),
            former_secret_until: new.former_until,
        },
    })
}

/// Send a message of the kind `test`. It is tried once.
///
/// Read the list of messages until its `state` is not `waiting` any more.
#[utoipa::path(post, path = "/api/v1/selling-webhook/test", tag = "selling portal",
    security(("access_token" = [])),
    responses((status = 202, body = ApiResponse<Delivery>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn test(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
) -> Result<(StatusCode, ApiResponse<Delivery>)> {
    actor.require(Permission::PlansAssign)?;
    let who = actor.user_id.to_string();
    state.limits.check(limits::WEBHOOK_TEST, &who).await?;
    let data = state.webhooks().test(&actor).await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DeliveryParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    state: Option<Progress>,
}

/// The messages of the last 30 days, newest first.
#[utoipa::path(get, path = "/api/v1/selling-webhook/deliveries", tag = "selling portal",
    params(DeliveryParams), security(("access_token" = [])),
    responses((status = 200, body = ListResponse<Delivery>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn deliveries(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Params(params): Params<DeliveryParams>,
) -> Result<ListResponse<Delivery>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let page = page_request(params.limit, params.cursor)?;
    let page = state
        .webhooks()
        .deliveries(&actor, params.state, page)
        .await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

/// Send a message again, whatever became of it. It keeps its ID.
#[utoipa::path(post, path = "/api/v1/selling-webhook/deliveries/{id}/again",
    tag = "selling portal", params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 202, body = ApiResponse<Delivery>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn again(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Id(id): Id,
) -> Result<(StatusCode, ApiResponse<Delivery>)> {
    actor.require(Permission::PlansAssign)?;
    let who = actor.user_id.to_string();
    state.limits.check(limits::WEBHOOK_AGAIN, &who).await?;
    let data = state.webhooks().again(&actor, id).await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}
