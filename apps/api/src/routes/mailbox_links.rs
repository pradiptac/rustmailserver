//! Links and codes with which owners of mailboxes choose a password: what administrators do,
//! and the pages for people without an account. These say the same, at the same time, whether
//! there is such a mailbox or not.

use std::{future::Future, time::Duration};

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{AppendHeaders, IntoResponse},
};
use resellermail_api_common::{ApiError, ApiResponse};
use resellermail_auth::Confirm;
use resellermail_core::{CustomerId, MailboxId};
use resellermail_crypto::{OpaqueToken, sha256};
use resellermail_mailboxes::{Invited, Mailbox, PasswordLink, Recovery, RecoveryLink, SendTo};
use resellermail_rbac::Permission;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use utoipa::ToSchema;

use crate::{
    app::AppState,
    confirm::confirmed,
    error::{Failure, Result},
    extract::{Body, Caller, ClientInfo, Id, SignedIn},
    limits,
};

/// Knows a browser again, so that a code works only where somebody asked for it. The prefix
/// keeps pages under other names of the same domain from planting one.
const COOKIE: &str = "__Host-rm_browser";
const COOKIE_SECONDS: u32 = 86_400;
/// Longer than any of these answers takes, so that the time says nothing.
const ANSWER_AFTER: Duration = Duration::from_millis(400);

/// Where the link for the owner goes: exactly one of the two.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct InviteOwner {
    /// An address that the owner can read already, not one of this mailbox.
    email: Option<String>,
    /// `true`: the answer has the link, once, and you pass it on. The owner is told.
    #[serde(default)]
    link: bool,
}

