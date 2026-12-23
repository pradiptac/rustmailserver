use axum::{extract::State, http::StatusCode};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_billing::{
    period::Interval,
    plans::{NewPrice, PriceFilter, SalePrice},
};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::{
    app::AppState,
    error::Result,
    extract::{Body, Caller, ClientInfo, Id, Params, SignedIn, page_request},
    limits,
};

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    plan: Option<Uuid>,
    /// Only prices for this reseller alone.
    reseller: Option<Uuid>,
    /// Only prices for this customer alone.
    customer: Option<Uuid>,
}

/// Your own current prices, newest first. What you pay is shown with the plans.
#[utoipa::path(get, path = "/api/v1/prices", tag = "billing", params(ListParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<SalePrice>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn list(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Params(params): Params<ListParams>,
) -> Result<ListResponse<SalePrice>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::SEARCH, &who).await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = PriceFilter {
        plan: params.plan,
        reseller: params.reseller,
        customer: params.customer,
    };
    let page = state.billing.prices(&actor, filter, page).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

#[derive(Deserialize, ToSchema)]
pub struct SetPrice {
    plan: Uuid,
    interval: Interval,
    /// Only for this reseller directly below you.
    reseller: Option<Uuid>,
    /// Only for this customer directly below you. Without either, for all buyers.
    customer: Option<Uuid>,
    /// Your own name for the plan.
    plan_name: Option<String>,
    /// For the whole period, in paise and without tax.
    base_minor: i64,
    /// For each mailbox beyond the included ones. Absent: none for sale.
    extra_mailbox_minor: Option<i64>,
}

/// Set a price.
///
/// It replaces the current one for the same buyer. Running subscriptions keep
/// their price until they are renewed.
#[utoipa::path(post, path = "/api/v1/prices", tag = "billing", request_body = SetPrice,
    security(("access_token" = [])),
    responses((status = 201, body = ApiResponse<SalePrice>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn set(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Body(body): Body<SetPrice>,
) -> Result<(StatusCode, ApiResponse<SalePrice>)> {
    let new = NewPrice {
        plan: body.plan,
        interval: body.interval,
        reseller: body.reseller,
        customer: body.customer,
        plan_name: body.plan_name,
        base_minor: body.base_minor,
        extra_mailbox_minor: body.extra_mailbox_minor,
    };
    let data = state.billing.set_price(&actor, new, &client).await?;
    Ok((StatusCode::CREATED, ApiResponse { data }))
}

/// End a price.
///
/// Without a price the plan is no longer for sale, and running subscriptions
/// cannot be renewed.
#[utoipa::path(delete, path = "/api/v1/prices/{id}", tag = "billing",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 204), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
pub async fn end(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<StatusCode> {
    state.billing.end_price(&actor, id, &client).await?;
    Ok(StatusCode::NO_CONTENT)
}
