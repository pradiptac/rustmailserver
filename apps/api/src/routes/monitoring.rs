use axum::extract::State;
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_monitoring::{AlertFilter, AlertState, Figures, Range, ServiceAlert, Severity};
use serde::Deserialize;
use utoipa::IntoParams;
use uuid::Uuid;

use crate::{
    app::AppState,
    error::Result,
    extract::{Params, SignedIn, page_request},
    limits,
};

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AlertParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    /// `open` or `over`.
    #[param(inline)]
    state: Option<AlertState>,
    #[param(inline)]
    severity: Option<Severity>,
    /// For example `MailServerDown`.
    name: Option<String>,
}

/// Alarms of the platform and its servers: open ones first, then the newest.
///
/// This is the history. People are told by email and Telegram, also while the
/// platform is down. Alarms are kept for a year.
#[utoipa::path(get, path = "/api/v1/service-alerts", tag = "monitoring", params(AlertParams),
    security(("access_token" = [])),
    responses((status = 200, body = ListResponse<ServiceAlert>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn alerts(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Params(params): Params<AlertParams>,
) -> Result<ListResponse<ServiceAlert>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = AlertFilter {
        state: params.state,
        severity: params.severity,
        name: params.name.filter(|name| !name.is_empty()),
    };
    let page = state.monitoring.alerts(&actor, &filter, page).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct FigureParams {
    /// 24 hours if absent.
    #[param(inline)]
    range: Option<Range>,
}

/// The most important figures of the platform, for small charts.
///
/// Without monitoring, or while it does not answer, `available` is `false` and
/// everything else works as usual.
#[utoipa::path(get, path = "/api/v1/monitoring/figures", tag = "monitoring", params(FigureParams),
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Figures>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn figures(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Params(params): Params<FigureParams>,
) -> Result<ApiResponse<Figures>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::SUMMARY, &who).await?;
    let range = params.range.unwrap_or(Range::Day);
    let data = state.monitoring.figures(&actor, range).await?;
    Ok(ApiResponse { data })
}