impl InviteOwner {
    pub const fn new(email: Option<String>, link: bool) -> Self {
        Self { email, link }
    }
    pub fn send_to(self) -> Result<SendTo> {
        match (self.email, self.link) {
            (Some(email), false) => Ok(SendTo::Email(email)),
            (None, true) => Ok(SendTo::Caller),
            _ => Err(ApiError::invalid("invite", "Enter an address, or ask for a link.").into()),
        }
    }
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct InviteAgain {
    /// An address that the owner can read already, not one of this mailbox.
    email: Option<String>,
    /// `true`: the answer has the link, once, and you pass it on. The owner is told.
    #[serde(default)]
    link: bool,
    /// `true`: the present password and all app passwords stop working at once. Otherwise
    /// when the owner has chosen a new one.
    #[serde(default)]
    lock: bool,
    /// Your own password, see `CONFIRMATION_NEEDED`. Not needed for ten minutes after the last
    /// time.
    confirm: Option<Confirm>,
}

#[derive(Serialize, ToSchema)]
pub struct InvitedMailbox {
    #[serde(flatten)]
    mailbox: Mailbox,
    /// Only if you asked for the link, and only in this answer. Whoever has it chooses the
    /// password.
    #[serde(skip_serializing_if = "Option::is_none")]
    invitation_link: Option<String>,
}

impl From<Invited> for InvitedMailbox {
    fn from(invited: Invited) -> Self {
        Self {
            mailbox: invited.mailbox,
            invitation_link: invited.link.map(|link| link.expose_secret().to_owned()),
        }
    }
}

/// Invite the owner of a mailbox to choose a password.
///
/// The link works once and for 3 days; earlier ones stop working. Not possible with an API
/// key, because whoever has the link opens the mail that is already there.
#[utoipa::path(post, path = "/api/v1/mailboxes/{id}/invitation", tag = "mailboxes",
    params(("id" = Uuid, Path)), request_body = InviteAgain, security(("access_token" = [])),
    responses((status = 202, body = ApiResponse<InvitedMailbox>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn invite(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<InviteAgain>,
) -> Result<(StatusCode, ApiResponse<InvitedMailbox>)> {
    let given = body.confirm.as_ref();
    confirmed(&state, &actor, Permission::MailboxesManage, given, &client).await?;
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let lock = body.lock;
    let to = InviteOwner {
        email: body.email,
        link: body.link,
    };
    let id = MailboxId::from_uuid(id);
    let data = state
        .mailboxes
        .invite(&actor, id, to.send_to()?, lock, &client)
        .await?
        .into();
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

/// Cancel the invitation to a mailbox.
///
/// Its link stops working. The mailbox stays as it is; without a password of its owner it
/// needs a new invitation or a password.
#[utoipa::path(delete, path = "/api/v1/mailboxes/{id}/invitation", tag = "mailboxes",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Mailbox>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn cancel_invitation(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<ApiResponse<Mailbox>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let id = MailboxId::from_uuid(id);
    let data = state
        .mailboxes
        .cancel_invitation(&actor, id, &client)
        .await?;
    Ok(ApiResponse { data })
}

/// Remove the private address of a mailbox.
///
/// The owner can no longer replace a forgotten password with it, and is told.
#[utoipa::path(delete, path = "/api/v1/mailboxes/{id}/recovery", tag = "mailboxes",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Mailbox>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn remove_recovery(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<ApiResponse<Mailbox>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let id = MailboxId::from_uuid(id);
    let data = state.mailboxes.remove_recovery(&actor, id, &client).await?;
    Ok(ApiResponse { data })
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct PasswordHelp {
    /// Owners of mailboxes can replace a forgotten password with a code to their private
    /// address.
    enabled: bool,
}

/// Whether owners can replace a forgotten mailbox password themselves.
#[utoipa::path(get, path = "/api/v1/customers/{id}/password-help", tag = "customers",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<PasswordHelp>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn password_help(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<PasswordHelp>> {
    let id = CustomerId::from_uuid(id);
    let enabled = state.mailboxes.password_help(&actor, id).await?;
    let data = PasswordHelp { enabled };
    Ok(ApiResponse { data })
}

/// Allow owners to replace a forgotten mailbox password, or not.
///
/// Off, no code is sent and none works any more. The private addresses stay.
#[utoipa::path(put, path = "/api/v1/customers/{id}/password-help", tag = "customers",
    params(("id" = Uuid, Path)), request_body = PasswordHelp, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<PasswordHelp>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn set_password_help(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<PasswordHelp>,
) -> Result<ApiResponse<PasswordHelp>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let id = CustomerId::from_uuid(id);
    let enabled = state
        .mailboxes
        .set_password_help(&actor, id, body.enabled, &client)
        .await?;
    let data = PasswordHelp { enabled };
    Ok(ApiResponse { data })
}

// For owners of mailboxes, who have no account ---------------------------------------------

/// Answers at the same moment, whatever happened. Only for what a stranger can ask.
async fn at_the_same_time<T>(work: impl Future<Output = T>) -> T {
    let until = Instant::now() + ANSWER_AFTER;
    let done = work.await;
    tokio::time::sleep_until(until).await;
    done
}

fn browser(headers: &HeaderMap) -> Option<SecretString> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(COOKIE)?.strip_prefix('='))
        // As we make them. Nothing shorter, which somebody else could guess.
        .filter(|value| {
            value.len() == 43
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
        .map(Into::into)
}

/// The limits do not need to know the value itself.
fn browser_name(browser: &SecretString) -> String {
    let hash = sha256(browser.expose_secret().as_bytes());
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A link from an email or from an administrator.
#[derive(Deserialize, ToSchema)]
pub struct LinkToken {
    /// From the link, behind `#token=`.
    #[schema(value_type = String)]
    token: SecretString,
}

impl LinkToken {
    pub const fn token(&self) -> &SecretString {
        &self.token
    }
}

/// Look at a link that chooses the password of a mailbox. Does not use it up.
#[utoipa::path(post, path = "/api/v1/mailbox-password/open", tag = "mailbox owners",
    request_body = LinkToken,
    responses((status = 200, body = ApiResponse<PasswordLink>), (status = 409, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError)))]
