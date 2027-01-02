use axum::{Json, extract::State, http::StatusCode, response::IntoResponse};
use resellermail_api_common::{ApiError, ApiResponse, PageInfo};
use resellermail_auth::{LoginRecord, SessionInfo, Tokens};
use resellermail_core::SessionId;
use resellermail_countries::CountrySource;
use resellermail_rbac::{Identity, Permission, Role, Stage};
use resellermail_tenants::{OwnTenant, TenantRef};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use super::auth::{Code, SignIn, SignInStage, refresh_cookie};
use crate::{
    app::AppState,
    error::Result,
    extract::{AnySession, Body, ClientInfo, Id, PageParams, Params, SignedIn},
    limits,
};

#[derive(Serialize, ToSchema)]
pub struct Me {
    id: Uuid,
    email: String,
    display_name: String,
    role: Role,
    permissions: Vec<Permission>,
    tenant: TenantRef,
    /// Absent for the platform.
    tenant_name: Option<String>,
    /// Whether the tenant buys from the platform and not from a reseller.
    /// Absent for the platform.
    direct: Option<bool>,
    mfa_enabled: bool,
    /// Whether the role, a personal permission or the company requires two-step sign-in.
    mfa_required: bool,
    /// The company will require two-step sign-in from this time on. Absent before it asks and
    /// after the time has come.
    #[serde(with = "time::serde::rfc3339::option")]
    two_step_required_from: Option<OffsetDateTime>,
    stage: SignInStage,
    /// How many of your API keys work. They all end when your password changes.
    api_keys: i64,
    /// Another portal sells and bills: there are no orders, prices, wallets or renewals here.
    billing_elsewhere: bool,
    /// Where you buy then, if the operator said so. Absent for whoever buys from a reseller.
    selling_portal_url: Option<String>,
}

impl Me {
    async fn new(state: &AppState, identity: Identity) -> Result<Self> {
        let api_keys = if identity.stage == Stage::Active {
            state.auth.usable_keys(&identity).await?
        } else {
            0
        };
        let selling = &state.selling;
        Ok(Self {
            api_keys,
            billing_elsewhere: selling.elsewhere,
            // Customers of a reseller must not learn of the shop of the platform.
            selling_portal_url: selling.portal_url.clone().filter(|url| {
                selling.elsewhere && !url.is_empty() && identity.direct != Some(false)
            }),
            id: identity.user_id.as_uuid(),
            mfa_required: identity.mfa_required(),
            two_step_required_from: identity
                .company_two_step_from
                .filter(|_| !identity.company_requires_mfa),
            role: identity.role,
            permissions: if identity.stage == Stage::Active {
                identity.permissions
            } else {
                Vec::new()
            },
            tenant: identity.tenant.into(),
            tenant_name: identity.tenant_name,
            direct: identity.direct,
            mfa_enabled: identity.mfa_enabled,
            stage: identity.stage.into(),
            email: identity.email,
            display_name: identity.display_name,
        })
    }
}

/// The signed-in user. Also answers before the second factor, so that the
/// portal knows which step comes next.
#[utoipa::path(get, path = "/api/v1/me", tag = "account", security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Me>), (status = 401, body = ApiError),
              (status = 403, body = ApiError)))]
pub async fn me(
    State(state): State<AppState>,
    AnySession(identity): AnySession,
) -> Result<ApiResponse<Me>> {
    let data = Me::new(&state, identity).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct RenameOwn {
    display_name: String,
}

/// Change your own name.
#[utoipa::path(patch, path = "/api/v1/me", tag = "account", request_body = RenameOwn,
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Me>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn rename(
    State(state): State<AppState>,
    SignedIn(mut identity): SignedIn,
    ClientInfo(client): ClientInfo,
    Body(body): Body<RenameOwn>,
) -> Result<ApiResponse<Me>> {
    let who = identity.user_id.to_string();
    state.limits.check(limits::OWN_DATA, &who).await?;
    identity.display_name = state
        .users
        .rename_own(&identity, &body.display_name, &client)
        .await?;
    let data = Me::new(&state, identity).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct ChangeEmail {
    email: String,
    #[schema(value_type = String, format = Password)]
    current_password: SecretString,
}

/// Ask for another sign-in address. It counts once the link sent to it was used,
/// within 24 hours. The answer does not say whether the address is already taken.
#[utoipa::path(post, path = "/api/v1/me/email", tag = "account", request_body = ChangeEmail,
    security(("access_token" = [])),
    responses((status = 202), (status = 401, body = ApiError), (status = 403, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError),
              (status = 503, body = ApiError)))]
