use axum::{extract::State, http::StatusCode};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_auth::Confirm;
use resellermail_core::{CustomerId, DomainId, MailboxId};
use resellermail_mailboxes::{
    AbsenceOf, AppPasswords, ChangeUses, Changes, HandOver, Import, ImportResult, Mailbox,
    MailboxError, MailboxFilter, MailboxKind, MailboxStatus, Members, Memberships, NewAbsence,
    NewMailbox, PasswordReset, PhoneSettings, TwoStepFilter,
};
use resellermail_rbac::Permission;
use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use time::{Date, OffsetDateTime};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use super::{
    mailbox_links::{InviteOwner, InvitedMailbox},
    resellers::Suspend,
};
use crate::{
    app::AppState,
    confirm::{OnlyConfirm, confirmed, confirmed_by_people},
    error::Result,
    extract::{
        Body, Caller, ClientInfo, Id, IdempotencyKey, MaybeBody, Params, SignedIn, page_request,
    },
    limits,
};

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    kind: Option<MailboxKind>,
    status: Option<MailboxStatus>,
    customer: Option<Uuid>,
    /// Its customers and those of all resellers below it.
    reseller: Option<Uuid>,
    domain: Option<Uuid>,
    import: Option<Uuid>,
    /// Part of the address, in any case.
    search: Option<String>,
    /// Only those that use 80 percent of their storage or more.
    nearly_full: Option<bool>,
    /// Only active ones of persons without a sign-in since this day, in Indian time. Needs
    /// `mail-log:read` as well, and is noted in the audit log.
    unused_since: Option<Date>,
    /// Only those with an automatic reply that has not ended.
    absence: Option<bool>,
    /// Only those whose owner has not chosen a password yet.
    awaiting_password: Option<bool>,
    /// Mailboxes of people by two-step sign-in. `missing`: neither set up, nor locked, nor exempt.
    two_step: Option<TwoStepFilter>,
    /// Only those that are for the inside of the company, or only the others.
    inside_only: Option<bool>,
}

/// Mailboxes in your scope, newest first.
#[utoipa::path(get, path = "/api/v1/mailboxes", tag = "mailboxes", params(ListParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<Mailbox>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn list(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Params(params): Params<ListParams>,
) -> Result<ListResponse<Mailbox>> {
    let who = actor.user_id.to_string();
    state
        .limits
        .check(limits::reading(params.search.as_deref()), &who)
        .await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = MailboxFilter {
        kind: params.kind,
        status: params.status,
        customer: params.customer,
        reseller: params.reseller,
        domain: params.domain,
        import: params.import,
        search: params.search.filter(|text| !text.is_empty()),
        nearly_full: params.nearly_full.unwrap_or_default(),
        unused_since: params.unused_since,
        absence: params.absence.unwrap_or_default(),
        awaiting_password: params.awaiting_password.unwrap_or_default(),
        two_step: params.two_step,
        inside_only: params.inside_only,
    };
    let page = state.mailboxes.list(&actor, &filter, page, &client).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

#[derive(Deserialize, ToSchema)]
pub struct CreateMailbox {
    /// Complete address. The domain must be active.
    address: String,
    display_name: Option<String>,
    /// A `shared` mailbox belongs to nobody: its members open it with their own sign-in.
    #[serde(default)]
    kind: MailboxKind,
    /// Stored only as a hash. A person needs one or `invite`; a shared mailbox has none.
    #[schema(value_type = Option<String>, format = Password)]
    password: Option<SecretString>,
    /// Instead of a password: the owner chooses it with a link.
    invite: Option<InviteOwner>,
    /// At most what the subscription allows; 1 GiB or that if absent.
    quota_bytes: Option<i64>,
    /// Further names in the same domain, as many as the subscription allows.
    #[serde(default)]
    aliases: Vec<String>,
    /// Everything except POP3 is on if absent. Of a shared mailbox only `sending` can be chosen.
    #[serde(default)]
    #[schema(value_type = Option<ChangeUses>)]
    allowed: ChangeUses,
    /// Who can open the shared mailbox: at most 20 mailboxes of people in the same domain.
    #[serde(default)]
    members: Vec<Uuid>,
}

/// Create a mailbox.
///
/// The mail server gets it in the background: the mailbox is `provisioning`
/// until then. With the same `Idempotency-Key`, a repeated request returns the
/// mailbox of the first, but not its link.
#[utoipa::path(post, path = "/api/v1/mailboxes", tag = "mailboxes",
    params(("Idempotency-Key" = Option<String>, Header)), request_body = CreateMailbox,
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 202, body = ApiResponse<InvitedMailbox>), (status = 403, body = ApiError),
              (status = 409, body = ApiError), (status = 422, body = ApiError)))]
