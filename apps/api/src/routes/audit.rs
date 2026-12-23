use axum::extract::State;
use resellermail_api_common::{ApiError, ListResponse, PageInfo};
use resellermail_audit::{Category, Entry, Filter};
use resellermail_rbac::{Permission, RbacError, Tenant};
use resellermail_tenants::{resolve_customer, resolve_reseller};
use serde::Deserialize;
use time::OffsetDateTime;
use utoipa::IntoParams;
use uuid::Uuid;

use crate::{
    app::AppState,
    error::Result,
    extract::{Caller, Params, page_request},
    limits,
};

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AuditParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    /// For example `user.blocked`.
    action: Option<String>,
    /// `security` for everything about the safety of accounts, or `admin`.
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

/// Search the audit log of your scope, newest first.
#[utoipa::path(get, path = "/api/v1/audit-logs", tag = "audit", params(AuditParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<Entry>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError)))]
pub async fn search(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Params(params): Params<AuditParams>,
) -> Result<ListResponse<Entry>> {
    actor.require(Permission::AuditRead)?;
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let page = page_request(params.limit, params.cursor)?;
    let mut filter = Filter {
        category: params.category,
        action: params.action,
        actor: params.actor,
        resource: params.resource,
        from: params.from,
        to: params.to,
        tenant: None,
    };
    let mut tx = state
        .auth
        .db()
        .begin(actor.scope())
        .await
        .map_err(RbacError::from)?;
    filter.tenant = match (params.reseller, params.customer) {
        (None, None) => None,
        (Some(id), None) => Some(resolve_reseller(&mut tx, id).await?),
        (None, Some(id)) => Some(Tenant::Customer(resolve_customer(&mut tx, id).await?)),
        (Some(_), Some(_)) => {
            return Err(ApiError::invalid("customer", "Filter by reseller or by customer.").into());
        }
    };
    let page = resellermail_audit::search(&mut tx, &filter, page)
        .await
        .map_err(RbacError::from)?;
    tx.commit().await.map_err(RbacError::from)?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}
