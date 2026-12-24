//! What arrived money is worth.

use resellermail_audit::Action;
use resellermail_billing::{
    BillingError, renew, subscriptions,
    wallet::{self, Entry, EntryKind, Posted},
};
use resellermail_core::{CustomerId, ResellerId};
use resellermail_rbac::Tenant;
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    papers::{self, Paper},
    provider::{Link, LinkState, Payment, ProviderError},
    work::{StepError, Worker, record, rupees},
};

struct Request {
    id: Uuid,
    purpose: String,
    reseller: Option<Uuid>,
    customer: Option<Uuid>,
    subscription: Option<Uuid>,
    amount: i64,
    provider_ref: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Applied,
    Unapplied,
    Unmatched,
}

impl Outcome {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::Unapplied => "unapplied",
            Self::Unmatched => "unmatched",
        }
    }
}

/// Masters are the only resellers that pay the platform.
pub(crate) fn seller_of_wallet(reseller: Uuid) -> Tenant {
    Tenant::Master(ResellerId::from_uuid(reseller))
}

/// Holds the wallet until the end of the transaction. What comes afterwards is
/// done by one worker or request at a time. The reseller comes first, as when it
/// is closed: later entries refer to it, which would wait for the closing.
pub(crate) async fn lock_wallet(
    conn: &mut PgConnection,
    reseller: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "SELECT id FROM reseller.resellers WHERE id = $1 FOR SHARE",
        reseller
    )
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query!(
        "SELECT reseller_id FROM reseller.reseller_wallets WHERE reseller_id = $1 FOR UPDATE",
        reseller
    )
    .fetch_one(conn)
    .await?;
    Ok(())
}

impl Worker {
    pub(crate) async fn settle_all(&self, link: &Link) -> Result<(), StepError> {
        let mut arrived = false;
        for id in &link.payments {
            let payment = self.provider.payment(id).await?;
            arrived |= payment.captured;
            self.record_payment(&payment, Some(link)).await?;
        }
        if link.state == LinkState::Paid && !arrived {
            // Or the request would count as unpaid.
            return Err(ProviderError::Unclear("a paid link without a payment").into());
        }
        Ok(())
    }

    /// `last`: no use in waiting any longer for the provider to say what the
    /// payment is for.
    pub(crate) async fn sync_payment(
        &self,
        id: &str,
        refunds: bool,
        last: bool,
    ) -> Result<(), StepError> {
        let payment = self.provider.payment(id).await?;
        let link = if payment.captured && !self.is_known(id).await? {
            let link = self.provider.link_of(&payment).await?;
            if link.is_none() && !last {
                return Err(StepError::Unlinked);
            }
            link
        } else {
            None
        };
        self.record_payment(&payment, link.as_ref()).await?;
        if refunds && payment.captured && payment.refunded == 0 {
            // A refund that failed is not part of the sum.
            self.sync_refunds(id).await?;
        }
        Ok(())
    }

    async fn is_known(&self, payment: &str) -> Result<bool, sqlx::Error> {
        let mut tx = self.db().begin_system().await?;
        is_known(tx.conn(), payment).await
    }

    /// Whether the platform asked for this payment.
    pub(crate) async fn is_expected(
        &self,
        payment: &Payment,
        link: Option<&Link>,
    ) -> Result<bool, sqlx::Error> {
        let request = match link.and_then(|link| link.reference.as_deref()) {
            Some(reference) => self.request_of(reference).await?,
            None => None,
        };
        Ok(request.is_some_and(|request| request.amount == payment.amount))
    }

    /// Settles a payment that is new, and looks at what was paid back.
    pub(crate) async fn record_payment(
        &self,
        payment: &Payment,
        link: Option<&Link>,
    ) -> Result<(), StepError> {
        if !payment.captured {
            return Ok(());
        }
        if !self.is_known(&payment.id).await? {
            self.settle(payment, link).await?;
        }
        if payment.refunded > 0 {
            self.sync_refunds(&payment.id).await?;
        }
        Ok(())
    }

