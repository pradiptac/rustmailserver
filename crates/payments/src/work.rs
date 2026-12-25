use std::{
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use resellermail_audit::{Action, Event};
use resellermail_billing::BillingError;
use resellermail_crypto::Sealer;
use resellermail_monitoring::{Finding, report};
use resellermail_notifications::{Job, Message, enqueue};
use resellermail_rbac::{Db, Tenant};
use serde_json::Value;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    provider::{PaymentProvider, ProviderError},
    razorpay::{Notice, read_notice},
};

/// Another worker takes over after this time. Longer than any step.
pub(crate) const LEASE_SECONDS: f64 = 120.0;
const STEP_TIMEOUT: Duration = Duration::from_secs(90);
const KEEP_BODIES_DAYS: i32 = 90;
/// A notification that cannot be finished is given up after this many attempts:
/// about 5 hours. Those that did not reach the provider do not count.
const MAX_ATTEMPTS: i16 = 12;
/// So long a notification waits for a provider that cannot be reached.
const LONGEST_OUTAGE: f64 = 5.0 * 86_400.0;

/// What one job loop works on, so that no kind of work waits for another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    /// What the provider reported.
    Notifications,
    /// Making, checking and cancelling payment links.
    Links,
    Refunds,
}

impl Lane {
    pub const ALL: [Self; 3] = [Self::Notifications, Self::Links, Self::Refunds];

    /// In the metrics.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Notifications => "payment_notifications",
            Self::Links => "payment_links",
            Self::Refunds => "refunds",
        }
    }
}

