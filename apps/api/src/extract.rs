use std::net::{IpAddr, SocketAddr};

use axum::{
    Json,
    body::Bytes,
    extract::{ConnectInfo, FromRequest, FromRequestParts, Path, Query, Request},
    http::{HeaderMap, header, request::Parts},
};
use ipnet::IpNet;
use resellermail_api_common::{ApiError, ErrorCode, request_id::REQUEST_ID_HEADER};
use resellermail_auth::{API_KEY_PREFIX, NEEDS_SESSION};
use resellermail_core::{Client, PageRequest};
use resellermail_rbac::{Identity, Stage};
use serde::{Deserialize, de::DeserializeOwned};

use crate::{
    app::AppState,
    error::{Failure, not_found},
    limits, support,
};

/// Address, browser and request ID of the caller.
pub struct ClientInfo(pub Client);

impl FromRequestParts<AppState> for ClientInfo {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Failure> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .ok_or_else(|| ApiError::internal("no peer address"))?
            .0
            .ip();
        let text = |name| {
            parts
                .headers
                .get(name)
                .and_then(|value: &axum::http::HeaderValue| value.to_str().ok())
        };
        Ok(Self(Client {
            ip: client_ip(peer, &parts.headers, &state.trusted_proxies),
            user_agent: text(header::USER_AGENT).unwrap_or_default().to_owned(),
            request_id: text(REQUEST_ID_HEADER).map(|id| id.chars().take(100).collect()),
        }))
    }
}

/// Walks `X-Forwarded-For` from the right, as long as each hop is one of our
/// proxies. Everything further left was written by the client.
fn client_ip(peer: IpAddr, headers: &HeaderMap, trusted: &[IpNet]) -> IpAddr {
    let trusts = |ip: &IpAddr| trusted.iter().any(|net| net.contains(ip));
    let mut current = peer.to_canonical();
    // By bytes: one that is no text must not hide what our proxy added to the same line.
    let hops: Vec<&[u8]> = headers
        .get_all("x-forwarded-for")
        .iter()
        .flat_map(|value| value.as_bytes().split(|byte| *byte == b','))
        .collect();
    for hop in hops.iter().rev() {
        if !trusts(&current) {
            break;
        }
        let address = std::str::from_utf8(hop).map(|hop| hop.trim().parse::<IpAddr>());
        let Ok(Ok(address)) = address else { break };
        current = address.to_canonical();
    }
    current
}

/// For a field of a change: absent leaves it as it is, `null` empties it. Needs
/// `#[serde(default)]` as well.
pub fn present<'de, D, T>(from: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(from).map(Some)
}

/// A valid session in any stage. Only for finishing a sign-in.
pub struct AnySession(pub Identity);

/// As [`AnySession`], also from a network that the company does not allow. Only for signing
/// out: a session left open on a strange computer must end.
pub struct AnyPlace(pub Identity);

/// A user who is completely signed in. Refuses API keys: a route that also
/// accepts them says so with [`Caller`].
pub struct SignedIn(pub Identity);

/// A user who is completely signed in, or an API key that acts for one. The
/// handler must check a permission. Never for the caller's own account,
/// passwords, users, API keys or money. Two exceptions need `plans:assign`: who administers a new
/// tenant first, and which plan another portal has sold.
pub struct Caller(pub Identity);

/// Whoever the request is from, by access token or API key.
async fn identify(parts: &mut Parts, state: &AppState) -> Result<Identity, Failure> {
    identify_from(parts, state, false).await
}

async fn identify_from(
    parts: &mut Parts,
    state: &AppState,
    any_place: bool,
) -> Result<Identity, Failure> {
    let ClientInfo(client) = ClientInfo::from_request_parts(parts, state).await?;
    let token = parts
        .headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or_else(unauthenticated)?;
    if !token.starts_with(API_KEY_PREFIX) {
        let identity = state
            .auth
            .authenticate(token, (!any_place).then_some(client.ip))
            .await?;
        return support::admit(identity.ok_or_else(unauthenticated)?, parts, state).await;
    }
    let limits = &state.limits;
    limits.check_reached(limits::UNKNOWN_KEY, client.ip).await?;
    let found = state.auth.authenticate_key(token, client.ip).await?;
    // Only unknown keys count against the address. One that has expired is no
    // guess, and must not stop the others that are used from the same server.
    let identity = if let Some((id, identity)) = found {
        limits.check(limits::API_KEY, &id.to_string()).await?;
        identity
    } else {
        limits.check_ip(limits::UNKNOWN_KEY, client.ip).await?;
        None
    };
    // The same answer for every reason, so that a stolen key tells nothing.
    let identity = identity.ok_or_else(|| {
        ApiError::new(
            ErrorCode::Unauthenticated,
            "This API key cannot be used. It may be wrong, expired or revoked, or limited to \
             other networks.",
        )
    })?;
    support::admit(identity, parts, state).await
}

