//! Rules of a company for its mail, and copies for a supervisor. See
//! `resellermail_mailboxes::MailRules`.

use axum::{
    extract::{Path, State},
    http::StatusCode,
};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_auth::Confirm;
use resellermail_core::{CustomerId, MailboxId};
use resellermail_mailboxes::{
    Attachments, ChangeRules, Copies, Footer, MailRules, NewCopies, NewSender, ProtectedNames,
    RulePart, RuleSender, SenderFilter, SenderKind, SpamStrictness,
};
use resellermail_rbac::Permission;
use serde::{Deserialize, Deserializer};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use crate::{
    app::AppState,
    confirm::confirmed,
    error::Result,
    extract::{Body, Caller, ClientInfo, Id, Params, SignedIn, page_request},
    limits,
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(get, set))
        .routes(routes!(off))
        .routes(routes!(senders, add_sender))
        .routes(routes!(remove_sender))
        .routes(routes!(copies, set_copies))
}

/// Rules of a company for its mail: footer, files, names, spam filter.
#[utoipa::path(get, path = "/api/v1/customers/{id}/mail-rules", tag = "mail rules",
    operation_id = "mail_rules", params(("id" = Uuid, Path)),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<MailRules>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<MailRules>> {
    let id = CustomerId::from_uuid(id);
    let data = state.mailboxes.mail_rules(&actor, id).await?;
    Ok(ApiResponse { data })
}

/// `null` has to be written: a part that somebody forgot must not be switched off.
fn given<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> std::result::Result<Option<T>, D::Error> {
    Option::deserialize(deserializer)
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ChangeMailRules {
    /// `null`: no footer.
    #[serde(deserialize_with = "given")]
    #[schema(required)]
    footer: Option<Footer>,
    /// `null`: every kind of file.
    #[serde(deserialize_with = "given")]
    #[schema(required)]
    attachments: Option<Attachments>,
    /// `null`: no names are protected.
    #[serde(deserialize_with = "given")]
    #[schema(required)]
    names: Option<ProtectedNames>,
    spam: SpamStrictness,
}

/// Change the mail rules of your company.
///
/// The whole document: all four parts are needed. Only the company itself can do this, signed in
/// or with its own key. The mail servers have it within seconds; until then `state` is `pending`.
#[utoipa::path(put, path = "/api/v1/customers/{id}/mail-rules", tag = "mail rules",
    operation_id = "set_mail_rules", params(("id" = Uuid, Path)),
    request_body = ChangeMailRules, security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<MailRules>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 422, body = ApiError)))]
pub async fn set(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<ChangeMailRules>,
) -> Result<ApiResponse<MailRules>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let new = ChangeRules {
        footer: body.footer,
        attachments: body.attachments,
        names: body.names,
        spam: body.spam,
    };
    let id = CustomerId::from_uuid(id);
    let data = state
        .mailboxes
        .set_mail_rules(&actor, id, new, &client)
        .await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SwitchOff {
    part: RulePart,
}

/// Switch off one part of the mail rules of a company.
///
/// Also for those above the company; its administrators then get an email.
#[utoipa::path(post, path = "/api/v1/customers/{id}/mail-rules/off", tag = "mail rules",
    operation_id = "switch_mail_rules_off", params(("id" = Uuid, Path)), request_body = SwitchOff,
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<MailRules>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 422, body = ApiError)))]
pub async fn off(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<SwitchOff>,
) -> Result<ApiResponse<MailRules>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let id = CustomerId::from_uuid(id);
    let data = state
        .mailboxes
        .switch_rules_off(&actor, id, body.part, &client)
        .await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SenderParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    kind: Option<SenderKind>,
    /// Part of the address or domain, in any case.
    search: Option<String>,
}

