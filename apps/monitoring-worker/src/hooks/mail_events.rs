//! What the mail servers report about sent mail and sign-ins.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use axum::{
    Router,
    extract::{Request, State},
    http::{StatusCode, header},
    middleware::{Next, from_fn_with_state},
    response::{IntoResponse, Response},
};
use resellermail_abuse::{IngestError, take};
use resellermail_rbac::Db;
use secrecy::SecretString;
use tokio::sync::Semaphore;

use super::{Proof, hook};

/// After an hour without us, one batch has everything that waited: 16 MB at most.
const MAX_BODY: usize = 32 * 1024 * 1024;
/// Normal batches are far below this.
const LARGE: u64 = 1024 * 1024;
/// A mail server gives up earlier and repeats the batch.
const AT_MOST: Duration = Duration::from_secs(120);

/// One route per mail server, each with a secret of its own.
pub fn router(db: &Db, secrets: BTreeMap<String, SecretString>) -> Router {
    let routes = secrets.into_iter().map(|(node, secret)| {
        let path = format!("/hooks/mail-events/{node}");
        let (db, node) = (db.clone(), Arc::<str>::from(node));
        hook(&path, Proof::Signature(secret), MAX_BODY, move |body| {
            // A task of its own: if the server hangs up, the work goes on, and the repeated
            // batch then has nothing new.
            let (db, node) = (db.clone(), Arc::clone(&node));
            let work = tokio::spawn(async move { store(&db, &node, &body).await });
            async { work.await.unwrap_or(StatusCode::INTERNAL_SERVER_ERROR) }
        })
    });
    routes
        .fold(Router::new(), Router::merge)
        .layer(from_fn_with_state(
            Arc::new(Semaphore::new(1)),
            one_large_at_a_time,
        ))
}

async fn store(db: &Db, node: &str, body: &[u8]) -> StatusCode {
    match take(db, node, body).await {
        Ok(taken) => {
            tracing::debug!(node, ?taken, "events of a mail server");
            StatusCode::NO_CONTENT
        }
        // It would be no better the next time.
        Err(error @ IngestError::Format) => {
            tracing::error!(node, %error, "a mail server sent events that nobody can read");
            StatusCode::NO_CONTENT
        }
        Err(error) => {
            tracing::error!(node, %error, "cannot count the events of a mail server");
            StatusCode::SERVICE_UNAVAILABLE
        }
    }
}

/// Several large bodies in memory could end the process.
async fn one_large_at_a_time(
    State(turn): State<Arc<Semaphore>>,
    request: Request,
    next: Next,
) -> Response {
    let length = request.headers().get(header::CONTENT_LENGTH);
    let small = length
        .and_then(|length| length.to_str().ok()?.parse::<u64>().ok())
        .is_some_and(|length| length <= LARGE);
    let answer = async {
        let _permit = if small {
            None
        } else {
            turn.acquire().await.ok()
        };
        next.run(request).await
    };
    tokio::time::timeout(AT_MOST, answer)
        .await
        .unwrap_or_else(|_| StatusCode::SERVICE_UNAVAILABLE.into_response())
}
