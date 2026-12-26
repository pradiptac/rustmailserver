use axum::extract::State;
use resellermail_api_common::{ApiError, ApiResponse, PageInfo};
use resellermail_mail_log::{
    Direction, LogError, Messages, Period, Search, SignIns, UnknownAddresses,
};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use crate::{
    app::AppState,
    error::{Failure, Result},
    extract::{ClientInfo, Id, Params, SignedIn, page_request},
    limits,
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(search))
        .routes(routes!(sign_ins))
        .routes(routes!(unknown_recipients))
}

impl From<LogError> for Failure {
    fn from(error: LogError) -> Self {
        Self(match error {
            LogError::Invalid { field, message } => ApiError::invalid(field, message),
            LogError::Tenant(error) => return error.into(),
            LogError::Rbac(error) => return error.into(),
            other @ LogError::Database(_) => ApiError::internal(other),
        })
    }
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SearchParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    /// One complete address of yours: a mailbox, an alias, a list or a forwarding address.
    /// Only people of the customer may leave it out.
    address: Option<String>,
    /// RFC 3339, inclusive. Seven days before the end if absent. Without `address` at most
    /// seven days, and otherwise as long as the log is kept.
    #[serde(default, with = "time::serde::rfc3339::option")]
    from: Option<OffsetDateTime>,
    /// RFC 3339, exclusive. Now if absent.
    #[serde(default, with = "time::serde::rfc3339::option")]
    to: Option<OffsetDateTime>,
    /// Part of the address of the other side, 3 to 254 characters.
    other: Option<String>,
    #[param(inline)]
    direction: Option<Direction>,
    /// Only what was delayed, refused or given up.
    problems: Option<bool>,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PeriodParams {
    /// RFC 3339, inclusive. Seven days before the end if absent, and at most as long as the
    /// log is kept.
    #[serde(default, with = "time::serde::rfc3339::option")]
    from: Option<OffsetDateTime>,
    /// RFC 3339, exclusive. Now if absent.
    #[serde(default, with = "time::serde::rfc3339::option")]
    to: Option<OffsetDateTime>,
}

impl From<PeriodParams> for Period {
    fn from(params: PeriodParams) -> Self {
        Self {
            from: params.from,
            to: params.to,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct MailLogPage {
    data: Messages,
    page: PageInfo,
}

impl axum::response::IntoResponse for MailLogPage {
    fn into_response(self) -> axum::response::Response {
        axum::Json(self).into_response()
    }
}

/// What became of each message, one entry for each recipient, newest first.
///
/// Neither subjects nor contents. Each request leaves an entry in the audit log of the
/// customer.
#[utoipa::path(get, path = "/api/v1/mail-log", tag = "mail-log", params(SearchParams),
    security(("access_token" = [])),
    responses((status = 200, body = MailLogPage), (status = 403, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError)))]
pub async fn search(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Params(params): Params<SearchParams>,
) -> Result<MailLogPage> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAIL_LOG, &who).await?;
    let page = page_request(params.limit, params.cursor)?;
    let some = |text: Option<String>| text.filter(|text| !text.trim().is_empty());
    let search = Search {
        address: some(params.address),
        period: Period {
            from: params.from,
            to: params.to,
        },
        other: some(params.other),
        direction: params.direction,
        problems: params.problems.unwrap_or_default(),
    };
    let found = state
        .mail_log
        .search(&actor, &search, page, &client)
        .await?;
    Ok(MailLogPage {
        data: found.data,
        page: PageInfo {
            next_cursor: found.next,
        },
    })
}

/// Who signed in to a mailbox, from where and how.
///
/// Each request leaves an entry in the audit log of the customer.
#[utoipa::path(get, path = "/api/v1/mailboxes/{id}/sign-ins", tag = "mail-log",
    params(("id" = Uuid, Path), PeriodParams), security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<SignIns>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn sign_ins(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Params(params): Params<PeriodParams>,
) -> Result<ApiResponse<SignIns>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAIL_LOG, &who).await?;
    let log = &state.mail_log;
    let data = log.sign_ins(&actor, id, params.into(), &client).await?;
    Ok(ApiResponse { data })
}

/// Mail to addresses of this domain that nobody has, such as spelling mistakes.
///
/// Each request leaves an entry in the audit log of the customer.
#[utoipa::path(get, path = "/api/v1/domains/{id}/unknown-recipients", tag = "mail-log",
    params(("id" = Uuid, Path), PeriodParams), security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<UnknownAddresses>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn unknown_recipients(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Params(params): Params<PeriodParams>,
) -> Result<ApiResponse<UnknownAddresses>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAIL_LOG, &who).await?;
    let log = &state.mail_log;
    let data = log
        .unknown_recipients(&actor, id, params.into(), &client)
        .await?;
    Ok(ApiResponse { data })
}
