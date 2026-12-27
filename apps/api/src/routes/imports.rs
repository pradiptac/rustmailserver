//! Old mail from another provider. Creating mailboxes from a file is in `mailboxes`.

use axum::{
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_mail_imports::{
    Came, Change, Chosen, ConsentLink, Failure as LeftBehind, Import, ImportDetail, ImportFilter,
    ImportMailbox, ImportState, ImportSwitch, NewImport, NewRow, Rows, Start, Tenant,
};
use resellermail_mail_source::{
    Protocol, Server,
    presets::{self, Method, Preset},
};
use resellermail_rbac::Permission;
use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use crate::{
    app::AppState,
    error::Result,
    extract::{
        Body, Caller, ClientInfo, Id, IdempotencyKey, Params, SignedIn, TwoIds, page_request,
    },
    limits,
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(providers))
        .routes(routes!(list, create))
        .routes(routes!(get, change_server))
        .routes(routes!(add))
        .routes(routes!(change, remove))
        .routes(routes!(check))
        .routes(routes!(start))
        .routes(routes!(finish))
        .routes(routes!(stop))
        .routes(routes!(failures))
        .routes(routes!(tenants))
        .routes(routes!(ask_consent))
        .routes(routes!(consented))
        .routes(routes!(forget_tenant))
        .routes(routes!(commands))
        .routes(routes!(on_mail_node))
        .routes(routes!(switch, set_switch))
}

/// `imap` or `pop3`.
#[derive(Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum OldMailProtocol {
    Imap,
    Pop3,
}

impl From<OldMailProtocol> for Protocol {
    fn from(protocol: OldMailProtocol) -> Self {
        match protocol {
            OldMailProtocol::Imap => Self::Imap,
            OldMailProtocol::Pop3 => Self::Pop3,
        }
    }
}

impl From<Protocol> for OldMailProtocol {
    fn from(protocol: Protocol) -> Self {
        match protocol {
            Protocol::Imap => Self::Imap,
            Protocol::Pop3 => Self::Pop3,
        }
    }
}

/// What people need at the old provider.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OldMailSignIn {
    /// The usual password of the mailbox.
    Password,
    /// One that its owner makes there for programs.
    AppPassword,
    /// None: an administrator accepts our app.
    Microsoft,
}

#[derive(Serialize, ToSchema)]
pub struct ImportServer {
    protocol: OldMailProtocol,
    /// Null if people enter it.
    host: Option<&'static str>,
    port: u16,
    /// For whom it is, or what it can do.
    label: &'static str,
}

#[derive(Serialize, ToSchema)]
pub struct ImportProvider {
    id: &'static str,
    name: &'static str,
    /// The recommended one first.
    servers: Vec<ImportServer>,
    /// People enter the host themselves.
    enter_server: bool,
    sign_in: OldMailSignIn,
    /// What has to be done at the provider first.
    steps: &'static [&'static str],
    help_url: Option<&'static str>,
    note: Option<&'static str>,
    /// The provider hands out no more than this on one day, for each mailbox.
    daily_bytes: Option<u64>,
    /// False: the platform has not set it up.
    available: bool,
}

impl ImportProvider {
    fn new(preset: &Preset, has_microsoft: bool) -> Self {
        let mut servers: Vec<ImportServer> = preset
            .servers
            .iter()
            .map(|server| ImportServer {
                protocol: server.protocol.into(),
                host: Some(server.host),
                port: server.port,
                label: server.label,
            })
            .collect();
        if let Some(first) = preset.entered {
            let both = [Protocol::Imap, Protocol::Pop3];
            let protocols = both
                .into_iter()
                .filter(|protocol| *protocol == first || preset.id == "cpanel");
            servers.extend(protocols.flat_map(|protocol| {
                protocol.ports().map(|(port, at_once)| ImportServer {
                    protocol: protocol.into(),
                    host: None,
                    port,
                    label: match (protocol, at_once) {
                        (Protocol::Imap, true) => "IMAP, with all folders",
                        (Protocol::Imap, false) => "IMAP with STARTTLS",
                        (Protocol::Pop3, true) => "POP3, only the inbox",
                        (Protocol::Pop3, false) => "POP3 with STARTTLS",
                    },
                })
            }));
        }
        let (sign_in, available) = match preset.sign_in {
            Method::Password => (OldMailSignIn::Password, true),
            Method::AppPassword => (OldMailSignIn::AppPassword, true),
            Method::Microsoft => (OldMailSignIn::Microsoft, has_microsoft),
        };
        Self {
            id: preset.id,
            name: preset.name,
            servers,
            enter_server: preset.entered.is_some(),
            sign_in,
            steps: preset.steps,
            help_url: preset.help_url,
            note: preset.note,
            daily_bytes: preset.daily_bytes,
            available,
        }
    }
}