    async fn settle(&self, payment: &Payment, link: Option<&Link>) -> Result<(), StepError> {
        let request = match link.and_then(|link| link.reference.as_deref()) {
            Some(reference) => self.request_of(reference).await?,
            None => None,
        };
        let (Some(request), Some(link)) = (request, link) else {
            return self.unmatched(payment, None).await;
        };
        let fits = payment.currency == "INR"
            && link.currency == "INR"
            && payment.amount == request.amount
            && link.amount == request.amount
            && request
                .provider_ref
                .as_ref()
                .is_none_or(|known| *known == link.id);
        if !fits {
            return self.unmatched(payment, Some(&request)).await;
        }
        match (request.reseller, request.customer, request.subscription) {
            (Some(reseller), None, None) => {
                self.settle_top_up(payment, link, &request, reseller).await
            }
            (None, Some(customer), Some(subscription)) => {
                self.settle_subscription(payment, link, &request, customer, subscription)
                    .await
            }
            _ => Err(BillingError::Data("buyer of a payment request").into()),
        }
    }

    async fn request_of(&self, reference: &str) -> Result<Option<Request>, sqlx::Error> {
        // Exactly the form that we give away.
        let Some(id) = Uuid::try_parse(reference)
            .ok()
            .filter(|id| crate::provider::reference(*id) == reference)
        else {
            return Ok(None);
        };
        let mut tx = self.db().begin_system().await?;
        sqlx::query_as!(
            Request,
            "SELECT id, purpose, buyer_reseller_id AS reseller, buyer_customer_id AS customer,
                 subscription_id AS subscription, amount_minor AS amount, provider_ref
             FROM billing.payment_requests WHERE id = $1",
            id
        )
        .fetch_optional(tx.conn())
        .await
    }

    async fn settle_top_up(
        &self,
        payment: &Payment,
        link: &Link,
        request: &Request,
        reseller: Uuid,
    ) -> Result<(), StepError> {
        let mut tx = self.db().begin_system().await?;
        let closed = sqlx::query_scalar!(
            r#"SELECT status = 'closed' AS "closed!" FROM reseller.resellers
               WHERE id = $1 FOR SHARE"#,
            reseller
        )
        .fetch_one(tx.conn())
        .await?;
        lock_wallet(tx.conn(), reseller).await?;
        let wanted = lock_request(tx.conn(), request.id).await?;
        if is_known(tx.conn(), &payment.id).await? {
            return Ok(());
        }
        let applies = wanted && !closed;
        let outcome = if applies {
            mark_paid(tx.conn(), request.id, link).await?;
            Outcome::Applied
        } else {
            Outcome::Unapplied
        };
        let id = insert(tx.conn(), payment, Some(request), outcome).await?;
        if applies {
            let entry = Entry {
                kind: EntryKind::TopUp,
                amount: payment.amount,
                reference: &id.to_string(),
                description: "Paid online",
                actor: None,
            };
            if wallet::post(tx.conn(), reseller, &entry).await? != Posted::Done {
                return Err(BillingError::Data("ledger entry of a new payment").into());
            }
            renew::wake(tx.conn(), reseller).await?;
            papers::write(tx.conn(), Paper::Voucher, id).await?;
        } else {
            give_back(tx.conn(), id, payment.amount).await?;
        }
        record(
            tx.conn(),
            Action::PaymentReceived,
            ("payment", id),
            seller_of_wallet(reseller),
            json!({"purpose": request.purpose, "outcome": outcome.as_str(),
                "amount_minor": payment.amount}),
        )
        .await?;
        tx.commit().await?;
        tracing::info!(payment = %id, outcome = outcome.as_str(), "payment settled");
        Ok(())
    }

    async fn settle_subscription(
        &self,
        payment: &Payment,
        link: &Link,
        request: &Request,
        customer: Uuid,
        subscription: Uuid,
    ) -> Result<(), StepError> {
        let mut tx = self.db().begin_system().await?;
        let direct = sqlx::query_scalar!(
            r#"SELECT status <> 'closed' AND reseller_id IS NULL AS "direct!"
               FROM customer.customers WHERE id = $1 FOR NO KEY UPDATE"#,
            customer
        )
        .fetch_one(tx.conn())
        .await?;
        sqlx::query!(
            "SELECT id FROM billing.subscriptions WHERE id = $1 FOR UPDATE",
            subscription
        )
        .fetch_one(tx.conn())
        .await?;
        let wanted = lock_request(tx.conn(), request.id).await?;
        if is_known(tx.conn(), &payment.id).await? {
            return Ok(());
        }
        let mut applies = wanted && direct;
        if applies {
            // Before, because starting a period withdraws what is still open.
            mark_paid(tx.conn(), request.id, link).await?;
            applies = subscriptions::paid(tx.conn(), request.id).await?;
            if !applies {
                sqlx::query!(
                    "UPDATE billing.payment_requests SET status = 'cancelled', paid_at = NULL
                     WHERE id = $1",
                    request.id
                )
                .execute(tx.conn())
                .await?;
            }
        }
        let outcome = if applies {
            Outcome::Applied
        } else {
            Outcome::Unapplied
        };
        let id = insert(tx.conn(), payment, Some(request), outcome).await?;
        if applies {
            papers::write(tx.conn(), Paper::Invoice, id).await?;
        } else {
            give_back(tx.conn(), id, payment.amount).await?;
        }
        // Moves along with the customer, so without the amount.
        record(
            tx.conn(),
            Action::PaymentReceived,
            ("payment", id),
            Tenant::Customer(CustomerId::from_uuid(customer)),
            json!({"purpose": request.purpose, "outcome": outcome.as_str()}),
        )
        .await?;
        tx.commit().await?;
        tracing::info!(payment = %id, outcome = outcome.as_str(), "payment settled");
        Ok(())
    }

