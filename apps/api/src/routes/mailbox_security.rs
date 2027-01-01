//! The page "Security of my mailbox" for owners, who have no account, and what administrators
//! decide about it. See `resellermail_mailboxes::OwnPage` for who may do what.

use std::{future::Future, time::Duration};

use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{AppendHeaders, IntoResponse},
};
use resellermail_api_common::{ApiError, ApiResponse};
use resellermail_auth::Confirm;
use resellermail_core::{CustomerId, MailboxId};
use resellermail_mailboxes::{
    Claim, Mailbox, MailboxSecurity, MailboxSignInRules, OwnPage, Proof, SecurityLink, SentTo,
    Session, Visitor,
};
use resellermail_rbac::Permission;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use tokio::time::Instant;
use utoipa::ToSchema;

use super::mailbox_links::{InviteOwner, LinkToken};
use crate::{
    app::AppState,
    confirm::confirmed,
    error::Result,
    extract::{Body, Caller, ClientInfo, Id, SignedIn},
    limits,
};

/// The prefix binds it to this one host, and keeps pages under other names from planting one.
const COOKIE: &str = "__Host-rm_mailbox";
const COOKIE_SECONDS: u32 = 900;
/// Longer than a sign-in at the mail server takes, so that the time says nothing about whether
/// there is such a mailbox.
const ANSWER_AFTER: Duration = Duration::from_secs(1);

// For administrators -----------------------------------------------------------------------

/// How the owners of the mailboxes of a customer sign in, and how far they are.
#[utoipa::path(get, path = "/api/v1/customers/{id}/sign-in-rules/mailboxes", tag = "customers",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<MailboxSignInRules>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn rules(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<MailboxSignInRules>> {
    let id = CustomerId::from_uuid(id);
    let data = state.mailboxes.sign_in_rules(&actor, id).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ChangeSignInRules {
    /// Ask owners for two-step sign-in, and give each 3 to 30 days for it. Absent or `null`: do
    /// not ask. Then every mailbox that waits opens again.
    #[serde(default)]
    two_step_days: Option<i16>,
    /// Addresses or networks such as `203.0.113.0/24`, at most 20. Mailboxes can be opened only
    /// from there, also with app passwords. Empty: from everywhere.
    networks: Vec<String>,
    /// Your own password, see `CONFIRMATION_NEEDED`. Not needed for ten minutes after the last
    /// time.
    confirm: Option<Confirm>,
}