/// Providers that old mail can come from, and what has to be done there first.
#[utoipa::path(get, path = "/api/v1/import-providers", tag = "imports",
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Vec<ImportProvider>>),
              (status = 403, body = ApiError)))]
pub async fn providers(
    State(state): State<AppState>,
    Caller(actor): Caller,
) -> Result<ApiResponse<Vec<ImportProvider>>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    actor.require(Permission::MailboxesRead)?;
    let microsoft = state.imports.has_microsoft();
    let data = presets::all()
        .iter()
        .map(|preset| ImportProvider::new(preset, microsoft))
        .collect();
    Ok(ApiResponse { data })
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    state: Option<ImportState>,
    customer: Option<Uuid>,
    /// Its customers and those of all resellers below it.
    reseller: Option<Uuid>,
    domain: Option<Uuid>,
}

/// Imports of old mail in your scope, newest first.
#[utoipa::path(get, path = "/api/v1/imports", tag = "imports", params(ListParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<Import>), (status = 403, body = ApiError)))]
pub async fn list(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Params(params): Params<ListParams>,
) -> Result<ListResponse<Import>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = ImportFilter {
        state: params.state,
        customer: params.customer,
        reseller: params.reseller,
        domain: params.domain,
        open_on_node: None,
    };
    let page = state.imports.list(&actor, &filter, page).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

#[derive(Deserialize, ToSchema)]
pub struct OldMailbox {
    /// Where the mail goes: a mailbox that is here already.
    address: String,
    /// The name at the old provider. Absent: the address.
    source_user: Option<String>,
    /// Kept encrypted, and only until the import ends. Leave it out for Microsoft 365.
    #[schema(value_type = Option<String>, format = Password)]
    password: Option<SecretString>,
}

/// Either `mailboxes` or `csv`, at most 200 at once.
#[derive(Deserialize, ToSchema)]
pub struct OldMailboxes {
    mailboxes: Option<Vec<OldMailbox>>,
    /// The first row names the columns: `address`, `password` and, if needed, `user`.
    #[schema(value_type = Option<String>)]
    csv: Option<SecretString>,
}

impl OldMailboxes {
    fn rows(self) -> Result<Rows> {
        match (self.mailboxes, self.csv) {
            (Some(list), None) => Ok(Rows::List(
                list.into_iter()
                    .map(|one| NewRow {
                        address: one.address,
                        source_user: one.source_user,
                        password: one.password,
                    })
                    .collect(),
            )),
            (None, Some(csv)) => Ok(Rows::Csv(csv)),
            (None, None) => {
                Err(ApiError::invalid("mailboxes", "Name at least one mailbox.").into())
            }
            (Some(_), Some(_)) => {
                Err(ApiError::invalid("csv", "Send either a list or a file, not both.").into())
            }
        }
    }
}

#[derive(Deserialize, ToSchema)]
pub struct OldMailServer {
    protocol: OldMailProtocol,
    host: String,
    /// 993 or 143 for IMAP, 995 or 110 for POP3. The connection is always encrypted.
    port: u16,
}

impl From<OldMailServer> for Server {
    fn from(server: OldMailServer) -> Self {
        Self {
            protocol: server.protocol.into(),
            host: server.host,
            port: server.port,
        }
    }
}

const fn yes() -> bool {
    true
}

#[derive(Deserialize, ToSchema)]
pub struct CreateImport {
    domain: Uuid,
    /// As in `GET /import-providers`.
    provider: String,
    /// One of the provider's servers. Absent: its first.
    server: Option<OldMailServer>,
    /// ID in `GET /microsoft-tenants`. Absent: the only one there is.
    microsoft_tenant: Option<Uuid>,
    #[serde(default)]
    recent_mail: Chosen,
    #[serde(default)]
    include_junk: bool,
    #[serde(default)]
    include_trash: bool,
    /// POP3 does not say what was read. True if absent: everything counts as read.
    #[serde(default = "yes")]
    #[schema(value_type = Option<bool>)]
    pop3_read: bool,
    #[serde(flatten)]
    old: OldMailboxes,
}

