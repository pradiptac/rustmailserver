//! Paying back. The money of a top-up is first taken from the wallet, then the
//! provider is asked. It returns to the wallet only if the provider surely did
//! not pay it back.

use resellermail_audit::{Action, Event};
use resellermail_billing::{
    BillingError, documents, renew,
    wallet::{self, Entry, EntryKind, Posted},
};
use resellermail_core::{Client, CustomerId};
use resellermail_rbac::{Identity, Permission, RbacError, Tenant};
use serde_json::json;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    Payments, Refund,
    provider::{ProviderError, Refund as Found, RefundState, reference},
    settle::{lock_wallet, seller_of_wallet},
    view,
    work::{LEASE_SECONDS, StepError, Worker, backoff, limited, record, rupees},
};

/// The provider pays back at least one rupee.
const SMALLEST: i64 = 100;
/// For about 15 hours, the money of a payment that gave nothing is offered back
/// again if the provider refuses, for example because our account there is
/// empty.
const MAX_REFUSALS: i16 = 24;

pub struct RefundOrder<'a> {
    /// `None` for all that is left.
    pub amount: Option<i64>,
    pub note: Option<&'a str>,
    pub key: &'a str,
}

/// A payment as refunds and disputes need it.
pub(crate) struct Paid {
    pub id: Uuid,
    pub amount: i64,
    pub currency: String,
    pub outcome: String,
    pub reseller: Option<Uuid>,
    pub customer: Option<Uuid>,
}

impl Paid {
    /// The wallet that got the money.
    pub fn wallet(&self) -> Option<Uuid> {
        self.reseller.filter(|_| self.outcome == "applied")
    }
    pub fn tenant(&self) -> Tenant {
        match (self.reseller, self.customer) {
            (Some(id), _) => seller_of_wallet(id),
            (None, Some(id)) => Tenant::Customer(CustomerId::from_uuid(id)),
            (None, None) => Tenant::Platform,
        }
    }
    /// Entries of a customer have no amounts.
    pub fn amount_for_audit(&self, amount: i64) -> Option<i64> {
        self.customer.is_none().then_some(amount)
    }
}

fn invalid(field: &'static str, message: &'static str) -> BillingError {
    BillingError::Invalid { field, message }
}

