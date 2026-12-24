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

pub(super) const MASK: &str = "****";

const ATTEMPTS: u32 = 5;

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
            tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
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
        self.destroy_all_keys().await?;
        let key = self.create_key("tidy", Purpose::Reveal).await?;
        self.mask(&key).await?;
        self.destroy_all_keys().await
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