/// Prepare an import of old mail.
///
/// The import worker checks each old mailbox in the background; ask for the import again
/// while something is `checking`. Nothing is copied before the start. The old mailboxes are
/// only read. With the same `Idempotency-Key`, a repeated request returns the import of the
/// first. 422 names rows as `2.password`.
#[utoipa::path(post, path = "/api/v1/imports", tag = "imports",
    params(("Idempotency-Key" = Option<String>, Header)), request_body = CreateImport,
    security(("access_token" = [])),
    responses((status = 202, body = ApiResponse<ImportDetail>), (status = 403, body = ApiError),
              (status = 409, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn create(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    IdempotencyKey(key): IdempotencyKey,
    Body(body): Body<CreateImport>,
) -> Result<(StatusCode, ApiResponse<ImportDetail>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAIL_IMPORT, &who).await?;
    let new = NewImport {
        domain: body.domain,
        provider: body.provider,
        server: body.server.map(Into::into),
        microsoft_tenant: body.microsoft_tenant,
        recent_mail: body.recent_mail,
        include_junk: body.include_junk,
        include_trash: body.include_trash,
        pop3_read: body.pop3_read,
        rows: body.old.rows()?,
    };
    let data = state
        .imports
        .create(&actor, new, key.as_deref(), &client)
        .await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

/// One import with its mailboxes.
#[utoipa::path(get, path = "/api/v1/imports/{id}", tag = "imports",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<ImportDetail>), (status = 404, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<ImportDetail>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let data = state.imports.get(&actor, id).await?;
    Ok(ApiResponse { data })
}

/// Add mailboxes to an import.
#[utoipa::path(post, path = "/api/v1/imports/{id}/mailboxes", tag = "imports",
    params(("id" = Uuid, Path)), request_body = OldMailboxes, security(("access_token" = [])),
    responses((status = 202, body = ApiResponse<ImportDetail>), (status = 404, body = ApiError),
              (status = 409, body = ApiError), (status = 422, body = ApiError)))]
pub async fn add(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<OldMailboxes>,
) -> Result<(StatusCode, ApiResponse<ImportDetail>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAIL_IMPORT_CHANGE, &who).await?;
    let rows = body.rows()?;
    let data = state.imports.add(&actor, id, rows, &client).await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

#[derive(Deserialize, ToSchema)]
pub struct ChangeImport {
    /// One of the provider's servers, or another one if `enter_server` is true there.
    server: OldMailServer,
}

/// Correct the old mail server.
///
/// Only until a sign-in worked there. All mailboxes are checked again. Another host gets only
/// the passwords that you entered yourself; the others have the problem
/// `password_other_server` and need theirs again.
#[utoipa::path(patch, path = "/api/v1/imports/{id}", tag = "imports",
    params(("id" = Uuid, Path)), request_body = ChangeImport, security(("access_token" = [])),
    responses((status = 202, body = ApiResponse<ImportDetail>), (status = 404, body = ApiError),
              (status = 409, body = ApiError), (status = 422, body = ApiError)))]
pub async fn change_server(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<ChangeImport>,
) -> Result<(StatusCode, ApiResponse<ImportDetail>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAIL_IMPORT_CHANGE, &who).await?;
    let server = body.server.into();
    let data = state
        .imports
        .change_server(&actor, id, server, &client)
        .await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

#[derive(Deserialize, ToSchema)]
pub struct ChangeOldMailbox {
    source_user: Option<String>,
    #[schema(value_type = Option<String>, format = Password)]
    password: Option<SecretString>,
}

/// Correct the name or password of an old mailbox. It is checked again.
#[utoipa::path(patch, path = "/api/v1/imports/{id}/mailboxes/{mailbox}", tag = "imports",
    params(("id" = Uuid, Path), ("mailbox" = Uuid, Path, description = "`id` of the entry")),
    request_body = ChangeOldMailbox, security(("access_token" = [])),
    responses((status = 202, body = ApiResponse<ImportMailbox>), (status = 404, body = ApiError),
              (status = 409, body = ApiError), (status = 422, body = ApiError)))]
pub async fn change(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    TwoIds(id, one): TwoIds,
    Body(body): Body<ChangeOldMailbox>,
) -> Result<(StatusCode, ApiResponse<ImportMailbox>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAIL_IMPORT_CHANGE, &who).await?;
    let change = Change {
        source_user: body.source_user,
        password: body.password,
    };
    let data = state
        .imports
        .change(&actor, id, one, change, &client)
        .await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