/// Blocked and allowed senders of a company, newest first.
#[utoipa::path(get, path = "/api/v1/customers/{id}/mail-rules/senders", tag = "mail rules",
    operation_id = "mail_rule_senders", params(("id" = Uuid, Path), SenderParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<RuleSender>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn senders(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
    Params(params): Params<SenderParams>,
) -> Result<ListResponse<RuleSender>> {
    let who = actor.user_id.to_string();
    let search = params.search.filter(|text| !text.is_empty());
    let limit = limits::reading(search.as_deref());
    state.limits.check(limit, &who).await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = SenderFilter {
        kind: params.kind,
        search,
    };
    let id = CustomerId::from_uuid(id);
    let page = state
        .mailboxes
        .rule_senders(&actor, id, &filter, page)
        .await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AddSender {
    /// A complete address, or a domain with or without `@`. At most 500 of each kind.
    sender: String,
    kind: SenderKind,
}

/// Block or allow a sender. Only the company itself can.
///
/// 200 if it is there already.
#[utoipa::path(post, path = "/api/v1/customers/{id}/mail-rules/senders", tag = "mail rules",
    operation_id = "add_mail_rule_sender", params(("id" = Uuid, Path)), request_body = AddSender,
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<RuleSender>),
              (status = 201, body = ApiResponse<RuleSender>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn add_sender(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<AddSender>,
) -> Result<(StatusCode, ApiResponse<RuleSender>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let new = NewSender {
        sender: body.sender,
        kind: body.kind,
    };
    let id = CustomerId::from_uuid(id);
    let (data, added) = state
        .mailboxes
        .add_rule_sender(&actor, id, new, &client)
        .await?;
    let status = if added {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, ApiResponse { data }))
}

/// Take a sender off the blocked or allowed ones. Only the company itself can.
#[utoipa::path(delete, path = "/api/v1/customers/{id}/mail-rules/senders/{sender}",
    tag = "mail rules", operation_id = "remove_mail_rule_sender",
    params(("id" = Uuid, Path), ("sender" = Uuid, Path, description = "Its `id`")),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 204), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
pub async fn remove_sender(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Path((id, sender)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let id = CustomerId::from_uuid(id);
    state
        .mailboxes
        .remove_rule_sender(&actor, id, sender, &client)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Who gets copies of the mail of a mailbox.
#[utoipa::path(get, path = "/api/v1/mailboxes/{id}/copies", tag = "mail rules",
    operation_id = "mailbox_copies", params(("id" = Uuid, Path)),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Copies>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn copies(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<Copies>> {
    let id = MailboxId::from_uuid(id);
    let data = state.mailboxes.mail_copies(&actor, id).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ChangeCopies {
    /// Up to three active mailboxes of the same company. Empty: nobody gets copies any more.
    to: Vec<Uuid>,
    #[serde(default)]
    incoming: bool,
    #[serde(default)]
    outgoing: bool,
    /// You have told the person. We send an email as well, which nobody can switch off.
    #[serde(default)]
    staff_told: bool,
    /// Your own password, see `CONFIRMATION_NEEDED`. Not needed for ten minutes after the last
    /// time.
    confirm: Option<Confirm>,
}

/// Have copies of the mail of a mailbox sent to a supervisor.
///
/// Only an administrator of the company itself can, signed in. The owner gets an email when this
/// begins, changes and ends, and sees on the own page who gets copies.
#[utoipa::path(put, path = "/api/v1/mailboxes/{id}/copies", tag = "mail rules",
    operation_id = "set_mailbox_copies", params(("id" = Uuid, Path)), request_body = ChangeCopies,
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Copies>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn set_copies(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<ChangeCopies>,
) -> Result<ApiResponse<Copies>> {
    let id = MailboxId::from_uuid(id);
    // Whoever is above the company is refused, and not asked for a password first.
    state.mailboxes.may_copy_mail(&actor, id).await?;
    let given = body.confirm.as_ref();
    confirmed(&state, &actor, Permission::MailboxesManage, given, &client).await?;
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let new = NewCopies {
        to: body.to,
        incoming: body.incoming,
        outgoing: body.outgoing,
        staff_told: body.staff_told,
    };
    let data = state
        .mailboxes
        .set_mail_copies(&actor, id, &new, &client)
        .await?;
    Ok(ApiResponse { data })
}
