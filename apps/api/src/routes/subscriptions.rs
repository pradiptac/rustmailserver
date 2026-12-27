use axum::{extract::State, http::StatusCode};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_billing::{
    orders::{Quote, Subscription, SubscriptionFilter},
    period::Interval,
    quote::Wanted,
    subscriptions::Status,
};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::{
    app::AppState,
    error::Result,
    extract::{Body, Caller, ClientInfo, Id, Params, RequiredKey, SignedIn, page_request},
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
    status: Option<Status>,
}

/// Subscriptions in your scope, newest first.
#[utoipa::path(get, path = "/api/v1/subscriptions", tag = "billing", params(ListParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<Subscription>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn list(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Params(params): Params<ListParams>,
) -> Result<ListResponse<Subscription>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = SubscriptionFilter {
        customer: params.customer,
        reseller: params.reseller,
        status: params.status,
    };
    let page = state.billing.subscriptions(&actor, filter, page).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

/// One subscription.
#[utoipa::path(get, path = "/api/v1/subscriptions/{id}", tag = "billing",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Subscription>), (status = 404, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<Subscription>> {
    let data = state.billing.subscription(&actor, id).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct Choice {
    plan: Uuid,
    interval: Interval,
    /// Beyond the ones that the plan includes.
    #[serde(default)]
    extra_mailboxes: i32,
}

impl From<Choice> for Wanted {
    fn from(choice: Choice) -> Self {
        Self {
            plan: choice.plan,
            interval: choice.interval,
            extra_mailboxes: choice.extra_mailboxes,
        }
    }
}

#[derive(Deserialize, ToSchema)]
pub struct PreviewOrder {
    /// Your own customer if absent.
    customer: Option<Uuid>,
    #[serde(flatten)]
    choice: Choice,
}

/// What an order costs you.
#[utoipa::path(post, path = "/api/v1/subscriptions/preview", tag = "billing",
    request_body = PreviewOrder, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Quote>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn preview_order(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Body(body): Body<PreviewOrder>,
) -> Result<ApiResponse<Quote>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::BILLING, &who).await?;
    let wanted = body.choice.into();
    let data = state
        .billing
        .preview_order(&actor, body.customer, &wanted)
        .await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct Order {
    /// Your own customer if absent.
    customer: Option<Uuid>,
    #[serde(flatten)]
    choice: Choice,
    /// As the preview showed it. The order is refused if it has changed.
    amount_minor: i64,
}

/// Order a subscription, also again after a block.
///
/// Resellers pay from their balance, and the subscription starts at once.
/// Customers directly under the platform get something to pay online under
/// `payment`; it starts once that is paid. Customers of a reseller cannot order.
#[utoipa::path(post, path = "/api/v1/subscriptions", tag = "billing",
    params(("Idempotency-Key" = String, Header)), request_body = Order,
    security(("access_token" = [])),
    responses((status = 201, body = ApiResponse<Subscription>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn order(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    RequiredKey(key): RequiredKey,
    Body(body): Body<Order>,
) -> Result<(StatusCode, ApiResponse<Subscription>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::BILLING, &who).await?;
    let (wanted, amount) = (body.choice.into(), body.amount_minor);
    let data = state
        .billing
        .order(&actor, body.customer, &wanted, amount, &key, &client)
        .await?;
    Ok((StatusCode::CREATED, ApiResponse { data }))
}

/// What a change costs you now, and when it begins.
#[utoipa::path(post, path = "/api/v1/subscriptions/{id}/preview", tag = "billing",
    params(("id" = Uuid, Path)), request_body = Choice, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Quote>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn preview_change(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Id(id): Id,
    Body(body): Body<Choice>,
) -> Result<ApiResponse<Quote>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::BILLING, &who).await?;
    let data = state
        .billing
        .preview_change(&actor, id, &body.into())
        .await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct Change {
    #[serde(flatten)]
    choice: Choice,
    /// As the preview showed it. The change is refused if it has changed.
    amount_minor: i64,
}

/// Change a subscription.
///
/// If neither a limit nor the price falls and the interval stays, it begins at
/// once and is charged by day until the period ends; who pays online gets it
/// once it is paid. Everything else begins with the next period, if the use
/// fits by then. Naming what the subscription is already takes a waiting change
/// back. An unpaid subscription cannot be changed.
#[utoipa::path(post, path = "/api/v1/subscriptions/{id}/change", tag = "billing",
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header)), request_body = Change,
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Subscription>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn change(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    RequiredKey(key): RequiredKey,
    Id(id): Id,
    Body(body): Body<Change>,
) -> Result<ApiResponse<Subscription>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::BILLING, &who).await?;
    let (wanted, amount) = (body.choice.into(), body.amount_minor);
    let data = state
        .billing
        .change_subscription(&actor, id, &wanted, amount, &key, &client)
        .await?;
    Ok(ApiResponse { data })
}

/// Cancel a subscription.
///
/// It ends with its period, without a refund. If the period is already over and
/// unpaid it ends at once; the days used since then stay owed. The customer is
/// then blocked, and its mail is kept.
#[utoipa::path(post, path = "/api/v1/subscriptions/{id}/cancel", tag = "billing",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Subscription>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn cancel(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<ApiResponse<Subscription>> {
    let data = state.billing.cancel(&actor, id, &client).await?;
    Ok(ApiResponse { data })
}

/// Take a cancellation back, as long as the period runs.
#[utoipa::path(post, path = "/api/v1/subscriptions/{id}/resume", tag = "billing",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Subscription>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn resume(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<ApiResponse<Subscription>> {
    let data = state.billing.resume(&actor, id, &client).await?;
    Ok(ApiResponse { data })
}
