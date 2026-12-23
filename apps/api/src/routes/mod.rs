//! Handlers. Each is registered through its OpenAPI description, so an
//! endpoint that is missing from the contract cannot exist.

mod account;
mod audit;
mod auth;
mod users;

use utoipa_axum::{router::OpenApiRouter, routes};

use crate::app::AppState;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(auth::login))
        .routes(routes!(auth::verify_mfa))
        .routes(routes!(auth::refresh))
        .routes(routes!(auth::logout))
        .routes(routes!(auth::forgot_password))
        .routes(routes!(auth::reset_password))
        .routes(routes!(auth::accept_invitation))
        .routes(routes!(account::me))
        .routes(routes!(account::sessions, account::end_sessions))
        .routes(routes!(account::end_session))
        .routes(routes!(account::login_history))
        .routes(routes!(account::change_password))
        .routes(routes!(account::begin_mfa_setup))
        .routes(routes!(account::confirm_mfa_setup))
        .routes(routes!(account::disable_mfa))
        .routes(routes!(account::new_recovery_codes))
        .routes(routes!(users::list, users::invite))
        .routes(routes!(users::get, users::rename))
        .routes(routes!(users::set_role))
        .routes(routes!(users::block))
        .routes(routes!(users::restore))
        .routes(routes!(users::invite_again))
        .routes(routes!(users::reset_mfa))
        .routes(routes!(users::end_sessions))
        .routes(routes!(audit::search))
}
