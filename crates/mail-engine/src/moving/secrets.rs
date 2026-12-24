//! Reading password hashes and signing keys.
//!
//! The server masks them, unless `includeSecrets` is on. Then every key that may
//! read accounts sees them, so it is on only while one request is answered.

use std::{future::Future, sync::Arc, time::Duration};

use serde_json::{Value, json};

use super::{
    Node,
    keys::{Purpose, ShortKey},
};
use crate::{MailError, client::JmapClient};

pub(crate) const MASK: &str = "****";

const ATTEMPTS: u32 = 5;
const PAUSE: Duration = Duration::from_millis(if cfg!(test) { 5 } else { 1000 });

impl Node {
    /// Runs `read` while the server reveals secrets, and proves afterwards that
    /// it masks them again. That happens in a task of its own, so also if `read`
    /// panics or the caller stops waiting. For a killed process there is
    /// [`Self::tidy`].
    pub(super) async fn reveal<T, F>(
        self: &Arc<Self>,
        tag: &str,
        read: impl FnOnce(Arc<JmapClient>) -> F + Send + 'static,
    ) -> Result<T, MailError>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, MailError>> + Send + 'static,
    {
        let node = self.clone();
        let tag = tag.to_owned();
        let ended = |_| MailError::Protocol("reading secrets ended unexpectedly".into());
        tokio::spawn(async move {
            let _alone = node.revealing.clone().lock_owned().await;
            let key = node.create_key(&tag, Purpose::Reveal).await?;
            let client = key.client.clone();
            let reading = tokio::spawn(async move {
                set_revealing(&client, true).await?;
                read(client).await
            });
            let result = reading.await.map_err(ended);
            node.mask(&key).await?;
            node.destroy_key(&key.description).await?;
            result?
        })
        .await
        .map_err(ended)?
    }

    /// Switches the masks on and proves it. The setting alone proves nothing: the
    /// server shows the stored value, also if it still works with another.
    async fn mask(&self, key: &ShortKey) -> Result<(), MailError> {
        let mut attempt = 1;
        loop {
            let Err(error) = self.mask_once(&key.client).await else {
                return Ok(());
            };
            tracing::error!(node = self.name, attempt, %error,
                "the mail server may still show password hashes");
            if attempt == ATTEMPTS {
                return Err(error);
            }
            tokio::time::sleep(PAUSE * (1 << attempt)).await;
            attempt += 1;
        }
    }

    async fn mask_once(&self, client: &JmapClient) -> Result<(), MailError> {
        set_revealing(client, false).await?;
        // Any password will do; that of our own account is always there.
        let account = self.own_account().await?;
        let own: Vec<Value> = client
            .get_many("Account", &[account], &["credentials"])
            .await?;
        let mut credentials = own
            .iter()
            .filter_map(|account| account["credentials"].as_object())
            .flat_map(|all| all.values());
        let masked = credentials
            .find(|credential| credential["@type"] == "Password")
            .is_some_and(|password| password["secret"] == MASK);
        if masked {
            Ok(())
        } else {
            Err(MailError::Protocol("passwords are not masked".into()))
        }
    }

    /// Removes what a killed process has left.
    pub(super) async fn tidy(&self) -> Result<(), MailError> {
        let _alone = self.revealing.lock().await;
        self.destroy_move_keys().await?;
        let key = self.create_key("tidy", Purpose::Reveal).await?;
        self.mask(&key).await?;
        self.destroy_move_keys().await
    }
}

/// Takes effect with the next request.
async fn set_revealing(client: &JmapClient, on: bool) -> Result<(), MailError> {
    let patch = json!({"includeSecrets": on});
    client.update("SystemSettings", "singleton", patch).await?;
    act(client, "ReloadSettings").await
}