impl Payments {
    /// Pays back what is left of a top-up, in full or in part. Only the platform
    /// can do that.
    pub async fn refund(
        &self,
        actor: &Identity,
        payment: Uuid,
        order: &RefundOrder<'_>,
        client: &Client,
    ) -> Result<Refund, BillingError> {
        actor.require(Permission::WalletsManage)?;
        if actor.tenant != Tenant::Platform {
            return Err(RbacError::MissingPermission(Permission::WalletsManage).into());
        }
        if !(1..=100).contains(&order.key.chars().count()) {
            return Err(invalid("Idempotency-Key", "Use 1 to 100 characters."));
        }
        let note = order.note.map(str::trim).filter(|note| !note.is_empty());
        if note.is_some_and(|n| n.chars().count() > 500 || n.chars().any(char::is_control)) {
            return Err(invalid("note", "Enter a note of up to 500 characters."));
        }
        if order.amount.is_some_and(|amount| amount < SMALLEST) {
            return Err(invalid("amount_minor", "The smallest refund is 1 rupee."));
        }
        let mut tx = self.begin(actor, Permission::WalletsManage).await?;
        let paid = sqlx::query_as!(
            Paid,
            "SELECT id, amount_minor AS amount, currency, outcome, buyer_reseller_id AS reseller,
                 buyer_customer_id AS customer
             FROM billing.payments WHERE id = $1",
            payment
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(BillingError::NotFound)?;
        let Some(reseller) = paid.wallet() else {
            return Err(BillingError::Conflict(
                "Only a top-up of a wallet can be paid back here.",
            ));
        };
        self.require_online()?;
        let mut tx = tx.into_system().await?;
        lock_wallet(tx.conn(), reseller).await?;
        let earlier = sqlx::query!(
            "SELECT id, amount_minor FROM billing.refunds WHERE payment_id = $1 AND request_key = $2",
            payment,
            order.key
        )
        .fetch_optional(tx.conn())
        .await?;
        if let Some(earlier) = earlier {
            if order.amount.is_some_and(|a| a != earlier.amount_minor) {
                return Err(BillingError::Conflict(
                    "This Idempotency-Key was already used for another amount.",
                ));
            }
            return view::refund(tx.conn(), earlier.id).await;
        }
        let state = sqlx::query!(
            r#"SELECT (SELECT coalesce(sum(amount_minor), 0)::bigint FROM billing.refunds
                       WHERE payment_id = $1 AND status <> 'refused') AS "refunded!",
                      (SELECT coalesce(sum(amount_minor), 0)::bigint FROM billing.disputes
                       WHERE payment_id = $1 AND status = 'lost') AS "lost!",
                      EXISTS (SELECT 1 FROM billing.disputes
                              WHERE payment_id = $1 AND status = 'open') AS "disputed!",
                      (SELECT balance_minor FROM reseller.reseller_wallets
                       WHERE reseller_id = $2) AS "balance!""#,
            payment,
            reseller
        )
        .fetch_one(tx.conn())
        .await?;
        if state.disputed {
            return Err(BillingError::Conflict(
                "The buyer has disputed this payment at its bank. Wait for the decision.",
            ));
        }
        let left = paid.amount - state.refunded - state.lost;
        let amount = order.amount.unwrap_or(left.min(state.balance));
        if left < SMALLEST {
            return Err(BillingError::Conflict("Nothing is left of this payment."));
        }
        if amount > left {
            return Err(BillingError::Conflict(
                "This is more than what is left of the payment.",
            ));
        }
        const TOO_LOW: BillingError =
            BillingError::Conflict("The wallet does not hold this much unused money.");
        if amount < SMALLEST {
            return Err(TOO_LOW);
        }
        let id = Uuid::now_v7();
        let entry = Entry {
            kind: EntryKind::Refund,
            amount,
            reference: &id.to_string(),
            description: "Payment returned",
            actor: Some(actor.user_id),
        };
        match wallet::post(tx.conn(), reseller, &entry).await? {
            Posted::Done => {}
            Posted::Insufficient => return Err(TOO_LOW),
            Posted::Repeated => return Err(BillingError::Data("ledger entry of a new refund")),
        }
        sqlx::query!(
            "INSERT INTO billing.refunds (id, payment_id, amount_minor, reason, status, note,
                 request_key, created_by)
             VALUES ($1, $2, $3, 'request', 'requested', $4, $5, $6)",
            id,
            payment,
            amount,
            note,
            order.key,
            actor.user_id.as_uuid()
        )
        .execute(tx.conn())
        .await?;
        let event = Event {
            action: Action::RefundRequested,
            actor: Some(actor.user_id),
            resource: ("payment", payment),
            tenant: paid.tenant(),
            client: Some(client),
            detail: json!({"refund": id, "amount_minor": amount}),
        };
        resellermail_audit::record(tx.conn(), event).await?;
        let refund = view::refund(tx.conn(), id).await?;
        tx.commit().await?;
        Ok(refund)
    }
}

struct Claimed {
    id: Uuid,
    amount: i64,
    reason: String,
    status: String,
    payment: String,
    failures: i16,
    age: f64,
    next_run_at: OffsetDateTime,
    attempted: bool,
}

struct Row {
    id: Uuid,
    amount: i64,
    reason: String,
    status: String,
}