/// Change how the owners of the mailboxes of a customer sign in.
///
/// When the time for two-step sign-in is over, the password alone opens nothing until the owner
/// has set it up. Mail arrives, and app passwords from before go on working.
#[utoipa::path(put, path = "/api/v1/customers/{id}/sign-in-rules/mailboxes", tag = "customers",
    params(("id" = Uuid, Path)), request_body = ChangeSignInRules, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<MailboxSignInRules>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn set_rules(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<ChangeSignInRules>,
) -> Result<ApiResponse<MailboxSignInRules>> {
    let given = body.confirm.as_ref();
    confirmed(&state, &actor, Permission::MailboxesManage, given, &client).await?;
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let networks = resellermail_mailboxes::networks::check(&body.networks)?;
    if body.two_step_days.is_some() {
        // Otherwise every owner would be locked out, and nobody could do anything about it.
        state.own_page.can_set_up()?;
    }
    let id = CustomerId::from_uuid(id);
    let data = state
        .mailboxes
        .set_sign_in_rules(&actor, id, body.two_step_days, networks, &client)
        .await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewSecurityLink {
    /// An address that the owner can read already, not one of this mailbox.
    email: Option<String>,
    /// `true`: the answer has the link, once, and you pass it on.
    #[serde(default)]
    link: bool,
    /// Your own password, see `CONFIRMATION_NEEDED`. Not needed for ten minutes after the last
    /// time.
    confirm: Option<Confirm>,
}

#[derive(Serialize, ToSchema)]
pub struct LinkedMailbox {
    #[serde(flatten)]
    mailbox: Mailbox,
    /// Only if you asked for the link, and only in this answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    security_link: Option<String>,
}

/// Make a link with which the owner of a mailbox sets up two-step sign-in.
///
/// For somebody whose mailbox waits, or whose phone is gone. The link works once and for 24
/// hours, and only together with the password of the mailbox; earlier ones stop working. The
/// owner is told.
#[utoipa::path(post, path = "/api/v1/mailboxes/{id}/two-step/link", tag = "mailboxes",
    params(("id" = Uuid, Path)), request_body = NewSecurityLink, security(("access_token" = [])),
    responses((status = 202, body = ApiResponse<LinkedMailbox>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn link(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<NewSecurityLink>,
) -> Result<(StatusCode, ApiResponse<LinkedMailbox>)> {
    let given = body.confirm.as_ref();
    confirmed(&state, &actor, Permission::MailboxesManage, given, &client).await?;
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let to = InviteOwner::new(body.email, body.link).send_to()?;
    let id = MailboxId::from_uuid(id);
    let made = state
        .mailboxes
        .two_step_link(&actor, id, to, &client)
        .await?;
    let data = LinkedMailbox {
        mailbox: made.mailbox,
        security_link: made.link.map(|link| link.expose_secret().to_owned()),
    };
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

// For owners -------------------------------------------------------------------------------

fn cookie(headers: &HeaderMap) -> Option<SecretString> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(COOKIE)?.strip_prefix('='))
        .map(Into::into)
}

/// The session of the owner. Every request counts, before the mail server is asked anything.
pub(super) async fn owner(state: &AppState, headers: &HeaderMap) -> Result<Session> {
    let token = cookie(headers).unwrap_or_default();
    let session = state.own_page.session(&token).await?;
    let who = session.mailbox.to_string();
    state.limits.check(limits::MAILBOX_OWNER, &who).await?;
    Ok(session)
}

/// The same for what asks for the password again.
async fn owner_with_password(state: &AppState, headers: &HeaderMap) -> Result<Session> {
    let session = owner(state, headers).await?;
    let who = session.mailbox.to_string();
    let limit = limits::MAILBOX_OWNER_PASSWORD;
    state.limits.check(limit, &who).await?;
    Ok(session)
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenMailbox {
    /// Of the mailbox. Not with `token`.
    address: Option<String>,
    /// From a link, behind `#token=`. It is used up.
    #[schema(value_type = Option<String>)]
    token: Option<SecretString>,
    #[schema(value_type = String, format = Password)]
    password: SecretString,
    /// From the app of the owner.
    #[schema(value_type = Option<String>)]
    code: Option<SecretString>,
    /// Instead of the code, once each. Then only a new set-up is possible.
    #[schema(value_type = Option<String>)]
    recovery_code: Option<SecretString>,
}

/// Look at a link to the page of owners. Does not use it up.
#[utoipa::path(post, path = "/api/v1/mailbox-security/link", tag = "mailbox owners",
    request_body = LinkToken,
    responses((status = 200, body = ApiResponse<SecurityLink>), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn look_at_link(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    Body(body): Body<LinkToken>,
) -> Result<ApiResponse<SecurityLink>> {
    let limit = limits::MAILBOX_LINK;
    state.limits.check_ip(limit, client.ip).await?;
    let data = state.own_page.open_link(body.token()).await?;
    Ok(ApiResponse { data })
}

/// Sign in to the page of owners.
///
/// Sets a cookie for 15 minutes. `MFA_REQUIRED`: the password is right, and a code or a recovery
/// code is missing. Everything else that is wrong gives the same answer, whether there is such a
/// mailbox or not.
#[utoipa::path(post, path = "/api/v1/mailbox-security/open", tag = "mailbox owners",
    request_body = OpenMailbox,
    responses((status = 200, body = ApiResponse<MailboxSecurity>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError),
              (status = 503, body = ApiError)))]
pub async fn open(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    Body(body): Body<OpenMailbox>,
) -> Result<impl IntoResponse> {
    at_the_same_time(async {
        let limit = limits::MAILBOX_OPEN;
        state.limits.check_ip(limit, client.ip).await?;
        let claim = match (body.address, body.token) {
            (Some(address), None) => Claim::Address(address),
            (None, Some(token)) => Claim::Link(token),
            _ => return Err(ApiError::invalid("address", "Enter the address.").into()),
        };
        let page: &OwnPage = &state.own_page;
        let asked = page.asked(claim, &client).await?;
        let mailbox = &asked.limited_as;
        let (limit, who) = match &asked.from {
            Visitor::Link(name) => (limits::MAILBOX_OPEN_LINK, name.clone()),
            from => {
                let one = format!("{mailbox} {}", client.ip.to_canonical());
                let limit = limits::MAILBOX_OPEN_ONE;
                state.limits.check(limit, &one).await?;
                match from {
                    Visitor::Known(network) => {
                        (limits::MAILBOX_OPEN_KNOWN, format!("{mailbox} {network}"))
                    }
                    _ => (limits::MAILBOX_OPEN_DAY, mailbox.clone()),
                }
            }
        };
        state.limits.check(limit, &who).await?;
        let proof = Proof {
            password: body.password,
            code: body.code,
        };
        let code = body.recovery_code.as_ref();
        let (token, session) = page.open(asked, &proof, code, &client).await?;
        let data = page.state(&session, &client).await?;
        let cookie = format!(
            "{COOKIE}={}; Path=/; Max-Age={COOKIE_SECONDS}; HttpOnly; Secure; SameSite=Strict",
            token.expose_secret()
        );
        Ok((
            AppendHeaders([(header::SET_COOKIE, cookie)]),
            ApiResponse { data },
        ))
    })
    .await
}

async fn at_the_same_time<T>(work: impl Future<Output = T>) -> T {
    let until = Instant::now() + ANSWER_AFTER;
    let done = work.await;
    tokio::time::sleep_until(until).await;
    done
}

/// Sign out of the page of owners.
#[utoipa::path(post, path = "/api/v1/mailbox-security/close", tag = "mailbox owners",
    responses((status = 204)))]