fn with_session(identity: Identity) -> Result<Identity, Failure> {
    if identity.session().is_none() {
        return Err(ApiError::new(ErrorCode::Forbidden, NEEDS_SESSION).into());
    }
    Ok(identity)
}

fn complete(identity: Identity) -> Result<Identity, Failure> {
    if identity.stage == Stage::Active {
        Ok(identity)
    } else {
        Err(ApiError::new(ErrorCode::MfaRequired, "Finish signing in first.").into())
    }
}

fn unauthenticated() -> Failure {
    ApiError::new(ErrorCode::Unauthenticated, "Sign in first.").into()
}

impl FromRequestParts<AppState> for AnySession {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Failure> {
        with_session(identify(parts, state).await?).map(Self)
    }
}

impl FromRequestParts<AppState> for AnyPlace {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Failure> {
        with_session(identify_from(parts, state, true).await?).map(Self)
    }
}

impl FromRequestParts<AppState> for SignedIn {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Failure> {
        let AnySession(identity) = AnySession::from_request_parts(parts, state).await?;
        complete(identity).map(Self)
    }
}

impl FromRequestParts<AppState> for Caller {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Failure> {
        complete(identify(parts, state).await?).map(Self)
    }
}

/// JSON body whose errors use the envelope. Requires the JSON content type,
/// which a form on another site cannot send.
pub struct Body<T>(pub T);

impl<T: DeserializeOwned> FromRequest<AppState> for Body<T> {
    type Rejection = Failure;

    async fn from_request(request: Request, state: &AppState) -> Result<Self, Failure> {
        // The parser's message may quote the input, so it is not passed on.
        match Json::<T>::from_request(request, state).await {
            Ok(Json(value)) => Ok(Self(value)),
            Err(_) => Err(ApiError::new(
                ErrorCode::ValidationFailed,
                "The request body is not valid JSON for this endpoint.",
            )
            .into()),
        }
    }
}

/// As [`Body`], for a route that has long worked without one.
pub struct MaybeBody<T>(pub Option<T>);

impl<T: DeserializeOwned> FromRequest<AppState> for MaybeBody<T> {
    type Rejection = Failure;

    async fn from_request(request: Request, state: &AppState) -> Result<Self, Failure> {
        let (parts, body) = request.into_parts();
        let whole = Request::from_parts(parts.clone(), body);
        let Ok(bytes) = Bytes::from_request(whole, state).await else {
            return Err(ApiError::new(
                ErrorCode::ValidationFailed,
                "The request body cannot be read.",
            )
            .into());
        };
        if bytes.is_empty() {
            return Ok(Self(None));
        }
        // `null` says nothing either.
        let request = Request::from_parts(parts, bytes.into());
        let Body(value) = Body::<Option<T>>::from_request(request, state).await?;
        Ok(Self(value))
    }
}

/// UUID in the path. Text that is no UUID names nothing: `404`.
pub struct Id(pub uuid::Uuid);

impl FromRequestParts<AppState> for Id {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Failure> {
        match Path::from_request_parts(parts, state).await {
            Ok(Path(id)) => Ok(Self(id)),
            Err(_) => Err(not_found().into()),
        }
    }
}

/// Two UUIDs in the path, such as an import and one of its mailboxes.
pub struct TwoIds(pub uuid::Uuid, pub uuid::Uuid);

impl FromRequestParts<AppState> for TwoIds {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Failure> {
        match Path::from_request_parts(parts, state).await {
            Ok(Path((one, other))) => Ok(Self(one, other)),
            Err(_) => Err(not_found().into()),
        }
    }
}

/// A UUID and the mail server's ID of a message in the path.
pub struct QueuedId(pub uuid::Uuid, pub String);

impl FromRequestParts<AppState> for QueuedId {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Failure> {
        match Path::from_request_parts(parts, state).await {
            Ok(Path((id, message))) => Ok(Self(id, message)),
            Err(_) => Err(not_found().into()),
        }
    }
}

/// The `Idempotency-Key` header, if there is one.
pub struct IdempotencyKey(pub Option<String>);

impl FromRequestParts<AppState> for IdempotencyKey {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, _: &AppState) -> Result<Self, Failure> {
        let Some(value) = parts.headers.get("idempotency-key") else {
            return Ok(Self(None));
        };
        let key = value.to_str().map_err(|_| {
            ApiError::invalid("Idempotency-Key", "Use only letters, digits and signs.")
        })?;
        Ok(Self(Some(key.to_owned())))
    }
}

/// The `Idempotency-Key` header where money moves: an answer that got lost must
/// not lead to a second payment.
pub struct RequiredKey(pub String);

