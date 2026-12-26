//! Tokens for Microsoft 365. The operator of the platform has one app at Microsoft, an
//! administrator of each customer accepts it, and then the app signs in as itself. Nobody
//! enters a password. Tokens stay in memory.
//!
//! <https://learn.microsoft.com/exchange/client-developer/legacy-protocols/how-to-authenticate-an-imap-pop-smtp-application-by-using-oauth>

use std::{
    collections::HashMap,
    fmt::Write as _,
    sync::{Mutex, PoisonError},
    time::Duration,
};

use reqwest::{Client, StatusCode, redirect};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use tokio::time::Instant;
use url::Url;
use uuid::Uuid;

use crate::SourceError;

pub const LOGIN_URL: &str = "https://login.microsoftonline.com";
/// For IMAP and POP3. Consent wants another name for the same thing.
const TOKEN_SCOPE: &str = "https://outlook.office365.com/.default";
const CONSENT_SCOPE: &str = "https://ps.outlook.com/.default";
/// An import of a large mailbox asks again before the token ends.
const EARLY: Duration = Duration::from_secs(300);
const MOST_BYTES: usize = 64 * 1024;

#[derive(Debug, thiserror::Error)]
#[error("the address of Microsoft's sign-in is not valid")]
pub struct LoginUrlError;

/// Where an administrator of the customer accepts the app. Microsoft sends the browser back
/// with `state`.
pub fn consent_url(
    login_url: &str,
    client_id: &str,
    redirect_uri: &str,
    state: &str,
) -> Result<String, LoginUrlError> {
    let mut url = Url::parse(login_url).map_err(|_| LoginUrlError)?;
    url.set_path("/organizations/v2.0/adminconsent");
    url.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("scope", CONSENT_SCOPE)
        .append_pair("state", state);
    Ok(url.into())
}

/// What the administrator runs in Exchange Online PowerShell, so that the app can read these
/// mailboxes and no others.
pub fn commands(client_id: &str, tenant: Uuid, mailboxes: &[String]) -> String {
    // In single quotes PowerShell replaces nothing, and a quote is doubled. It takes
    // typographic ones for quotes as well.
    let quoted = |text: &str| {
        let mut out = String::from("'");
        for letter in text.chars().filter(|letter| !letter.is_control()) {
            if matches!(letter, '\'' | '\u{2018}'..='\u{201b}') {
                out.push(letter);
            }
            out.push(letter);
        }
        out + "'"
    };
    let mut lines = format!(
        "Install-Module -Name ExchangeOnlineManagement\n\
         Connect-ExchangeOnline -Organization {tenant}\n\
         # Object ID: entra.microsoft.com, Enterprise applications, the app, Overview\n\
         $objectId = Read-Host 'Object ID of the app'\n\
         New-ServicePrincipal -AppId {client_id} -ObjectId $objectId\n",
        client_id = quoted(client_id),
    );
    for mailbox in mailboxes {
        let _ = writeln!(
            lines,
            "Add-MailboxPermission -Identity {} -User $objectId -AccessRights FullAccess",
            quoted(mailbox)
        );
    }
    lines
}

#[derive(Deserialize)]
struct Granted {
    access_token: SecretString,
    expires_in: u64,
}

#[derive(Deserialize)]
struct Refused {
    #[serde(default)]
    error: String,
    #[serde(default)]
    error_codes: Vec<u32>,
}

struct Token {
    token: SecretString,
    until: Instant,
}

/// Signs in as the app, once an hour for each company.
pub struct Tokens {
    http: Client,
    login_url: Url,
    client_id: String,
    secret: SecretString,
    known: Mutex<HashMap<Uuid, Token>>,
}

impl Tokens {
    pub fn new(
        login_url: &str,
        client_id: String,
        secret: SecretString,
    ) -> Result<Self, LoginUrlError> {
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(20))
            .user_agent("mail-import/1")
            // A redirect would take the secret along.
            .redirect(redirect::Policy::none())
            .build()
            .map_err(|_| LoginUrlError)?;
        Ok(Self {
            http,
            login_url: Url::parse(login_url).map_err(|_| LoginUrlError)?,
            client_id,
            secret,
            known: Mutex::default(),
        })
    }

    /// The token for the mailboxes of a company.
    pub async fn get(&self, tenant: Uuid) -> Result<SecretString, SourceError> {
        if let Some(token) = self.lock().get(&tenant)
            && token.until > Instant::now()
        {
            return Ok(token.token.clone());
        }
        let granted = self.ask(tenant).await?;
        let lasts = Duration::from_secs(granted.expires_in.min(86_400)).saturating_sub(EARLY);
        let token = granted.access_token;
        self.lock().insert(
            tenant,
            Token {
                token: token.clone(),
                until: Instant::now() + lasts,
            },
        );
        Ok(token)
    }

    /// After a refusal: the rights are inside the token, so an old one does not know new ones.
    pub fn forget(&self, tenant: Uuid) {
        self.lock().remove(&tenant);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, Token>> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn ask(&self, tenant: Uuid) -> Result<Granted, SourceError> {
        let mut url = self.login_url.clone();
        url.set_path(&format!("/{tenant}/oauth2/v2.0/token"));
        let body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("client_id", &self.client_id)
            .append_pair("scope", TOKEN_SCOPE)
            .append_pair("client_secret", self.secret.expose_secret())
            .append_pair("grant_type", "client_credentials")
            .finish();
        let lost = |error: reqwest::Error| {
            if error.is_timeout() {
                SourceError::Timeout
            } else {
                SourceError::Unreachable
            }
        };
        let mut answer = self
            .http
            .post(url)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .map_err(lost)?;
        let status = answer.status();
        let mut text = Vec::new();
        while let Some(piece) = answer.chunk().await.map_err(lost)? {
            text.extend_from_slice(&piece);
            if text.len() > MOST_BYTES {
                return Err(SourceError::Protocol);
            }
        }
        if status.is_success() {
            return serde_json::from_slice(&text).map_err(|_| SourceError::Protocol);
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(SourceError::Throttled);
        }
        if status.is_server_error() {
            return Err(SourceError::Unreachable);
        }
        let refused: Refused = serde_json::from_slice(&text).map_err(|_| SourceError::Protocol)?;
        // Numbers help the operator, words of a foreign server do not go into logs.
        tracing::warn!(%tenant, codes = ?refused.error_codes, "Microsoft gave no token");
        Err(why(&refused))
    }
}