pub async fn create(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    IdempotencyKey(key): IdempotencyKey,
    Body(body): Body<CreateMailbox>,
) -> Result<(StatusCode, ApiResponse<InvitedMailbox>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX, &who).await?;
    let new = NewMailbox {
        address: body.address,
        display_name: body.display_name,
        kind: body.kind,
        password: body.password,
        invite: body.invite.map(InviteOwner::send_to).transpose()?,
        quota_bytes: body.quota_bytes,
        aliases: body.aliases,
        allowed: body.allowed,
        members: body.members,
    };
    let data = state
        .mailboxes
        .create(&actor, new, key.as_deref(), &client)
        .await?
        .into();
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

/// One mailbox.
#[utoipa::path(get, path = "/api/v1/mailboxes/{id}", tag = "mailboxes",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Mailbox>), (status = 404, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<Mailbox>> {
    let id = MailboxId::from_uuid(id);
    let data = state.mailboxes.get(&actor, id).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct ChangeMailbox {
    /// Empty to remove it.
    display_name: Option<String>,
    /// Not below what the mailbox already holds.
    quota_bytes: Option<i64>,
    /// Only the fields that should change.
    #[serde(default)]
    #[schema(value_type = Option<ChangeUses>)]
    allowed: ChangeUses,
    /// Its owner does not need two-step sign-in, whatever the company asks for: a scanner, for
    /// example, that only knows a password. Off again, the owner has the whole time once more.
    two_step_exempt: Option<bool>,
    /// It can be opened from everywhere, whatever networks the company allows.
    networks_exempt: Option<bool>,
    /// It writes only to people of the company, and gets mail only from them. 409 while
    /// strangers can reach it through a list or a forwarding address.
    inside_only: Option<bool>,
    /// Your own password, see `CONFIRMATION_NEEDED`. Needed to turn one of the two exemptions
    /// on, unless you entered it in the last ten minutes. An API key cannot turn them on.
    confirm: Option<Confirm>,
}

