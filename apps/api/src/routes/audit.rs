use axum::extract::State;
use resellermail_api_common::{ApiError, ListResponse, PageInfo};
use resellermail_audit::{Entry, Filter};
use resellermail_rbac::{Permission, RbacError};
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
    actor: Option<Uuid>,
    resource: Option<Uuid>,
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
    responses((status = 200, body = ListResponse<Entry>), (status = 403, body = ApiError)))]
pub async fn search(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Params(params): Params<AuditParams>,
) -> Result<ListResponse<Entry>> {
    actor.require(Permission::AuditRead)?;
    let who = actor.user_id.to_string();
    state.limits.check(limits::SEARCH, &who).await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = Filter {
        action: params.action,
        actor: params.actor,
        resource: params.resource,
        from: params.from,
        to: params.to,
    };
    let mut tx = state
        .auth
        .db()
        .begin(actor.scope())
        .await
        .map_err(RbacError::from)?;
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
