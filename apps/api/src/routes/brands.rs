use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, FromRequestParts, Path, State, rejection::BytesRejection},
    http::{HeaderMap, StatusCode, header, request::Parts},
    response::{AppendHeaders, IntoResponse},
};
use resellermail_api_common::{ApiError, ApiResponse};
use resellermail_brands::{
    Availability, BrandSettings, Contact, MAX_LOGO_BYTES, MyBrand, NewLook, PublicBrand, Seller,
};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

use crate::{
    app::AppState,
    error::{Failure, Result, not_found},
    extract::{Body, ClientInfo, Id, Params, SignedIn},
    limits,
};

/// How long a browser or proxy may show a brand that has changed since.
const LOOK_CACHE: &str = "public, max-age=60";
/// The address changes with the logo. Not for longer, because the logo of a
/// brand that has been switched off should disappear.
const LOGO_CACHE: &str = "public, max-age=3600";

pub fn router() -> OpenApiRouter<AppState> {
    let logo = OpenApiRouter::new()
        .routes(routes!(put_logo, remove_logo))
        .layer(DefaultBodyLimit::max(MAX_LOGO_BYTES));
    OpenApiRouter::new()
        .routes(routes!(public))
        .routes(routes!(public_logo))
        .routes(routes!(get, put))
        .merge(logo)
        .routes(routes!(block, unblock))
        .routes(routes!(check_subdomain))
        .routes(routes!(mine))
        .routes(routes!(support))
        .routes(routes!(support_contact, put_support_contact))
}

/// ID of a reseller, or `platform`. Any other text names nothing.
pub struct Owner(Option<Uuid>);

impl FromRequestParts<AppState> for Owner {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self> {
        let Ok(Path(text)) = Path::<String>::from_request_parts(parts, state).await else {
            return Err(not_found().into());
        };
        if text == "platform" {
            return Ok(Self(None));
        }
        text.parse()
            .map(|id| Self(Some(id)))
            .map_err(|_| not_found().into())
    }
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct HostParams {
    /// Host name of the page, with its port if it has one.
    #[serde(default)]
    host: String,
}

/// The look of the portal at a host, for the pages before the sign-in.
///
/// An unknown host gets the look of the platform. Which resellers exist is not
/// said. The answer depends on nothing but the parameter, so it can be cached by
/// the address of the request.
#[utoipa::path(get, path = "/api/v1/brand", tag = "brands", params(HostParams),
    responses((status = 200, body = ApiResponse<PublicBrand>), (status = 422, body = ApiError),
              (status = 429, body = ApiError)))]
pub async fn public(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    Params(params): Params<HostParams>,
) -> Result<impl IntoResponse> {
    state.limits.check_ip(limits::BRAND, client.ip).await?;
    let data = state.brands.at(&params.host).await?;
    Ok((
        AppendHeaders([(header::CACHE_CONTROL, LOOK_CACHE)]),
        ApiResponse { data },
    ))
}

/// A logo. The address comes from `logo_url` of a brand.
#[utoipa::path(get, path = "/api/v1/brand/logo/{hash}", tag = "brands",
    params(("hash" = String, Path)),
    responses((status = 200, description = "The image", content(
                  (Vec<u8> = "image/png"), (Vec<u8> = "image/jpeg"), (Vec<u8> = "image/webp"))),
              (status = 404, body = ApiError), (status = 429, body = ApiError)))]
pub async fn public_logo(
    State(state): State<AppState>,
    ClientInfo(client): ClientInfo,
    path: std::result::Result<Path<String>, axum::extract::rejection::PathRejection>,
) -> Result<impl IntoResponse> {
    state.limits.check_ip(limits::BRAND, client.ip).await?;
    let Ok(Path(hash)) = path else {
        return Err(not_found().into());
    };
    let (kind, bytes) = state.brands.logo(&hash).await?;
    Ok((
        [
            (header::CONTENT_TYPE, kind.as_str()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CONTENT_DISPOSITION, "inline"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; sandbox",
            ),
            (header::CACHE_CONTROL, LOGO_CACHE),
        ],
        bytes,
    )
        .into_response())
}