/// Take a mailbox out of an import. Mail that came already stays.
#[utoipa::path(delete, path = "/api/v1/imports/{id}/mailboxes/{mailbox}", tag = "imports",
    params(("id" = Uuid, Path), ("mailbox" = Uuid, Path, description = "`id` of the entry")),
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<ImportMailbox>), (status = 404, body = ApiError)))]
pub async fn remove(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    TwoIds(id, one): TwoIds,
) -> Result<ApiResponse<ImportMailbox>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAIL_IMPORT_CHANGE, &who).await?;
    let data = state.imports.remove(&actor, id, one, &client).await?;
    Ok(ApiResponse { data })
}

/// Try all mailboxes again that have a problem.
#[utoipa::path(post, path = "/api/v1/imports/{id}/check", tag = "imports",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 202, body = ApiResponse<Import>), (status = 404, body = ApiError),
              (status = 409, body = ApiError)))]
pub async fn check(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Id(id): Id,
) -> Result<(StatusCode, ApiResponse<Import>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAIL_IMPORT_CHANGE, &who).await?;
    let data = state.imports.check(&actor, id).await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

#[derive(Deserialize, ToSchema)]
pub struct StartImport {
    #[serde(default)]
    mailboxes: Start,
}

/// Start copying.
///
/// 409 while something is still being checked, or if no mailbox can be read. If somebody
/// starts it for a customer, the administrators of the customer receive an email.
#[utoipa::path(post, path = "/api/v1/imports/{id}/start", tag = "imports",
    params(("id" = Uuid, Path)), request_body = StartImport, security(("access_token" = [])),
    responses((status = 202, body = ApiResponse<Import>), (status = 404, body = ApiError),
              (status = 409, body = ApiError)))]
pub async fn start(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<StartImport>,
) -> Result<(StatusCode, ApiResponse<Import>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAIL_IMPORT_CHANGE, &who).await?;
    let data = state
        .imports
        .start(&actor, id, body.mailboxes, &client)
        .await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

/// One last round now, also for mail of the last days, and then the end.
#[utoipa::path(post, path = "/api/v1/imports/{id}/finish", tag = "imports",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 202, body = ApiResponse<Import>), (status = 404, body = ApiError),
              (status = 409, body = ApiError)))]
pub async fn finish(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<(StatusCode, ApiResponse<Import>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAIL_IMPORT_CHANGE, &who).await?;
    let data = state.imports.finish(&actor, id, &client).await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

/// End an import at once and delete its passwords. Mail that came already stays.
#[utoipa::path(post, path = "/api/v1/imports/{id}/stop", tag = "imports",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Import>), (status = 404, body = ApiError)))]
pub async fn stop(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<ApiResponse<Import>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAIL_IMPORT_CHANGE, &who).await?;
    let data = state.imports.stop(&actor, id, &client).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct FailureParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    /// ID of the mailbox that the mail goes to.
    mailbox: Option<Uuid>,
}

/// Messages that did not come along. Without their subjects.
#[utoipa::path(get, path = "/api/v1/imports/{id}/failures", tag = "imports",
    params(("id" = Uuid, Path), FailureParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<LeftBehind>), (status = 404, body = ApiError)))]
pub async fn failures(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
    Params(params): Params<FailureParams>,
) -> Result<ListResponse<LeftBehind>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let page = page_request(params.limit, params.cursor)?;
    let page = state
        .imports
        .failures(&actor, id, params.mailbox, page)
        .await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct TenantParams {
    customer: Option<Uuid>,
}

/// Companies at Microsoft whose administrator accepted our app, newest first.
#[utoipa::path(get, path = "/api/v1/microsoft-tenants", tag = "imports", params(TenantParams),
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Vec<Tenant>>), (status = 403, body = ApiError)))]
pub async fn tenants(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Params(params): Params<TenantParams>,
) -> Result<ApiResponse<Vec<Tenant>>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let data = state.imports.tenants(&actor, params.customer).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct AskMicrosoft {
    /// Customers leave this out.
    customer: Option<Uuid>,
}

/// Get a link to Microsoft where an administrator of the company accepts our app.
#[utoipa::path(post, path = "/api/v1/microsoft-tenants/consent", tag = "imports",
    request_body = AskMicrosoft, security(("access_token" = [])),
    responses((status = 201, body = ApiResponse<ConsentLink>), (status = 403, body = ApiError),
              (status = 409, body = ApiError), (status = 422, body = ApiError)))]