impl FromRequestParts<AppState> for RequiredKey {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Failure> {
        let IdempotencyKey(key) = IdempotencyKey::from_request_parts(parts, state).await?;
        key.map(Self).ok_or_else(|| {
            ApiError::invalid(
                "Idempotency-Key",
                "Send this header with a new random value for each request.",
            )
            .into()
        })
    }
}

pub struct Params<T>(pub T);

impl<T: DeserializeOwned> FromRequestParts<AppState> for Params<T> {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Failure> {
        // PostgreSQL cannot store a NUL character and answers with an error.
        let nul = parts.uri.query().is_some_and(|text| text.contains("%00"));
        match Query::from_request_parts(parts, state).await {
            Ok(Query(value)) if !nul => Ok(Self(value)),
            _ => Err(ApiError::new(
                ErrorCode::ValidationFailed,
                "A query parameter is not valid.",
            )
            .into()),
        }
    }
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PageParams {
    /// 1 to 200, 50 by default.
    pub limit: Option<i64>,
    /// `next_cursor` of the previous page.
    pub cursor: Option<uuid::Uuid>,
}

impl PageParams {
    pub fn request(&self) -> Result<PageRequest, Failure> {
        page_request(self.limit, self.cursor)
    }
}

pub fn page_request(
    limit: Option<i64>,
    cursor: Option<uuid::Uuid>,
) -> Result<PageRequest, Failure> {
    let limit = limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(ApiError::invalid("limit", "Must be between 1 and 200.").into());
    }
    Ok(PageRequest {
        limit,
        before: cursor,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(peer: &str, forwarded: &[&str]) -> String {
        let mut headers = HeaderMap::new();
        for value in forwarded {
            headers.append("x-forwarded-for", value.parse().unwrap());
        }
        let trusted = ["10.0.0.0/8".parse().unwrap()];
        client_ip(peer.parse().unwrap(), &headers, &trusted).to_string()
    }

    #[test]
    fn believes_only_our_own_proxies() {
        assert_eq!(ip("203.0.113.9", &["1.1.1.1"]), "203.0.113.9");
        assert_eq!(ip("10.0.0.1", &["198.51.100.7"]), "198.51.100.7");
        // The client invented the first hop; our proxy added the second.
        assert_eq!(ip("10.0.0.1", &["1.1.1.1, 198.51.100.7"]), "198.51.100.7");
        assert_eq!(
            ip("10.0.0.1", &["1.1.1.1", "198.51.100.7, 10.0.0.2"]),
            "198.51.100.7"
        );
        assert_eq!(ip("10.0.0.1", &["nonsense"]), "10.0.0.1");
        assert_eq!(ip("::ffff:10.0.0.1", &["198.51.100.7"]), "198.51.100.7");
    }

    /// Bytes that are no text could hide the address that our proxy added.
    #[test]
    fn strange_bytes_of_the_client_hide_nothing() {
        let mut headers = HeaderMap::new();
        headers.append(
            "x-forwarded-for",
            axum::http::HeaderValue::from_bytes(b"\xff, 198.51.100.7").unwrap(),
        );
        let trusted = ["10.0.0.0/8".parse().unwrap()];
        assert_eq!(
            client_ip("10.0.0.1".parse().unwrap(), &headers, &trusted).to_string(),
            "198.51.100.7"
        );
    }

    proptest::proptest! {
        #[test]
        fn nothing_that_a_client_writes_changes_its_address(
            written in proptest::collection::vec(proptest::collection::vec(0x20_u8..=0xff, 0..40), 0..4),
            client in proptest::prelude::any::<std::net::IpAddr>(), same_line in proptest::bool::ANY,
        ) {
            let trusted: Vec<IpNet> = vec!["10.0.0.0/8".parse().unwrap()];
            let client = client.to_canonical();
            proptest::prop_assume!(!trusted[0].contains(&client));
            let mut lines: Vec<Vec<u8>> = written.into_iter().map(|mut line| { line.retain(|b| *b != 0x7f); line }).collect();
            // Straight to us, without our proxy.
            let headers = |lines: &[Vec<u8>]| lines.iter()
                .map(|line| ("x-forwarded-for".parse().unwrap(), axum::http::HeaderValue::from_bytes(line).unwrap()))
                .collect::<HeaderMap>();
            assert_eq!(client_ip(client, &headers(&lines), &trusted), client);
            // Our proxy adds the address at the end, on a line of its own or not.
            match lines.last_mut().filter(|_| same_line) {
                Some(line) => line.extend(format!(", {client}").bytes()),
                None => lines.push(client.to_string().into_bytes()),
            }
            let peer = "10.0.0.1".parse().unwrap();
            assert_eq!(client_ip(peer, &headers(&lines), &trusted), client);
        }
    }
}