/// Brand and addresses of a reseller, or of the platform with `platform` as ID.
///
/// For one's own and those below.
#[utoipa::path(get, path = "/api/v1/brands/{id}", tag = "brands",
    params(("id" = String, Path, description = "ID of a reseller, or `platform`")),
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<BrandSettings>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 404, body = ApiError)))]
pub async fn get(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Owner(id): Owner,
) -> Result<ApiResponse<BrandSettings>> {
    let data = state.brands.get(&actor, id).await?;
    Ok(ApiResponse { data })
}

#[derive(Deserialize, ToSchema)]
pub struct BrandChange {
    /// 2 to 40 characters. Also the name of the sender of emails to customers.
    name: String,
    /// `#rrggbb`. Black or white text must be readable on it.
    color: String,
    /// The part before the domain of the platform. `null`: customers use the
    /// address of the platform. Not for the platform itself.
    subdomain: Option<String>,
}

/// Set name, colour and address of a brand.
///
/// For one's own; the platform can change every brand. An address stays with the
/// reseller for good, also after a change to another one.
#[utoipa::path(put, path = "/api/v1/brands/{id}", tag = "brands",
    params(("id" = String, Path, description = "ID of a reseller, or `platform`")),
    request_body = BrandChange, security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<BrandSettings>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 422, body = ApiError), (status = 429, body = ApiError),
              (status = 503, body = ApiError)))]
pub async fn put(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Owner(id): Owner,
    Body(body): Body<BrandChange>,
) -> Result<ApiResponse<BrandSettings>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::BRANDING, &who).await?;
    let new = NewLook {
        name: body.name,
        color: body.color,
        subdomain: body.subdomain,
    };
    let data = state.brands.put(&actor, id, new, &client).await?;
    Ok(ApiResponse { data })
}

/// Replace the logo. The body is the file itself.
///
/// PNG, JPEG or WebP, 200 KB and 1024 by 1024 pixels at most. The content type
/// must fit the content. Everything that is not needed to show the image is
/// removed.
#[utoipa::path(put, path = "/api/v1/brands/{id}/logo", tag = "brands",
    params(("id" = String, Path, description = "ID of a reseller, or `platform`")),
    request_body(content(
        (Vec<u8> = "image/png"), (Vec<u8> = "image/jpeg"), (Vec<u8> = "image/webp"))),
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<BrandSettings>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 404, body = ApiError),
              (status = 409, body = ApiError, description = "There is no brand yet"),
              (status = 413, description = "More than 1 MB"),
              (status = 422, body = ApiError), (status = 429, body = ApiError),
              (status = 503, body = ApiError)))]
pub async fn put_logo(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Owner(id): Owner,
    headers: HeaderMap,
    body: std::result::Result<Bytes, BytesRejection>,
) -> Result<ApiResponse<BrandSettings>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::BRANDING, &who).await?;
    let body = body.map_err(|_| ApiError::invalid("logo", "The logo can have 200 KB at most."))?;
    let kind = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok());
    let data = state
        .brands
        .put_logo(&actor, id, &body, kind, &client)
        .await?;
    Ok(ApiResponse { data })
}

/// Remove the logo. The name is shown instead.
#[utoipa::path(delete, path = "/api/v1/brands/{id}/logo", tag = "brands",
    params(("id" = String, Path, description = "ID of a reseller, or `platform`")),
    security(("access_token" = [])),
    responses((status = 204), (status = 401, body = ApiError), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 429, body = ApiError),
              (status = 503, body = ApiError)))]
pub async fn remove_logo(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Owner(id): Owner,
) -> Result<StatusCode> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::BRANDING, &who).await?;
    state.brands.remove_logo(&actor, id, &client).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
pub struct BrandBlockReason {
    /// The reseller sees it. Up to 500 characters.
    reason: String,
}

