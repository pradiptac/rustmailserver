//! Minimal JMAP client (RFC 8620) for Stalwart's management objects.
//!
//! Failures appear on three levels, all of which must be checked: the HTTP
//! status, a method-level `error` response, and per-object `notCreated`,
//! `notUpdated` or `notDestroyed` entries.

use std::{collections::HashMap, time::Duration};

use reqwest::{Method, RequestBuilder, StatusCode, header, redirect};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::MailError;

const MANAGEMENT: &[&str] = &["urn:ietf:params:jmap:core", "urn:stalwart:jmap"];
/// Also what is in the mailboxes.
const CONTENT: &[&str] = &[
    "urn:ietf:params:jmap:core",
    "urn:stalwart:jmap",
    "urn:ietf:params:jmap:mail",
    "urn:ietf:params:jmap:submission",
    "urn:ietf:params:jmap:vacationresponse",
    "urn:ietf:params:jmap:sieve",
    "urn:ietf:params:jmap:contacts",
    "urn:ietf:params:jmap:calendars",
    "urn:ietf:params:jmap:filenode",
    "urn:ietf:params:jmap:blob",
    "urn:ietf:params:jmap:quota",
];

/// Time for large messages.
const CONTENT_TIMEOUT: Duration = Duration::from_secs(110);

