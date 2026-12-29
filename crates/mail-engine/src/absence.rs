//! The automatic reply of a mailbox, and which of its filters run.
//!
//! The server runs one filter script at a time and makes one itself for the reply, so a reply
//! switches the owner's own filters off, and does not bring them back when it ends. Tried with
//! version 1.3.2; the rest is in `docs/08-stalwart-integration.md`, "Automatic replies".
//!
//! The key can set the reply of every mailbox on its server. It could also read all mail if
//! somebody switched Exchange on there, so every use begins with [`Absences::closed`].

use std::time::Duration;

use reqwest::{StatusCode, redirect};
use secrecy::SecretString;
use serde::Deserialize;
use serde_json::{Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::{
    MailError,
    client::{JmapClient, SetResponse},
};

/// The server takes no more bytes than that.
pub const MOST_SUBJECT: usize = 511;
pub const MOST_TEXT: usize = 2047;

/// The scripts that the server makes. The second one is from older versions.
const MADE: [&str; 2] = ["managed", "vacation"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbsenceReply {
    pub subject: String,
    pub text: String,
    /// In whole seconds.
    pub starts_at: Option<OffsetDateTime>,
    pub ends_at: Option<OffsetDateTime>,
}

/// What the server has now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbsenceNow {
    /// Changes with every change of the reply and the filters.
    pub state: String,
    pub on: bool,
    /// Also when it is off. Empty if there never was one.
    pub reply: AbsenceReply,
    /// Those that run, if the owner wrote them.
    pub filters: Option<Filters>,
}

/// Filters of the owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filters {
    /// It exists once in a mailbox, and stays the same when the domain moves to another server,
    /// which the number does not.
    pub name: String,
    /// They look as if they ran the reply themselves. Then both can be on.
    pub with_reply: bool,
}

/// One switch of the mail server turns on all of them. If phones may use ActiveSync, a rule of the
/// server closes these, and ActiveSync itself at every port except the one for phones.
/// `scripts/stalwart_bootstrap.py` sets the rule, and `scripts/doctor.sh` asks the same.
const EXCHANGE: [&str; 5] = [
    "/ews/exchange.asmx",
    "/mapi/emsmdb",
    "/oab/oab.xml",
    "/autodiscover/autodiscover.xml",
    "/Microsoft-Server-ActiveSync",
];

#[derive(Debug, thiserror::Error)]
pub enum AbsenceError {
    /// With an address of Exchange open, the key would open all mailboxes.
    #[error(
        "Exchange is not closed at this mail server (HTTP {0}), so the key for automatic replies is not used"
    )]
    Exchange(u16),
    #[error(transparent)]
    Mail(#[from] MailError),
}

/// One server. The caller has checked that the number still belongs to the mailbox: this key
/// cannot see whose it is.
#[async_trait::async_trait]
pub trait Absences: Send + Sync {
    /// Asks whether Exchange is off. All others call it before they use the key.
    async fn closed(&self) -> Result<(), AbsenceError>;
    async fn look(&self, account: &str) -> Result<AbsenceNow, AbsenceError>;
    /// [`MailError::Busy`] if anything has changed since `seen`.
    async fn put(
        &self,
        account: &str,
        seen: &AbsenceNow,
        reply: &AbsenceReply,
    ) -> Result<(), AbsenceError>;
    /// Ends it. `filters` run again, if they still exist and the owner has not chosen others.
    async fn end(&self, account: &str, filters: Option<&str>) -> Result<(), AbsenceError>;
}

pub struct StalwartAbsences {
    client: JmapClient,
    /// Without the key.
    visitor: reqwest::Client,
    exchange: [String; EXCHANGE.len()],
}

