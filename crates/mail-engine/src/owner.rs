//! What the owner of a mailbox does with it himself, on a page of ours.
//!
//! The mail server alone knows whether a password and a code are right, and only the owner can
//! make an app password there: no key of the platform can. So for one request we act as he does,
//! as a program would that he signs in to. The token for that ends before the request does.
//!
//! The server counts wrong passwords by the address of whoever tries, and shuts that address out
//! after too many. So it always gets the visitor's address, never ours.

use std::{collections::BTreeMap, net::IpAddr, time::Duration};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{RequestBuilder, header, redirect};
use resellermail_crypto::OpaqueToken;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use url::{Url, form_urlencoded};

use crate::{
    MailError,
    client::{SetResponse, check_status, transport},
    stalwart::{AUTHENTICATE, FOR_A_PHONE},
};

/// Set up by `scripts/stalwart_bootstrap.py`. No browser is ever sent to the address.
const CLIENT: &str = "resellermail-owners";
const RETURN_TO: &str = "http://127.0.0.1/resellermail/app-password";
/// Nobody can pass on more than the token has, so an app password begins with the first of its
/// rights, which these include. [`crate::MailEngine::configure_account`] gives it the others.
const SCOPE: &str = "urn:ietf:params:oauth:scope:mail urn:stalwart:oauth:scope:security";
const TIMEOUT: Duration = Duration::from_secs(15);

