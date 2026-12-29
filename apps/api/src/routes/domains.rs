use axum::{extract::State, http::StatusCode};
use resellermail_api_common::{ApiError, ApiResponse, ListResponse, PageInfo};
use resellermail_auth::Confirm;
use resellermail_core::DomainId;
use resellermail_dns::{Plan, RecordPurpose};
use resellermail_domains::{Domain, DomainDetail, DomainFilter, DomainStatus, NewDomain};
use resellermail_rbac::Permission;
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use super::resellers::Suspend;
use crate::{
    app::AppState,
    confirm::{OnlyConfirm, confirmed_by_people},
    error::Result,
    extract::{Body, Caller, ClientInfo, Id, MaybeBody, Params, SignedIn, page_request},
    limits,
};

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListParams {
    limit: Option<i64>,
    cursor: Option<Uuid>,
    status: Option<DomainStatus>,
    customer: Option<Uuid>,
    /// Its customers and those of all resellers below it.
    reseller: Option<Uuid>,
    /// Part of the name, in any case.
    search: Option<String>,
    /// Only active domains with a DNS record that is wrong.
    problems: Option<bool>,
    /// Only domains that are proven and wait for a place.
    being_prepared: Option<bool>,
    /// Only of customers that are neither suspended nor closed: others can get no new
    /// addresses.
    customer_active: Option<bool>,
    /// The mail server they are on. Needs `mail-nodes:read`, which only the
    /// platform has.
    mail_node: Option<Uuid>,
}

/// Domains in your scope, newest first.
#[utoipa::path(get, path = "/api/v1/domains", tag = "domains", params(ListParams),
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ListResponse<Domain>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn list(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Params(params): Params<ListParams>,
) -> Result<ListResponse<Domain>> {
    let who = actor.user_id.to_string();
    state
        .limits
        .check(limits::reading(params.search.as_deref()), &who)
        .await?;
    let page = page_request(params.limit, params.cursor)?;
    let filter = DomainFilter {
        status: params.status,
        customer: params.customer,
        reseller: params.reseller,
        search: params.search.filter(|text| !text.is_empty()),
        problems: params.problems.unwrap_or(false),
        being_prepared: params.being_prepared.unwrap_or(false),
        customer_active: params.customer_active.unwrap_or(false),
        mail_node: params.mail_node,
    };
    let page = state.domains.list(&actor, &filter, page).await?;
    Ok(ListResponse {
        data: page.items,
        page: PageInfo {
            next_cursor: page.next,
        },
    })
}

#[derive(Deserialize, ToSchema)]
pub struct AddDomain {
    /// Your own customer if absent.
    customer: Option<Uuid>,
    /// International names in either form.
    name: String,
}

/// Add a domain.
///
/// The answer has a TXT record to publish as proof of ownership. It is looked up
/// regularly for 30 days. After the proof the domain is set up on the mail
/// server, and `records` then lists what mail needs.
#[utoipa::path(post, path = "/api/v1/domains", tag = "domains", request_body = AddDomain,
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 201, body = ApiResponse<DomainDetail>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn add(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Body(body): Body<AddDomain>,
) -> Result<(StatusCode, ApiResponse<DomainDetail>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::CREATE, &who).await?;
    let new = NewDomain {
        customer: body.customer,
        name: body.name,
    };
    let data = state.domains.add(&actor, new, &client).await?;
    Ok((StatusCode::CREATED, ApiResponse { data }))
}

/// One domain, with the DNS records it needs and what was found.
#[utoipa::path(get, path = "/api/v1/domains/{id}", tag = "domains",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<DomainDetail>), (status = 404, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<ApiResponse<DomainDetail>> {
    let id = DomainId::from_uuid(id);
    let data = state.domains.get(&actor, id).await?;
    Ok(ApiResponse { data })
}

/// Delete a domain.
///
/// Without proof of ownership it is gone at once. Otherwise it is `deleting`
/// until the mail server has removed it.
#[utoipa::path(delete, path = "/api/v1/domains/{id}", tag = "domains",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 204), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
pub async fn delete(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<StatusCode> {
    let id = DomainId::from_uuid(id);
    state.domains.delete(&actor, id, &client).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Look the records up now.
///
/// This happens in the background: the answer has the state from before. Read
/// the domain again after a few seconds.
#[utoipa::path(post, path = "/api/v1/domains/{id}/check", tag = "domains",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 202, body = ApiResponse<DomainDetail>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn check(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
) -> Result<(StatusCode, ApiResponse<DomainDetail>)> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::CHECK, &who).await?;
    let id = DomainId::from_uuid(id);
    let data = state.domains.check(&actor, id).await?;
    Ok((StatusCode::ACCEPTED, ApiResponse { data }))
}