#[derive(Deserialize)]
struct Answer<T> {
    state: String,
    list: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawReply {
    is_enabled: bool,
    from_date: Option<String>,
    to_date: Option<String>,
    subject: Option<String>,
    text_body: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Script {
    id: String,
    name: String,
    is_active: bool,
    blob_id: String,
}

impl Script {
    fn is_made(&self) -> bool {
        MADE.contains(&self.name.as_str())
    }
}

fn read_time(text: Option<String>) -> Result<Option<OffsetDateTime>, MailError> {
    text.map(|text| OffsetDateTime::parse(&text, &Rfc3339))
        .transpose()
        .map_err(|_| MailError::Protocol("a time of an automatic reply".into()))
}

fn write_time(time: Option<OffsetDateTime>) -> Result<Value, MailError> {
    time.map_or(Ok(Value::Null), |time| {
        let text = time.format(&Rfc3339).map(Value::from);
        text.map_err(|_| MailError::Protocol("a time that cannot be written".into()))
    })
}

/// Whether a script also runs the one with the reply: `include :personal "managed";`. It is only a
/// first look, without strings in several lines and names in variables. If it is wrong, the
/// server switches the filters off, which is seen afterwards.
fn includes_reply(script: &str) -> bool {
    let mut words: Vec<String> = Vec::new();
    let mut rest = script;
    while let Some(first) = rest.chars().next() {
        if first == '#' {
            rest = rest.split_once('\n').map_or("", |(_, rest)| rest);
        } else if let Some(comment) = rest.strip_prefix("/*") {
            rest = comment.split_once("*/").map_or("", |(_, rest)| rest);
        } else if let Some(text) = rest.strip_prefix('"') {
            let mut word = String::from("\"");
            let mut letters = text.char_indices();
            let mut end = text.len();
            while let Some((at, letter)) = letters.next() {
                match letter {
                    '"' => {
                        end = at + 1;
                        break;
                    }
                    '\\' => word.extend(letters.next().map(|(_, letter)| letter)),
                    _ => word.push(letter),
                }
            }
            words.push(word);
            rest = &text[end..];
        } else if first.is_ascii_alphanumeric() || first == ':' || first == '_' {
            let end = rest[1..]
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .map_or(rest.len(), |end| end + 1);
            words.push(rest[..end].to_ascii_lowercase());
            rest = &rest[end..];
        } else {
            if first == ';' {
                words.push(";".into());
            }
            rest = &rest[first.len_utf8()..];
        }
    }
    words.split(|word| word == ";").any(|command| {
        let Some(include) = command.iter().rposition(|word| word == "include") else {
            return false;
        };
        let arguments = &command[include..];
        !arguments.iter().any(|word| word == ":global")
            && MADE
                .iter()
                .any(|made| arguments.last().is_some_and(|name| name[1..] == **made))
    })
}

fn refused(response: SetResponse) -> Result<(), MailError> {
    for errors in [response.not_updated, response.not_destroyed] {
        if let Some(error) = errors.into_values().next() {
            // "Another process modified the vacation response"
            return Err(match error.into() {
                MailError::Forbidden(_) => MailError::Busy,
                error => error,
            });
        }
    }
    Ok(())
}

impl StalwartAbsences {
    pub fn new(
        base_url: &str,
        api_key: SecretString,
        ca_certificate: Option<&[u8]>,
    ) -> Result<Self, MailError> {
        let setup = |e: reqwest::Error| MailError::Protocol(format!("HTTP client setup: {e}"));
        let mut visitor = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(redirect::Policy::none())
            .no_proxy();
        if let Some(pem) = ca_certificate {
            visitor =
                visitor.tls_certs_merge([reqwest::Certificate::from_pem(pem).map_err(setup)?]);
        }
        Ok(Self {
            client: JmapClient::for_content(base_url, api_key, ca_certificate)?,
            visitor: visitor.build().map_err(setup)?,
            exchange: EXCHANGE.map(|path| format!("{}{path}", base_url.trim_end_matches('/'))),
        })
    }

    async fn scripts(&self, account: &str) -> Result<Answer<Script>, MailError> {
        let properties = ["id", "name", "isActive", "blobId"];
        let arguments = json!({"accountId": account, "ids": null, "properties": properties});
        self.client.call("SieveScript/get", arguments).await
    }

    async fn change(&self, account: &str, mut arguments: Value) -> Result<(), MailError> {
        arguments["accountId"] = account.into();
        refused(self.client.call("VacationResponse/set", arguments).await?)
    }
}

#[async_trait::async_trait]
impl Absences for StalwartAbsences {
    async fn closed(&self) -> Result<(), AbsenceError> {
        for address in &self.exchange {
            let answer = self.visitor.get(address).send().await.map_err(|_| {
                // Nobody knows, and then the key is not used either.
                MailError::Unreached("no answer about Exchange".into())
            })?;
            match answer.status() {
                StatusCode::NOT_FOUND => {}
                // Between the server and us, or while it starts.
                StatusCode::BAD_GATEWAY
                | StatusCode::SERVICE_UNAVAILABLE
                | StatusCode::GATEWAY_TIMEOUT
                | StatusCode::TOO_MANY_REQUESTS => {
                    return Err(MailError::Unreached("no answer about Exchange".into()).into());
                }
                status => return Err(AbsenceError::Exchange(status.as_u16())),
            }
        }
        Ok(())
    }

    async fn look(&self, account: &str) -> Result<AbsenceNow, AbsenceError> {
        self.closed().await?;
        let scripts = self.scripts(account).await?;
        let arguments = json!({"accountId": account, "ids": ["singleton"]});
        let found: Answer<RawReply> = self.client.call("VacationResponse/get", arguments).await?;
        if found.state != scripts.state {
            return Err(MailError::Busy.into());
        }
        let reply = found.list.into_iter().next().ok_or_else(|| {
            MailError::Protocol("no automatic reply, not even an empty one".into())
        })?;
        let running = scripts.list.iter().find(|script| script.is_active);
        let filters = match running.filter(|script| !script.is_made()) {
            Some(script) => {
                let content = self.client.download(account, &script.blob_id).await?;
                let content = String::from_utf8_lossy(&content.unwrap_or_default()).into_owned();
                Some(Filters {
                    name: script.name.clone(),
                    with_reply: includes_reply(&content),
                })
            }
            None => None,
        };
        Ok(AbsenceNow {
            state: scripts.state,
            on: reply.is_enabled,
            reply: AbsenceReply {
                subject: reply.subject.unwrap_or_default(),
                text: reply.text_body.unwrap_or_default(),
                starts_at: read_time(reply.from_date)?,
                ends_at: read_time(reply.to_date)?,
            },
            filters,
        })
    }

    async fn put(
        &self,
        account: &str,
        seen: &AbsenceNow,
        reply: &AbsenceReply,
    ) -> Result<(), AbsenceError> {
        self.closed().await?;
        let wanted = json!({
            "isEnabled": true,
            "subject": reply.subject,
            "textBody": reply.text,
            // One that the owner wrote before would be sent beside the text.
            "htmlBody": null,
            "fromDate": write_time(reply.starts_at)?,
            "toDate": write_time(reply.ends_at)?,
        });
        // The owner may be changing the filters at this moment.
        let arguments = json!({"ifInState": seen.state, "update": {"singleton": wanted}});
        Ok(self.change(account, arguments).await?)
    }

    async fn end(&self, account: &str, filters: Option<&str>) -> Result<(), AbsenceError> {
        self.closed().await?;
        let scripts = self.scripts(account).await?.list;
        let running = scripts.iter().find(|script| script.is_active);
        // Filters first: that switches the reply off in the same moment, and no message arrives
        // while neither of them runs.
        if running.is_none_or(Script::is_made)
            && let Some(script) = scripts.iter().find(|s| Some(s.name.as_str()) == filters)
        {
            let done: SetResponse = self
                .client
                .change(
                    "SieveScript",
                    account,
                    json!({"onSuccessActivateScript": script.id}),
                )
                .await?;
            // The server says nothing about a number that it does not know.
            let active = done.updated.get(&script.id);
            if active.is_none_or(|script| script["isActive"] != true) {
                return Err(MailError::Busy.into());
            }
        }
        // Also then: filters that include it would bring it back.
        let off = json!({"update": {"singleton": {"isEnabled": false}}});
        Ok(self.change(account, off).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_that_run_the_reply_themselves_are_recognised() {
        for yes in [
            "require [\"include\"];\nif true { stop; }\ninclude :personal :optional \"managed\";",
            "include \"vacation\";",
            "INCLUDE :Personal\n \"managed\" ;",
            "if header :contains \"subject\" \"x\" { include \"managed\"; }",
        ] {
            assert!(includes_reply(yes), "{yes}");
        }
        for no in [
            "",
            "\"",
            "/*",
            "\"\\",
            "keep;",
            "# include \"managed\";\nkeep;",
            "/* include \"managed\"; */ keep;",
            "include :global \"managed\";",
            "include :personal \"managed too\";",
            "if header :is \"subject\" \"include \\\"managed\\\";\" { discard; }",
            "require \"include\"; fileinto \"managed\";",
            "include \"other\"; fileinto \"vacation\";",
            "включить \"managed\"; é",
        ] {
            assert!(!includes_reply(no), "{no}");
        }
    }
}
