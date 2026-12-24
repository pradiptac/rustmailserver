//! HTTP conventions shared by every service: response envelope, error codes,
//! request IDs and health endpoints.

pub mod error;
pub mod health;
pub mod http_metrics;
pub mod request_id;
pub mod response;

pub use error::{ApiError, ErrorCode};
pub use response::{ApiResponse, ListResponse, PageInfo};