pub async fn open_password(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    Body(body): Body<LinkToken>,
) -> Result<ApiResponse<PasswordLink>> {
    let limit = limits::MAILBOX_LINK;
    state.limits.check_ip(limit, client.ip).await?;
    let token = body.token.expose_secret();
    let data = state.mailboxes.open_password_link(token).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct ChosenPassword {
    /// From the link, behind `#token=`, or from `/mailbox-password/code`.
    #[schema(value_type = String)]
    token: SecretString,
    #[schema(value_type = String, format = Password)]
    password: SecretString,
    /// Use the address that got the invitation for a forgotten password.
    #[serde(default)]
    keep_recovery: bool,
}

/// Choose the password of a mailbox with a link. App passwords end, two-step sign-in stays.
#[utoipa::path(post, path = "/api/v1/mailbox-password/set", tag = "mailbox owners",
    request_body = ChosenPassword,
    responses((status = 204), (status = 409, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn set_password(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    Body(body): Body<ChosenPassword>,
) -> Result<StatusCode> {
    let limit = limits::MAILBOX_LINK;
    state.limits.check_ip(limit, client.ip).await?;
    let token = body.token.expose_secret();
    state
        .mailboxes
        .choose_password(token, &body.password, body.keep_recovery, &client)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
pub struct WhichMailbox {
    /// Of the mailbox.
    address: String,
}

/// Ask for a code to the private address of a mailbox. The answer is always the same.
///
/// Sets a cookie: the code works only in this browser, for 15 minutes.
#[utoipa::path(post, path = "/api/v1/mailbox-password/forgot", tag = "mailbox owners",
    request_body = WhichMailbox, responses((status = 202), (status = 429, body = ApiError)))]
pub async fn forgot_password(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    headers: HeaderMap,
    Body(body): Body<WhichMailbox>,
) -> Result<impl IntoResponse> {
    at_the_same_time(async {
        let limit = limits::MAILBOX_FORGOT;
        state.limits.check_ip(limit, client.ip).await?;
        let browser = match browser(&headers) {
            Some(browser) => browser,
            None => OpaqueToken::generate().map_err(ApiError::internal)?.token,
        };
        let who = browser_name(&browser);
        state.limits.check(limits::MAILBOX_BROWSER, &who).await?;
        state
            .mailboxes
            .request_code(&body.address, &browser, &client)
            .await?;
        let cookie = format!(
            "{COOKIE}={}; Path=/; Max-Age={COOKIE_SECONDS}; HttpOnly; Secure; SameSite=Strict",
            browser.expose_secret()
        );
        Ok::<_, Failure>((
            StatusCode::ACCEPTED,
            AppendHeaders([(header::SET_COOKIE, cookie)]),
        ))
    })
    .await
}

#[derive(Deserialize, ToSchema)]
pub struct MailboxCode {
    /// Of the mailbox.
    address: String,
    /// Eight digits. Spaces and dashes do not matter.
    #[schema(value_type = String)]
    code: SecretString,
}

#[derive(Serialize, ToSchema)]
pub struct CodeAccepted {
    /// For `/mailbox-password/open` and `/mailbox-password/set`, within 15 minutes.
    token: String,
}

/// Exchange a code for a link that sets the password. Every refusal is the same.
#[utoipa::path(post, path = "/api/v1/mailbox-password/code", tag = "mailbox owners",
    request_body = MailboxCode,
    responses((status = 200, body = ApiResponse<CodeAccepted>), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn check_code(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    headers: HeaderMap,
    Body(body): Body<MailboxCode>,
) -> Result<ApiResponse<CodeAccepted>> {
    at_the_same_time(async {
        let limit = limits::MAILBOX_CODE;
        state.limits.check_ip(limit, client.ip).await?;
        let browser = browser(&headers).unwrap_or_default();
        let (browser, code) = (browser.expose_secret(), body.code.expose_secret());
        let token = state
            .mailboxes
            .check_code(&body.address, browser, code)
            .await?;
        let token = token.expose_secret().to_owned();
        Ok(ApiResponse {
            data: CodeAccepted { token },
        })
    })
    .await
}

/// Ask for a link into the mailbox, to add a private address. The answer is always the same.
#[utoipa::path(post, path = "/api/v1/mailbox-recovery/request", tag = "mailbox owners",
    request_body = WhichMailbox, responses((status = 202), (status = 429, body = ApiError)))]
pub async fn request_address(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    Body(body): Body<WhichMailbox>,
) -> Result<StatusCode> {
    at_the_same_time(async {
        let limit = limits::MAILBOX_FORGOT;
        state.limits.check_ip(limit, client.ip).await?;
        let mailboxes = &state.mailboxes;
        mailboxes.request_address(&body.address, &client).await?;
        Ok(StatusCode::ACCEPTED)
    })
    .await
}

/// Look at a link about a private address. Does not use it up.
#[utoipa::path(post, path = "/api/v1/mailbox-recovery/open", tag = "mailbox owners",
    request_body = LinkToken,
    responses((status = 200, body = ApiResponse<RecoveryLink>), (status = 409, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError)))]
