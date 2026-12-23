use axum::{extract::State, http::StatusCode, response::IntoResponse};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_auth::{LoginRecord, SessionInfo};
use resellermail_core::SessionId;
use resellermail_rbac::{Permission, Role, Stage};
use resellermail_users::TenantRef;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use super::auth::{Code, SignIn, SignInStage, signed_in};
use crate::{
    app::AppState,
    error::Result,
    extract::{AnySession, Body, ClientInfo, Id, PageParams, Params, SignedIn},
};

#[derive(Serialize, ToSchema)]
pub struct Me {
    id: Uuid,
    email: String,
    display_name: String,
    role: Role,
    permissions: Vec<Permission>,
    tenant: TenantRef,
    mfa_enabled: bool,
    /// Whether the role requires two-step verification.
    mfa_required: bool,
    stage: SignInStage,
}

/// The signed-in user. Also answers before the second factor, so that the
/// portal knows which step comes next.
#[utoipa::path(get, path = "/api/v1/me", tag = "account", security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Me>), (status = 401, body = ApiError)))]
pub async fn me(AnySession(identity): AnySession) -> ApiResponse<Me> {
    ApiResponse {
        data: Me {
            id: identity.user_id.as_uuid(),
            mfa_required: identity.role.mfa_required(),
            role: identity.role,
            permissions: if identity.stage == Stage::Active {
                identity.permissions
            } else {
                Vec::new()
            },
            tenant: identity.tenant.into(),
            mfa_enabled: identity.mfa_enabled,
            stage: identity.stage.into(),
            email: identity.email,
            display_name: identity.display_name,
        },
    }
}

/// Own active sessions, most recent first.
#[utoipa::path(get, path = "/api/v1/me/sessions", tag = "account",
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Vec<SessionInfo>>)))]
pub async fn sessions(
    State(state): State<AppState>,
    SignedIn(identity): SignedIn,
) -> Result<ApiResponse<Vec<SessionInfo>>> {
    Ok(ApiResponse {
        data: state.auth.sessions(&identity).await?,
    })
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct EndSessions {
    /// Keep the session that makes this request.
    #[serde(default)]
    keep_current: bool,
}

#[derive(Serialize, ToSchema)]
pub struct Ended {
    /// Number of sessions that were ended.
    pub ended: u64,
}

/// Sign out everywhere.
#[utoipa::path(delete, path = "/api/v1/me/sessions", tag = "account", params(EndSessions),
    security(("access_token" = [])), responses((status = 200, body = ApiResponse<Ended>)))]
pub async fn end_sessions(
    State(state): State<AppState>,
    SignedIn(identity): SignedIn,
    ClientInfo(client): ClientInfo,
    Params(params): Params<EndSessions>,
) -> Result<ApiResponse<Ended>> {
    let ended = state
        .auth
        .end_own_sessions(&identity, params.keep_current, &client)
        .await?;
    Ok(ApiResponse {
        data: Ended { ended },
    })
}

/// End one of your own sessions.
#[utoipa::path(delete, path = "/api/v1/me/sessions/{id}", tag = "account",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 204), (status = 404, body = ApiError)))]
pub async fn end_session(
    State(state): State<AppState>,
    SignedIn(identity): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<StatusCode> {
    let session = SessionId::from_uuid(id);
    state.auth.end_session(&identity, session, &client).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Sign-in attempts on your own account, newest first.
#[utoipa::path(get, path = "/api/v1/me/login-history", tag = "account", params(PageParams),
    security(("access_token" = [])),
    responses((status = 200, body = ListResponse<LoginRecord>)))]
pub async fn login_history(
    State(state): State<AppState>,
    SignedIn(identity): SignedIn,
    Params(page): Params<PageParams>,
) -> Result<ListResponse<LoginRecord>> {
    let page = state.auth.login_history(&identity, page.request()?).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

#[derive(Deserialize, ToSchema)]
pub struct ChangePassword {
    #[schema(value_type = String, format = Password)]
    current_password: SecretString,
    #[schema(value_type = String, format = Password)]
    password: SecretString,
}

/// Change your own password. Ends your other sessions.
#[utoipa::path(post, path = "/api/v1/me/password", tag = "account",
    request_body = ChangePassword, security(("access_token" = [])),
    responses((status = 204), (status = 401, body = ApiError), (status = 422, body = ApiError)))]
pub async fn change_password(
    State(state): State<AppState>,
    SignedIn(identity): SignedIn,
    ClientInfo(client): ClientInfo,
    Body(body): Body<ChangePassword>,
) -> Result<StatusCode> {
    state
        .auth
        .change_password(&identity, &body.current_password, &body.password, &client)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Default, Deserialize, ToSchema)]