/// Stop mail for a domain.
///
/// Nobody can sign in or send, and mail to it is refused. Stored mail is kept.
/// Not available to the customer itself.
#[utoipa::path(post, path = "/api/v1/domains/{id}/suspend", tag = "domains",
    params(("id" = Uuid, Path)), request_body = Suspend, security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<DomainDetail>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn suspend(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<Suspend>,
) -> Result<ApiResponse<DomainDetail>> {
    let id = DomainId::from_uuid(id);
    let data = state
        .domains
        .suspend(&actor, id, body.reason, &client)
        .await?;
    Ok(ApiResponse { data })
}

/// Lift the suspension of a domain.
#[utoipa::path(post, path = "/api/v1/domains/{id}/restore", tag = "domains",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<DomainDetail>), (status = 403, body = ApiError),
              (status = 404, body = ApiError)))]
pub async fn restore(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<ApiResponse<DomainDetail>> {
    let id = DomainId::from_uuid(id);
    let data = state.domains.restore(&actor, id, &client).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct ChooseMailNode {
    /// A mail server, or `null` to leave the choice to the platform. Must be
    /// present.
    #[serde(deserialize_with = "Option::deserialize")]
    #[schema(required)]
    mail_node: Option<Uuid>,
}

/// Choose the mail server of a domain that is on none yet.
///
/// Once it is on one (`mail_node`), this is refused with 409. If the chosen server
/// is not active, does not answer or has no room when the ownership is proven, the
/// platform takes another one.
#[utoipa::path(put, path = "/api/v1/domains/{id}/mail-node", tag = "domains",
    params(("id" = Uuid, Path)), request_body = ChooseMailNode, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<DomainDetail>), (status = 400, body = ApiError),
              (status = 401, body = ApiError), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError),
              (status = 503, body = ApiError)))]
pub async fn choose_mail_node(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<ChooseMailNode>,
) -> Result<ApiResponse<DomainDetail>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAIL_NODE, &who).await?;
    let id = DomainId::from_uuid(id);
    let node = body.mail_node;
    let data = state
        .domains
        .choose_mail_node(&actor, id, node, &client)
        .await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct SetMainDomain {
    /// An active domain of the same customer.
    main: Uuid,
}

/// Make a domain a second name of another one.
///
/// Every mailbox, alias, list and forwarding address of the main domain then exists here as
/// well, also each that is made later. Names that are in use here already stay as they are.
/// Until SPF and DKIM of this domain are right, nobody can send with its addresses.
#[utoipa::path(put, path = "/api/v1/domains/{id}/main", tag = "domains",
    params(("id" = Uuid, Path)), request_body = SetMainDomain, security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<DomainDetail>), (status = 400, body = ApiError),
              (status = 401, body = ApiError), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError)))]
pub async fn set_main(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<SetMainDomain>,
) -> Result<ApiResponse<DomainDetail>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let id = DomainId::from_uuid(id);
    let data = state
        .domains
        .set_main(&actor, id, body.main, &client)
        .await?;
    Ok(ApiResponse { data })
}

/// End that a domain is a second name.
///
/// The names of the main domain no longer exist here. Mail that has arrived stays.
#[utoipa::path(delete, path = "/api/v1/domains/{id}/main", tag = "domains",
    params(("id" = Uuid, Path)), request_body = Option<OnlyConfirm>, security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<DomainDetail>), (status = 400, body = ApiError),
              (status = 401, body = ApiError), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn end_main(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    MaybeBody(body): MaybeBody<OnlyConfirm>,
) -> Result<ApiResponse<DomainDetail>> {
    let given = body.and_then(|body| body.confirm);
    confirmed_by_people(
        &state,
        &actor,
        Permission::DomainsManage,
        given.as_ref(),
        &client,
    )
    .await?;
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let id = DomainId::from_uuid(id);
    let data = state.domains.end_main(&actor, id, &client).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct SetCatchAll {
    /// An active mailbox of this domain.
    mailbox: Uuid,
    /// Your own password, see `CONFIRMATION_NEEDED`. Not needed for ten minutes after the last
    /// time, nor with an API key.
    confirm: Option<Confirm>,
}

/// Choose who gets the mail to names that nobody has.
///
/// That is mostly junk, and it counts towards the size of the mailbox. While the mailbox is
/// suspended or deleted, unknown names are refused (`catch_all.works`).
#[utoipa::path(put, path = "/api/v1/domains/{id}/catch-all", tag = "domains",
    params(("id" = Uuid, Path)), request_body = SetCatchAll, security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<DomainDetail>), (status = 400, body = ApiError),
              (status = 401, body = ApiError), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError)))]