/// <https://learn.microsoft.com/entra/identity-platform/reference-error-codes>
fn why(refused: &Refused) -> SourceError {
    let has = |codes: &[u32]| refused.error_codes.iter().any(|code| codes.contains(code));
    // The app is not in this company, has no consent there, or there is no such company.
    if has(&[700_016, 65_001, 90_002, 500_011]) {
        return SourceError::MicrosoftConsent;
    }
    if refused.error == "temporarily_unavailable" {
        return SourceError::Throttled;
    }
    // Among others: the secret is wrong or too old.
    SourceError::MicrosoftApp
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;

    /// Answers every request the same way and counts them.
    async fn microsoft(status: &str, body: &str) -> (Tokens, Arc<AtomicUsize>, Arc<Mutex<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (count, seen) = (Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::default()));
        let answer = format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let (counted, request) = (Arc::clone(&count), Arc::clone(&seen));
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut text = String::new();
                while !text.contains("client_credentials") {
                    let mut piece = [0; 4096];
                    let read = stream.read(&mut piece).await.unwrap();
                    assert!(read > 0);
                    text.push_str(std::str::from_utf8(&piece[..read]).unwrap());
                }
                counted.fetch_add(1, Ordering::SeqCst);
                *request.lock().unwrap() = text;
                stream.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        let tokens = Tokens::new(&url, "the app".into(), "s&cret".into()).unwrap();
        (tokens, count, seen)
    }

    #[tokio::test]
    async fn a_token_is_asked_for_once() {
        let body = r#"{"token_type":"Bearer","expires_in":3599,"access_token":"abc"}"#;
        let (tokens, count, seen) = microsoft("200 OK", body).await;
        let tenant = Uuid::from_u128(5);
        for _ in 0..3 {
            assert_eq!(tokens.get(tenant).await.unwrap().expose_secret(), "abc");
        }
        assert_eq!(count.load(Ordering::SeqCst), 1);
        let request = seen.lock().unwrap().clone();
        assert!(request.starts_with(&format!("POST /{tenant}/oauth2/v2.0/token ")));
        assert!(request.contains("client_secret=s%26cret&"), "{request}");
        assert!(request.contains("scope=https%3A%2F%2Foutlook.office365.com%2F.default&"));
        tokens.forget(tenant);
        tokens.get(tenant).await.unwrap();
        tokens.get(Uuid::from_u128(6)).await.unwrap();
        assert_eq!(count.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn a_short_token_is_not_kept() {
        let body = r#"{"expires_in":200,"access_token":"abc"}"#;
        let (tokens, count, _) = microsoft("200 OK", body).await;
        for _ in 0..2 {
            tokens.get(Uuid::nil()).await.unwrap();
        }
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn refusals_become_our_own_reasons() {
        for (status, body, wanted) in [
            (
                "400 Bad Request",
                r#"{"error":"unauthorized_client","error_codes":[700016]}"#,
                SourceError::MicrosoftConsent,
            ),
            (
                "400 Bad Request",
                r#"{"error":"invalid_request","error_codes":[90002]}"#,
                SourceError::MicrosoftConsent,
            ),
            (
                "401 Unauthorized",
                r#"{"error":"invalid_client","error_codes":[7000215]}"#,
                SourceError::MicrosoftApp,
            ),
            (
                "400 Bad Request",
                r#"{"error":"temporarily_unavailable"}"#,
                SourceError::Throttled,
            ),
            ("429 Too Many Requests", "", SourceError::Throttled),
            ("503 Service Unavailable", "", SourceError::Unreachable),
            ("302 Found", "", SourceError::Protocol),
            ("200 OK", "<html>", SourceError::Protocol),
        ] {
            let (tokens, _, _) = microsoft(status, body).await;
            assert_eq!(
                tokens.get(Uuid::nil()).await.unwrap_err(),
                wanted,
                "{status} {body}"
            );
        }
        let long = "x".repeat(MOST_BYTES + 1);
        let (tokens, _, _) = microsoft("200 OK", &long).await;
        assert_eq!(
            tokens.get(Uuid::nil()).await.unwrap_err(),
            SourceError::Protocol
        );
    }

    #[test]
    fn where_the_administrator_goes() {
        let url = consent_url(LOGIN_URL, "app", "https://a.example/x?y", "s+1").unwrap();
        assert_eq!(
            url,
            "https://login.microsoftonline.com/organizations/v2.0/adminconsent?client_id=app\
             &redirect_uri=https%3A%2F%2Fa.example%2Fx%3Fy\
             &scope=https%3A%2F%2Fps.outlook.com%2F.default&state=s%2B1"
        );
    }

    #[test]
    fn no_address_becomes_a_command() {
        let text = commands(
            "app",
            Uuid::nil(),
            &["o'neil$(x)\u{2019};\n@a.example".to_owned()],
        );
        assert!(
            text.contains("-Identity 'o''neil$(x)\u{2019}\u{2019};@a.example' -User"),
            "{text}"
        );
        assert_eq!(text.lines().count(), 6);
    }
}
