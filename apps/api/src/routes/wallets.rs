use axum::{extract::State, http::StatusCode};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_billing::wallets::{
    Adjustment, AdjustmentKind, Direction, TopUp, Wallet, WalletEntry, WalletFilter,
};
use resellermail_core::ResellerId;
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::{
    app::AppState,
    error::Result,
    extract::{
        Body, Caller, ClientInfo, Id, IdempotencyKey, PageParams, Params, SignedIn, page_request,
    },
    limits,
};

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListParams {
    limit: Option<i64>,
    /// `next_cursor` of the previous page.
    cursor: Option<Uuid>,
    /// Only balances below this amount in paise; 0 finds those that use credit.
    below_minor: Option<i64>,
    /// Part of the name of the reseller, in any case.
    search: Option<String>,
}

/// Your own wallet and those of the resellers below you, that of the newest
/// reseller first. The platform sees all, a customer has none.
#[utoipa::path(get, path = "/api/v1/wallets", tag = "wallets", params(ListParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<Wallet>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn list(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Params(params): Params<ListParams>,
) -> Result<ListResponse<Wallet>> {
    let who = actor.user_id.to_string();
    state
        .limits
        .check(limits::reading(params.search.as_deref()), &who)
        .await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = WalletFilter {
        below_minor: params.below_minor,
        search: params.search.filter(|text| !text.is_empty()),
    };
    let page = state.wallets.list(&actor, &filter, page).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

/// The prepaid money of a reseller.
#[utoipa::path(get, path = "/api/v1/wallets/{id}", tag = "wallets",
    params(("id" = Uuid, Path, description = "Reseller")), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Wallet>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<Wallet>> {
    let data = state.wallets.get(&actor, ResellerId::from_uuid(id)).await?;
    Ok(ApiResponse { data })
}

/// Everything that changed the balance, newest first.
#[utoipa::path(get, path = "/api/v1/wallets/{id}/entries", tag = "wallets",
    params(("id" = Uuid, Path, description = "Reseller"), PageParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<WalletEntry>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn entries(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
    Params(params): Params<PageParams>,
) -> Result<ListResponse<WalletEntry>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let page = params.request()?;
    let id = ResellerId::from_uuid(id);
    let page = state.wallets.entries(&actor, id, page).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

#[derive(Deserialize, ToSchema)]
pub struct AdjustWallet {
    /// `payment` if money arrived, `correction` if not.
    kind: AdjustmentKind,
    direction: Direction,
    /// In paise.
    amount_minor: i64,
    /// For example the number of a bank transfer. Each one can be entered once
    /// as payment, once as credit and once as debit.
    reference: String,
    description: Option<String>,
    /// ID of the entry of a payment that was entered here and did not last, for
    /// example because the bank took it back. Only with a correction that is a
    /// debit, and once for each payment. If the payment has a receipt voucher, a
    /// refund voucher is written for the part that no invoice has used.
    reverses: Option<Uuid>,
}

/// Enter a payment that arrived outside of the platform, or a correction.
///
/// Only for the wallets of resellers right below you. Repeating a request with
/// the same `Idempotency-Key` returns the entry of the first.
#[utoipa::path(post, path = "/api/v1/wallets/{id}/adjustments", tag = "wallets",
    params(("id" = Uuid, Path, description = "Reseller"), ("Idempotency-Key" = String, Header)),
    request_body = AdjustWallet, security(("access_token" = [])),
    responses((status = 201, body = ApiResponse<WalletEntry>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn adjust(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    IdempotencyKey(key): IdempotencyKey,
    Body(body): Body<AdjustWallet>,
) -> Result<(StatusCode, ApiResponse<WalletEntry>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::WALLET, &who).await?;
    let wanted = Adjustment {
        kind: body.kind,
        direction: body.direction,
        amount: body.amount_minor,
        reference: body.reference,
        description: body.description,
        reverses: body.reverses,
    };
    let id = ResellerId::from_uuid(id);
    let data = state
        .wallets
        .adjust(&actor, id, wanted, key.as_deref(), &client)
        .await?;
    Ok((StatusCode::CREATED, ApiResponse { data }))
}

#[derive(Deserialize, ToSchema)]
pub struct SetCreditLimit {
    /// In paise. 0 for none.
    credit_limit_minor: i64,
}

/// Set how far the balance may fall below zero.
///
/// Only for the wallets of resellers right below you.
#[utoipa::path(put, path = "/api/v1/wallets/{id}/credit-limit", tag = "wallets",
    params(("id" = Uuid, Path, description = "Reseller")), request_body = SetCreditLimit,
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Wallet>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn set_credit_limit(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<SetCreditLimit>,
) -> Result<ApiResponse<Wallet>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::WALLET, &who).await?;
    let id = ResellerId::from_uuid(id);
    let limit = body.credit_limit_minor;
    let data = state
        .wallets
        .set_credit_limit(&actor, id, limit, &client)
        .await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct TopUpWallet {
    /// In paise, tax included.
    amount_minor: i64,
}

/// Top a wallet up online.
///
/// Only for resellers right below the platform. The payment link is made in the
/// background: ask for the top-up until it has a `url`.
#[utoipa::path(post, path = "/api/v1/wallets/{id}/top-ups", tag = "wallets",
    params(("id" = Uuid, Path, description = "Reseller"), ("Idempotency-Key" = String, Header)),
    request_body = TopUpWallet, security(("access_token" = [])),
    responses((status = 202, body = ApiResponse<TopUp>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn top_up(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    IdempotencyKey(key): IdempotencyKey,
    Body(body): Body<TopUpWallet>,
) -> Result<(StatusCode, ApiResponse<TopUp>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::WALLET, &who).await?;
    let id = ResellerId::from_uuid(id);
    state.payments.require_online()?;
    let data = state
        .wallets
        .top_up(&actor, id, body.amount_minor, key.as_deref(), &client)
        .await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

/// Status and payment link of a top-up.
#[utoipa::path(get, path = "/api/v1/wallets/top-ups/{id}", tag = "wallets",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<TopUp>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn top_up_state(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Id(id): Id,
) -> Result<ApiResponse<TopUp>> {
    let data = state.wallets.top_up_state(&actor, id).await?;
    Ok(ApiResponse { data })
}
