use axum::{extract::State, http::StatusCode};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_billing::{
    gstin::Party,
    settings::{self, NewTaxSettings, TaxSettings},
};
use serde::Deserialize;
use time::Date;
use utoipa::ToSchema;

use crate::{
    app::AppState,
    error::Result,
    extract::{Body, ClientInfo, SignedIn},
    limits,
};

/// The platform's address and tax as a seller, latest start first. Always one
/// page. Only for the platform.
#[utoipa::path(get, path = "/api/v1/tax-settings", tag = "billing",
    security(("access_token" = [])),
    responses((status = 200, body = ListResponse<TaxSettings>), (status = 403, body = ApiError)))]
pub async fn list(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
) -> Result<ListResponse<TaxSettings>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::SEARCH, &who).await?;
    Ok(ListResponse {
        data: settings::list(state.auth.db(), &actor).await?,
        page: PageInfo { next_cursor: None },
    })
}

#[derive(Deserialize, ToSchema)]
pub struct AddTaxSettings {
    /// First day in India on which they apply; today or later.
    valid_from: Date,
    legal_name: String,
    address: String,
    /// GST code of the state, for example `27`.
    state_code: String,
    gstin: Option<String>,
    /// Service code on invoices, 4 to 8 digits.
    sac: String,
    /// Hundredths of a percent: 1800 is 18 %. Must be 0 without a GSTIN.
    rate_bp: i32,
    /// Whether a reseller gets a receipt voucher for each online top-up.
    receipt_vouchers: bool,
}

/// Add tax settings. Only for the platform.
///
/// Settings are never changed. To correct them, add new ones; of several for
/// one day the last one counts. Existing charges and documents stay as they are.
#[utoipa::path(post, path = "/api/v1/tax-settings", tag = "billing",
    request_body = AddTaxSettings, security(("access_token" = [])),
    responses((status = 201, body = ApiResponse<TaxSettings>), (status = 403, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn add(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Body(body): Body<AddTaxSettings>,
) -> Result<(StatusCode, ApiResponse<TaxSettings>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::CREATE, &who).await?;
    let new = NewTaxSettings {
        valid_from: body.valid_from,
        seller: Party {
            legal_name: body.legal_name,
            address: body.address,
            state_code: body.state_code,
            gstin: body.gstin,
        },
        sac: body.sac,
        rate_bp: body.rate_bp,
        receipt_vouchers: body.receipt_vouchers,
    };
    let data = settings::add(state.auth.db(), &actor, new, &client).await?;
    Ok((StatusCode::CREATED, ApiResponse { data }))
}
