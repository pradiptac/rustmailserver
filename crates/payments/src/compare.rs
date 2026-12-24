//! Finds what happened at the provider while the platform did not know it: after its
//! database went back in time, or its notifications were lost for days.

use std::{collections::BTreeSet, time::Duration};

use time::OffsetDateTime;

use crate::{
    provider::{Payment, ProviderError},
    work::{StepError, Worker, limited, rupees},
};

/// A payment can be begun some days before the money arrives.
const BEGUN_BEFORE: time::Duration = time::Duration::days(5);
/// Clocks differ, and a refund is stored after it was made.
const MARGIN: time::Duration = time::Duration::hours(1);
/// How often a call is repeated that the provider did not accept or answer.
const ATTEMPTS: u32 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Missing {
    /// Money arrived for something that was asked for.
    Payment,
    /// Money arrived, and nobody here knows for what. A person decides.
    Unknown,
    /// Too late or twice, so it is paid back.
    Unwanted,
    /// Money was paid back.
    Refund,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Difference {
    pub what: Missing,
    /// ID of the payment at the provider.
    pub payment: String,
    pub text: String,
}

#[derive(Debug, thiserror::Error)]
#[error("cannot compare the payments: {0}")]
pub struct CompareError(String);

impl From<StepError> for CompareError {
    fn from(error: StepError) -> Self {
        Self(error.to_string())
    }
}

impl From<sqlx::Error> for CompareError {
    fn from(error: sqlx::Error) -> Self {
        Self(error.to_string())
    }
}

impl Worker {
    /// Everything since then that the platform does not know. With `apply` it is settled
    /// as if the notification had just come, so nothing is credited twice. Can be
    /// repeated.
    pub async fn compare(
        &self,
        since: OffsetDateTime,
        apply: bool,
    ) -> Result<Vec<Difference>, CompareError> {
        let now = OffsetDateTime::now_utc();
        let mut differences = Vec::new();
        let mut returned: BTreeSet<String> = self
            .patient(|| self.provider.refunded_between(since - MARGIN, now))
            .await?
            .into_iter()
            .collect();
        let payments = self
            .patient(|| self.provider.payments_between(since - BEGUN_BEFORE, now))
            .await?;
        for payment in payments.iter().filter(|payment| payment.captured) {
            if payment.refunded > 0 {
                returned.insert(payment.id.clone());
            }
            if self.paid(&payment.id).await?.is_none() {
                differences.push(self.settle_missing(payment, apply).await?);
            }
        }
        for payment in returned {
            self.compare_refunds(&payment, apply, &mut differences)
                .await?;
        }
        Ok(differences)
    }

    async fn settle_missing(
        &self,
        payment: &Payment,
        apply: bool,
    ) -> Result<Difference, CompareError> {
        let link = self.patient(|| self.provider.link_of(payment)).await?;
        let known = self.is_expected(payment, link.as_ref()).await?;
        let mut what = if known {
            Missing::Payment
        } else {
            Missing::Unknown
        };
        if apply {
            limited(self.record_payment(payment, link.as_ref())).await?;
            let stored = self.paid(&payment.id).await?;
            what = match stored.as_ref().map(|paid| paid.outcome.as_str()) {
                Some("applied") => Missing::Payment,
                Some("unapplied") => Missing::Unwanted,
                _ => Missing::Unknown,
            };
        }
        let amount = format!(
            "The payment {} over {} (in {})",
            payment.id,
            rupees(payment.amount),
            payment.currency
        );
        let text = match (what, apply) {
            (Missing::Payment, true) => format!("{amount} was missing and is settled now."),
            (Missing::Payment, false) => {
                format!("{amount} is missing, and what it is for is known.")
            }
            (Missing::Unwanted, _) => format!(
                "{amount} was missing. What it was for is paid or cancelled, so it is paid back."
            ),
            _ => format!(
                "{amount} fits nothing that the platform asked for. It may be for an order that was \
                 lost. Nothing is credited: look it up at Razorpay, and enter the amount by hand or \
                 pay it back there."
            ),
        };
        Ok(Difference {
            what,
            payment: payment.id.clone(),
            text,
        })
    }

    async fn compare_refunds(
        &self,
        payment: &str,
        apply: bool,
        differences: &mut Vec<Difference>,
    ) -> Result<(), CompareError> {
        // Without the payment there is nothing to take back.
        if self.paid(payment).await?.is_none() {
            return Ok(());
        }
        let found = self.patient(|| self.provider.refunds(payment)).await?;
        for refund in found {
            if self.knows_refund(&refund.id).await? {
                continue;
            }
            differences.push(Difference {
                what: Missing::Refund,
                payment: payment.to_owned(),
                text: format!(
                    "{} of the payment {payment} were paid back at Razorpay ({:?}), which the \
                     platform did not know{}. Look whether the subscription or the invoice has to be \
                     corrected.",
                    rupees(refund.amount),
                    refund.state,
                    if apply { ". It is entered now" } else { "" }
                ),
            });
        }
        if apply {
            limited(self.sync_refunds(payment)).await?;
        }
        Ok(())
    }

    async fn knows_refund(&self, id: &str) -> Result<bool, sqlx::Error> {
        let mut tx = self.db().begin_system().await?;
        sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM billing.refunds
                              WHERE provider_refund_id = $1) AS "known!""#,
            id
        )
        .fetch_one(tx.conn())
        .await
    }

    /// The provider refuses too many calls at once, and a restore is no time to begin
    /// again.
    async fn patient<T, F>(&self, call: impl Fn() -> F) -> Result<T, CompareError>
    where
        F: Future<Output = Result<T, ProviderError>>,
    {
        let mut attempt = 0;
        loop {
            attempt += 1;
            match call().await {
                Err(ProviderError::NotNow("too many requests") | ProviderError::Unreachable(_))
                    if attempt < ATTEMPTS =>
                {
                    tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
                }
                result => return Ok(result.map_err(StepError::from)?),
            }
        }
    }
}
