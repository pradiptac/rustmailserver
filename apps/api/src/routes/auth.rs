use axum::{
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{AppendHeaders, IntoResponse},
};
use resellermail_api_common::{ApiError, ApiResponse, ErrorCode};
use resellermail_auth::{ACCESS_TOKEN_SECONDS, REFRESH_TOKEN_DAYS, Tokens};
use resellermail_rbac::Stage;
use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    app::AppState,
    error::Result,
    extract::{AnyPlace, AnySession, Body, ClientInfo},
    limits,
};

/// The prefix makes browsers refuse it from any other host. Without it, a page under another
/// name of the same domain could plant the session of an attacker. It needs the path `/`, so
/// the browser sends it with every request to the portal; only `refresh` and `logout` read it.
const COOKIE: &str = "__Host-rm_refresh";

#[derive(Clone, Copy, Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SignInStage {
    /// Send a code to `/auth/mfa/verify`.
    MfaPending,
    /// Set up two-step sign-in at `/me/mfa/setup`.
    MfaSetup,
    Active,
}

impl From<Stage> for SignInStage {
    fn from(stage: Stage) -> Self {
        match stage {
            Stage::MfaPending => Self::MfaPending,
            Stage::MfaSetup => Self::MfaSetup,
            Stage::Active => Self::Active,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct SignIn {
    /// Send as `Authorization: Bearer ...`. Keep it in memory only.
    pub access_token: String,
    /// Seconds.
    pub expires_in: u64,
    pub stage: SignInStage,
}

/// Without `Domain`, so that it goes back only to the very host it came from: the
/// portal of one brand never receives the session of another.
fn set_cookie(value: &str, max_age: i64) -> AppendHeaders<[(header::HeaderName, String); 1]> {
    AppendHeaders([(
        header::SET_COOKIE,
        format!("{COOKIE}={value}; Path=/; Max-Age={max_age}; HttpOnly; Secure; SameSite=Strict"),
    )])
}

impl SignIn {
    pub fn new(tokens: Tokens, stage: Stage) -> Self {
        Self {
            access_token: tokens.access,
            expires_in: ACCESS_TOKEN_SECONDS,
            stage: stage.into(),
        }
    }
}

/// `None` while the sign-in is not complete.
pub fn refresh_cookie(tokens: &Tokens) -> Option<AppendHeaders<[(header::HeaderName, String); 1]>> {
    let token = tokens.refresh_str()?;
    Some(set_cookie(token, i64::from(REFRESH_TOKEN_DAYS) * 86_400))
}

pub fn signed_in(tokens: Tokens, stage: Stage) -> axum::response::Response {
    let cookie = refresh_cookie(&tokens);
    let data = SignIn::new(tokens, stage);
    (cookie, ApiResponse { data }).into_response()
}

#[derive(Deserialize, ToSchema)]
pub struct Credentials {
    email: String,
    #[schema(value_type = String, format = Password)]
    password: SecretString,
}

/// Sign in with address and password.
#[utoipa::path(post, path = "/api/v1/auth/login", tag = "auth", request_body = Credentials,
    responses((status = 200, body = ApiResponse<SignIn>), (status = 401, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn login(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    Body(body): Body<Credentials>,
) -> Result<axum::response::Response> {
    state.limits.check_ip(limits::LOGIN, client.ip).await?;
    let result = state
        .auth
        .login(&body.email, &body.password, &client)
        .await?;
    Ok(signed_in(result.tokens, result.stage))
}

#[derive(Deserialize, ToSchema)]
pub struct Code {
    /// Six digits from the app, or a recovery code.
    pub(super) code: String,
}

/// Second step of a sign-in.
#[utoipa::path(post, path = "/api/v1/auth/mfa/verify", tag = "auth", request_body = Code,
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<SignIn>), (status = 422, body = ApiError)))]
pub async fn verify_mfa(
    State(state): State<AppState>,
    AnySession(identity): AnySession,
    ClientInfo(client): ClientInfo,
    Body(body): Body<Code>,
) -> Result<axum::response::Response> {
    state.limits.check_ip(limits::CODE, client.ip).await?;
    let tokens = state
        .auth
        .verify_mfa(&identity, &body.code, &client)
        .await?;
    Ok(signed_in(tokens, Stage::Active))
}

fn cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(COOKIE)?.strip_prefix('='))
        .filter(|value| !value.is_empty())
}

/// Exchange the refresh cookie for a new access token.
///
/// The only endpoint that trusts a cookie, so it also requires the portal's
/// own `Origin`: one of the three portals, or the address of a brand that is
/// switched on.
#[utoipa::path(post, path = "/api/v1/auth/refresh", tag = "auth",
    responses((status = 200, body = ApiResponse<SignIn>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 429, body = ApiError)))]
