//! Minimal JMAP client (RFC 8620) for Stalwart's management objects.
//!
//! Failures appear on three levels, all of which must be checked: the HTTP
//! status, a method-level `error` response, and per-object `notCreated`,
//! `notUpdated` or `notDestroyed` entries.

use std::{collections::HashMap, time::Duration};

use reqwest::{StatusCode, header, redirect};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::MailError;

const USING: [&str; 2] = ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"];

pub(crate) struct JmapClient {
    http: reqwest::Client,
    endpoint: String,
    api_key: SecretString,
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
}

#[derive(Debug, Deserialize)]
pub(crate) struct ObjectRef {
    pub object: String,
    pub id: String,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SetResponse {
    created: HashMap<String, Value>,
    updated: HashMap<String, Value>,
    destroyed: Vec<String>,
    not_created: HashMap<String, SetError>,
    not_updated: HashMap<String, SetError>,
    not_destroyed: HashMap<String, SetError>,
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
        let setup = |e: reqwest::Error| MailError::Protocol(format!("HTTP client setup: {e}"));
        // Redirects and environment proxies are off so that the key is only
        // ever sent to the configured mail node.
        let mut builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .redirect(redirect::Policy::none())
            .no_proxy();
        if let Some(pem) = ca_certificate {
            builder =
                builder.tls_certs_merge([reqwest::Certificate::from_pem(pem).map_err(setup)?]);
        }
        Ok(Self {
            http: builder.build().map_err(setup)?,
            endpoint: format!("{}/jmap/", base_url.trim_end_matches('/')),
            api_key,
        })
    }

    /// Bodies can hold passwords, so neither they nor raw responses are logged.
    async fn call<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        arguments: Value,
    ) -> Result<T, MailError> {
        let response = self
            .http
            .post(&self.endpoint)
            .bearer_auth(self.api_key.expose_secret())
            .header(header::ACCEPT, "application/json")
            .json(&json!({"using": USING, "methodCalls": [[method, arguments, "0"]]}))
            .send()
            .await
            .map_err(transport)?;

        match response.status() {
            StatusCode::OK => {}
            StatusCode::UNAUTHORIZED => return Err(MailError::Unauthorized),
            StatusCode::FORBIDDEN => return Err(MailError::Forbidden("HTTP 403".into())),
            status if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() => {
                return Err(MailError::Unavailable(format!("HTTP {status}")));
            }
            status => return Err(MailError::Protocol(format!("HTTP {status}"))),
        }

        let envelope: Envelope = response.json().await.map_err(transport)?;
        let (name, result, _) = envelope
            .method_responses
            .into_iter()
            .next()
            .ok_or_else(|| MailError::Protocol("empty methodResponses".into()))?;
        tracing::debug!(method, response = %name, "jmap call");
        if name == "error" {
            return Err(method_error(result));
        }
        if name != method {
            return Err(MailError::Protocol(format!(
                "{method} answered with {name}"
            )));
        }
        serde_json::from_value(result)
            .map_err(|e| MailError::Protocol(format!("{method} response: {e}")))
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

fn transport(error: reqwest::Error) -> MailError {
    if error.is_decode() && !error.is_timeout() {
        return MailError::Protocol("response is not valid JMAP".into());
    }
    let reason = if error.is_timeout() {
        "timed out"
    } else if error.is_connect() {
        "connection failed"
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
        _ => MailError::Protocol(message),
    }
}