pub async fn close(State(state): State<AppState>, headers: HeaderMap) -> Result<impl IntoResponse> {
    if let Some(token) = cookie(&headers) {
        state.own_page.close(&token).await?;
    }
    let gone = format!("{COOKIE}=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Strict");
    Ok((
        StatusCode::NO_CONTENT,
        AppendHeaders([(header::SET_COOKIE, gone)]),
    ))
}

/// How the mailbox of the owner is opened.
#[utoipa::path(get, path = "/api/v1/mailbox-security", tag = "mailbox owners",
    responses((status = 200, body = ApiResponse<MailboxSecurity>), (status = 401, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn state(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    headers: HeaderMap,
) -> Result<ApiResponse<MailboxSecurity>> {
    let session = owner(&state, &headers).await?;
    let data = state.own_page.state(&session, &client).await?;
    Ok(ApiResponse { data })
}

/// Send the owner the link that is needed before two-step sign-in is set up.
///
/// To the private address, or into the mailbox where there is none. It works once, for one hour,
/// together with the password.
#[utoipa::path(post, path = "/api/v1/mailbox-security/two-step/link", tag = "mailbox owners",
    responses((status = 202, body = ApiResponse<SentTo>), (status = 401, body = ApiError),
              (status = 409, body = ApiError), (status = 429, body = ApiError)))]
pub async fn send_link(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    headers: HeaderMap,
) -> Result<(StatusCode, ApiResponse<SentTo>)> {
    let session = owner_with_password(&state, &headers).await?;
    let data = state.own_page.send_link(&session, &client).await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct OwnerProof {
    /// The present one, once more.
    #[schema(value_type = String, format = Password)]
    password: SecretString,
    /// From the present app of the owner, with two-step sign-in.
    #[schema(value_type = Option<String>)]
    code: Option<SecretString>,
}

impl From<OwnerProof> for Proof {
    fn from(body: OwnerProof) -> Self {
        Self {
            password: body.password,
            code: body.code,
        }
    }
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BeginTwoStep {
    /// The present one, once more.
    #[schema(value_type = String, format = Password)]
    password: SecretString,
    /// From the present app of the owner, if there is one and no link was used.
    #[schema(value_type = Option<String>)]
    code: Option<SecretString>,
    /// Needed after a recovery code, and only then.
    #[schema(value_type = Option<String>, format = Password)]
    new_password: Option<SecretString>,
}

#[derive(Serialize, ToSchema)]
pub struct TwoStepToSetUp {
    /// For typing into the app by hand.
    secret: String,
    /// `otpauth://` address for the QR code.
    url: String,
    #[serde(with = "time::serde::rfc3339")]
    expires_at: OffsetDateTime,
}

/// Begin to set up two-step sign-in of a mailbox. Changes nothing before `confirm`.
#[utoipa::path(post, path = "/api/v1/mailbox-security/two-step/begin", tag = "mailbox owners",
    request_body = BeginTwoStep,
    responses((status = 200, body = ApiResponse<TwoStepToSetUp>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError),
              (status = 503, body = ApiError)))]
