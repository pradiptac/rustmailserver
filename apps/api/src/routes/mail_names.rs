use axum::{Json, extract::State};
use resellermail_api_common::{ApiError, PageInfo};
use resellermail_domains::{MailNameFilter, MailNames};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::{
    app::AppState,
    error::Result,
    extract::{Caller, Params, page_request},
    limits,
};

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct MailNameParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    /// Only entries that are not right, or not looked up yet.
    problems: Option<bool>,
    /// Part of the name or of that of the domain, in any case.
    search: Option<String>,
}

/// The state is the same on every page.
#[derive(Serialize, ToSchema)]
pub struct MailNamesPage {
    data: MailNames,
    page: PageInfo,
}

/// The entries that the platform needs in its own DNS zone, newest first.
///
/// With a key for Cloudflare the platform writes them itself. Without one, a
/// person has to make exactly these; the platform checks them regularly. `state`
/// is the result of the latest check.
#[utoipa::path(get, path = "/api/v1/mail-names", tag = "mail nodes", params(MailNameParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = MailNamesPage), (status = 401, body = ApiError),
              (status = 403, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError)))]
pub async fn list(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Params(params): Params<MailNameParams>,
) -> Result<Json<MailNamesPage>> {
    let who = actor.user_id.to_string();
    state
        .limits
        .check(limits::reading(params.search.as_deref()), &who)
        .await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = MailNameFilter {
        problems: params.problems.unwrap_or(false),
        search: params.search.filter(|text| !text.is_empty()),
    };
    let (data, next_cursor) = state.domains.mail_names(&actor, &filter, page).await?;
    Ok(Json(MailNamesPage {
        data,
        page: PageInfo { next_cursor },
    }))
}
