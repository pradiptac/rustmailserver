//! A server that answers slowly, or never quite, keeps one of the few places of the worker.

use std::time::Duration;

use async_trait::async_trait;
use resellermail_mail_source::{Fetched, Folder, Listed, Mailbox, MessageId, Opened, SourceError};
use time::OffsetDateTime;
use tokio::time::{Instant, timeout_at};

type Result<T> = std::result::Result<T, SourceError>;

/// An old mailbox whose answers count only until a certain moment, all of them together.
pub(crate) struct Patient {
    pub inner: Box<dyn Mailbox>,
    pub until: Instant,
}

pub(crate) async fn by<T>(until: Instant, answer: impl Future<Output = Result<T>>) -> Result<T> {
    timeout_at(until, answer)
        .await
        .map_err(|_| SourceError::Timeout)?
}

#[async_trait]
impl Mailbox for Patient {
    async fn folders(&mut self) -> Result<Vec<Folder>> {
        by(self.until, self.inner.folders()).await
    }

    async fn open(&mut self, folder: &Folder) -> Result<Opened> {
        by(self.until, self.inner.open(folder)).await
    }

    async fn list(&mut self, after: Option<&MessageId>, most: usize) -> Result<Vec<Listed>> {
        by(self.until, self.inner.list(after, most)).await
    }

    async fn dates(
        &mut self,
        ids: &[MessageId],
    ) -> Result<Vec<(MessageId, Option<OffsetDateTime>)>> {
        by(self.until, self.inner.dates(ids)).await
    }

    async fn fetch(&mut self, ids: &[MessageId]) -> Result<Vec<Fetched>> {
        by(self.until, self.inner.fetch(ids)).await
    }

    async fn close(self: Box<Self>) {
        // Nothing depends on it.
        let _ = tokio::time::timeout(Duration::from_secs(5), self.inner.close()).await;
    }
}
