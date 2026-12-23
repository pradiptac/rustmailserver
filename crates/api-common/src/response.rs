use axum::{Json, response::IntoResponse};
use serde::Serialize;

/// Success envelope: `{"data": ...}`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct ApiResponse<T> {
    pub data: T,
}

impl<T: Serialize> IntoResponse for ApiResponse<T> {
    fn into_response(self) -> axum::response::Response {
        Json(self).into_response()
    }
}

/// List envelope: `{"data": [...], "page": {"next_cursor": "..."}}`.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct ListResponse<T> {
    pub data: Vec<T>,
    pub page: PageInfo,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct PageInfo {
    /// Pass as `cursor` to get the next page. Absent on the last one.
    pub next_cursor: Option<uuid::Uuid>,
}

impl<T: Serialize> IntoResponse for ListResponse<T> {
    fn into_response(self) -> axum::response::Response {
        Json(self).into_response()
    }
}
