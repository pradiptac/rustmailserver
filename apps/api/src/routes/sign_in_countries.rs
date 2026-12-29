//! Before a company limits the networks of its mailboxes: who would be kept out. And the switch
//! for emails about sign-ins from a new country.

use axum::extract::State;
use resellermail_api_common::{ApiError, ApiResponse};
use resellermail_auth::Confirm;
use resellermail_core::CustomerId;
use resellermail_countries::CountrySource;
use resellermail_mailboxes::networks::NetworksPreview;
use resellermail_rbac::Permission;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    app::AppState,
    confirm::confirmed,
    error::Result,
    extract::{Body, Caller, ClientInfo, Id, SignedIn},
    limits,
};

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PreviewNetworks {
    /// At most 20 addresses or networks. Empty: from everywhere.
    networks: Vec<String>,
}

/// Who signed in from outside a list of networks in the last 30 days.
///
/// Changes nothing. Ask before you save the list: these people could not open their mailboxes
/// any more. Without `mail-log:read` the answer has only numbers.
#[utoipa::path(post, path = "/api/v1/customers/{id}/sign-in-rules/mailboxes/preview",
    tag = "customers", params(("id" = Uuid, Path)), request_body = PreviewNetworks,
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<NetworksPreview>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 422, body = ApiError)))]
pub async fn preview(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<PreviewNetworks>,
) -> Result<ApiResponse<NetworksPreview>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAIL_LOG, &who).await?;
    let id = CustomerId::from_uuid(id);
    let days = state.mail_log.kept_days();
    let data = state
        .mailboxes
        .preview_networks(&actor, id, &body.networks, days, &client)
        .await?;
    Ok(ApiResponse { data })
}

#[derive(Serialize, ToSchema)]
pub struct CountryWarnings {
    /// Owners of mailboxes, administrators and people with an account get an email when
    /// somebody signs in from a country that is new for them.
    warnings: bool,
    /// Absent: this platform has no list of countries, so nobody is warned.
    country_source: Option<CountrySource>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ChangeCountryWarnings {
    warnings: bool,
    /// Your own password, unless this session was confirmed just before.
    confirm: Option<Confirm>,
}

/// Whether people are told about sign-ins from a new country.
#[utoipa::path(get, path = "/api/v1/customers/{id}/sign-in-rules/countries", tag = "customers",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<CountryWarnings>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn warnings(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<CountryWarnings>> {
    let id = CustomerId::from_uuid(id);
    let warnings = state.mailboxes.country_warnings(&actor, id).await?;
    Ok(answer(&state, warnings))
}

/// Tell people about sign-ins from a new country, or not.
#[utoipa::path(put, path = "/api/v1/customers/{id}/sign-in-rules/countries", tag = "customers",
    params(("id" = Uuid, Path)), request_body = ChangeCountryWarnings,
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<CountryWarnings>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn set_warnings(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<ChangeCountryWarnings>,
) -> Result<ApiResponse<CountryWarnings>> {
    let needs = Permission::MailboxesManage;
    confirmed(&state, &actor, needs, body.confirm.as_ref(), &client).await?;
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let id = CustomerId::from_uuid(id);
    let warnings = state
        .mailboxes
        .set_country_warnings(&actor, id, body.warnings, &client)
        .await?;
    Ok(answer(&state, warnings))
}

fn answer(state: &AppState, warnings: bool) -> ApiResponse<CountryWarnings> {
    let country_source = state.auth.countries().source();
    ApiResponse {
        data: CountryWarnings {
            warnings,
            country_source,
        },
    }
}
