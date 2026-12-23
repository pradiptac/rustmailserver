use axum::{
    extract::State,
    http::header,
    response::{IntoResponse, Response},
};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_billing::{
    documents::{self, Document, DocumentDetail, DocumentFilter, DocumentKind},
    files,
    statements::{self, Statement, StatementFilter, parse_month},
};
use serde::Deserialize;
use time::Date;
use utoipa::IntoParams;
use uuid::Uuid;

use crate::{
    app::AppState,
    error::Result,
    extract::{Caller, Id, Params, page_request},
    limits,
};

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    kind: Option<DocumentKind>,
    /// Only what this reseller got.
    reseller: Option<Uuid>,
    /// Only what this customer got.
    customer: Option<Uuid>,
    /// Issued on this day or later, for example `2027-01-31`.
    from: Option<Date>,
    /// Issued on this day or earlier.
    to: Option<Date>,
}

/// Invoices, credit notes and vouchers of the platform, newest first, without
/// their items. A reseller sees its own and those below it, a customer its own.
#[utoipa::path(get, path = "/api/v1/invoices", tag = "billing", params(ListParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<Document>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn list(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Params(params): Params<ListParams>,
) -> Result<ListResponse<Document>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = DocumentFilter {
        kind: params.kind,
        reseller: params.reseller,
        customer: params.customer,
        from: params.from,
        to: params.to,
    };
    let page = documents::list(state.auth.db(), &actor, filter, page).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

/// One invoice, credit note or voucher with its items. An invoice also names the
/// receipt vouchers whose advance it uses up.
#[utoipa::path(get, path = "/api/v1/invoices/{id}", tag = "billing",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<DocumentDetail>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<DocumentDetail>> {
    let data = documents::get(state.auth.db(), &actor, id).await?;
    Ok(ApiResponse { data })
}

/// The PDF file of an invoice, credit note or voucher.
///
/// It is written in the background after the document, usually within seconds, and
/// never changes. Until then (`pdf_ready` is `false`) the answer is 503 with
/// `Retry-After`.
#[utoipa::path(get, path = "/api/v1/invoices/{id}/pdf", tag = "billing",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, content_type = "application/pdf", body = Vec<u8>,
               headers(("Content-Disposition" = String,
                        description = "`attachment` with the number of the document as name"))),
              (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 429, body = ApiError),
              (status = 503, body = ApiError, description = "Not written yet")))]
pub async fn pdf(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<Response> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::DOWNLOAD, &who).await?;
    let file = files::get(state.auth.db(), &actor, id).await?;
    let headers = [
        (header::CONTENT_TYPE, "application/pdf".to_owned()),
        (
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}\"", file.name),
        ),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
    ];
    Ok((headers, file.bytes).into_response())
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ChargeParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    /// For example `2027-01`, in Indian time.
    month: Option<String>,
    /// Only what this reseller bought.
    reseller: Option<Uuid>,
}

/// What was charged, newest first: what you bought, and what you sold to
/// resellers right below you.
///
/// For a master this is the statement for its resellers. What a reseller takes
/// from its own customers is not part of it.
#[utoipa::path(get, path = "/api/v1/charges", tag = "billing", params(ChargeParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<Statement>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 422, body = ApiError)))]
pub async fn charges(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Params(params): Params<ChargeParams>,
) -> Result<ListResponse<Statement>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = StatementFilter {
        month: params.month.as_deref().map(parse_month).transpose()?,
        reseller: params.reseller,
    };
    let page = statements::list(state.auth.db(), &actor, &filter, page).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}