pub async fn open_address(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    Body(body): Body<LinkToken>,
) -> Result<ApiResponse<RecoveryLink>> {
    let limit = limits::MAILBOX_LINK;
    state.limits.check_ip(limit, client.ip).await?;
    let token = body.token.expose_secret();
    let data = state.mailboxes.open_recovery_link(token).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct NameAddress {
    /// From the link that came into the mailbox.
    #[schema(value_type = String)]
    token: SecretString,
    /// At another provider: none of a domain on this platform.
    email: String,
}

/// Add a private address. It gets a link to confirm it.
#[utoipa::path(post, path = "/api/v1/mailbox-recovery/change", tag = "mailbox owners",
    request_body = NameAddress,
    responses((status = 202), (status = 409, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn name_address(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    Body(body): Body<NameAddress>,
) -> Result<StatusCode> {
    let limit = limits::MAILBOX_LINK;
    state.limits.check_ip(limit, client.ip).await?;
    let token = body.token.expose_secret();
    state.mailboxes.name_address(token, &body.email).await?;
    Ok(StatusCode::ACCEPTED)
}

/// Confirm a private address. It works after 7 days, or at once if it worked before.
///
/// The address from before and the administrators are told at once.
#[utoipa::path(post, path = "/api/v1/mailbox-recovery/confirm", tag = "mailbox owners",
    request_body = LinkToken,
    responses((status = 200, body = ApiResponse<Recovery>), (status = 409, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn confirm_address(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    Body(body): Body<LinkToken>,
) -> Result<ApiResponse<Recovery>> {
    let limit = limits::MAILBOX_LINK;
    state.limits.check_ip(limit, client.ip).await?;
    let token = body.token.expose_secret();
    let data = state.mailboxes.confirm_address(token, &client).await?;
    Ok(ApiResponse { data })
}

/// Bring back the private address from before a change. It works again at once.
#[utoipa::path(post, path = "/api/v1/mailbox-recovery/undo", tag = "mailbox owners",
    request_body = LinkToken,
    responses((status = 204), (status = 409, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn undo_address(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    Body(body): Body<LinkToken>,
) -> Result<StatusCode> {
    let limit = limits::MAILBOX_LINK;
    state.limits.check_ip(limit, client.ip).await?;
    let token = body.token.expose_secret();
    state.mailboxes.undo_address(token, &client).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    #[test]
    fn only_a_cookie_of_ours_names_a_browser() {
        let of = |text: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::COOKIE, HeaderValue::from_str(text).unwrap());
            browser(&headers).map(|value| value.expose_secret().to_owned())
        };
        let good = OpaqueToken::generate().unwrap().token;
        let good = good.expose_secret();
        assert_eq!(of(&format!("a=b; {COOKIE}={good}")).as_deref(), Some(good));
        for wrong in [
            "",
            "short",
            &format!("{good}x"),
            &good.replace(&good[..1], "!"),
        ] {
            assert_eq!(of(&format!("{COOKIE}={wrong}")), None, "{wrong}");
        }
    }
}