pub async fn begin(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    headers: HeaderMap,
    Body(body): Body<BeginTwoStep>,
) -> Result<ApiResponse<TwoStepToSetUp>> {
    let session = owner_with_password(&state, &headers).await?;
    let proof = Proof {
        password: body.password,
        code: body.code,
    };
    let new = body.new_password.as_ref();
    let made = state
        .own_page
        .begin_two_step(&session, &proof, new, &client)
        .await?;
    let data = TwoStepToSetUp {
        secret: made.secret.expose_secret().to_owned(),
        url: made.url.expose_secret().to_owned(),
        expires_at: made.expires_at,
    };
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfirmTwoStep {
    /// From the app that was just set up.
    #[schema(value_type = String)]
    code: SecretString,
}

#[derive(Serialize, ToSchema)]
pub struct MailboxRecoveryCodes {
    /// Each opens the page once if the phone is gone. Shown only now.
    recovery_codes: Vec<String>,
    state: MailboxSecurity,
}

async fn with_codes(
    state: &AppState,
    session: &Session,
    client: &resellermail_core::Client,
    codes: Vec<SecretString>,
) -> Result<ApiResponse<MailboxRecoveryCodes>> {
    let data = MailboxRecoveryCodes {
        recovery_codes: codes
            .iter()
            .map(|code| code.expose_secret().to_owned())
            .collect(),
        state: state.own_page.state(session, client).await?,
    };
    Ok(ApiResponse { data })
}

/// Turn two-step sign-in of a mailbox on, with the first code of the app.
///
/// All other sign-ins with the password end. App passwords stay, unless the password is new.
#[utoipa::path(post, path = "/api/v1/mailbox-security/two-step/confirm", tag = "mailbox owners",
    request_body = ConfirmTwoStep,
    responses((status = 200, body = ApiResponse<MailboxRecoveryCodes>), (status = 401, body = ApiError),
              (status = 409, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn confirm(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    headers: HeaderMap,
    Body(body): Body<ConfirmTwoStep>,
) -> Result<ApiResponse<MailboxRecoveryCodes>> {
    let session = owner_with_password(&state, &headers).await?;
    let page = &state.own_page;
    let codes = page.confirm_two_step(&session, &body.code, &client).await?;
    // It is an ordinary one from now on.
    let session = page.session(&cookie(&headers).unwrap_or_default()).await?;
    with_codes(&state, &session, &client, codes).await
}

/// Turn two-step sign-in of a mailbox off. Not while the company asks for it.
#[utoipa::path(post, path = "/api/v1/mailbox-security/two-step/remove", tag = "mailbox owners",
    request_body = OwnerProof,
    responses((status = 200, body = ApiResponse<MailboxSecurity>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 409, body = ApiError),
              (status = 429, body = ApiError), (status = 503, body = ApiError)))]
pub async fn remove(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    headers: HeaderMap,
    Body(body): Body<OwnerProof>,
) -> Result<ApiResponse<MailboxSecurity>> {
    let session = owner_with_password(&state, &headers).await?;
    let page = &state.own_page;
    page.remove_two_step(&session, &body.into(), &client)
        .await?;
    let data = page.state(&session, &client).await?;
    Ok(ApiResponse { data })
}

/// Make new recovery codes of a mailbox. The old ones stop working.
#[utoipa::path(post, path = "/api/v1/mailbox-security/recovery-codes", tag = "mailbox owners",
    request_body = OwnerProof,
    responses((status = 200, body = ApiResponse<MailboxRecoveryCodes>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 409, body = ApiError),
              (status = 429, body = ApiError), (status = 503, body = ApiError)))]
pub async fn renew_codes(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    headers: HeaderMap,
    Body(body): Body<OwnerProof>,
) -> Result<ApiResponse<MailboxRecoveryCodes>> {
    let session = owner_with_password(&state, &headers).await?;
    let page = &state.own_page;
    let proof = body.into();
    let codes = page.renew_recovery_codes(&session, &proof, &client).await?;
    with_codes(&state, &session, &client, codes).await
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewOwnPassword {
    /// The present one.
    #[schema(value_type = String, format = Password)]
    password: SecretString,
    /// From the app of the owner, with two-step sign-in.
    #[schema(value_type = Option<String>)]
    code: Option<SecretString>,
    #[schema(value_type = String, format = Password)]
    new_password: SecretString,
}

/// Change the password of a mailbox as its owner.
///
/// All other sign-ins and all app passwords end; two-step sign-in stays.
#[utoipa::path(post, path = "/api/v1/mailbox-security/password", tag = "mailbox owners",
    request_body = NewOwnPassword,
    responses((status = 200, body = ApiResponse<MailboxSecurity>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError),
              (status = 503, body = ApiError)))]