#[derive(Clone)]
pub(crate) struct JmapClient {
    http: reqwest::Client,
    base_url: String,
    /// Address of the account whose password `api_key` is. `None`: it is a key.
    user: Option<String>,
    api_key: SecretString,
    using: &'static [&'static str],
    timeout: Duration,
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(rename = "methodResponses")]
    method_responses: Vec<(String, Value, String)>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SetError {
    #[serde(rename = "type")]
    pub kind: String,
    pub description: Option<String>,
    #[serde(default)]
    pub properties: Vec<String>,
    pub object_id: Option<ObjectRef>,
    #[serde(default)]
    pub linked_objects: Vec<ObjectRef>,
    /// Of a folder, where objects of the management name `object_id`.
    pub existing_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ObjectRef {
    pub object: String,
    pub id: String,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct SetResponse {
    pub created: HashMap<String, Value>,
    pub updated: HashMap<String, Value>,
    pub destroyed: Vec<String>,
    pub not_created: HashMap<String, SetError>,
    pub not_updated: HashMap<String, SetError>,
    pub not_destroyed: HashMap<String, SetError>,
}

#[derive(Deserialize)]
struct Created {
    id: String,
}

#[derive(Deserialize)]
struct GetResponse<T> {
    list: Vec<T>,
}

#[derive(Deserialize)]
struct QueryResponse {
    ids: Vec<String>,
    total: Option<u64>,
}

impl From<SetError> for MailError {
    fn from(error: SetError) -> Self {
        let message = error.description.unwrap_or_else(|| error.kind.clone());
        match error.kind.as_str() {
            "notFound" => Self::NotFound,
            // Said of a queued message that is just being delivered. Stalwart has
            // no error type of its own for it.
            "forbidden" if message.ends_with("retry later.") => Self::Busy,
            "forbidden" => Self::Forbidden(message),
            "primaryKeyViolation" => Self::Conflict(match error.object_id {
                Some(existing) => format!("{} {} already exists", existing.object, existing.id),
                None => message,
            }),
            "objectIsLinked" => Self::InUse,
            "rateLimit" => Self::Unavailable(message),
            _ => Self::InvalidInput {
                message,
                properties: error.properties,
            },
        }
    }
}

impl JmapClient {
    pub fn new(
        base_url: &str,
        api_key: SecretString,
        ca_certificate: Option<&[u8]>,
    ) -> Result<Self, MailError> {
        let timeout = Duration::from_secs(30);
        Self::build(base_url, api_key, ca_certificate, MANAGEMENT, timeout)
    }

    /// For the content of mailboxes too.
    pub fn for_content(
        base_url: &str,
        api_key: SecretString,
        ca_certificate: Option<&[u8]>,
    ) -> Result<Self, MailError> {
        Self::build(base_url, api_key, ca_certificate, CONTENT, CONTENT_TIMEOUT)
    }

    fn build(
        base_url: &str,
        api_key: SecretString,
        ca_certificate: Option<&[u8]>,
        using: &'static [&'static str],
        timeout: Duration,
    ) -> Result<Self, MailError> {
        let setup = |e: reqwest::Error| MailError::Protocol(format!("HTTP client setup: {e}"));
        // Redirects and environment proxies are off so that the key is only
        // ever sent to the configured mail node.
        let mut builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .redirect(redirect::Policy::none())
            .no_proxy();
        if let Some(pem) = ca_certificate {
            builder =
                builder.tls_certs_merge([reqwest::Certificate::from_pem(pem).map_err(setup)?]);
        }
        Ok(Self {
            http: builder.build().map_err(setup)?,
            base_url: base_url.trim_end_matches('/').to_owned(),
            user: None,
            api_key,
            using,
            timeout,
        })
    }

    /// The same server, for the content of mailboxes, signed in as this account.
    pub fn signed_in(&self, address: &str, password: SecretString) -> Self {
        Self {
            http: self.http.clone(),
            base_url: self.base_url.clone(),
            user: Some(address.to_owned()),
            api_key: password,
            using: CONTENT,
            timeout: CONTENT_TIMEOUT,
        }
    }

    /// What the server has no JMAP object for. The path is one of ours, never a visitor's.
    pub async fn rest(
        &self,
        method: Method,
        path: &str,
    ) -> Result<(StatusCode, Vec<u8>), MailError> {
        let request = self
            .http
            .request(method, format!("{}{path}", self.base_url));
        let answer = self.sign(request).send().await.map_err(transport)?;
        let status = answer.status();
        let body = answer.bytes().await.map_err(transport)?;
        Ok((status, body.to_vec()))
    }

    fn sign(&self, request: RequestBuilder) -> RequestBuilder {
        let secret = self.api_key.expose_secret();
        let request = match &self.user {
            Some(address) => request.basic_auth(address, Some(secret)),
            None => request.bearer_auth(secret),
        };
        request.timeout(self.timeout)
    }

    /// Bodies can hold passwords, so neither they nor raw responses are logged.
    pub async fn call<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        arguments: Value,
    ) -> Result<T, MailError> {
        self.call_all(method, vec![arguments])
            .await?
            .pop()
            .ok_or_else(|| MailError::Protocol("empty methodResponses".into()))
    }

    /// The same method several times in one request, which the server answers in this order.
    pub async fn call_all<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        arguments: Vec<Value>,
    ) -> Result<Vec<T>, MailError> {
        let number = arguments.len();
        let calls: Vec<Value> = arguments
            .into_iter()
            .enumerate()
            .map(|(id, arguments)| json!([method, arguments, id.to_string()]))
            .collect();
        let response = self
            .sign(self.http.post(format!("{}/jmap/", self.base_url)))
            .header(header::ACCEPT, "application/json")
            .json(&json!({"using": self.using, "methodCalls": calls}))
            .send()
            .await
            .map_err(transport)?;

        check_status(response.status())?;
        let envelope: Envelope = response.json().await.map_err(transport)?;
        // An effect that was asked for on success can be answered as well.
        if envelope.method_responses.len() < number {
            return Err(MailError::Protocol("not one answer for each call".into()));
        }
        let mut results = Vec::with_capacity(number);
        for (id, (name, result, of)) in envelope
            .method_responses
            .into_iter()
            .take(number)
            .enumerate()
        {
            tracing::debug!(method, response = %name, "jmap call");
            if name == "error" {
                return Err(method_error(result));
            }
            if name != method || of != id.to_string() {
                return Err(MailError::Protocol(format!(
                    "{method} answered with {name}"
                )));
            }
            let result = serde_json::from_value(result)
                .map_err(|e| MailError::Protocol(format!("{method} response: {e}")))?;
            results.push(result);
        }
        Ok(results)
    }

    /// Creates, updates or destroys objects of one mailbox. `arguments` must be
    /// an object.
    pub async fn change(
        &self,
        object: &str,
        account: &str,
        mut arguments: Value,
    ) -> Result<SetResponse, MailError> {
        arguments["accountId"] = account.into();
        self.call(&format!("{object}/set"), arguments).await
    }

    /// `None` if it is gone.
    pub async fn download(&self, account: &str, blob: &str) -> Result<Option<Vec<u8>>, MailError> {
        let response = self
            .sign(self.http.get(format!(
                "{}/jmap/download/{account}/{blob}/x?accept=application/octet-stream",
                self.base_url
            )))
            .send()
            .await
            .map_err(transport)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        check_status(response.status())?;
        let bytes = response.bytes().await.map_err(transport)?;
        Ok(Some(bytes.into()))
    }

    /// Returns the blob ID.
    pub async fn upload(
        &self,
        account: &str,
        content: Vec<u8>,
        media_type: &str,
    ) -> Result<String, MailError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Uploaded {
            blob_id: String,
        }
        let response = self
            .sign(
                self.http
                    .post(format!("{}/jmap/upload/{account}/", self.base_url)),
            )
            .header(header::CONTENT_TYPE, media_type)
            .body(content)
            .send()
            .await
            .map_err(transport)?;
        check_status(response.status())?;
        let uploaded: Uploaded = response.json().await.map_err(transport)?;
        Ok(uploaded.blob_id)
    }

    pub async fn get<T: serde::de::DeserializeOwned>(
        &self,
        object: &str,
        id: &str,
        properties: &[&str],
    ) -> Result<T, MailError> {
        self.get_many(object, &[id.to_owned()], properties)
            .await?
            .into_iter()
            .next()
            .ok_or(MailError::NotFound)
    }

    /// In no particular order and without those that do not exist.
    pub async fn get_many<T: serde::de::DeserializeOwned>(
        &self,
        object: &str,
        ids: &[String],
        properties: &[&str],
    ) -> Result<Vec<T>, MailError> {
        let response: GetResponse<T> = self
            .call(
                &format!("x:{object}/get"),
                json!({"ids": ids, "properties": properties}),
            )
            .await?;
        Ok(response.list)
    }

    pub async fn query(
        &self,
        object: &str,
        filter: Value,
        limit: u32,
    ) -> Result<Vec<String>, MailError> {
        let response: QueryResponse = self
            .call(
                &format!("x:{object}/query"),
                json!({"filter": filter, "limit": limit}),
            )
            .await?;
        Ok(response.ids)
    }

    /// All matches, read in pages.
    pub async fn query_all(
        &self,
        object: &str,
        filter: Value,
        page: usize,
    ) -> Result<Vec<String>, MailError> {
        let mut ids: Vec<String> = Vec::new();
        loop {
            let response: QueryResponse = self
                .call(
                    &format!("x:{object}/query"),
                    json!({"filter": filter, "position": ids.len(), "limit": page}),
                )
                .await?;
            if response.ids.is_empty() {
                return Ok(ids);
            }
            ids.extend(response.ids);
        }
    }

    /// Like [`Self::query`], lowest `sort` first and with the number of all
    /// matches.
    pub async fn query_total(
        &self,
        object: &str,
        filter: Value,
        sort: &str,
        limit: u32,
    ) -> Result<(Vec<String>, u64), MailError> {
        let response: QueryResponse = self
            .call(
                &format!("x:{object}/query"),
                json!({
                    "filter": filter,
                    "sort": [{"property": sort, "isAscending": true}],
                    "limit": limit,
                    "calculateTotal": true,
                }),
            )
            .await?;
        let total = response
            .total
            .ok_or_else(|| MailError::Protocol(format!("{object} query without total")))?;
        Ok((response.ids, total))
    }

    /// Returns the ID assigned by the server.
    pub async fn create(&self, object: &str, value: Value) -> Result<String, MailError> {
        self.try_create(object, value)
            .await?
            .map_err(|refused| (*refused).into())
    }

    /// The inner error is the server's refusal, with the objects it names.
    pub async fn try_create(
        &self,
        object: &str,
        value: Value,
    ) -> Result<Result<String, Box<SetError>>, MailError> {
        let mut response: SetResponse = self
            .call(
                &format!("x:{object}/set"),
                json!({"create": {"new": value}}),
            )
            .await?;
        if let Some(error) = response.not_created.remove("new") {
            return Ok(Err(Box::new(error)));
        }
        response
            .created
            .remove("new")
            .and_then(|created| serde_json::from_value::<Created>(created).ok())
            .map(|created| Ok(created.id))
            .ok_or_else(|| MailError::Protocol(format!("{object} neither created nor refused")))
    }

    pub async fn update(&self, object: &str, id: &str, patch: Value) -> Result<(), MailError> {
        let mut response: SetResponse = self
            .call(&format!("x:{object}/set"), json!({"update": {id: patch}}))
            .await?;
        if let Some(error) = response.not_updated.remove(id) {
            return Err(error.into());
        }
        if !response.updated.contains_key(id) {
            return Err(MailError::Protocol(format!(
                "{object} neither updated nor refused"
            )));
        }
        Ok(())
    }

    pub async fn destroy(&self, object: &str, id: &str) -> Result<(), MailError> {
        self.try_destroy(object, id)
            .await?
            .map_err(|refused| (*refused).into())
    }

    /// The inner error is the server's refusal, with the objects it names.
    pub async fn try_destroy(
        &self,
        object: &str,
        id: &str,
    ) -> Result<Result<(), Box<SetError>>, MailError> {
        let mut response: SetResponse = self
            .call(&format!("x:{object}/set"), json!({"destroy": [id]}))
            .await?;
        if let Some(error) = response.not_destroyed.remove(id) {
            return Ok(Err(Box::new(error)));
        }
        if !response.destroyed.iter().any(|destroyed| destroyed == id) {
            return Err(MailError::Protocol(format!(
                "{object} neither destroyed nor refused"
            )));
        }
        Ok(Ok(()))
    }
}