pub async fn ask_consent(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Body(body): Body<AskMicrosoft>,
) -> Result<(StatusCode, ApiResponse<ConsentLink>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAIL_IMPORT, &who).await?;
    let data = state.imports.ask_consent(&actor, body.customer).await?;
    Ok((StatusCode::CREATED, ApiResponse { data }))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CameParams {
    state: Option<String>,
    tenant: Option<String>,
    admin_consent: Option<String>,
    error: Option<String>,
}

/// Microsoft sends the browser here. Leads on to the portal, without a sign-in.
#[utoipa::path(get, path = "/api/v1/microsoft/consented", tag = "imports", params(CameParams),
    responses((status = 303, description = "To the imports in the portal"),
              (status = 429, body = ApiError)))]
pub async fn consented(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    Params(params): Params<CameParams>,
) -> Result<Response> {
    state.limits.check_ip(limits::LINK, client.ip).await?;
    let came = Came {
        state: params.state.unwrap_or_default(),
        tenant: params.tenant,
        admin_consent: params.admin_consent,
        error: params.error,
    };
    let consent = state.imports.consented(&came, &client).await?;
    let to = format!(
        "{}/imports?microsoft={}",
        consent.portal.trim_end_matches('/'),
        consent.result
    );
    Ok((StatusCode::SEE_OTHER, [(header::LOCATION, to)]).into_response())
}

/// Forget a company at Microsoft. An administrator there can also remove the app itself.
#[utoipa::path(delete, path = "/api/v1/microsoft-tenants/{id}", tag = "imports",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 204), (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn forget_tenant(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<StatusCode> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAIL_IMPORT_CHANGE, &who).await?;
    state.imports.forget_tenant(&actor, id, &client).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CommandParams {
    /// Names its mailboxes. Absent: with an example.
    import: Option<Uuid>,
}

#[derive(Serialize, ToSchema)]
pub struct MicrosoftCommands {
    commands: String,
    note: Option<&'static str>,
}

/// What the administrator runs at Microsoft, so that our app can read these mailboxes.
#[utoipa::path(get, path = "/api/v1/microsoft-tenants/{id}/commands", tag = "imports",
    params(("id" = Uuid, Path), CommandParams), security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<MicrosoftCommands>),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn commands(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Id(id): Id,
    Params(params): Params<CommandParams>,
) -> Result<ApiResponse<MicrosoftCommands>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let data = MicrosoftCommands {
        commands: state.imports.commands(&actor, id, params.import).await?,
        note: Some(
            "Run this in PowerShell as an administrator of Exchange Online. The Object ID is the \
             one under Enterprise applications in Microsoft Entra, not under App registrations. \
             It can take an hour until Microsoft lets us read the mailboxes.",
        ),
    };
    Ok(ApiResponse { data })
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PageParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
}

/// Open imports into domains of a mail server, newest first.
#[utoipa::path(get, path = "/api/v1/mail-nodes/{id}/imports", tag = "imports",
    params(("id" = Uuid, Path), PageParams), security(("access_token" = [])),
    responses((status = 200, body = ListResponse<Import>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn on_mail_node(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Id(id): Id,
    Params(params): Params<PageParams>,
) -> Result<ListResponse<Import>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = ImportFilter {
        open_on_node: Some(id),
        ..ImportFilter::default()
    };
    let page = state.imports.list(&actor, &filter, page).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

/// Whether the platform has paused all imports, and whether the import worker runs.
#[utoipa::path(get, path = "/api/v1/import-switch", tag = "imports",
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<ImportSwitch>), (status = 403, body = ApiError)))]
pub async fn switch(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
) -> Result<ApiResponse<ImportSwitch>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::LIST, &who).await?;
    let data = state.imports.switch(&actor).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct SetImportSwitch {
    stopped: bool,
    /// Needed to pause. Only the platform sees it.
    reason: Option<String>,
}

/// Pause all imports of the platform, or let them go on.
#[utoipa::path(put, path = "/api/v1/import-switch", tag = "imports",
    request_body = SetImportSwitch, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<ImportSwitch>), (status = 403, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn set_switch(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Body(body): Body<SetImportSwitch>,
) -> Result<ApiResponse<ImportSwitch>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAIL_IMPORT_CHANGE, &who).await?;
    let data = state
        .imports
        .set_switch(&actor, body.stopped, body.reason.as_deref(), &client)
        .await?;
    Ok(ApiResponse { data })
}