/// What somebody typed who says that a mailbox is his.
#[derive(Clone, Debug)]
pub struct OwnerSignIn {
    /// Complete.
    pub address: String,
    pub password: SecretString,
    /// From the app with the codes.
    pub code: Option<SecretString>,
    /// Of the visitor.
    pub from: IpAddr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerCheck {
    Right,
    /// The password is right. Also for an account that is locked, where no code is.
    CodeNeeded,
    /// Password, code or address are wrong, or the account is closed, or cannot be opened from
    /// there: the server does not say which.
    Wrong,
}

#[derive(Clone, Debug)]
pub struct NewAppPassword {
    pub description: String,
    /// As in [`crate::AccountSettings`].
    pub networks: Vec<String>,
    pub expires_at: Option<OffsetDateTime>,
    /// For a phone with ActiveSync, see [`crate::AccountSettings::active_sync`].
    pub active_sync: bool,
}

#[derive(Clone, Debug)]
pub struct MadeAppPassword {
    /// As in [`crate::AccountCredential`].
    pub id: String,
    /// The server never shows it again.
    pub password: SecretString,
}

#[async_trait::async_trait]
pub trait Owners: Send + Sync {
    async fn check(&self, who: &OwnerSignIn) -> Result<OwnerCheck, MailError>;
    /// Needs [`crate::AccountSettings::app_password_place`]; [`MailError::Busy`] without. It
    /// opens nothing before the next [`crate::MailEngine::configure_account`]. `account` is the
    /// ID of the account of this address. [`MailError::Unauthorized`]: the password or the code
    /// is not right any more.
    async fn make_app_password(
        &self,
        who: &OwnerSignIn,
        account: &str,
        new: &NewAppPassword,
    ) -> Result<MadeAppPassword, MailError>;
}

/// Has no key.
pub struct StalwartOwners {
    http: reqwest::Client,
    base_url: String,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum Answer {
    Authenticated {
        location: String,
    },
    Failure,
    MfaRequired,
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Token {
    access_token: SecretString,
}

enum SignedIn {
    With {
        code: SecretString,
        verifier: SecretString,
    },
    Not(OwnerCheck),
}

impl StalwartOwners {
    /// `ca_certificate` is an extra trusted CA in PEM format.
    pub fn new(base_url: &str, ca_certificate: Option<&[u8]>) -> Result<Self, MailError> {
        let setup = |e: reqwest::Error| MailError::Protocol(format!("HTTP client setup: {e}"));
        let mut builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(TIMEOUT)
            .redirect(redirect::Policy::none())
            .no_proxy();
        if let Some(pem) = ca_certificate {
            builder =
                builder.tls_certs_merge([reqwest::Certificate::from_pem(pem).map_err(setup)?]);
        }
        Ok(Self {
            http: builder.build().map_err(setup)?,
            base_url: base_url.trim_end_matches('/').to_owned(),
        })
    }

    fn post(&self, path: &str, from: IpAddr) -> RequestBuilder {
        // IPv4 in IPv6 would be another address for the server.
        self.http
            .post(format!("{}{path}", self.base_url))
            .header("x-forwarded-for", from.to_canonical().to_string())
    }

    fn form(&self, path: &str, from: IpAddr, fields: &[(&str, &str)]) -> RequestBuilder {
        let body = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields)
            .finish();
        self.post(path, from)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(body)
    }

    /// Neither bodies nor answers are logged: both have secrets.
    async fn answer<T: DeserializeOwned>(request: RequestBuilder) -> Result<T, MailError> {
        let response = request.send().await.map_err(transport)?;
        check_status(response.status())?;
        response.json().await.map_err(transport)
    }

    async fn sign_in(&self, who: &OwnerSignIn) -> Result<SignedIn, MailError> {
        let made = OpaqueToken::generate()
            .map_err(|_| MailError::Unavailable("no random numbers".into()))?;
        let query = form_urlencoded::Serializer::new(String::new())
            .extend_pairs([
                ("response_type", "code"),
                ("state", "-"),
                ("client_id", CLIENT),
                ("redirect_uri", RETURN_TO),
                ("code_challenge", &URL_SAFE_NO_PAD.encode(made.hash)),
                ("code_challenge_method", "S256"),
                ("scope", SCOPE),
            ])
            .finish();
        let mut body = json!({
            "type": "authCode",
            "accountName": who.address,
            "accountSecret": who.password.expose_secret(),
            "consent": true,
            "query": query,
        });
        if let Some(code) = &who.code {
            body["mfaToken"] = code.expose_secret().into();
        }
        let request = self.post("/api/auth", who.from).json(&body);
        let location = match Self::answer(request).await? {
            Answer::Authenticated { location } => location,
            Answer::Failure => return Ok(SignedIn::Not(OwnerCheck::Wrong)),
            Answer::MfaRequired => return Ok(SignedIn::Not(OwnerCheck::CodeNeeded)),
            // For example without the client of the set-up.
            Answer::Other => {
                return Err(MailError::Protocol(
                    "the mail server does not let the page for owners sign anybody in".into(),
                ));
            }
        };
        let code = Url::parse(&location).ok().and_then(|location| {
            let mut pairs = location.query_pairs();
            pairs.find_map(|(name, value)| (name == "code").then(|| value.into_owned()))
        });
        Ok(SignedIn::With {
            code: code
                .ok_or_else(|| MailError::Protocol("a sign-in without a code".into()))?
                .into(),
            verifier: made.token,
        })
    }

    async fn make(
        &self,
        token: &Token,
        who: &OwnerSignIn,
        account: &str,
        new: &NewAppPassword,
    ) -> Result<MadeAppPassword, MailError> {
        // Opens nothing yet.
        let mut rights = BTreeMap::from([(AUTHENTICATE, true)]);
        if new.active_sync {
            rights.insert(FOR_A_PHONE, true);
        }
        let mut value = json!({
            "description": new.description,
            "permissions": {"@type": "Replace", "permissions": rights},
            "allowedIps": new.networks.iter().map(|one| (one, true)).collect::<BTreeMap<_, _>>(),
        });
        if let Some(end) = new.expires_at {
            let end = end.replace_nanosecond(0).unwrap_or(end).format(&Rfc3339);
            value["expiresAt"] = end
                .map_err(|_| MailError::Protocol("a time that cannot be written".into()))?
                .into();
        }
        let request = self
            .post("/jmap/", who.from)
            .bearer_auth(token.access_token.expose_secret())
            .json(&json!({
                "using": ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"],
                "methodCalls": [["x:AppPassword/set",
                    {"accountId": account, "create": {"new": value}}, "0"]],
            }));
        #[derive(Deserialize)]
        struct Envelope {
            #[serde(rename = "methodResponses")]
            responses: Vec<(String, Value, String)>,
        }
        #[derive(Deserialize)]
        struct Made {
            id: String,
            secret: SecretString,
        }
        let answer: Envelope = Self::answer(request).await?;
        let unknown = || MailError::Protocol("no app password and no reason".into());
        let (name, value, _) = answer.responses.into_iter().next().ok_or_else(unknown)?;
        if name != "x:AppPassword/set" {
            return Err(unknown());
        }
        let mut response: SetResponse = serde_json::from_value(value).map_err(|_| unknown())?;
        if let Some(refused) = response.not_created.remove("new") {
            return Err(match refused.kind.as_str() {
                "overQuota" => MailError::Busy,
                _ => refused.into(),
            });
        }
        let made = response.created.remove("new").ok_or_else(unknown)?;
        let made: Made = serde_json::from_value(made).map_err(|_| unknown())?;
        Ok(MadeAppPassword {
            id: made.id,
            password: made.secret,
        })
    }

    async fn revoke(&self, token: &Token, from: IpAddr) -> Result<(), MailError> {
        let token = token.access_token.expose_secret();
        let fields = [("token", token), ("client_id", CLIENT)];
        let response = self.form("/auth/revoke", from, &fields).send().await;
        check_status(response.map_err(transport)?.status())
    }
}

#[async_trait::async_trait]
impl Owners for StalwartOwners {
    async fn check(&self, who: &OwnerSignIn) -> Result<OwnerCheck, MailError> {
        Ok(match self.sign_in(who).await? {
            // Nobody redeems it, and it ends by itself.
            SignedIn::With { .. } => OwnerCheck::Right,
            SignedIn::Not(check) => check,
        })
    }

    async fn make_app_password(
        &self,
        who: &OwnerSignIn,
        account: &str,
        new: &NewAppPassword,
    ) -> Result<MadeAppPassword, MailError> {
        let SignedIn::With { code, verifier } = self.sign_in(who).await? else {
            return Err(MailError::Unauthorized);
        };
        let request = self.form(
            "/auth/token",
            who.from,
            &[
                ("grant_type", "authorization_code"),
                ("code", code.expose_secret()),
                ("client_id", CLIENT),
                ("redirect_uri", RETURN_TO),
                ("code_verifier", verifier.expose_secret()),
            ],
        );
        let token: Token = Self::answer(request).await?;
        let made = self.make(&token, who, account, new).await;
        // Also after an error: it opens the mailbox for an hour.
        let mut revoked = self.revoke(&token, who.from).await;
        if revoked.is_err() {
            revoked = self.revoke(&token, who.from).await;
        }
        if let Err(error) = revoked {
            tracing::error!(%error, "a token of the page for owners could not be ended");
        }
        made
    }
}