/// Switch the brand of a reseller off. Only for the platform.
///
/// Its customers see the brand of the level above at once, and its address no
/// longer works. A new name does not switch it on again.
#[utoipa::path(post, path = "/api/v1/brands/{id}/block", tag = "brands",
    params(("id" = Uuid, Path)), request_body = BrandBlockReason,
    security(("access_token" = [])),
    responses((status = 204), (status = 401, body = ApiError), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError),
              (status = 422, body = ApiError)))]
pub async fn block(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
    Body(body): Body<BrandBlockReason>,
) -> Result<StatusCode> {
    // No limit: imitations must be stopped even if there are many.
    state
        .brands
        .block(&actor, id, &body.reason, &client)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Switch the brand of a reseller on again. Only for the platform.
#[utoipa::path(delete, path = "/api/v1/brands/{id}/block", tag = "brands",
    params(("id" = Uuid, Path)), security(("access_token" = [])),
    responses((status = 204), (status = 401, body = ApiError), (status = 403, body = ApiError),
              (status = 404, body = ApiError), (status = 409, body = ApiError)))]
pub async fn unblock(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Id(id): Id,
) -> Result<StatusCode> {
    state.brands.unblock(&actor, id, &client).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SubdomainParams {
    /// The wanted part before the domain of the platform.
    #[serde(default)]
    name: String,
}

/// Whether the caller's own reseller can take an address.
#[utoipa::path(get, path = "/api/v1/subdomains", tag = "brands", params(SubdomainParams),
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Availability>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError), (status = 503, body = ApiError)))]
pub async fn check_subdomain(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    Params(params): Params<SubdomainParams>,
) -> Result<ApiResponse<Availability>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::SUBDOMAIN, &who).await?;
    let data = state.brands.check_subdomain(&actor, &params.name).await?;
    Ok(ApiResponse { data })
}

/// The brand that applies to the caller, the portal where they belong, and their
/// webmail.
#[utoipa::path(get, path = "/api/v1/me/brand", tag = "account", security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<MyBrand>), (status = 401, body = ApiError),
              (status = 403, body = ApiError)))]
pub async fn mine(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
) -> Result<ApiResponse<MyBrand>> {
    let data = state.brands.mine(&actor).await?;
    Ok(ApiResponse { data })
}

/// Whom the caller can ask for help: whoever sells to them.
///
/// `null` for the platform. `contact` is `null` if the seller has not entered
/// anything.
#[utoipa::path(get, path = "/api/v1/me/support", tag = "account",
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Option<Seller>>), (status = 401, body = ApiError),
              (status = 403, body = ApiError)))]
pub async fn support(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
) -> Result<ApiResponse<Option<Seller>>> {
    let data = state.brands.seller(&actor).await?;
    Ok(ApiResponse { data })
}

/// What the caller's own reseller, or the platform, shows to those it sells to.
#[utoipa::path(get, path = "/api/v1/me/support-contact", tag = "brands",
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Contact>), (status = 401, body = ApiError),
              (status = 403, body = ApiError)))]
pub async fn support_contact(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
) -> Result<ApiResponse<Contact>> {
    let data = state.brands.support_contact(&actor).await?;
    Ok(ApiResponse { data })
}

/// Replace it. A field that is empty or missing is not shown any more.
#[utoipa::path(put, path = "/api/v1/me/support-contact", tag = "brands", request_body = Contact,
    security(("access_token" = [])),
    responses((status = 200, body = ApiResponse<Contact>), (status = 401, body = ApiError),
              (status = 403, body = ApiError), (status = 422, body = ApiError),
              (status = 429, body = ApiError), (status = 503, body = ApiError)))]
pub async fn put_support_contact(
    State(state): State<AppState>,
    SignedIn(actor): SignedIn,
    ClientInfo(client): ClientInfo,
    Body(body): Body<Contact>,
) -> Result<ApiResponse<Contact>> {
    let who = actor.user_id.to_string();
    state.limits.check(limits::BRANDING, &who).await?;
    let data = state
        .brands
        .put_support_contact(&actor, body, &client)
        .await?;
    Ok(ApiResponse { data })
}