pub async fn set_catch_all(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<SetCatchAll>,
) -> Result<ApiResponse<DomainDetail>> {
    confirmed_by_people(
        &state,
        &actor,
        Permission::DomainsManage,
        body.confirm.as_ref(),
        &client,
    )
    .await?;
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let id = DomainId::from_uuid(id);
    let data = state
        .domains
        .set_catch_all(&actor, id, body.mailbox, &client)
        .await?;
    Ok(ApiResponse { data })
}

/// Refuse mail to names that nobody has.
#[utoipa::path(delete, path = "/api/v1/domains/{id}/catch-all", tag = "domains",
    params(("id" = Uuid, Path)), security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<DomainDetail>), (status = 400, body = ApiError),
              (status = 401, body = ApiError), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn end_catch_all(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<ApiResponse<DomainDetail>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::MAILBOX_CHANGE, &who).await?;
    let id = DomainId::from_uuid(id);
    let data = state.domains.end_catch_all(&actor, id, &client).await?;
    Ok(ApiResponse { data })
}

/// Longer than any token of Cloudflare; also keeps line breaks out of a header.
fn valid_token(token: SecretString) -> Result<SecretString> {
    let text = token.expose_secret();
    if (1..=200).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_graphic()) {
        return Ok(token);
    }
    Err(ApiError::invalid("token", "Enter an API token from Cloudflare.").into())
}

#[derive(Deserialize, ToSchema)]
pub struct CloudflarePreview {
    /// API token with Zone Read and DNS Edit for this domain only. It is used for
    /// this request and never stored.
    #[schema(value_type = String, format = Password)]
    token: SecretString,
}

/// What publishing the records at Cloudflare would change.
///
/// Changes nothing. `conflict` marks existing records that are in the way.
#[utoipa::path(post, path = "/api/v1/domains/{id}/cloudflare/preview", tag = "domains",
    params(("id" = Uuid, Path)), request_body = CloudflarePreview,
    security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Plan>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError),
              (status = 503, body = ApiError)))]
pub async fn cloudflare_preview(
    State(state): State<AppState>,
    Caller(actor): Caller,
    Id(id): Id,
    Body(body): Body<CloudflarePreview>,
) -> Result<ApiResponse<Plan>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::CLOUDFLARE, &who).await?;
    let token = valid_token(body.token)?;
    let id = DomainId::from_uuid(id);
    let data = state.domains.cloudflare_preview(&actor, id, &token).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct CloudflareApply {
    /// As for the preview.
    #[schema(value_type = String, format = Password)]
    token: SecretString,
    /// From the preview. Nothing happens if the records have changed since.
    fingerprint: String,
    /// Conflicts to resolve by replacing the existing records. All others stay
    /// as they are.
    #[serde(default)]
    replace: Vec<RecordPurpose>,
}

/// Publish the records at Cloudflare.
///
/// The answer shows the state afterwards.
#[utoipa::path(post, path = "/api/v1/domains/{id}/cloudflare/apply", tag = "domains",
    params(("id" = Uuid, Path)), request_body = CloudflareApply, security(("access_token" = []), ("api_key" = [])),
    responses((status = 200, body = ApiResponse<Plan>), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError),
              (status = 503, body = ApiError)))]
pub async fn cloudflare_apply(
    State(state): State<AppState>,
    Caller(actor): Caller,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<CloudflareApply>,
) -> Result<ApiResponse<Plan>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::CLOUDFLARE, &who).await?;
    let token = valid_token(body.token)?;
    let mut replace = body.replace;
    replace.sort_by_key(|purpose| purpose.as_str());
    replace.dedup();
    let id = DomainId::from_uuid(id);
    let data = state
        .domains
        .cloudflare_apply(&actor, id, &token, &body.fingerprint, &replace, &client)
        .await?;
    Ok(ApiResponse { data })
}