/// Does everything that needs the payment provider. Every step can be repeated,
/// and dropped at any point.
#[derive(Clone)]
pub struct Worker {
    db: Db,
    sealer: Arc<Sealer>,
    pub(crate) provider: Arc<dyn PaymentProvider>,
    cleaned: Arc<Mutex<Option<Instant>>>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum StepError {
    #[error(transparent)]
    Provider(#[from] ProviderError),
    #[error(transparent)]
    Billing(#[from] BillingError),
    /// The provider does not say yet what a payment was for.
    #[error("the payment belongs to nothing we know")]
    Unlinked,
    #[error("no result in time")]
    Timeout,
    #[error("cannot write an email: {0}")]
    Queue(#[from] resellermail_notifications::QueueError),
}

impl From<sqlx::Error> for StepError {
    fn from(error: sqlx::Error) -> Self {
        Self::Billing(error.into())
    }
}

impl StepError {
    /// The provider was away or did not let us in. Says nothing about the work.
    const fn is_outage(&self) -> bool {
        matches!(
            self,
            Self::Timeout
                | Self::Provider(
                    ProviderError::Unreachable(_)
                        | ProviderError::NotNow(_)
                        | ProviderError::WrongKey
                )
        )
    }

    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Provider(error) => match error {
                ProviderError::Refused(_) => "refused",
                ProviderError::WrongKey => "wrong_key",
                ProviderError::NotNow(_) => "not_now",
                ProviderError::InProgress => "in_progress",
                ProviderError::Unreachable(_) => "unreachable",
                ProviderError::Unclear(_) => "unclear",
                ProviderError::Invalid(_) => "invalid",
            },
            Self::Billing(_) | Self::Queue(_) => "internal",
            Self::Unlinked => "unlinked",
            Self::Timeout => "timeout",
        }
    }
}

/// 10 s, 20 s, 40 s, ... up to one hour, each up to a quarter longer, so that
/// what failed together does not come back together.
pub(crate) fn backoff(failures: i16, id: Uuid) -> f64 {
    let seconds = f64::from(10 << i32::from(failures.clamp(0, 9))).min(3600.0);
    spread(seconds, id)
}

fn spread(seconds: f64, id: Uuid) -> f64 {
    seconds * (1.0 + f64::from(id.as_bytes()[15]) / 1024.0)
}

pub(crate) async fn limited<T>(
    step: impl Future<Output = Result<T, StepError>>,
) -> Result<T, StepError> {
    tokio::time::timeout(STEP_TIMEOUT, step)
        .await
        .unwrap_or(Err(StepError::Timeout))
}

struct Claimed {
    id: Uuid,
    event: String,
    body: Option<Value>,
    failures: i16,
    received_at: OffsetDateTime,
    age: f64,
}

impl Worker {
    /// `sealer` is for emails, which the notification worker reads.
    pub fn new(db: Db, sealer: Sealer, provider: Arc<dyn PaymentProvider>) -> Self {
        Self {
            db,
            sealer: Arc::new(sealer),
            provider,
            cleaned: Arc::default(),
        }
    }

    pub(crate) const fn db(&self) -> &Db {
        &self.db
    }

    /// Does what is due first. `false` if there is nothing. `Err` means that the
    /// result could not be stored; the work comes back.
    pub async fn run_once(&self, lane: Lane) -> Result<bool, sqlx::Error> {
        match lane {
            Lane::Notifications => {
                self.clean_sometimes().await?;
                self.run_notification().await
            }
            Lane::Links => self.run_link().await,
            Lane::Refunds => self.run_refund().await,
        }
    }

    /// Asks for a link that does not exist, to learn whether our key is accepted. Work
    /// that waits because of a wrong key looks like work that waits for an outage.
    pub async fn check_key(&self) -> Result<(), sqlx::Error> {
        let refused = match limited(async { Ok(self.provider.find_link("key-check").await?) }).await
        {
            Err(StepError::Provider(ProviderError::WrongKey)) => {
                tracing::error!("the payment provider refuses our key");
                1
            }
            Ok(_) | Err(StepError::Provider(ProviderError::Refused(_))) => 0,
            // Says nothing about the key.
            Err(error) => {
                tracing::warn!(%error, "cannot check the key of the payment provider");
                return Ok(());
            }
        };
        let mut tx = self.db().begin_system().await?;
        report(tx.conn(), Finding::PaymentKeyRefused, refused).await?;
        tx.commit().await
    }

    // Notifications ---------------------------------------------------------

    async fn run_notification(&self) -> Result<bool, sqlx::Error> {
        let mut tx = self.db().begin_system().await?;
        let claimed = sqlx::query_as!(
            Claimed,
            r#"WITH due AS (
                 SELECT id FROM billing.payment_webhooks
                 WHERE processed_at IS NULL AND next_run_at <= now()
                   AND (leased_until IS NULL OR leased_until <= now())
                 ORDER BY next_run_at LIMIT 1 FOR UPDATE SKIP LOCKED
             )
             UPDATE billing.payment_webhooks w SET leased_until = now() + make_interval(secs => $1)
             FROM due WHERE w.id = due.id
             RETURNING w.id, w.event, w.body, w.failures, w.received_at,
                 -- While the clock may be wrong, nothing has waited for too long.
                 CASE WHEN infrastructure.time_is_sure()
                     THEN extract(epoch FROM now() - w.received_at)::float8 ELSE 0 END AS "age!""#,
            LEASE_SECONDS
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        let Some(claimed) = claimed else {
            return Ok(false);
        };
        let last = claimed.failures + 1 >= MAX_ATTEMPTS;
        let retry = backoff(claimed.failures, claimed.id);
        let mut given_up = false;
        let (failures, next, error) = match limited(self.notification(&claimed, last)).await {
            Ok(()) => (claimed.failures, retry, None),
            Err(error) => {
                let outage = error.is_outage();
                given_up = if outage {
                    claimed.age >= LONGEST_OUTAGE
                } else {
                    last
                };
                tracing::warn!(notification = %claimed.id, event = claimed.event, %error,
                    failures = claimed.failures, "payment notification failed");
                if given_up {
                    tracing::error!(notification = %claimed.id, event = claimed.event,
                        received_at = %claimed.received_at, "payment notification given up");
                }
                if outage {
                    // As long again as it has waited already.
                    let next = spread(claimed.age.clamp(10.0, 3600.0), claimed.id);
                    (claimed.failures, next, Some(error.kind()))
                } else {
                    (claimed.failures + 1, retry, Some(error.kind()))
                }
            }
        };
        let mut tx = self.db().begin_system().await?;
        sqlx::query!(
            "UPDATE billing.payment_webhooks SET
                 leased_until = NULL, last_error = $3,
                 processed_at = CASE WHEN $2 THEN now() END,
                 failures = $4,
                 next_run_at = now() + make_interval(secs => $5)
             WHERE id = $1 AND processed_at IS NULL",
            claimed.id,
            error.is_none() || given_up,
            error,
            failures,
            next
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        if given_up {
            let mut tx = self.db().begin_system().await?;
            let text = format!(
                "Razorpay reported \"{}\", but it could not be processed. If it was about money \
                 that arrived, it may be missing here. Compare the payments with Razorpay.\n\n\
                 Notification on the platform: {}",
                claimed.event, claimed.id
            );
            let subject = "A payment notification was given up";
            if let Err(error) = self.tell_staff(tx.conn(), subject, &text).await {
                tracing::error!(%error, "cannot tell anybody");
            } else {
                tx.commit().await?;
            }
        }
        Ok(true)
    }

    async fn notification(&self, claimed: &Claimed, last: bool) -> Result<(), StepError> {
        let Some(body) = &claimed.body else {
            return Ok(());
        };
        let Some(notice) = read_notice(body) else {
            tracing::error!(notification = %claimed.id, event = claimed.event,
                "a payment notification lacks what its documentation promises");
            return Ok(());
        };
        match notice {
            Notice::Other => Ok(()),
            Notice::Link(id) => {
                let link = self.provider.link(&id).await?;
                self.settle_all(&link).await
            }
            Notice::Payment(id) => self.sync_payment(&id, false, last).await,
            Notice::Refund(payment) => self.sync_payment(&payment, true, last).await,
            Notice::Dispute(dispute) => self.dispute(&dispute, last).await,
        }
    }

    async fn clean_sometimes(&self) -> Result<(), sqlx::Error> {
        {
            let mut cleaned = self.cleaned.lock().unwrap_or_else(PoisonError::into_inner);
            if cleaned.is_some_and(|at| at.elapsed() < Duration::from_secs(3600)) {
                return Ok(());
            }
            *cleaned = Some(Instant::now());
        }
        self.write_missing_documents().await?;
        self.erase_old_notifications().await
    }

    /// They have personal data of whoever paid.
    pub async fn erase_old_notifications(&self) -> Result<(), sqlx::Error> {
        let mut tx = self.db().begin_system().await?;
        sqlx::query!(
            "UPDATE billing.payment_webhooks
             SET body = NULL, processed_at = coalesce(processed_at, now()),
                 -- Not done, so it counts as given up.
                 last_error = CASE WHEN processed_at IS NULL
                                   THEN coalesce(last_error, 'erased') ELSE last_error END
             WHERE body IS NOT NULL AND received_at < now() - make_interval(days => $1)
               AND (SELECT infrastructure.time_is_sure())",
            KEEP_BODIES_DAYS
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await
    }

    // Telling people --------------------------------------------------------

    /// Tells the administrators of the platform that a person has to decide
    /// something. In the transaction of what happened, so exactly once.
    pub(crate) async fn tell_staff(
        &self,
        conn: &mut PgConnection,
        subject: &str,
        text: &str,
    ) -> Result<(), StepError> {
        tracing::error!(text, "payment needs attention");
        let people = sqlx::query!(
            "SELECT u.email FROM identity.users u JOIN identity.user_roles r ON r.user_id = u.id
             WHERE r.role = 'SUPER_ADMIN' AND u.status = 'active' ORDER BY u.id"
        )
        .fetch_all(&mut *conn)
        .await?;
        for person in people {
            let message = Message {
                to: person.email,
                subject: subject.to_owned(),
                text: format!("{text}\n"),
                from_name: None,
            };
            enqueue(conn, &self.sealer, None, &Job::Message(message)).await?;
        }
        Ok(())
    }
}

/// An audit entry of the worker.
pub(crate) async fn record(
    conn: &mut PgConnection,
    action: Action,
    resource: (&'static str, Uuid),
    tenant: Tenant,
    detail: Value,
) -> Result<(), sqlx::Error> {
    let event = Event {
        action,
        actor: None,
        resource,
        tenant,
        client: None,
        detail,
    };
    resellermail_audit::record(conn, event).await
}

/// 1234.50, for messages.
pub(crate) fn rupees(amount: i64) -> String {
    format!("INR {}.{:02}", amount / 100, amount % 100)
}