pub struct BeginMfaSetup {
    /// Not needed right after a sign-in that requires the setup.
    #[schema(value_type = Option<String>, format = Password)]
    password: Option<SecretString>,
    /// Needed to replace an existing second factor.
    code: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct MfaSetup {
    /// For typing into the app by hand.
    secret: String,
    /// Content of the QR code.
    otpauth_url: String,
}

/// Start setting up an authenticator app.
#[utoipa::path(post, path = "/api/v1/me/mfa/setup", tag = "account",
    request_body = BeginMfaSetup, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<MfaSetup>), (status = 403, body = ApiError)))]
pub async fn begin_mfa_setup(
    State(state): State<AppState>,
    AnySession(identity): AnySession,
    ClientInfo(client): ClientInfo,
    Body(body): Body<BeginMfaSetup>,
) -> Result<ApiResponse<MfaSetup>> {
    let setup = state
        .auth
        .begin_mfa_setup(
            &identity,
            body.password.as_ref(),
            body.code.as_deref(),
            &client,
        )
        .await?;
    Ok(ApiResponse {
        data: MfaSetup {
            secret: setup.secret.expose_secret().to_owned(),
            otpauth_url: setup.url.expose_secret().to_owned(),
        },
    })
}

#[derive(Serialize, ToSchema)]
pub struct RecoveryCodes {
    /// Shown once. Each works one time.
    recovery_codes: Vec<String>,
}

#[derive(Serialize, ToSchema)]
pub struct MfaConfirmed {
    /// Shown once. Each works one time.
    recovery_codes: Vec<String>,
    /// Present if this completed a sign-in.
    sign_in: Option<SignIn>,
}

/// Finish the setup with the first code from the app.
#[utoipa::path(post, path = "/api/v1/me/mfa/confirm", tag = "account", request_body = Code,
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<MfaConfirmed>), (status = 422, body = ApiError)))]
pub async fn confirm_mfa_setup(
    State(state): State<AppState>,
    AnySession(identity): AnySession,
    ClientInfo(client): ClientInfo,
    Body(body): Body<Code>,
) -> Result<axum::response::Response> {
    let (recovery_codes, tokens) = state
        .auth
        .confirm_mfa_setup(&identity, &body.code, &client)
        .await?;
    let access = tokens.as_ref().map(|tokens| tokens.access.clone());
    let mut response = ApiResponse {
        data: MfaConfirmed {
            recovery_codes,
            sign_in: access.map(|access_token| SignIn {
                access_token,
                expires_in: resellermail_auth::ACCESS_TOKEN_SECONDS,
                stage: SignInStage::Active,
            }),
        },
    }
    .into_response();
    if let Some(tokens) = tokens {
        let cookies = signed_in(tokens, Stage::Active);
        response.headers_mut().extend(
            cookies
                .headers()
                .get_all(axum::http::header::SET_COOKIE)
                .iter()
                .map(|value| (axum::http::header::SET_COOKIE, value.clone())),
        );
    }
    Ok(response)
}

#[derive(Deserialize, ToSchema)]
pub struct PasswordAndCode {
    #[schema(value_type = String, format = Password)]
    password: SecretString,
    code: String,
}

/// Turn two-step verification off, unless the role requires it.
#[utoipa::path(post, path = "/api/v1/me/mfa/disable", tag = "account",
    request_body = PasswordAndCode, security(("access_token" = [])),
    responses((status = 204), (status = 403, body = ApiError)))]
pub async fn disable_mfa(
    State(state): State<AppState>,
    SignedIn(identity): SignedIn,
    ClientInfo(client): ClientInfo,
    Body(body): Body<PasswordAndCode>,
) -> Result<StatusCode> {
    state
        .auth
        .disable_mfa(&identity, &body.password, &body.code, &client)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Replace the recovery codes.
#[utoipa::path(post, path = "/api/v1/me/mfa/recovery-codes", tag = "account",
    request_body = PasswordAndCode, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<RecoveryCodes>), (status = 403, body = ApiError)))]
pub async fn new_recovery_codes(
    State(state): State<AppState>,
    SignedIn(identity): SignedIn,
    ClientInfo(client): ClientInfo,
    Body(body): Body<PasswordAndCode>,
) -> Result<ApiResponse<RecoveryCodes>> {
    let recovery_codes = state
        .auth
        .new_recovery_codes(&identity, &body.password, &body.code, &client)
        .await?;
    Ok(ApiResponse {
        data: RecoveryCodes { recovery_codes },
    })
}