/// Change the name, the size or the allowed uses of a mailbox.
///
/// `allowed.sending` covers mail programs and webmail. Each change of `allowed`
/// closes all open connections of the mailbox, also those that stay allowed:
/// mail programs connect again by themselves. Mail programs show a use that is
/// off as a wrong password or as an error of the server. A suspension applies
/// besides and does not change what is chosen here.
#[utoipa::path(patch, path = "/api/v1/mailboxes/{id}", tag = "mailboxes",
    params(("id" = Uuid, Path)), request_body = ChangeMailbox, security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Mailbox>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn change(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<ChangeMailbox>,
) -> Result<ApiResponse<Mailbox>> {
    // Both let somebody in who only has the password.
    if body.two_step_exempt == Some(true) || body.networks_exempt == Some(true) {
        let given = body.confirm.as_ref();
        confirmed(&state, &actor, Permission::MailboxesManage, given, &client).await?;
    }
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let id = MailboxId::from_uuid(id);
    let changes = Changes {
        display_name: body.display_name,
        quota_bytes: body.quota_bytes,
        allowed: body.allowed,
        two_step_exempt: body.two_step_exempt,
        networks_exempt: body.networks_exempt,
        inside_only: body.inside_only,
    };
    let data = state.mailboxes.change(&actor, id, changes, &client).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DeleteParams {
    /// Destroy it now. This cannot be undone. Its address is free after 15 to 30 minutes.
    #[serde(default)]
    permanent: bool,
    /// Give its address and aliases away, so that others can have them. That usually takes 15
    /// to 30 minutes, and longer while mail still waits for them. Not with `permanent`.
    /// Also for a mailbox that is deleted already.
    #[serde(default)]
    release_address: bool,
}

/// Delete a mailbox.
///
/// It is closed at once: nobody can sign in, and mail to it is refused. It can
/// be restored for 30 days and is then destroyed with all mail. Its address stays taken for that
/// time, unless it is given away with `release_address`.
#[utoipa::path(delete, path = "/api/v1/mailboxes/{id}", tag = "mailboxes",
    params(("id" = Uuid, Path), DeleteParams), request_body = Option<OnlyConfirm>, security(("access_token" = []), ("api_key" = [])),
    responses((status = 202, body = ApiResponse<Mailbox>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn delete(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Params(params): Params<DeleteParams>,
    MaybeBody(body): MaybeBody<OnlyConfirm>,
) -> Result<(StatusCode, ApiResponse<Mailbox>)> {
    let given = body.and_then(|body| body.confirm);
    if params.permanent || params.release_address {
        confirmed_by_people(
            &state,
            &actor,
            Permission::MailboxesManage,
            given.as_ref(),
            &client,
        )
        .await?;
    }
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let id = MailboxId::from_uuid(id);
    let mailboxes = &state.mailboxes;
    let data = match (params.permanent, params.release_address) {
        (true, true) => {
            return Err(ApiError::invalid(
                "release_address",
                "A mailbox that is destroyed now has no address to give away. Choose one of both.",
            )
            .into());
        }
        (permanent, false) => mailboxes.delete(&actor, id, permanent, &client).await?,
        (false, true) => mailboxes.delete_and_release(&actor, id, &client).await?,
    };
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

#[derive(Deserialize, ToSchema)]
#[schema(as = NewMailboxAddress)]
pub struct NewAddress {
    /// In the domain of the mailbox.
    address: String,
}

/// Give a mailbox another address.
///
/// The old address stays as an alias: mail to it arrives, and mail programs can go on signing in
/// with it. Mail, password, members and lists stay. A mailbox can have 3 new addresses in 30 days.
#[utoipa::path(post, path = "/api/v1/mailboxes/{id}/address", tag = "mailboxes",
    params(("id" = Uuid, Path)), request_body = NewAddress, security(("access_token" = []), ("api_key" = [])),
    responses((status = 202, body = ApiResponse<Mailbox>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn rename(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<NewAddress>,
) -> Result<(StatusCode, ApiResponse<Mailbox>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let id = MailboxId::from_uuid(id);
    let data = state
        .mailboxes
        .rename(&actor, id, &body.address, &client)
        .await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

#[derive(Deserialize, ToSchema)]
#[schema(as = HandOverMailbox)]
pub struct NewHandover {
    /// 1 to 20 people of the same domain, who open the shared mailbox.
    members: Vec<Uuid>,
    /// Whether they get a copy of the old mail, without junk and trash.
    old_mail: bool,
    /// 5 to 500 characters, needed with `old_mail`. It stays in the audit log.
    reason: Option<String>,
    /// Name of the shared mailbox. Absent: that of the person. Empty: none.
    display_name: Option<String>,
    /// Your own password, see `CONFIRMATION_NEEDED`. Not needed for ten minutes after the last
    /// time. An API key needs none, but cannot do this with `old_mail`.
    confirm: Option<Confirm>,
}

/// Hand the mailbox of a person over to colleagues.
///
/// For somebody who has left. The mailbox is closed and keeps its mail, and a new shared mailbox
/// gets its address and aliases, so nothing sent to them is lost. If wanted, the old mail is copied
/// into a folder with the name of the person. `handed_over` says how far that is. The closed mailbox
/// counts in the subscription until it is deleted.
#[utoipa::path(post, path = "/api/v1/mailboxes/{id}/handover", tag = "mailboxes",
    params(("id" = Uuid, Path)), request_body = NewHandover, security(("access_token" = []), ("api_key" = [])),
    responses((status = 202, body = ApiResponse<Mailbox>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn hand_over(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<NewHandover>,
) -> Result<(StatusCode, ApiResponse<Mailbox>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    if body.old_mail {
        let given = body.confirm.as_ref();
        confirmed(&state, &actor, Permission::MailboxesManage, given, &client).await?;
    } else {
        confirmed_by_people(
            &state,
            &actor,
            Permission::MailboxesManage,
            body.confirm.as_ref(),
            &client,
        )
        .await?;
    }
    let new = HandOver {
        members: body.members,
        old_mail: body.old_mail,
        reason: body.reason,
        display_name: body.display_name,
    };
    let id = MailboxId::from_uuid(id);
    let data = state.mailboxes.hand_over(&actor, id, &new, &client).await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

#[derive(Deserialize, ToSchema)]
#[schema(as = TakeHandoverBack)]
pub struct UndoHandover {
    /// What the shared mailbox is called from now on, in the same domain.
    address_for_shared: String,
    /// For the person, in the same domain. Only if somebody else has the old one by now, because
    /// the shared mailbox was destroyed or gave it away.
    #[serde(default)]
    address: Option<String>,
    /// Your own password, see `CONFIRMATION_NEEDED`. Not needed for ten minutes after the last
    /// time, nor with an API key.
    confirm: Option<Confirm>,
}

/// Take the hand-over of a mailbox back.
///
/// The person gets the address and the aliases back. The shared mailbox stays with all its mail,
/// under another address. If old mail was copied, nobody knows the password of the person's mailbox
/// any more, so it needs a new one.
///
/// If the shared mailbox was destroyed or gave the address away, somebody else may have it. Then the
/// answer is 409 with the code `ADDRESS_TAKEN`, and `address` names another one for the person.
#[utoipa::path(delete, path = "/api/v1/mailboxes/{id}/handover", tag = "mailboxes",
    params(("id" = Uuid, Path)), request_body = UndoHandover, security(("access_token" = []), ("api_key" = [])),
    responses((status = 202, body = ApiResponse<Mailbox>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn undo_hand_over(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<UndoHandover>,
) -> Result<(StatusCode, ApiResponse<Mailbox>)> {
    confirmed_by_people(
        &state,
        &actor,
        Permission::MailboxesManage,
        body.confirm.as_ref(),
        &client,
    )
    .await?;
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let id = MailboxId::from_uuid(id);
    let (for_shared, address) = (&body.address_for_shared, body.address.as_deref());
    let mailboxes = &state.mailboxes;
    let data = mailboxes
        .undo_hand_over(&actor, id, for_shared, address, &client)
        .await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

#[derive(Deserialize, ToSchema)]
pub struct SetAliases {
    /// Names in the domain of the mailbox, complete or without the
    /// part after @.
    aliases: Vec<String>,
    /// Your own password, see `CONFIRMATION_NEEDED`. Needed if an alias goes, except with an API
    /// key or within ten minutes after the last time.
    confirm: Option<Confirm>,
}

/// Replace the aliases of a mailbox.
///
/// An alias that is taken away is free for others at once. One that was once the address of the
/// mailbox is free usually after 15 to 30 minutes, so that nobody gets mail that was on its way to
/// its owner. `409` while somebody signs in to a portal with a name that would go.
#[utoipa::path(put, path = "/api/v1/mailboxes/{id}/aliases", tag = "mailboxes",
    params(("id" = Uuid, Path)), request_body = SetAliases, security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Mailbox>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn set_aliases(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<SetAliases>,
) -> Result<ApiResponse<Mailbox>> {
    let id = MailboxId::from_uuid(id);
    let mailboxes = &state.mailboxes;
    if mailboxes.frees_alias(&actor, id, &body.aliases).await? {
        let given = body.confirm.as_ref();
        confirmed_by_people(&state, &actor, Permission::MailboxesManage, given, &client).await?;
    }
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let data = state
        .mailboxes
        .set_aliases(&actor, id, &body.aliases, &client)
        .await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
#[schema(as = NewMailboxPassword)]
pub struct NewPassword {
    #[schema(value_type = String, format = Password)]
    password: SecretString,
    /// Also turns off the two-step sign-in of the mailbox, for someone who has
    /// lost the phone. Without it, signing in still needs the code.
    #[serde(default)]
    remove_two_step: bool,
    /// The private address for a forgotten password goes on helping, if it is older than 30
    /// days. Without it the address is removed: whoever had the mailbox until now could get a
    /// code there and be in again.
    #[serde(default)]
    keep_recovery: bool,
    /// Your own password, see `CONFIRMATION_NEEDED`. Not needed for ten minutes after the last
    /// time.
    confirm: Option<Confirm>,
}

/// Set a new password for a mailbox.
///
/// Mail programs and webmail are signed out within seconds, and app passwords
/// and API keys of the mailbox end. The audit log shows who did
/// it, also to the customer. Not possible with an API key, because it opens the
/// mail that is already there.
#[utoipa::path(post, path = "/api/v1/mailboxes/{id}/password", tag = "mailboxes",
    params(("id" = Uuid, Path)), request_body = NewPassword, security(("access_token" = [])),
    responses((status = 202, body = ApiResponse<Mailbox>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn reset_password(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<NewPassword>,
) -> Result<(StatusCode, ApiResponse<Mailbox>)> {
    let who = actor.user_id.to_string();
    let given = body.confirm.as_ref();
    confirmed(&state, &actor, Permission::MailboxesManage, given, &client).await?;
    state.limits.check(limits::MAILBOX_PASSWORD, &who).await?;
    let id = MailboxId::from_uuid(id);
    let options = PasswordReset {
        remove_two_step: body.remove_two_step,
        keep_recovery: body.keep_recovery,
    };
    let data = state
        .mailboxes
        .reset_password(&actor, id, &body.password, options, &client)
        .await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

#[derive(Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MailProtocol {
    Imap,
    Pop3,
    Smtp,
}

/// One entry in the settings of a mail program.
#[derive(Serialize, ToSchema)]
pub struct MailServer {
    protocol: MailProtocol,
    host: String,
    port: u16,
    encryption: MailEncryption,
}

#[derive(Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum MailEncryption {
    /// From the first byte. Programs call it SSL/TLS.
    Tls,
    /// The connection is encrypted before the sign-in.
    Starttls,
}

#[derive(Serialize, ToSchema)]
pub struct Connection {
    /// The user name for all of them.
    username: String,
    /// Whether each of them is allowed says `allowed` of the mailbox. Of several with
    /// the same protocol the first is the better one. The host is
    /// the permanent name of the domain if there is one, else its mail server.
    servers: Vec<MailServer>,
    /// With the brand that the customer sees.
    webmail_url: String,
    /// What a phone needs besides, or instead. What is absent is switched off, or not offered.
    phones: PhoneSettings,
}

/// What the owner of a mailbox enters in a mail program, and their webmail. A shared mailbox
/// has no sign-in of its own: its members find it in theirs.
#[utoipa::path(get, path = "/api/v1/mailboxes/{id}/connection", tag = "mailboxes",
    operation_id = "mailbox_connection", params(("id" = Uuid, Path)),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Connection>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn connection(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<Connection>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let mailbox = state
        .mailboxes
        .get(&actor, MailboxId::from_uuid(id))
        .await?;
    if mailbox.kind == MailboxKind::Shared {
        return Err(MailboxError::Conflict(
            "Nobody signs in to a shared mailbox itself. Its members find it in their own webmail \
             and mail program.",
        )
        .into());
    }
    let customer = CustomerId::from_uuid(mailbox.customer);
    let all = [
        (MailProtocol::Imap, 993, MailEncryption::Tls),
        (MailProtocol::Pop3, 995, MailEncryption::Tls),
        (MailProtocol::Smtp, 465, MailEncryption::Tls),
        (MailProtocol::Smtp, 587, MailEncryption::Starttls),
    ];
    let host = state
        .domains
        .mail_host(DomainId::from_uuid(mailbox.domain))
        .await?;
    let servers = host.iter().flat_map(|host| {
        all.map(|(protocol, port, encryption)| MailServer {
            protocol,
            host: host.to_string(),
            port,
            encryption,
        })
    });
    let webmail_url = state.brands.webmail_of(customer).await?;
    let mail_server = host.as_ref().map(ToString::to_string);
    let phones = state
        .mailboxes
        .phone_settings(&actor, &mailbox, mail_server.as_deref(), &webmail_url)
        .await?;
    Ok(ApiResponse {
        data: Connection {
            username: mailbox.address,
            servers: servers.collect(),
            webmail_url,
            phones,
        },
    })
}

/// App passwords and API keys of a mailbox, as the mail server last had them.
///
/// The owner makes them on the page of owners; their secrets are shown only there and
/// only once. If the last check is older than a minute, this request asks for a
/// new one: `checking` is then true, and the list is current a few seconds later.
#[utoipa::path(get, path = "/api/v1/mailboxes/{id}/app-passwords", tag = "mailboxes",
    operation_id = "app_passwords", params(("id" = Uuid, Path)),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<AppPasswords>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn app_passwords(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<AppPasswords>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let id = MailboxId::from_uuid(id);
    let data = state.mailboxes.app_passwords(&actor, id).await?;
    Ok(ApiResponse { data })
}

/// Revoke all app passwords and API keys of a mailbox.
///
/// Done within seconds; `pending` is true until then. The programs that use
/// them are signed out. The password of the mailbox stays as it is: if someone
/// else may know it, set a new one instead, which revokes these as well.
#[utoipa::path(delete, path = "/api/v1/mailboxes/{id}/app-passwords", tag = "mailboxes",
    operation_id = "revoke_app_passwords", params(("id" = Uuid, Path)),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 202, body = ApiResponse<Mailbox>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn revoke_app_passwords(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<(StatusCode, ApiResponse<Mailbox>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let id = MailboxId::from_uuid(id);
    let data = state
        .mailboxes
        .revoke_app_passwords(&actor, id, &client)
        .await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

/// Who can open a shared mailbox.
#[utoipa::path(get, path = "/api/v1/mailboxes/{id}/members", tag = "mailboxes",
    operation_id = "mailbox_members", params(("id" = Uuid, Path)),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Members>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn members(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<Members>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let id = MailboxId::from_uuid(id);
    let data = state.mailboxes.members(&actor, id).await?;
    Ok(ApiResponse { data })
}

/// What a mailbox belongs to: read this before you delete one.
#[utoipa::path(get, path = "/api/v1/mailboxes/{id}/memberships", tag = "mailboxes",
    operation_id = "mailbox_memberships", params(("id" = Uuid, Path)),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Memberships>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn memberships(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<Memberships>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let id = MailboxId::from_uuid(id);
    let data = state.mailboxes.memberships(&actor, id).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct ChangeMembers {
    /// Replaces all of them. A shared mailbox may have none: then nobody can open it, and it
    /// still gets mail.
    pub members: Vec<Uuid>,
    /// Your own password, see `CONFIRMATION_NEEDED`. Needed to add one, except with an API key
    /// or within ten minutes after the last time.
    pub confirm: Option<Confirm>,
}

/// Choose who can open a shared mailbox.
///
/// Every member can read, answer and delete all of its mail. Whoever is no longer a member
/// loses it within seconds, also in programs that are open.
#[utoipa::path(put, path = "/api/v1/mailboxes/{id}/members", tag = "mailboxes",
    operation_id = "set_mailbox_members", params(("id" = Uuid, Path)),
    request_body = ChangeMembers, security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Members>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn set_members(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<ChangeMembers>,
) -> Result<ApiResponse<Members>> {
    let id = MailboxId::from_uuid(id);
    let mailboxes = &state.mailboxes;
    if mailboxes.adds_members(&actor, id, &body.members).await? {
        let given = body.confirm.as_ref();
        confirmed_by_people(&state, &actor, Permission::MailboxesManage, given, &client).await?;
    }
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let data = state
        .mailboxes
        .set_members(&actor, id, &body.members, &client)
        .await?;
    Ok(ApiResponse { data })
}

/// The automatic reply of a mailbox, set by whoever manages it.
///
/// Also when it has ended, for 30 days. One that the owner has set in the webmail is not here.
#[utoipa::path(get, path = "/api/v1/mailboxes/{id}/absence", tag = "mailboxes",
    operation_id = "absence", params(("id" = Uuid, Path)),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<AbsenceOf>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn absence(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<AbsenceOf>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let id = MailboxId::from_uuid(id);
    let data = state.mailboxes.absence(&actor, id).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SetAbsence {
    /// Up to 200 characters and 511 bytes.
    subject: String,
    /// Plain text of up to 2,047 bytes.
    text: String,
    /// At once if absent.
    #[serde(default, with = "time::serde::rfc3339::option")]
    starts_at: Option<OffsetDateTime>,
    /// If absent, until somebody ends it.
    #[serde(default, with = "time::serde::rfc3339::option")]
    ends_at: Option<OffsetDateTime>,
    /// The mail server runs either the owner's filters or the reply. If true, the filters rest
    /// meanwhile and come back at the end; otherwise the reply waits as `own_filters`.
    #[serde(default)]
    replace_filters: bool,
}

/// Set the automatic reply of a mailbox.
///
/// Whoever writes gets one answer in 30 days; lists and other automatic mail get none. It
/// replaces the one before, also one that the owner has set in the webmail. The owner sees it
/// there and can change it or turn it off, and then it stays off. If the owner's provider sets
/// it, the administrators of the customer get an email.
#[utoipa::path(put, path = "/api/v1/mailboxes/{id}/absence", tag = "mailboxes",
    operation_id = "set_absence", params(("id" = Uuid, Path)), request_body = SetAbsence,
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 202, body = ApiResponse<AbsenceOf>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn set_absence(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<SetAbsence>,
) -> Result<(StatusCode, ApiResponse<AbsenceOf>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let new = NewAbsence {
        subject: body.subject,
        text: body.text,
        starts_at: body.starts_at,
        ends_at: body.ends_at,
        replace_filters: body.replace_filters,
    };
    let id = MailboxId::from_uuid(id);
    let data = state
        .mailboxes
        .set_absence(&actor, id, new, &client)
        .await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

/// End the automatic reply of a mailbox.
///
/// Filters of the owner that were resting for it run again. If there is none, nothing happens.
#[utoipa::path(delete, path = "/api/v1/mailboxes/{id}/absence", tag = "mailboxes",
    operation_id = "end_absence", params(("id" = Uuid, Path)),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 202, body = ApiResponse<AbsenceOf>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn end_absence(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<(StatusCode, ApiResponse<AbsenceOf>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let id = MailboxId::from_uuid(id);
    let data = state.mailboxes.end_absence(&actor, id, &client).await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

/// Suspend a mailbox.
///
/// Nobody can sign in or send. Incoming mail is still stored, except with the
/// reason `abuse`: then it is refused.
#[utoipa::path(post, path = "/api/v1/mailboxes/{id}/suspend", tag = "mailboxes",
    params(("id" = Uuid, Path)), request_body = Suspend, security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Mailbox>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn suspend(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<Suspend>,
) -> Result<ApiResponse<Mailbox>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let id = MailboxId::from_uuid(id);
    let data = state
        .mailboxes
        .suspend(&actor, id, body.reason, &client)
        .await?;
    Ok(ApiResponse { data })
}

#[derive(Default, Deserialize, ToSchema)]
pub struct RestoreMailbox {
    /// Another address in the same domain, if somebody else has the old one by now.
    address: Option<String>,
}

/// Take a deletion back, or lift a suspension.
///
/// A deleted mailbox returns to the state it had: if it was suspended, it is
/// suspended again. If its address was given away, it comes back with it as long as nobody else
/// has it. Otherwise the answer is 409 with the code `ADDRESS_TAKEN`, and another address in the
/// same domain is needed. The body can be left out.
#[utoipa::path(post, path = "/api/v1/mailboxes/{id}/restore", tag = "mailboxes",
    params(("id" = Uuid, Path)), request_body = Option<RestoreMailbox>,
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Mailbox>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn restore(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    MaybeBody(body): MaybeBody<RestoreMailbox>,
) -> Result<ApiResponse<Mailbox>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let id = MailboxId::from_uuid(id);
    let address = body.and_then(|body| body.address);
    let data = state
        .mailboxes
        .restore(&actor, id, address.as_deref(), &client)
        .await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct ImportMailboxes {
    /// CSV with a header row. Columns: `address`, and if needed `name`,
    /// `password`, `quota_mb` and `aliases` (separated by spaces). At most 200
    /// rows, all of one customer.
    #[schema(value_type = String)]
    csv: SecretString,
}

/// Create many mailboxes from a CSV file.
///
/// All rows are checked first. If one has an error nothing is created, and
/// `fields` names each wrong cell as `row.column`, with the header as row 1.
/// Missing passwords are generated and appear only in this answer. A repeated
/// request with the same `Idempotency-Key` creates nothing and has no passwords.
#[utoipa::path(post, path = "/api/v1/mailboxes/import", tag = "mailboxes",
    params(("Idempotency-Key" = Option<String>, Header)), request_body = ImportMailboxes,
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 202, body = ApiResponse<ImportResult>), (status = 403, body = ApiError),
              (status = 409, body = ApiError), (status = 422, body = ApiError)))]
pub async fn import(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    IdempotencyKey(key): IdempotencyKey,
    Body(body): Body<ImportMailboxes>,
) -> Result<(StatusCode, ApiResponse<ImportResult>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::IMPORT, &who).await?;
    let data = state
        .mailboxes
        .import(&actor, &body.csv, key.as_deref(), &client)
        .await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

/// How far an import is.
#[utoipa::path(get, path = "/api/v1/mailboxes/imports/{id}", tag = "mailboxes",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Import>), (status = 404, body = ApiError)))]
pub async fn import_state(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<Import>> {
    let data = state.mailboxes.import_state(&actor, id).await?;
    Ok(ApiResponse { data })
}
