use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use resellermail_core::{SessionId, UserId};
use resellermail_crypto::sha256;
use serde::{Deserialize, Serialize};

use crate::{ACCESS_TOKEN_SECONDS, AuthError};

const ISSUER: &str = "resellermail";
const AUDIENCE: &str = "resellermail-api";

/// Carries no roles: those are read from the database on every request.
#[derive(Serialize, Deserialize)]
struct Claims {
    iss: String,
    aud: String,
    sub: UserId,
    sid: SessionId,
    iat: u64,
    exp: u64,
}

pub(crate) struct Jwt {
    header: Header,
    signing: EncodingKey,
    verifying: Vec<(String, DecodingKey)>,
    validation: Validation,
}

fn key_id(public_key: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(&sha256(public_key)[..8])
}

impl Jwt {
    pub fn new(pkcs8: &[u8], previous_public_keys: &str) -> Result<Self, AuthError> {
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8)
            .map_err(|_| AuthError::Settings("auth.signing_key is not an Ed25519 key"))?;
        let mut keys = vec![pair.public_key().as_ref().to_vec()];
        for key in previous_public_keys.split(',').map(str::trim) {
            if key.is_empty() {
                continue;
            }
            let key = STANDARD.decode(key).ok().filter(|key| key.len() == 32);
            keys.push(key.ok_or(AuthError::Settings(
                "auth.previous_public_keys must be 32-byte keys in base64",
            ))?);
        }
        let mut header = Header::new(Algorithm::EdDSA);
        header.kid = keys.first().map(|key| key_id(key));
        let mut validation = Validation::new(Algorithm::EdDSA);
        validation.set_issuer(&[ISSUER]);
        validation.set_audience(&[AUDIENCE]);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        validation.leeway = 5;
        Ok(Self {
            header,
            signing: EncodingKey::from_ed_der(pkcs8),
            verifying: keys
                .iter()
                .map(|key| (key_id(key), DecodingKey::from_ed_der(key)))
                .collect(),
            validation,
        })
    }

    pub fn issue(&self, user: UserId, session: SessionId) -> Result<String, AuthError> {
        self.issue_at(user, session, jsonwebtoken::get_current_timestamp())
    }

    fn issue_at(&self, user: UserId, session: SessionId, now: u64) -> Result<String, AuthError> {
        let claims = Claims {
            iss: ISSUER.into(),
            aud: AUDIENCE.into(),
            sub: user,
            sid: session,
            iat: now,
            exp: now + ACCESS_TOKEN_SECONDS,
        };
        jsonwebtoken::encode(&self.header, &claims, &self.signing)
            .map_err(|_| AuthError::Internal("cannot sign a token"))
    }

    pub fn verify(&self, token: &str) -> Option<(UserId, SessionId)> {
        let kid = jsonwebtoken::decode_header(token).ok()?.kid?;
        let (_, key) = self.verifying.iter().find(|(id, _)| *id == kid)?;
        let claims = jsonwebtoken::decode::<Claims>(token, key, &self.validation)
            .ok()?
            .claims;
        Some((claims.sub, claims.sid))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> (Vec<u8>, String) {
        let document =
            Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new()).unwrap();
        let pair = Ed25519KeyPair::from_pkcs8(document.as_ref()).unwrap();
        (
            document.as_ref().to_vec(),
            STANDARD.encode(pair.public_key().as_ref()),
        )
    }

    #[test]
    fn accepts_its_own_tokens_and_those_of_the_previous_key() {
        let ((old, old_public), (new, _)) = (key(), key());
        let (user, session) = (UserId::new(), SessionId::new());
        let token = Jwt::new(&old, "").unwrap().issue(user, session).unwrap();
        let rotated = Jwt::new(&new, &old_public).unwrap();
        assert_eq!(rotated.verify(&token), Some((user, session)));
        let own = rotated.issue(user, session).unwrap();
        assert_eq!(rotated.verify(&own), Some((user, session)));
        assert_eq!(Jwt::new(&new, "").unwrap().verify(&token), None);
    }

    #[test]
    fn refuses_expired_and_altered_tokens() {
        let jwt = Jwt::new(&key().0, "").unwrap();
        let (user, session) = (UserId::new(), SessionId::new());
        let now = jsonwebtoken::get_current_timestamp();
        let old = jwt.issue_at(user, session, now - ACCESS_TOKEN_SECONDS - 10);
        assert_eq!(jwt.verify(&old.unwrap()), None);

        let token = jwt.issue(user, session).unwrap();
        let parts: Vec<_> = token.split('.').collect();
        // Another user in the claims, signature unchanged.
        let other = jwt.issue(UserId::new(), session).unwrap();
        let mixed = format!(
            "{}.{}.{}",
            parts[0],
            other.split('.').nth(1).unwrap(),
            parts[2]
        );
        assert_eq!(jwt.verify(&mixed), None);
        // Unsigned token that names a valid key.
        let header = format!(r#"{{"alg":"none","kid":"{}"}}"#, jwt.verifying[0].0);
        let none = format!("{}.{}.", URL_SAFE_NO_PAD.encode(header), parts[1]);
        assert_eq!(jwt.verify(&none), None);
        assert_eq!(jwt.verify("not a token"), None);
    }

    #[test]
    fn refuses_a_token_signed_with_the_public_key_as_hmac_secret() {
        let (pkcs8, public) = key();
        let jwt = Jwt::new(&pkcs8, "").unwrap();
        let mut header = Header::new(Algorithm::HS256);
        header.kid = Some(jwt.verifying[0].0.clone());
        let now = jsonwebtoken::get_current_timestamp();
        let claims = Claims {
            iss: ISSUER.into(),
            aud: AUDIENCE.into(),
            sub: UserId::new(),
            sid: SessionId::new(),
            iat: now,
            exp: now + 60,
        };
        let secret = STANDARD.decode(public).unwrap();
        let token = EncodingKey::from_secret(&secret)
            .and_then(|key| jsonwebtoken::encode(&header, &claims, &key));
        assert_eq!(jwt.verify(&token.unwrap()), None);
    }
}
