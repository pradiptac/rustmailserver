//! What our own services report over HTTP. Each has a module here that makes its route
//! with [`hook`], and `main` hands all of them to `Parts::routes`.
//!
//! The port is never public. Still, nobody is believed without the secret of the hook.

pub mod alerts;
pub mod mail_events;
pub mod mail_log;

use std::sync::Arc;

use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    extract::Request,
    http::{HeaderMap, StatusCode, header},
    routing::post,
};
use resellermail_crypto::{is_hmac_sha256_base64, is_secret};
use secrecy::{ExposeSecret, SecretString};

/// How the sender shows that it knows the secret.
#[derive(Clone)]
pub enum Proof {
    /// `Authorization: Bearer <secret>`.
    Bearer(SecretString),
    /// `X-Signature: <base64 of the HMAC-SHA256 of the body>`, as the mail servers do it.
    Signature(SecretString),
}

impl Proof {
    fn secret(&self) -> &SecretString {
        match self {
            Self::Bearer(secret) | Self::Signature(secret) => secret,
        }
    }

    /// Before the body is read, so that a stranger cannot make us read one.
    fn before(&self, headers: &HeaderMap) -> bool {
        match self {
            Self::Bearer(secret) => text(headers, header::AUTHORIZATION.as_str())
                .and_then(|value| value.strip_prefix("Bearer "))
                .is_some_and(|named| is_secret(secret, named)),
            Self::Signature(_) => text(headers, SIGNATURE).is_some(),
        }
    }

    fn after(&self, headers: &HeaderMap, body: &[u8]) -> bool {
        match self {
            Self::Bearer(_) => true,
            Self::Signature(secret) => text(headers, SIGNATURE)
                .is_some_and(|signature| is_hmac_sha256_base64(secret, body, signature)),
        }
    }
}

const SIGNATURE: &str = "x-signature";

fn text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

/// Takes `POST path`. `handle` gets the body of a request that is proven and has at
/// most `max_body` bytes, and gives the answer: with an error of the 500s the senders
/// repeat their report.
///
/// An empty secret would let everybody in, so then there is no such route.
pub fn hook<H, F>(path: &str, proof: Proof, max_body: usize, handle: H) -> Router
where
    H: Fn(Bytes) -> F + Clone + Send + Sync + 'static,
    F: Future<Output = StatusCode> + Send + 'static,
{
    if proof.secret().expose_secret().is_empty() {
        tracing::error!(path, "no secret, so nothing is taken here");
        return Router::new();
    }
    let name: Arc<str> = path.into();
    let answer = async move |request: Request| {
        let path = &*name;
        let (parts, body) = request.into_parts();
        let refused = || {
            tracing::warn!(path, "a report without the right secret");
            StatusCode::UNAUTHORIZED
        };
        if !proof.before(&parts.headers) {
            return refused();
        }
        let Some(body) = read(path, body, max_body).await else {
            return StatusCode::PAYLOAD_TOO_LARGE;
        };
        if !proof.after(&parts.headers, &body) {
            return refused();
        }
        handle(body).await
    };
    Router::new().route(path, post(answer))
}

/// The limit of axum itself does not hold here: it is far too low for some reports.
async fn read(path: &str, body: Body, max: usize) -> Option<Bytes> {
    to_bytes(body, max)
        .await
        .inspect_err(|error| tracing::warn!(path, %error, "a report is cut off or too large"))
        .ok()
}

#[cfg(test)]
mod tests {
    use axum::http::Request;
    use tower::ServiceExt;

    use super::*;

    const BODY: &str = "what do ya want for nothing?";
    const SIGNED: &str = "W9zBRr9gdU5qBCQmCJV1x1oAPwidJzmDnexYuWTsOEM=";

    async fn send(proof: Proof, headers: &[(&str, &str)], body: &str) -> StatusCode {
        let router = hook("/hooks/test", proof, 28, async |body: Bytes| {
            assert_eq!(body, BODY);
            StatusCode::NO_CONTENT
        });
        let mut request = Request::post("/hooks/test");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.body(Body::from(body.to_owned())).unwrap();
        router.oneshot(request).await.unwrap().status()
    }

    #[tokio::test]
    async fn takes_only_what_is_signed() {
        let proof = || Proof::Signature("Jefe".into());
        let signed = [("X-Signature", SIGNED)];
        assert_eq!(send(proof(), &signed, BODY).await, StatusCode::NO_CONTENT);
        let refused = StatusCode::UNAUTHORIZED;
        assert_eq!(send(proof(), &[], BODY).await, refused);
        assert_eq!(send(proof(), &signed, "something else").await, refused);
        let other = [("X-Signature", "AAAA")];
        assert_eq!(send(proof(), &other, BODY).await, refused);
        let bearer = [("Authorization", "Bearer Jefe")];
        assert_eq!(send(proof(), &bearer, BODY).await, refused);
    }

    #[tokio::test]
    async fn takes_only_who_names_the_secret() {
        let proof = || Proof::Bearer("Jefe".into());
        let named = [("Authorization", "Bearer Jefe")];
        assert_eq!(send(proof(), &named, BODY).await, StatusCode::NO_CONTENT);
        for wrong in ["Jefe", "Bearer", "Bearer ", "Bearer Jef", "Basic Jefe"] {
            let status = send(proof(), &[("Authorization", wrong)], BODY).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{wrong}");
        }
        assert_eq!(send(proof(), &[], BODY).await, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn refuses_more_than_the_limit() {
        let body = format!("{BODY}!");
        let named = [("Authorization", "Bearer Jefe")];
        assert_eq!(
            send(Proof::Bearer("Jefe".into()), &named, &body).await,
            StatusCode::PAYLOAD_TOO_LARGE
        );
        // A stranger does not learn the limit.
        assert_eq!(
            send(Proof::Bearer("Jefe".into()), &[], &body).await,
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn without_a_secret_there_is_no_route() {
        let named = [("Authorization", "Bearer ")];
        assert_eq!(
            send(Proof::Bearer("".into()), &named, BODY).await,
            StatusCode::NOT_FOUND
        );
    }
}