pub async fn change_email(
    State(state): State<AppState>,
    SignedIn(identity): SignedIn,
    ClientInfo(client): ClientInfo,
    Body(body): Body<ChangeEmail>,
) -> Result<StatusCode> {
    limit_confirmations(&state, &identity).await?;
    state
        .auth
        .request_email_change(&identity, &body.email, &body.current_password, &client)
        .await?;
    Ok(StatusCode::ACCEPTED)
}

/// Your own organization, for its administrators.
#[utoipa::path(get, path = "/api/v1/me/tenant", tag = "account",
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<OwnTenant>), (status = 401, body = ApiError),
              (status = 403, body = ApiError)))]
pub async fn tenant(
    State(state): State<AppState>,
    SignedIn(identity): SignedIn,
) -> Result<ApiResponse<OwnTenant>> {
    let data = state.tenants.own(&identity).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct ChangeContact {
    /// Empty text removes it.
    contact_email: Option<String>,
    /// Empty text removes it.
    contact_phone: Option<String>,
}

/// Change the contact of your own organization. Absent fields stay as they are.
/// The name can only be changed by whoever is above it.
#[utoipa::path(patch, path = "/api/v1/me/tenant", tag = "account",
    request_body = ChangeContact, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<OwnTenant>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn change_tenant(
    State(state): State<AppState>,
    SignedIn(identity): SignedIn,
    ClientInfo(client): ClientInfo,
    Body(body): Body<ChangeContact>,
) -> Result<ApiResponse<OwnTenant>> {
    let who = identity.user_id.to_string();
    state.limits.check(limits::OWN_DATA, &who).await?;
    let data = state
        .tenants
        .change_own(&identity, body.contact_email, body.contact_phone, &client)
        .await?;
    Ok(ApiResponse { data })
}

#[derive(Serialize, ToSchema)]
pub struct OwnSessions {
    data: Vec<SessionInfo>,
    /// To be shown wherever a country is. Absent: this platform has no list of countries.
    country_source: Option<CountrySource>,
}

#[derive(Serialize, ToSchema)]
pub struct OwnSignIns {
    data: Vec<LoginRecord>,
    page: PageInfo,
    /// To be shown wherever a country is. Absent: this platform has no list of countries.
    country_source: Option<CountrySource>,
}

/// Own active sessions, most recent first.
#[utoipa::path(get, path = "/api/v1/me/sessions", tag = "account",
    security(("access_token" = [])),
    responses((status = 200, body = OwnSessions)))]
pub async fn sessions(
    State(state): State<AppState>,
    SignedIn(identity): SignedIn,
) -> Result<Json<OwnSessions>> {
    Ok(Json(OwnSessions {
        data: state.auth.sessions(&identity).await?,
        country_source: state.auth.countries().source(),
    }))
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

#[derive(Serialize, ToSchema)]
pub struct EndedOwn {
    /// Number of sessions that were ended.
    ended: u64,
    /// With `keep_current`: replaces the tokens of this session.
    sign_in: Option<SignIn>,
}

/// Every check of a password costs CPU time and, if it succeeds, an email.
async fn limit_confirmations(state: &AppState, identity: &Identity) -> Result<()> {
    let who = identity.user_id.to_string();
    Ok(state.limits.check(limits::CONFIRM, &who).await?)
}

/// Sign out everywhere, or everywhere else.
#[utoipa::path(delete, path = "/api/v1/me/sessions", tag = "account", params(EndSessions),
    security(("access_token" = [])), responses((status = 200, body = ApiResponse<EndedOwn>)))]
pub async fn end_sessions(
    State(state): State<AppState>,
    SignedIn(identity): SignedIn,
    ClientInfo(client): ClientInfo,
    Params(params): Params<EndSessions>,
) -> Result<axum::response::Response> {
    let (ended, tokens) = state
        .auth
        .end_own_sessions(&identity, params.keep_current, &client)
        .await?;
    Ok(with_tokens(tokens, |sign_in| EndedOwn { ended, sign_in }))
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
    responses((status = 200, body = OwnSignIns)))]
pub async fn login_history(
    State(state): State<AppState>,
    SignedIn(identity): SignedIn,
    Params(page): Params<PageParams>,
) -> Result<Json<OwnSignIns>> {
    let page = state.auth.login_history(&identity, page.request()?).await?;
    Ok(Json(OwnSignIns {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
        country_source: state.auth.countries().source(),
    }))
}