impl Worker {
    pub(crate) async fn run_refund(&self) -> Result<bool, sqlx::Error> {
        let mut tx = self.db().begin_system().await?;
        let claimed = sqlx::query_as!(
            Claimed,
            r#"WITH due AS (
                 SELECT id, leased_until IS NOT NULL OR failures > 0 AS attempted
                 FROM billing.refunds
                 WHERE status IN ('requested', 'pending') AND next_run_at <= now()
                   AND (leased_until IS NULL OR leased_until <= now())
                 ORDER BY next_run_at LIMIT 1 FOR UPDATE SKIP LOCKED
             )
             UPDATE billing.refunds r SET leased_until = now() + make_interval(secs => $1)
             FROM due, billing.payments p WHERE r.id = due.id AND p.id = r.payment_id
             RETURNING r.id, r.amount_minor AS amount, r.reason, r.status,
                 p.provider_payment_id AS payment, r.failures, r.next_run_at,
                 due.attempted AS "attempted!",
                 extract(epoch FROM now() - r.created_at)::float8 AS "age!""#,
            LEASE_SECONDS
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        let Some(refund) = claimed else {
            return Ok(false);
        };
        let (next, error) = match limited(self.refund_step(&refund)).await {
            Ok(()) if refund.age < 3600.0 => (600.0, None),
            Ok(()) => (6.0 * 3600.0, None),
            Err(error) => {
                tracing::warn!(refund = %refund.id, %error, failures = refund.failures + 1,
                    "refund failed");
                (backoff(refund.failures, refund.id), Some(error.kind()))
            }
        };
        let mut tx = self.db().begin_system().await?;
        sqlx::query!(
            "UPDATE billing.refunds SET
                 leased_until = NULL,
                 next_run_at = CASE WHEN next_run_at = $2
                                    THEN now() + make_interval(secs => $3) ELSE next_run_at END,
                 failures = CASE WHEN $4::text IS NULL THEN 0 ELSE least(failures + 1, 1000) END,
                 last_error = $4
             WHERE id = $1",
            refund.id,
            refund.next_run_at,
            next,
            error
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    async fn refund_step(&self, refund: &Claimed) -> Result<(), StepError> {
        if refund.status == "pending" || refund.attempted {
            self.sync_refunds(&refund.payment).await?;
            if self.refund_status(refund.id).await? != "requested" {
                return Ok(());
            }
        }
        let asked = self
            .provider
            .refund(&refund.payment, refund.amount, refund.id);
        match asked.await {
            Ok(found) => {
                self.note_refund(&refund.payment, &found, Some(refund.id))
                    .await
            }
            Err(ProviderError::Refused(why)) => {
                // Perhaps it was done by an earlier call that got no answer.
                let found = self.provider.refunds(&refund.payment).await?;
                let ours = reference(refund.id);
                if found.iter().any(|f| f.receipt.as_deref() == Some(&ours)) {
                    return self.sync_refunds(&refund.payment).await;
                }
                let returned = found.iter().filter(|f| f.state != RefundState::Failed);
                let returned: i64 = returned.map(|f| f.amount).fold(0, i64::saturating_add);
                // Our own promise is kept for longer than a person waits.
                if refund.reason == "unapplied"
                    && returned == 0
                    && refund.failures + 1 < MAX_REFUSALS
                {
                    return Err(ProviderError::Refused(why).into());
                }
                tracing::warn!(refund = %refund.id, why, "refund refused");
                self.refuse(&refund.payment, refund.id).await
            }
            Err(error) => Err(error.into()),
        }
    }

    async fn refund_status(&self, id: Uuid) -> Result<String, sqlx::Error> {
        let mut tx = self.db().begin_system().await?;
        sqlx::query_scalar!("SELECT status FROM billing.refunds WHERE id = $1", id)
            .fetch_one(tx.conn())
            .await
    }

    /// Brings our refunds of a payment in line with those of the provider, also
    /// those that somebody made there.
    pub(crate) async fn sync_refunds(&self, payment: &str) -> Result<(), StepError> {
        for refund in self.provider.refunds(payment).await? {
            self.note_refund(payment, &refund, None).await?;
        }
        Ok(())
    }

    pub(crate) async fn paid(&self, payment: &str) -> Result<Option<Paid>, sqlx::Error> {
        let mut tx = self.db().begin_system().await?;
        sqlx::query_as!(
            Paid,
            "SELECT id, amount_minor AS amount, currency, outcome, buyer_reseller_id AS reseller,
                 buyer_customer_id AS customer
             FROM billing.payments WHERE provider = 'razorpay' AND provider_payment_id = $1",
            payment
        )
        .fetch_optional(tx.conn())
        .await
    }

    /// `own`: the refund whose call returned this.
    async fn note_refund(
        &self,
        payment: &str,
        found: &Found,
        own: Option<Uuid>,
    ) -> Result<(), StepError> {
        let paid = self
            .paid(payment)
            .await?
            .ok_or(BillingError::Data("refund of an unknown payment"))?;
        let mut tx = self.db().begin_system().await?;
        lock_money(tx.conn(), &paid, found.state == RefundState::Failed).await?;
        let own = own.or_else(|| {
            let id = Uuid::try_parse(found.receipt.as_deref()?).ok()?;
            (Some(reference(id)) == found.receipt).then_some(id)
        });
        // The ID of the provider counts more than what the receipt says.
        let row = sqlx::query_as!(
            Row,
            "SELECT id, amount_minor AS amount, reason, status FROM billing.refunds
             WHERE payment_id = $1 AND (provider_refund_id = $2
                 OR (id = $3 AND provider_refund_id IS NULL AND status = 'requested'))
             ORDER BY provider_refund_id NULLS LAST LIMIT 1 FOR UPDATE",
            paid.id,
            found.id,
            own
        )
        .fetch_optional(tx.conn())
        .await?;
        let row = match row {
            Some(row) => row,
            // Nothing was paid back, and nobody here waits for it.
            None if found.state == RefundState::Failed => return Ok(()),
            None => self.external(tx.conn(), &paid, found).await?,
        };
        if row.amount != found.amount {
            return Err(ProviderError::Unclear("a refund over another amount").into());
        }
        let before = row.status.as_str();
        if ["done", "refused"].contains(&before) {
            if (before == "done") != (found.state == RefundState::Done) {
                tracing::error!(refund = %row.id, before,
                    "the provider changed its mind about a refund");
            }
            return Ok(());
        }
        let status = match found.state {
            RefundState::Pending => "pending",
            RefundState::Done => "done",
            RefundState::Failed => "refused",
        };
        sqlx::query!(
            "UPDATE billing.refunds SET status = $2, provider_refund_id = $3,
                 finished_at = CASE WHEN $2 IN ('done', 'refused') THEN now() END
             WHERE id = $1",
            row.id,
            status,
            found.id
        )
        .execute(tx.conn())
        .await?;
        if found.state != RefundState::Pending {
            self.finish(tx.conn(), &paid, &row, found.state == RefundState::Done)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// The provider certainly did not do it.
    async fn refuse(&self, payment: &str, id: Uuid) -> Result<(), StepError> {
        let paid = self
            .paid(payment)
            .await?
            .ok_or(BillingError::Data("refund of an unknown payment"))?;
        let mut tx = self.db().begin_system().await?;
        lock_money(tx.conn(), &paid, true).await?;
        let row = sqlx::query_as!(
            Row,
            "UPDATE billing.refunds SET status = 'refused', finished_at = now()
             WHERE id = $1 AND status = 'requested'
             RETURNING id, amount_minor AS amount, reason, status",
            id
        )
        .fetch_optional(tx.conn())
        .await?;
        if let Some(row) = row {
            self.finish(tx.conn(), &paid, &row, false).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Notes a refund that was made at the provider, and takes it from the
    /// wallet. The money is gone, so the balance may become negative.
    async fn external(
        &self,
        conn: &mut PgConnection,
        paid: &Paid,
        found: &Found,
    ) -> Result<Row, StepError> {
        let id = Uuid::now_v7();
        sqlx::query!(
            "INSERT INTO billing.refunds (id, payment_id, amount_minor, reason, status,
                 provider_refund_id)
             VALUES ($1, $2, $3, 'external', 'pending', $4)",
            id,
            paid.id,
            found.amount,
            found.id
        )
        .execute(&mut *conn)
        .await?;
        let taken = take_back(conn, paid, found.amount, id, EntryKind::Refund).await?;
        record(
            conn,
            Action::RefundRequested,
            ("payment", paid.id),
            paid.tenant(),
            json!({"refund": id, "external": true,
                "amount_minor": paid.amount_for_audit(found.amount)}),
        )
        .await?;
        if paid.outcome == "applied" {
            let text = format!(
                "{} of the payment {} were paid back directly at Razorpay. {}",
                rupees(found.amount),
                paid.id,
                taken_text(paid, found.amount, taken)
            );
            self.tell_staff(conn, "A payment was paid back at Razorpay", &text)
                .await?;
        }
        Ok(Row {
            id,
            amount: found.amount,
            reason: "external".into(),
            status: "pending".into(),
        })
    }

    async fn finish(
        &self,
        conn: &mut PgConnection,
        paid: &Paid,
        row: &Row,
        done: bool,
    ) -> Result<(), StepError> {
        if done {
            documents::for_refund(conn, row.id).await?;
        } else {
            return_to_wallet(conn, paid, row.id, EntryKind::RefundReturned).await?;
            let text = format!(
                "Razorpay did not pay back {} of the payment {}. It is not tried again. {}",
                rupees(row.amount),
                paid.id,
                if paid.wallet().is_some() {
                    "The amount is back in the wallet."
                } else {
                    "The buyer is still owed this money, unless it was paid back in another way."
                }
            );
            self.tell_staff(conn, "A refund was refused", &text).await?;
        }
        record(
            conn,
            Action::RefundFinished,
            ("payment", paid.id),
            paid.tenant(),
            json!({"refund": row.id, "reason": row.reason,
                "outcome": if done { "done" } else { "refused" },
                "amount_minor": paid.amount_for_audit(row.amount)}),
        )
        .await?;
        Ok(())
    }
}

/// Locks what a refund or dispute of this payment changes, so that one at a time
/// is worked on. `returns`: money may go back into the wallet.
pub(crate) async fn lock_money(
    conn: &mut PgConnection,
    paid: &Paid,
    returns: bool,
) -> Result<(), StepError> {
    match paid.wallet() {
        Some(reseller) => {
            if returns {
                renew::wake(conn, reseller).await?;
            }
            lock_wallet(conn, reseller).await?;
        }
        None => {
            sqlx::query!(
                "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))",
                paid.id.to_string()
            )
            .fetch_one(conn)
            .await?;
        }
    }
    Ok(())
}

/// Takes money from the wallet that the provider took from us, and returns how
/// much. Never more than the payment brought, because the provider may report
/// the same loss as a dispute and as a refund.
pub(crate) async fn take_back(
    conn: &mut PgConnection,
    paid: &Paid,
    amount: i64,
    reference: Uuid,
    kind: EntryKind,
) -> Result<i64, StepError> {
    let Some(reseller) = paid.wallet() else {
        return Ok(0);
    };
    let taken = sqlx::query_scalar!(
        r#"SELECT coalesce(sum(debit_minor - credit_minor), 0)::bigint AS "taken!"
           FROM reseller.wallet_ledger
           WHERE reseller_id = $1
             AND kind IN ('refund', 'refund_returned', 'dispute', 'dispute_returned')
             AND reference IN (SELECT id::text FROM billing.refunds WHERE payment_id = $2
                               UNION ALL
                               SELECT id::text FROM billing.disputes WHERE payment_id = $2)"#,
        reseller,
        paid.id
    )
    .fetch_one(&mut *conn)
    .await?;
    let amount = amount.min(paid.amount - taken);
    if amount <= 0 {
        return Ok(0);
    }
    let reference = reference.to_string();
    let description = match kind {
        EntryKind::Dispute => "Disputed payment lost",
        _ => "Payment returned at the payment provider",
    };
    let entry = |kind| Entry {
        kind,
        amount,
        reference: &reference,
        description,
        actor: None,
    };
    if wallet::post(conn, reseller, &entry(kind)).await? == Posted::Insufficient {
        // The only kind that goes below zero.
        wallet::post(conn, reseller, &entry(EntryKind::Dispute)).await?;
    }
    Ok(amount)
}

/// Undoes what was taken under this reference. Repeating it has no effect.
pub(crate) async fn return_to_wallet(
    conn: &mut PgConnection,
    paid: &Paid,
    reference: Uuid,
    kind: EntryKind,
) -> Result<i64, StepError> {
    let Some(reseller) = paid.wallet() else {
        return Ok(0);
    };
    let reference = reference.to_string();
    let taken = sqlx::query_scalar!(
        r#"SELECT coalesce(sum(debit_minor - credit_minor), 0)::bigint AS "taken!"
           FROM reseller.wallet_ledger WHERE reseller_id = $1 AND reference = $2
             AND kind IN ('refund', 'refund_returned', 'dispute', 'dispute_returned')"#,
        reseller,
        reference
    )
    .fetch_one(&mut *conn)
    .await?;
    if taken <= 0 {
        return Ok(0);
    }
    let entry = Entry {
        kind,
        amount: taken,
        reference: &reference,
        description: match kind {
            EntryKind::DisputeReturned => "Dispute decided for you",
            _ => "Refund was not possible",
        },
        actor: None,
    };
    wallet::post(conn, reseller, &entry).await?;
    Ok(taken)
}

pub(crate) fn taken_text(paid: &Paid, amount: i64, taken: i64) -> String {
    if paid.wallet().is_none() {
        return "No wallet is concerned: check what the buyer got for this payment.".into();
    }
    let rest = if taken < amount {
        " That is less, because the rest was taken before. Compare it with Razorpay."
    } else {
        ""
    };
    format!("{} were taken from the wallet.{rest}", rupees(taken))
}
