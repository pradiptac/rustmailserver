use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    provider::{Link, LinkState, NewLink, ProviderError, reference},
    work::{LEASE_SECONDS, StepError, Worker, backoff, limited},
};

const MINUTE: f64 = 60.0;
/// The provider wants at least 15 minutes between making a link and its end.
const SHORTEST: f64 = 16.0 * MINUTE;
/// And at most six months.
const LONGEST: f64 = 170.0 * 24.0 * 3600.0;
/// After this many refusals, about 20 minutes, asking again is no use.
const MAX_REFUSALS: i16 = 8;

struct Claimed {
    id: Uuid,
    amount_minor: i64,
    description: String,
    status: String,
    provider_ref: Option<String>,
    expires_at: OffsetDateTime,
    seconds_left: f64,
    age: f64,
    failures: i16,
    next_run_at: OffsetDateTime,
    /// Somebody may have asked the provider before without noting the result.
    attempted: bool,
}

impl Claimed {
    fn withdrawn(&self) -> bool {
        self.status == "cancelling"
    }
}

impl Worker {
    pub(crate) async fn run_link(&self) -> Result<bool, sqlx::Error> {
        let mut tx = self.db().begin_system().await?;
        let claimed = sqlx::query_as!(
            Claimed,
            r#"WITH due AS (
                 SELECT id, leased_until IS NOT NULL OR failures > 0 AS attempted
                 FROM billing.payment_requests
                 WHERE status IN ('creating', 'open', 'cancelling') AND next_run_at <= now()
                   AND (leased_until IS NULL OR leased_until <= now())
                 ORDER BY next_run_at LIMIT 1 FOR UPDATE SKIP LOCKED
             )
             UPDATE billing.payment_requests r
             SET leased_until = now() + make_interval(secs => $1)
             FROM due WHERE r.id = due.id
             RETURNING r.id, r.amount_minor, r.description, r.status, r.provider_ref, r.expires_at,
                 r.failures, r.next_run_at, due.attempted AS "attempted!",
                 -- While the clock may be wrong, no link has ended.
                 greatest(extract(epoch FROM r.expires_at - now())::float8,
                     CASE WHEN NOT infrastructure.time_is_sure() THEN 3600 END) AS "seconds_left!",
                 extract(epoch FROM now() - r.created_at)::float8 AS "age!""#,
            LEASE_SECONDS
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        let Some(request) = claimed else {
            return Ok(false);
        };
        let (next, error) = match limited(self.link_step(&request)).await {
            Ok(next) => (next, None),
            Err(error) => {
                tracing::warn!(request = %request.id, %error, failures = request.failures + 1,
                    "payment link failed");
                let refused = matches!(error, StepError::Provider(ProviderError::Refused(_)));
                if refused && request.failures + 1 >= MAX_REFUSALS {
                    let end = match request.status.as_str() {
                        "creating" => Some("failed"),
                        "cancelling" => Some("cancelled"),
                        _ => (request.seconds_left < 0.0).then_some("expired"),
                    };
                    if let Some(end) = end {
                        tracing::error!(request = %request.id, end, "payment link given up");
                        self.close(request.id, end).await?;
                    }
                }
                (backoff(request.failures, request.id), Some(error.kind()))
            }
        };
        let mut tx = self.db().begin_system().await?;
        // A request that came in meanwhile keeps its time.
        sqlx::query!(
            "UPDATE billing.payment_requests SET
                 leased_until = NULL,
                 next_run_at = CASE WHEN next_run_at = $2
                                    THEN now() + make_interval(secs => $3) ELSE next_run_at END,
                 failures = CASE WHEN $4::text IS NULL THEN 0 ELSE least(failures + 1, 1000) END,
                 last_error = $4
             WHERE id = $1",
            request.id,
            request.next_run_at,
            next,
            error
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Returns the seconds until the next visit.
    async fn link_step(&self, request: &Claimed) -> Result<f64, StepError> {
        let found = match &request.provider_ref {
            Some(id) => Some(self.provider.link(id).await?),
            None if request.attempted => self.provider.find_link(&reference(request.id)).await?,
            None => None,
        };
        let link = match found {
            Some(link) => link,
            None if request.withdrawn() => {
                self.close(request.id, "cancelled").await?;
                return Ok(0.0);
            }
            None if request.seconds_left < SHORTEST => {
                self.close(request.id, "expired").await?;
                return Ok(0.0);
            }
            None => self.create(request).await?,
        };
        let same = link.reference.as_deref() == Some(reference(request.id).as_str())
            && link.amount == request.amount_minor
            && link.currency == "INR";
        if !same {
            tracing::error!(request = %request.id, "a payment link differs from its request");
            self.close(request.id, "failed").await?;
            return Ok(0.0);
        }
        self.store(request.id, &link).await?;
        // Whatever its state says, money is not overlooked.
        self.settle_all(&link).await?;
        match link.state {
            LinkState::Open if request.withdrawn() => {
                self.provider.cancel_link(&link.id).await?;
                self.close(request.id, "cancelled").await?;
            }
            // Ends on its own at this time.
            LinkState::Open if request.seconds_left < -10.0 * MINUTE => {
                self.provider.cancel_link(&link.id).await?;
                self.close(request.id, "expired").await?;
            }
            LinkState::Open => return Ok(pause(request)),
            // If it is still open here, what arrived was not what we asked for.
            LinkState::Paid if request.withdrawn() => self.close(request.id, "cancelled").await?,
            LinkState::Paid => self.close(request.id, "failed").await?,
            LinkState::Expired if !request.withdrawn() => {
                self.close(request.id, "expired").await?;
            }
            LinkState::Expired | LinkState::Cancelled => {
                self.close(request.id, "cancelled").await?;
            }
        }
        Ok(0.0)
    }

    async fn create(&self, request: &Claimed) -> Result<Link, StepError> {
        let reference = reference(request.id);
        let longest = OffsetDateTime::now_utc() + time::Duration::seconds_f64(LONGEST);
        let new = NewLink {
            reference: &reference,
            amount: request.amount_minor,
            description: &request.description,
            expires_at: request.expires_at.min(longest),
        };
        match self.provider.create_link(&new).await {
            // Perhaps because it exists: the documentation gives no code for that.
            Err(ProviderError::Refused(reason)) => {
                let found = self.provider.find_link(&reference).await?;
                Ok(found.ok_or(ProviderError::Refused(reason))?)
            }
            result => Ok(result?),
        }
    }

    async fn store(&self, request: Uuid, link: &Link) -> Result<(), sqlx::Error> {
        let mut tx = self.db().begin_system().await?;
        // Withdrawn meanwhile: stays so, but can now be cancelled.
        sqlx::query!(
            "UPDATE billing.payment_requests SET provider_ref = $2, url = $3,
                 status = CASE WHEN status = 'creating' AND $4 THEN 'open' ELSE status END
             WHERE id = $1 AND provider_ref IS NULL AND status IN ('creating', 'cancelling')",
            request,
            link.id,
            Some(link.url.as_str()).filter(|url| !url.is_empty()),
            link.state == LinkState::Open
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await
    }

    async fn close(&self, request: Uuid, status: &str) -> Result<(), sqlx::Error> {
        let mut tx = self.db().begin_system().await?;
        sqlx::query!(
            "UPDATE billing.payment_requests SET status = $2
             WHERE id = $1 AND status IN ('creating', 'open', 'cancelling')",
            request,
            status
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await
    }
}

/// Normally a notification comes at once. This finds what it missed: soon while
/// people are likely to pay, then rarely, and once more at the end.
fn pause(request: &Claimed) -> f64 {
    let pause = match request.age {
        age if age < 60.0 * MINUTE => 5.0 * MINUTE,
        age if age < 24.0 * 60.0 * MINUTE => 30.0 * MINUTE,
        _ => 360.0 * MINUTE,
    };
    pause.min((request.seconds_left + 2.0 * MINUTE).max(MINUTE))
}