#[derive(Deserialize, ToSchema)]
pub struct ChangePassword {
    #[schema(value_type = String, format = Password)]
    current_password: SecretString,
    #[schema(value_type = String, format = Password)]
    password: SecretString,
}

#[derive(Serialize, ToSchema)]
pub struct PasswordChanged {
    #[serde(flatten)]
    session: SignIn,
    /// Programs that used them need new ones.
    api_keys_ended: u64,
}

/// Change your own password. Ends all sessions and starts a new one here. All your API keys end
/// too; `api_keys` of `GET /me` says before how many these are.
#[utoipa::path(post, path = "/api/v1/me/password", tag = "account",
    request_body = ChangePassword, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<PasswordChanged>), (status = 401, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn change_password(
    State(state): State<AppState>,
    SignedIn(identity): SignedIn,
    ClientInfo(client): ClientInfo,
    Body(body): Body<ChangePassword>,
) -> Result<axum::response::Response> {
    limit_confirmations(&state, &identity).await?;
    let (tokens, api_keys_ended) = state
        .auth
        .change_password(&identity, &body.current_password, &body.password, &client)
        .await?;
    let cookie = refresh_cookie(&tokens);
    let data = PasswordChanged {
        session: SignIn::new(tokens, Stage::Active),
        api_keys_ended,
    };
    Ok((cookie, ApiResponse { data }).into_response())
}

#[derive(Default, Deserialize, ToSchema)]
pub struct BeginMfaSetup {
    /// Not needed right after a sign-in that requires the setup. Needed in a
    /// session that was open before.
    #[schema(value_type = Option<String>, format = Password)]
    password: Option<SecretString>,
    /// Needed to replace an existing second factor.
    code: Option<String>,
    /// From the email of `/me/mfa/setup/email-code`. Needed for the first setup.
    email_code: Option<String>,
}

/// Send the code by email that the first setup of two-step sign-in needs.
#[utoipa::path(post, path = "/api/v1/me/mfa/setup/email-code", tag = "account",
    security(("access_token" = [])),
    responses((status = 202), (status = 403, body = ApiError), (status = 429, body = ApiError)))]
pub async fn send_mfa_setup_code(
    State(state): State<AppState>,
    AnySession(identity): AnySession,
    ClientInfo(client): ClientInfo,
) -> Result<StatusCode> {
    let who = identity.user_id.to_string();
    state.limits.check(limits::EMAIL_CODE, &who).await?;
    state.auth.send_mfa_setup_code(&identity, &client).await?;
    Ok(StatusCode::ACCEPTED)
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
    limit_confirmations(&state, &identity).await?;
    let setup = state
        .auth
        .begin_mfa_setup(
            &identity,
            body.password.as_ref(),
            body.code.as_deref(),
            body.email_code.as_deref(),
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
    /// Replaces the tokens used for this request.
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
    Ok(with_tokens(Some(tokens), |sign_in| MfaConfirmed {
        recovery_codes,
        sign_in,
    }))
}

/// A response that carries new tokens next to other data.
fn with_tokens<T: Serialize>(
    tokens: Option<Tokens>,
    data: impl FnOnce(Option<SignIn>) -> T,
) -> axum::response::Response {
    let Some(tokens) = tokens else {
        return ApiResponse { data: data(None) }.into_response();
    };
    let cookie = refresh_cookie(&tokens);
    let data = data(Some(SignIn::new(tokens, Stage::Active)));
    (cookie, ApiResponse { data }).into_response()
}

#[derive(Deserialize, ToSchema)]
pub struct PasswordAndCode {
    #[schema(value_type = String, format = Password)]
    password: SecretString,
    code: String,
}

/// Turn two-step sign-in off, unless the role or a personal permission
/// requires it.
#[utoipa::path(post, path = "/api/v1/me/mfa/disable", tag = "account",
    request_body = PasswordAndCode, security(("access_token" = [])),
    responses((status = 204), (status = 403, body = ApiError)))]
pub async fn disable_mfa(
    State(state): State<AppState>,
    SignedIn(identity): SignedIn,
    ClientInfo(client): ClientInfo,
    Body(body): Body<PasswordAndCode>,
) -> Result<StatusCode> {
    limit_confirmations(&state, &identity).await?;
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
    limit_confirmations(&state, &identity).await?;
    let recovery_codes = state
        .auth
        .new_recovery_codes(&identity, &body.password, &body.code, &client)
        .await?;
    Ok(ApiResponse {
        data: RecoveryCodes { recovery_codes },
    })
}
