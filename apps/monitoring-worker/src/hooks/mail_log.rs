//! What became of each message, and who signed in. A route of its own beside
//! [`super::mail_events`]: the mail server repeats both on their own, so a log that is slow or
//! broken never holds up what finds stolen mailboxes.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use axum::{Router, http::StatusCode};
use resellermail_countries::Countries;
use resellermail_mail_log::{IngestError, take};
use resellermail_rbac::Db;
use secrecy::SecretString;
use tokio::sync::Semaphore;

use super::{Proof, hook};

/// After an hour without us, one batch has everything that waited.
const MAX_BODY: usize = 32 * 1024 * 1024;
/// Batches of all mail servers at the same time. More would take the connections to the
/// database from the other work of this process.
const AT_ONCE: usize = 2;
/// A mail server gives up after a minute and repeats the batch.
const PATIENCE: Duration = Duration::from_secs(50);

/// One route per mail server, with the same secrets as for the other events.
pub fn router(db: &Db, countries: &Countries, secrets: BTreeMap<String, SecretString>) -> Router {
    let turn = Arc::new(Semaphore::new(AT_ONCE));
    secrets
        .into_iter()
        .map(|(node, secret)| {
            let path = format!("/hooks/mail-log/{node}");
            let (db, node, turn) = (db.clone(), Arc::<str>::from(node), Arc::clone(&turn));
            let countries = countries.clone();
            hook(&path, Proof::Signature(secret), MAX_BODY, move |body| {
                let (db, node, turn) = (db.clone(), Arc::clone(&node), Arc::clone(&turn));
                let countries = countries.clone();
                async move {
                    let waiting = tokio::time::timeout(PATIENCE, turn.acquire_owned()).await;
                    let Ok(Ok(permit)) = waiting else {
                        return StatusCode::SERVICE_UNAVAILABLE;
                    };
                    // A task of its own: if the server hangs up, the work goes on, and the
                    // repeated batch then has nothing new.
                    let work = tokio::spawn(async move {
                        let _permit = permit;
                        store(&db, &countries, &node, &body).await
                    });
                    work.await.unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
                }
            })
        })
        .fold(Router::new(), Router::merge)
}

async fn store(db: &Db, countries: &Countries, node: &str, body: &[u8]) -> StatusCode {
    match take(db, countries, node, body).await {
        Ok(taken) => {
            tracing::debug!(node, ?taken, "mail log");
            StatusCode::NO_CONTENT
        }
        // It would be no better the next time.
        Err(error @ IngestError::Format) => {
            tracing::error!(node, %error, "a mail server sent a log that nobody can read");
            StatusCode::NO_CONTENT
        }
        Err(error) => {
            tracing::error!(node, %error, "cannot store the mail log");
            StatusCode::SERVICE_UNAVAILABLE
        }
    }
}