pub(super) async fn act(client: &JmapClient, action: &str) -> Result<(), MailError> {
    client
        .create("Action", json!({"@type": action}))
        .await
        .map(drop)
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate, matchers::method};

    use super::*;
    use crate::{MoveNode, StalwartMovers};

    const HASH: &str = "$argon2id$very-secret";

    /// The part of a mail server that matters here.
    #[derive(Clone, Default)]
    struct Server(Arc<State>);

    #[derive(Default)]
    struct State {
        reveals: AtomicBool,
        /// Shows hashes whatever the setting says.
        broken: AtomicBool,
        /// Refuses this many requests to mask again.
        failures: AtomicUsize,
        keys: Mutex<Vec<Value>>,
    }

    impl Respond for Server {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            let body: Value = request.body_json().unwrap();
            let call = &body["methodCalls"][0];
            let (name, arguments) = (call[0].as_str().unwrap(), &call[1]);
            let state = &self.0;
            let result = match name {
                "x:ApiKey/get" => {
                    json!({"accountId": "own", "list": *state.keys.lock().unwrap(), "notFound": []})
                }
                "x:ApiKey/set" => {
                    let mut keys = state.keys.lock().unwrap();
                    if let Some(gone) = arguments["destroy"].as_array() {
                        keys.retain(|key| !gone.contains(&key["id"]));
                        json!({"destroyed": gone})
                    } else {
                        let mut key = arguments["create"]["new"].clone();
                        let id = format!("k{}", keys.len());
                        key["id"] = json!(id);
                        keys.push(key);
                        json!({"created": {"new": {"id": id, "secret": "API_new-secret"}}})
                    }
                }
                "x:SystemSettings/set" => {
                    let on = arguments["update"]["singleton"]["includeSecrets"] == true;
                    let failures = &state.failures;
                    if !on && failures.load(Ordering::SeqCst) > 0 {
                        failures.fetch_sub(1, Ordering::SeqCst);
                        return ResponseTemplate::new(503);
                    }
                    state.reveals.store(on, Ordering::SeqCst);
                    json!({"updated": {"singleton": null}})
                }
                "x:Action/set" => json!({"created": {"new": {"id": "x"}}}),
                "x:Account/get" => {
                    let shown =
                        state.reveals.load(Ordering::SeqCst) || state.broken.load(Ordering::SeqCst);
                    let secret = if shown { HASH } else { MASK };
                    json!({"list": [{"id": "own", "credentials":
                        {"0": {"@type": "Password", "secret": secret}}}], "notFound": []})
                }
                other => panic!("{other}"),
            };
            ResponseTemplate::new(200)
                .set_body_json(json!({"methodResponses": [[name, result, "0"]]}))
        }
    }

    impl Server {
        async fn start() -> (Self, MockServer, Arc<Node>) {
            let state = Self::default();
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .respond_with(state.clone())
                .mount(&server)
                .await;
            let movers = StalwartMovers::new(vec![MoveNode {
                name: "a".into(),
                base_url: server.uri(),
                move_key: "API_permanent".into(),
                provisioning_key: "API_provisioning".into(),
                ca_certificate: None,
            }]);
            let node = movers.unwrap().node("a").unwrap();
            (state, server, node)
        }

        fn is_clean(&self) -> bool {
            !self.0.reveals.load(Ordering::SeqCst) && self.0.keys.lock().unwrap().is_empty()
        }
    }

    #[tokio::test]
    async fn secrets_are_masked_again_whatever_happens() {
        let (state, _server, node) = Server::start().await;
        let seen = state.clone();
        let read = move |_| async move { Ok(seen.0.reveals.load(Ordering::SeqCst)) };
        assert_eq!(node.reveal("t", read).await, Ok(true));
        assert!(state.is_clean());

        let error: Result<(), _> = node.reveal("t", |_| async { Err(MailError::Busy) }).await;
        assert_eq!(error, Err(MailError::Busy));
        assert!(state.is_clean());

        let error: Result<(), _> = node.reveal("t", |_| async { panic!("{HASH}") }).await;
        assert!(!format!("{error:?}").contains(HASH));
        assert!(error.is_err() && state.is_clean());

        // The server does not answer for a while.
        state.0.failures.store(3, Ordering::SeqCst);
        assert_eq!(node.reveal("t", |_| async { Ok(7) }).await, Ok(7));
        assert!(state.is_clean());
    }

    #[tokio::test]
    async fn a_server_that_goes_on_showing_hashes_is_an_error() {
        let (state, _server, node) = Server::start().await;
        state.0.broken.store(true, Ordering::SeqCst);
        let refused = node.reveal("t", |_| async { Ok(()) }).await;
        assert!(
            matches!(refused, Err(MailError::Protocol(_))),
            "{refused:?}"
        );
        assert!(node.tidy().await.is_err());
        state.0.broken.store(false, Ordering::SeqCst);
        node.tidy().await.unwrap();
        assert!(state.is_clean());
    }

    #[tokio::test]
    async fn foreign_keys_stay_and_restrictions_are_passed_on() {
        let (state, _server, node) = Server::start().await;
        let permanent = json!({"id": "p", "description": "ours", "allowedIps": {"10.0.0.1": true}});
        state.0.keys.lock().unwrap().push(permanent.clone());
        node.create_key("t", Purpose::Read).await.unwrap();
        let made = state.0.keys.lock().unwrap()[1].clone();
        assert_eq!(made["allowedIps"], permanent["allowedIps"]);
        assert!(made["expiresAt"].is_string());
        assert_eq!(made["permissions"]["@type"], "Replace");
        node.tidy().await.unwrap();
        assert_eq!(*state.0.keys.lock().unwrap(), [permanent]);
    }

    #[tokio::test]
    async fn no_key_is_made_without_the_restriction_of_the_permanent_one() {
        let (state, _server, node) = Server::start().await;
        let key = |id: &str, ips: Value| json!({"id": id, "description": id, "allowedIps": ips});
        let here = json!({"10.0.0.1": true});
        // The key was replaced, and the former one is still there.
        *state.0.keys.lock().unwrap() = vec![key("a", here.clone()), key("b", here.clone())];
        node.create_key("t", Purpose::Read).await.unwrap();
        assert_eq!(state.0.keys.lock().unwrap()[2]["allowedIps"], here);

        // Which of them is ours cannot be said.
        *state.0.keys.lock().unwrap() = vec![key("a", here), key("b", json!({}))];
        let refused = node.create_key("t", Purpose::Read).await;
        assert!(matches!(refused, Err(MailError::Conflict(_))));
        assert_eq!(state.0.keys.lock().unwrap().len(), 2);
    }
}
