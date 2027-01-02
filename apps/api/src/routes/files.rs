//! Lists as CSV files, with the filters of the lists. A text that a spreadsheet would run as
//! a formula gets an apostrophe in front.

use axum::{
    extract::State,
    http::header,
    response::{IntoResponse, Response},
};
use resellermail_api_common::ApiError;
use resellermail_audit::{Category, ExportError};
use resellermail_mailboxes::{MailboxFilter, MailboxKind, MailboxStatus, TwoStepFilter};
use resellermail_rbac::{Permission, RbacError};
use resellermail_tenants::{CustomerFilter, TenantError, TenantStatus};
use serde::Deserialize;
use time::{Date, OffsetDateTime};
use utoipa::IntoParams;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use super::audit::{AuditParams, filter_in_scope};
use crate::{
    app::AppState,
    error::{Failure, Result},
    extract::{Caller, ClientInfo, Params},
    limits,
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(mailboxes))
        .routes(routes!(audit_log))
        .routes(routes!(customers))
}

/// `name` is one of ours, never a text of somebody else.
pub fn csv_file(name: &str, file: Vec<u8>) -> Response {
    let headers = [
        (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
        (
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{name}\""),
        ),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
    ];
    (headers, file).into_response()
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct MailboxFileParams {
    #[param(inline)]
    kind: Option<MailboxKind>,
    status: Option<MailboxStatus>,
    customer: Option<Uuid>,
    /// Its customers and those of all resellers below it.
    reseller: Option<Uuid>,
    domain: Option<Uuid>,
    import: Option<Uuid>,
    /// Part of the address, in any case.
    search: Option<String>,
    /// Only those that use 80 percent of their storage or more.
    nearly_full: Option<bool>,
    /// Only active ones of persons without a sign-in since this day, in Indian time. Needs
    /// `mail-log:read` as well, and is noted in the audit log.
    unused_since: Option<Date>,
    /// Only those with an automatic reply that has not ended.
    absence: Option<bool>,
    /// Only those whose owner has not chosen a password yet.
    awaiting_password: Option<bool>,
    /// Mailboxes of people by two-step sign-in. `missing`: neither set up, nor locked, nor exempt.
    two_step: Option<TwoStepFilter>,
    /// Only those that are for the inside of the company, or only the others.
    inside_only: Option<bool>,
}

/// Mailboxes in your scope as a CSV file of at most 100,000 lines.
///
/// The last sign-ins are in it only with `mail-log:read`.
#[utoipa::path(get, path = "/api/v1/mailboxes/export", tag = "mailboxes",
    params(MailboxFileParams), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, content_type = "text/csv", body = String,
               headers(("Content-Disposition" = String, description = "`attachment` with a name"))),
              (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 422, body = ApiError, description = "Also for more than 100,000 lines"),
              (status = 429, body = ApiError)))]
pub async fn mailboxes(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Params(params): Params<MailboxFileParams>,
) -> Result<Response> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST_EXPORT, &who).await?;
    let filter = MailboxFilter {
        kind: params.kind,
        status: params.status,
        customer: params.customer,
        reseller: params.reseller,
        domain: params.domain,
        import: params.import,
        search: params.search.filter(|text| !text.is_empty()),
        nearly_full: params.nearly_full.unwrap_or_default(),
        unused_since: params.unused_since,
        absence: params.absence.unwrap_or_default(),
        awaiting_password: params.awaiting_password.unwrap_or_default(),
        two_step: params.two_step,
        inside_only: params.inside_only,
    };
    let file = state.mailboxes.export(&actor, &filter, &client).await?;
    // Several of them lie in one folder.
    let name = if filter.unused_since.is_some() {
        "unused-mailboxes.csv"
    } else if filter.absence {
        "mailboxes-with-automatic-reply.csv"
    } else if filter.nearly_full {
        "nearly-full-mailboxes.csv"
    } else if filter.kind == Some(MailboxKind::Shared) {
        "shared-mailboxes.csv"
    } else {
        "mailboxes.csv"
    };
    Ok(csv_file(name, file))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AuditFileParams {
    /// For example `user.blocked`.
    action: Option<String>,
    category: Option<Category>,
    actor: Option<Uuid>,
    resource: Option<Uuid>,
    /// Only entries about this reseller itself, without those of its customers.
    reseller: Option<Uuid>,
    /// Only entries about this customer.
    customer: Option<Uuid>,
    /// RFC 3339, inclusive.
    #[serde(default, with = "time::serde::rfc3339::option")]
    from: Option<OffsetDateTime>,
    /// RFC 3339, exclusive.
    #[serde(default, with = "time::serde::rfc3339::option")]
    to: Option<OffsetDateTime>,
}

/// The audit log of your scope as a CSV file of at most 100,000 lines.
#[utoipa::path(get, path = "/api/v1/audit-logs/export", tag = "audit",
    params(AuditFileParams), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, content_type = "text/csv", body = String,
               headers(("Content-Disposition" = String, description = "`attachment` with a name"))),
              (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 422, body = ApiError, description = "Also for more than 100,000 lines"),
              (status = 429, body = ApiError)))]
pub async fn audit_log(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Params(params): Params<AuditFileParams>,
) -> Result<Response> {
    actor.require(Permission::AuditRead)?;
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST_EXPORT, &who).await?;
    let begin = state.auth.db().begin(actor.scope()).await;
    let mut tx = begin.map_err(RbacError::from)?;
    let params = AuditParams {
        limit: None,
        cursor: None,
        action: params.action,
        category: params.category,
        actor: params.actor,
        resource: params.resource,
        reseller: params.reseller,
        customer: params.customer,
        from: params.from,
        to: params.to,
    };
    let filter = filter_in_scope(&mut tx, params).await?;
    let by = (actor.user_id, actor.tenant);
    let file = resellermail_audit::export(&mut tx, &filter, by, &client)
        .await
        .map_err(|error| match error {
            ExportError::File(error) => Failure::from(TenantError::from(error)),
            ExportError::Database(error) => RbacError::from(error).into(),
        })?;
    tx.commit().await.map_err(RbacError::from)?;
    Ok(csv_file("audit-log.csv", file))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CustomerFileParams {
    status: Option<TenantStatus>,
    /// Only customers directly under this reseller.
    reseller: Option<Uuid>,
    /// Part of the name, in any case.
    search: Option<String>,
}

/// Customers in your scope as a CSV file of at most 100,000 lines.
#[utoipa::path(get, path = "/api/v1/customers/export", tag = "customers",
    params(CustomerFileParams), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, content_type = "text/csv", body = String,
               headers(("Content-Disposition" = String, description = "`attachment` with a name"))),
              (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 422, body = ApiError, description = "Also for more than 100,000 lines"),
              (status = 429, body = ApiError)))]
pub async fn customers(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Params(params): Params<CustomerFileParams>,
) -> Result<Response> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST_EXPORT, &who).await?;
    let filter = CustomerFilter {
        external_id: None,
        status: params.status,
        reseller: params.reseller,
        search: params.search.filter(|text| !text.is_empty()),
    };
    let tenants = &state.tenants;
    let file = tenants.export_customers(&actor, &filter, &client).await?;
    Ok(csv_file("customers.csv", file))
}