pub async fn refresh(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    headers: HeaderMap,
) -> Result<axum::response::Response> {
    let wrong = || ApiError::new(ErrorCode::Forbidden, "Wrong origin.");
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    let place = origin.and_then(|origin| state.auth.portals().by_origin(origin));
    let place = place.ok_or_else(wrong)?;
    state.limits.check_ip(limits::REFRESH, client.ip).await?;
    if !state.brands.is_portal(place).await? {
        return Err(wrong().into());
    }
    let Some(token) = cookie(&headers) else {
        return Err(ApiError::new(ErrorCode::Unauthenticated, "Sign in first.").into());
    };
    let result = state.auth.refresh(token, &client).await?;
    Ok(signed_in(result.tokens, result.stage))
}

/// End the current session. Works from every network.
#[utoipa::path(post, path = "/api/v1/auth/logout", tag = "auth", security(("access_token" = [])),
    responses((status = 204), (status = 401, body = ApiError)))]
pub async fn logout(
    State(state): State<AppState>,
    AnyPlace(identity): AnyPlace,
    ClientInfo(client): ClientInfo,
) -> Result<impl IntoResponse> {
    state.auth.logout(&identity, &client).await?;
    Ok((StatusCode::NO_CONTENT, set_cookie("", 0)))
}

#[derive(Deserialize, ToSchema)]
pub struct ForgotPassword {
    email: String,
}

/// Ask for a password reset email. The answer is always the same.
#[utoipa::path(post, path = "/api/v1/auth/password/forgot", tag = "auth",
    request_body = ForgotPassword,
    responses((status = 202), (status = 429, body = ApiError)))]
pub async fn forgot_password(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    Body(body): Body<ForgotPassword>,
) -> Result<StatusCode> {
    state.limits.check_ip(limits::FORGOT, client.ip).await?;
    state.auth.request_password_reset(&body.email).await?;
    Ok(StatusCode::ACCEPTED)
}

#[derive(Deserialize, ToSchema)]
pub struct NewPassword {
    /// From the link in the email.
    token: String,
    #[schema(value_type = String, format = Password)]
    password: SecretString,
}

#[derive(Serialize, ToSchema)]
pub struct PasswordReset {
    /// Programs that used them need new ones.
    api_keys_ended: u64,
}

/// Set a new password with a link from an email. Ends all sessions and all API keys.
#[utoipa::path(post, path = "/api/v1/auth/password/reset", tag = "auth",
    request_body = NewPassword,
    responses((status = 200, body = ApiResponse<PasswordReset>), (status = 422, body = ApiError)))]
pub async fn reset_password(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    Body(body): Body<NewPassword>,
) -> Result<ApiResponse<PasswordReset>> {
    state.limits.check_ip(limits::LINK, client.ip).await?;
    let api_keys_ended = state
        .auth
        .reset_password(&body.token, &body.password, &client)
        .await?;
    Ok(ApiResponse {
        data: PasswordReset { api_keys_ended },
    })
}

#[derive(Deserialize, ToSchema)]
pub struct ConfirmEmail {
    /// From the link in the email.
    token: String,
}

/// Confirm a new sign-in address with the link sent to it. Ends all sessions
/// but the one that asked for the change.
#[utoipa::path(post, path = "/api/v1/auth/email/confirm", tag = "auth",
    request_body = ConfirmEmail,
    responses((status = 204), (status = 422, body = ApiError), (status = 429, body = ApiError)))]
pub async fn confirm_email(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    Body(body): Body<ConfirmEmail>,
) -> Result<StatusCode> {
    state.limits.check_ip(limits::LINK, client.ip).await?;
    state
        .auth
        .confirm_email_change(&body.token, &client)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Accept an invitation by choosing a password.
#[utoipa::path(post, path = "/api/v1/auth/invitation/accept", tag = "auth",
    request_body = NewPassword, responses((status = 204), (status = 422, body = ApiError)))]
pub async fn accept_invitation(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    Body(body): Body<NewPassword>,
) -> Result<StatusCode> {
    state.limits.check_ip(limits::LINK, client.ip).await?;
    state
        .auth
        .accept_invitation(&body.token, &body.password, &client)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_its_own_cookie() {
        let read = |text: &'static str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::COOKIE, text.parse().unwrap());
            cookie(&headers).map(str::to_owned)
        };
        assert_eq!(
            read("a=1; __Host-rm_refresh=abc; b=2").as_deref(),
            Some("abc")
        );
        assert_eq!(
            read("__Host-rm_refresh_x=abc; x__Host-rm_refresh=1; rm_refresh=1"),
            None
        );
        assert_eq!(read("__Host-rm_refresh="), None);
    }
}