pub async fn password(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    headers: HeaderMap,
    Body(body): Body<NewOwnPassword>,
) -> Result<ApiResponse<MailboxSecurity>> {
    let session = owner_with_password(&state, &headers).await?;
    let page = &state.own_page;
    let proof = Proof {
        password: body.password,
        code: body.code,
    };
    page.change_password(&session, &proof, &body.new_password, &client)
        .await?;
    let data = page.state(&session, &client).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateAppPassword {
    /// 1 to 60 letters, for example the phone it is for.
    description: String,
    /// 1 to 3650. Absent: it does not expire.
    days: Option<u16>,
    /// For a phone with ActiveSync ("Exchange"): only such an app password works there. It also
    /// works for mail, calendar and contacts, but not for filters. 409 if the mailbox may not
    /// use ActiveSync.
    #[serde(default)]
    active_sync: bool,
    /// The present one, once more.
    #[schema(value_type = String, format = Password)]
    password: SecretString,
    /// From the app of the owner, with two-step sign-in.
    #[schema(value_type = Option<String>)]
    code: Option<SecretString>,
}

#[derive(Serialize, ToSchema)]
pub struct CreatedAppPassword {
    id: String,
    /// Shown only now. Programs use it with the address of the mailbox.
    password: String,
    address: String,
    state: MailboxSecurity,
}

/// Make an app password for a phone or a mail program. Takes some seconds.
#[utoipa::path(post, path = "/api/v1/mailbox-security/app-passwords", tag = "mailbox owners",
    request_body = CreateAppPassword,
    responses((status = 201, body = ApiResponse<CreatedAppPassword>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError),
              (status = 503, body = ApiError)))]
pub async fn create_app_password(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    headers: HeaderMap,
    Body(body): Body<CreateAppPassword>,
) -> Result<(StatusCode, ApiResponse<CreatedAppPassword>)> {
    let session = owner_with_password(&state, &headers).await?;
    let page = &state.own_page;
    let proof = Proof {
        password: body.password,
        code: body.code,
    };
    let made = page
        .make_app_password(
            &session,
            proof,
            &body.description,
            body.days,
            body.active_sync,
            &client,
        )
        .await?;
    let data = CreatedAppPassword {
        id: made.id,
        password: made.password.expose_secret().to_owned(),
        address: made.address,
        state: page.state(&session, &client).await?,
    };
    Ok((StatusCode::CREATED, ApiResponse { data }))
}

async fn remove_app_passwords(
    state: &AppState,
    headers: &HeaderMap,
    client: &resellermail_core::Client,
    id: Option<&str>,
) -> Result<ApiResponse<MailboxSecurity>> {
    let session = owner(state, headers).await?;
    let page = &state.own_page;
    page.remove_app_passwords(&session, id, client).await?;
    let data = page.state(&session, client).await?;
    Ok(ApiResponse { data })
}

/// Remove one app password of a mailbox.
#[utoipa::path(delete, path = "/api/v1/mailbox-security/app-passwords/{app_password}",
    tag = "mailbox owners", params(("app_password" = String, Path)),
    responses((status = 200, body = ApiResponse<MailboxSecurity>), (status = 401, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn remove_app_password(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<ApiResponse<MailboxSecurity>> {
    remove_app_passwords(&state, &headers, &client, Some(&id)).await
}

/// Remove all app passwords of a mailbox.
#[utoipa::path(delete, path = "/api/v1/mailbox-security/app-passwords", tag = "mailbox owners",
    responses((status = 200, body = ApiResponse<MailboxSecurity>), (status = 401, body = ApiError),
              (status = 409, body = ApiError), (status = 429, body = ApiError)))]
pub async fn remove_all_app_passwords(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    headers: HeaderMap,
) -> Result<ApiResponse<MailboxSecurity>> {
    remove_app_passwords(&state, &headers, &client, None).await
}
