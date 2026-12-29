use axum::{extract::State, response::Response};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_core::PageRequest;
use resellermail_tenants::{
    MOST_ON_A_PAGE, TenantUsage, UsageFilter, UsageOf, UsagePeriod, UsagePoint,
};
use serde::Deserialize;
use time::Date;
use utoipa::IntoParams;
use uuid::Uuid;

use super::files::csv_file;
use crate::{
    app::AppState,
    error::Result,
    extract::{Caller, ClientInfo, Id, Params, page_request},
    limits,
};

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct UsageParams {
    /// At most 50.
    limit: Option<i64>,
    cursor: Option<Uuid>,
    /// The first day, for example `2027-01-31`, in Indian time. 30 days or 12 months
    /// before the end if absent.
    from: Option<Date>,
    /// The last day, today if absent. At most 400 days with the first one.
    to: Option<Date>,
    /// One entry for each day, which is the default, or each month.
    #[param(inline)]
    by: Option<UsagePeriod>,
    /// Resellers with the sum of the customers directly under each, or customers. The
    /// default is resellers for the platform and customers for resellers.
    #[param(inline)]
    of: Option<UsageOf>,
    /// Only this reseller, or the customers directly under it.
    reseller: Option<Uuid>,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct UsageFileParams {
    /// The first day, in Indian time. 30 days or 12 months before the end if absent.
    from: Option<Date>,
    /// The last day, today if absent. At most 400 days with the first one.
    to: Option<Date>,
    #[param(inline)]
    by: Option<UsagePeriod>,
    #[param(inline)]
    of: Option<UsageOf>,
    /// Only this reseller, or the customers directly under it.
    reseller: Option<Uuid>,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CustomerUsageParams {
    /// The first day, in Indian time. 30 days or 12 months before the end if absent.
    from: Option<Date>,
    /// The last day, today if absent. At most 400 days with the first one.
    to: Option<Date>,
    #[param(inline)]
    by: Option<UsagePeriod>,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct TotalUsageParams {
    /// The first day, in Indian time. 30 days or 12 months before the end if absent.
    from: Option<Date>,
    /// The last day, today if absent. At most 400 days with the first one.
    to: Option<Date>,
    #[param(inline)]
    by: Option<UsagePeriod>,
}

/// Domains, mailboxes and storage in the past, tenants newest first.
///
/// The figures of a month are those of its last recorded day. The platform also gets an
/// entry without an `id` on the first page: the customers directly under it.
#[utoipa::path(get, path = "/api/v1/usage", tag = "usage", params(UsageParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<TenantUsage>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn list(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Params(params): Params<UsageParams>,
) -> Result<ListResponse<TenantUsage>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::SUMMARY, &who).await?;
    let page = page_request(params.limit, params.cursor)?;
    if page.limit > MOST_ON_A_PAGE && params.limit.is_some() {
        return Err(ApiError::invalid("limit", "Must be between 1 and 50.").into());
    }
    let page = PageRequest {
        limit: page.limit.min(MOST_ON_A_PAGE),
        ..page
    };
    let filter = UsageFilter {
        from: params.from,
        to: params.to,
        by: params.by.unwrap_or_default(),
        of: params.of,
        reseller: params.reseller,
    };
    let page = state.tenants.usage(&actor, &filter, page).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

/// The sum of everything in your scope, one entry for each day or month, oldest first.
///
/// For the change since a day and for a chart, without reading the pages of all tenants.
/// Periods without a record are missing.
#[utoipa::path(get, path = "/api/v1/usage/total", tag = "usage", params(TotalUsageParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Vec<UsagePoint>>), (status = 403, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError)))]
pub async fn total(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Params(params): Params<TotalUsageParams>,
) -> Result<ApiResponse<Vec<UsagePoint>>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::SUMMARY, &who).await?;
    let filter = UsageFilter {
        from: params.from,
        to: params.to,
        by: params.by.unwrap_or_default(),
        ..UsageFilter::default()
    };
    let data = state.tenants.total_usage(&actor, &filter).await?;
    Ok(ApiResponse { data })
}

/// The same for all tenants as a CSV file of at most 100,000 lines.
///
/// A name that a spreadsheet would run as a formula gets an apostrophe in front.
#[utoipa::path(get, path = "/api/v1/usage/export", tag = "usage", params(UsageFileParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, content_type = "text/csv", body = String,
               headers(("Content-Disposition" = String, description = "`attachment` with a name"))),
              (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 422, body = ApiError, description = "Also for more than 100,000 lines"),
              (status = 429, body = ApiError)))]
pub async fn export(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Params(params): Params<UsageFileParams>,
) -> Result<Response> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::EXPORT, &who).await?;
    let filter = UsageFilter {
        from: params.from,
        to: params.to,
        by: params.by.unwrap_or_default(),
        of: params.of,
        reseller: params.reseller,
    };
    let file = state.tenants.export_usage(&actor, &filter, &client).await?;
    Ok(csv_file("usage.csv", file))
}

/// Domains, mailboxes and storage of one customer in the past, also of a closed one.
#[utoipa::path(get, path = "/api/v1/customers/{id}/usage", tag = "usage",
    params(("id" = Uuid, Path), CustomerUsageParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<TenantUsage>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn customer(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
    Params(params): Params<CustomerUsageParams>,
) -> Result<ApiResponse<TenantUsage>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let filter = UsageFilter {
        from: params.from,
        to: params.to,
        by: params.by.unwrap_or_default(),
        ..UsageFilter::default()
    };
    let data = state.tenants.customer_usage(&actor, id, &filter).await?;
    Ok(ApiResponse { data })
}
