//! Phones: the switch of a company, those that use a mailbox, and the profile for an iPhone. See
//! `resellermail_mailboxes::phones`.

use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use resellermail_api_common::{ApiError, ApiResponse};
use resellermail_auth::{AuthError, Confirm};
use resellermail_core::{CustomerId, MailboxId};
use resellermail_mailboxes::{MailboxError, PhoneRules, Phones};
use resellermail_rbac::Permission;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use super::mailbox_security::owner;
use crate::{
    app::AppState,
    confirm::confirmed,
    error::Result,
    extract::{Body, Caller, ClientInfo, Id, SignedIn},
    limits,
};

/// Whether the phones of a customer may synchronize by ActiveSync.
#[utoipa::path(get, path = "/api/v1/customers/{id}/sign-in-rules/phones", tag = "customers",
    operation_id = "phone_rules", params(("id" = Uuid, Path)),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<PhoneRules>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn rules(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<PhoneRules>> {
    let id = CustomerId::from_uuid(id);
    let data = state.mailboxes.phone_rules(&actor, id).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ChangePhoneRules {
    /// Can be turned on only while the platform offers it, and off at any time.
    active_sync: bool,
    /// Your own password, see `CONFIRMATION_NEEDED`. Not needed for ten minutes after the last
    /// time.
    confirm: Option<Confirm>,
}

/// Change whether the phones of a customer may synchronize by ActiveSync.
///
/// Each mailbox has a switch of its own, `allowed.active_sync`, which is on at first. A phone
/// that synchronizes is refused within seconds after this is off; IMAP, calendar and contacts go
/// on.
#[utoipa::path(put, path = "/api/v1/customers/{id}/sign-in-rules/phones", tag = "customers",
    operation_id = "set_phone_rules", params(("id" = Uuid, Path)),
    request_body = ChangePhoneRules, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<PhoneRules>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn set_rules(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<ChangePhoneRules>,
) -> Result<ApiResponse<PhoneRules>> {
    let given = body.confirm.as_ref();
    confirmed(&state, &actor, Permission::MailboxesManage, given, &client).await?;
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let id = CustomerId::from_uuid(id);
    let data = state
        .mailboxes
        .set_phone_rules(&actor, id, body.active_sync, &client)
        .await?;
    Ok(ApiResponse { data })
}

/// Phones that synchronize a mailbox by ActiveSync, as the mail server last had them.
///
/// If the last check is older than a minute, this request asks for a new one: `checking` is then
/// true, and the list is current a few seconds later.
#[utoipa::path(get, path = "/api/v1/mailboxes/{id}/phones", tag = "mailboxes",
    operation_id = "mailbox_phones", params(("id" = Uuid, Path)),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Phones>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn phones(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<Phones>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let id = MailboxId::from_uuid(id);
    let data = state.mailboxes.phones(&actor, id).await?;
    Ok(ApiResponse { data })
}

/// Remove a phone from a mailbox.
///
/// It gets nothing more, and what it has stays on it: nothing is erased. While its app password
/// is right it comes back by itself, so the owner removes that as well, or `allowed.active_sync`
/// is turned off.
#[utoipa::path(delete, path = "/api/v1/mailboxes/{id}/phones/{phone}", tag = "mailboxes",
    operation_id = "remove_mailbox_phone",
    params(("id" = Uuid, Path), ("phone" = String, Path)),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 202, body = ApiResponse<Phones>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn remove(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Path((id, phone)): Path<(Uuid, String)>,
) -> Result<(StatusCode, ApiResponse<Phones>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let id = MailboxId::from_uuid(id);
    let data = state
        .mailboxes
        .remove_phone(&actor, id, &phone, &client)
        .await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

// For owners -------------------------------------------------------------------------------

/// Phones that synchronize the mailbox of the owner by ActiveSync.
#[utoipa::path(get, path = "/api/v1/mailbox-security/phones", tag = "mailbox owners",
    operation_id = "own_phones",
    responses((status = 200, body = ApiResponse<Phones>), (status = 401, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn own(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    headers: HeaderMap,
) -> Result<ApiResponse<Phones>> {
    let session = owner(&state, &headers).await?;
    let data = state.own_page.phones(&session, &client).await?;
    Ok(ApiResponse { data })
}

/// Remove a phone from the mailbox of the owner.
///
/// Nothing is erased on it. It comes back by itself while its app password is right: remove that
/// as well.
#[utoipa::path(delete, path = "/api/v1/mailbox-security/phones/{phone}", tag = "mailbox owners",
    operation_id = "remove_own_phone", params(("phone" = String, Path)),
    responses((status = 202, body = ApiResponse<Phones>), (status = 401, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn remove_own(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    headers: HeaderMap,
    Path(phone): Path<String>,
) -> Result<(StatusCode, ApiResponse<Phones>)> {
    let session = owner(&state, &headers).await?;
    let page = &state.own_page;
    let data = page.remove_phone(&session, &phone, &client).await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

#[derive(Serialize, ToSchema)]
pub struct PhoneProfile {
    /// Show it as a QR code. It works for ten minutes; a new one ends the one before.
    url: String,
    #[serde(with = "time::serde::rfc3339")]
    expires_at: OffsetDateTime,
}

/// Make the settings of a mailbox for an iPhone: mail, calendar and contacts, as far as they are
/// allowed. Never with a password, for which the iPhone asks.
#[utoipa::path(post, path = "/api/v1/mailbox-security/phone-profile", tag = "mailbox owners",
    operation_id = "make_phone_profile",
    responses((status = 201, body = ApiResponse<PhoneProfile>), (status = 401, body = ApiError),
              (status = 409, body = ApiError), (status = 429, body = ApiError)))]
pub async fn make_profile(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    headers: HeaderMap,
) -> Result<(StatusCode, ApiResponse<PhoneProfile>)> {
    let session = owner(&state, &headers).await?;
    let link = state.own_page.make_phone_profile(&session, &client).await?;
    let data = PhoneProfile {
        url: link.url.expose_secret().to_owned(),
        expires_at: link.expires_at,
    };
    Ok((StatusCode::CREATED, ApiResponse { data }))
}

/// Get the settings of a mailbox for an iPhone, from the link in the QR code.
#[utoipa::path(get, path = "/api/v1/mailbox-phone-profile/{token}", tag = "mailbox owners",
    operation_id = "phone_profile", params(("token" = String, Path)),
    responses((status = 200, body = String, content_type = "application/x-apple-aspen-config"),
              (status = 404, description = "The link is over or wrong. Plain text."),
              (status = 429, body = ApiError)))]
pub async fn profile(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    Path(token): Path<SecretString>,
) -> Result<Response> {
    let limit = limits::MAILBOX_LINK;
    state.limits.check_ip(limit, client.ip).await?;
    match state.own_page.phone_profile(&token).await {
        Ok(profile) => Ok((
            [
                (header::CONTENT_TYPE, "application/x-apple-aspen-config"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"mailbox.mobileconfig\"",
                ),
                (header::CACHE_CONTROL, "no-store"),
            ],
            profile,
        )
            .into_response()),
        // Whoever scanned it reads this in the browser of the phone.
        Err(MailboxError::NotFound | MailboxError::Auth(AuthError::InvalidLink)) => Ok((
            StatusCode::NOT_FOUND,
            [(header::CACHE_CONTROL, "no-store")],
            "This link does not work any more. Make a new one on the page \"Security of my \
             mailbox\".",
        )
            .into_response()),
        Err(error) => Err(error.into()),
    }
}