pub(crate) fn ignore_missing(result: Result<(), MailError>) -> Result<(), MailError> {
    match result {
        Err(MailError::NotFound) => Ok(()),
        other => other,
    }
}

pub(crate) fn check_status(status: StatusCode) -> Result<(), MailError> {
    match status {
        status if status.is_success() => Ok(()),
        StatusCode::UNAUTHORIZED => Err(MailError::Unauthorized),
        StatusCode::FORBIDDEN => Err(MailError::Forbidden("HTTP 403".into())),
        StatusCode::TOO_MANY_REQUESTS => Err(MailError::Unreached(format!("HTTP {status}"))),
        status if status.is_server_error() => Err(MailError::Unavailable(format!("HTTP {status}"))),
        status => Err(MailError::Protocol(format!("HTTP {status}"))),
    }
}

pub(crate) fn transport(error: reqwest::Error) -> MailError {
    if error.is_decode() && !error.is_timeout() {
        return MailError::Protocol("response is not valid JMAP".into());
    }
    if error.is_connect() {
        return MailError::Unreached("connection failed".into());
    }
    let reason = if error.is_timeout() {
        "timed out"
    } else {
        "connection lost"
    };
    MailError::Unavailable(reason.into())
}

fn method_error(result: Value) -> MailError {
    let text = |key: &str| result.get(key).and_then(Value::as_str).unwrap_or_default();
    let message = format!("{}: {}", text("type"), text("description"));
    match text("type") {
        "forbidden" => MailError::Forbidden(message),
        "serverUnavailable" | "serverFail" | "serverPartialFail" | "limit" => {
            MailError::Unavailable(message)
        }
        // Something has changed since the caller looked.
        "stateMismatch" => MailError::Busy,
        _ => MailError::Protocol(message),
    }
}
