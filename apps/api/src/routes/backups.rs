use axum::extract::State;
use resellermail_api_common::{ApiError, ListResponse, PageInfo};
use resellermail_recovery::{BackupJob, BackupKind, BackupResult, BackupServer, JobFilter};
use serde::Deserialize;
use utoipa::IntoParams;
use uuid::Uuid;

use crate::{
    app::AppState,
    error::Result,
    extract::{Params, SignedIn, page_request},
    limits,
};

/// The backups of every database, and since when and until when each could be
/// restored. Always one page. A server that never had a backup is here as well.
#[utoipa::path(get, path = "/api/v1/backups", tag = "backups", security(("access_token" = [])),
    responses((status = 200, body = ListResponse<BackupServer>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 429, body = ApiError)))]
pub async fn servers(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
) -> Result<ListResponse<BackupServer>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    Ok(ListResponse {
        data: state.backups.servers(&actor).await?,
        page: PageInfo { next_cursor: None },
    })
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct JobParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    /// `platform`, `files` or the name of a mail server.
    server: Option<String>,
    kind: Option<BackupKind>,
    result: Option<BackupResult>,
}

/// What the backup containers did, newest first.
#[utoipa::path(get, path = "/api/v1/backup-jobs", tag = "backups", params(JobParams),
    security(("access_token" = [])),
    responses((status = 200, body = ListResponse<BackupJob>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn jobs(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Params(params): Params<JobParams>,
) -> Result<ListResponse<BackupJob>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let filter = JobFilter {
        server: params.server,
        kind: params.kind,
        result: params.result,
    };
    let page = page_request(params.limit, params.cursor)?;
    let jobs = state.backups.jobs(&actor, &filter, page).await?;
    Ok(ListResponse {
        data: jobs.items,
        page: PageInfo {
            next_cursor: jobs.next,
        },
    })
}