    /// Money that does not fit. Nothing is credited; a person decides.
    async fn unmatched(
        &self,
        payment: &Payment,
        request: Option<&Request>,
    ) -> Result<(), StepError> {
        let mut tx = self.db().begin_system().await?;
        // One worker at a time writes payments that have no wallet to lock.
        sqlx::query!(
            "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))",
            payment.id
        )
        .fetch_one(tx.conn())
        .await?;
        if is_known(tx.conn(), &payment.id).await? {
            return Ok(());
        }
        let id = insert(tx.conn(), payment, request, Outcome::Unmatched).await?;
        record(
            tx.conn(),
            Action::PaymentUnmatched,
            ("payment", id),
            Tenant::Platform,
            json!({"provider_payment_id": payment.id, "amount_minor": payment.amount,
                "currency": payment.currency, "request": request.map(|r| r.id)}),
        )
        .await?;
        let text = format!(
            "The payment {} over {} (in {}) fits no request of the platform, so nothing was \
             credited. Look it up at Razorpay and pay it back there, or enter the amount by hand.\n\n\
             Payment on the platform: {id}\nRequest: {}",
            payment.id,
            rupees(payment.amount),
            payment.currency,
            request.map_or("unknown".to_owned(), |request| request.id.to_string()),
        );
        self.tell_staff(tx.conn(), "A payment could not be assigned", &text)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}

async fn is_known(conn: &mut PgConnection, payment: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM billing.payments
               WHERE provider = 'razorpay' AND provider_payment_id = $1) AS "known!""#,
        payment
    )
    .fetch_one(conn)
    .await
}

/// Whether a payment of it still counts: it was neither paid nor withdrawn.
/// One that came just after the end of the link does count.
async fn lock_request(conn: &mut PgConnection, request: Uuid) -> Result<bool, sqlx::Error> {
    let status = sqlx::query_scalar!(
        "SELECT status FROM billing.payment_requests WHERE id = $1 FOR UPDATE",
        request
    )
    .fetch_one(conn)
    .await?;
    Ok(!["paid", "cancelling", "cancelled"].contains(&status.as_str()))
}

async fn mark_paid(conn: &mut PgConnection, request: Uuid, link: &Link) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE billing.payment_requests
         SET status = 'paid', paid_at = now(), provider_ref = $2 WHERE id = $1",
        request,
        link.id
    )
    .execute(conn)
    .await?;
    Ok(())
}

async fn insert(
    conn: &mut PgConnection,
    payment: &Payment,
    request: Option<&Request>,
    outcome: Outcome,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO billing.payments (id, provider, provider_payment_id, request_id,
             buyer_reseller_id, buyer_customer_id, amount_minor, currency, outcome)
         VALUES ($1, 'razorpay', $2, $3, $4, $5, $6, $7, $8)",
        id,
        payment.id,
        request.map(|request| request.id),
        request.and_then(|request| request.reseller),
        request.and_then(|request| request.customer),
        payment.amount,
        payment.currency,
        outcome.as_str()
    )
    .execute(conn)
    .await?;
    Ok(id)
}

/// The payment gave nothing. Done by the refund lane.
async fn give_back(conn: &mut PgConnection, payment: Uuid, amount: i64) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO billing.refunds (id, payment_id, amount_minor, reason, status, note)
         VALUES ($1, $2, $3, 'unapplied', 'requested', 'Paid too late or twice')",
        Uuid::now_v7(),
        payment,
        amount
    )
    .execute(conn)
    .await?;
    Ok(())
}
