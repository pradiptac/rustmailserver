use resellermail_audit::Action;
use resellermail_billing::wallet::EntryKind;
use serde_json::json;
use uuid::Uuid;

use crate::{
    razorpay::{DisputeNotice, DisputeState},
    refunds::{lock_money, return_to_wallet, take_back, taken_text},
    work::{StepError, Worker, record, rupees},
};

impl Worker {
    /// The provider offers no way to ask for a dispute that we have confirmed,
    /// so the signed notification has to do. Whoever could forge one can only
    /// take money away from a wallet, or give back what a dispute took before.
    pub(crate) async fn dispute(
        &self,
        notice: &DisputeNotice,
        last: bool,
    ) -> Result<(), StepError> {
        if self.paid(&notice.payment).await?.is_none() {
            self.sync_payment(&notice.payment, false, last).await?;
        }
        let Some(paid) = self.paid(&notice.payment).await? else {
            tracing::warn!(
                dispute = notice.id,
                "dispute about a payment that never arrived"
            );
            return Ok(());
        };
        let mut tx = self.db().begin_system().await?;
        lock_money(tx.conn(), &paid, notice.state == DisputeState::Won).await?;
        let added = sqlx::query!(
            "INSERT INTO billing.disputes (id, provider_dispute_id, payment_id, amount_minor,
                 status) VALUES ($1, $2, $3, $4, 'open')
             ON CONFLICT (provider_dispute_id) DO NOTHING",
            Uuid::now_v7(),
            notice.id,
            paid.id,
            notice.amount
        )
        .execute(tx.conn())
        .await?
        .rows_affected()
            == 1;
        let known = sqlx::query!(
            "SELECT id, payment_id, status FROM billing.disputes
             WHERE provider_dispute_id = $1 FOR UPDATE",
            notice.id
        )
        .fetch_one(tx.conn())
        .await?;
        let state = notice.state;
        // Notifications come in any order: what is decided does not open again.
        let changes = known.payment_id == paid.id
            && match (known.status.as_str(), state) {
                ("open", DisputeState::Open) => added,
                ("open", _) => true,
                ("closed", DisputeState::Won | DisputeState::Lost)
                | ("lost", DisputeState::Won) => true,
                ("won", DisputeState::Lost) => {
                    tracing::error!(dispute = %known.id,
                        "a dispute that was won is reported as lost; look at the provider");
                    false
                }
                _ => false,
            };
        if !changes {
            return Ok(());
        }
        sqlx::query!(
            "UPDATE billing.disputes SET status = $2, amount_minor = $3, updated_at = now()
             WHERE id = $1",
            known.id,
            state.as_str(),
            notice.amount
        )
        .execute(tx.conn())
        .await?;
        let consequence = match state {
            DisputeState::Open => {
                "Answer it at Razorpay before its deadline, or it is lost.".to_owned()
            }
            DisputeState::Closed => "No money moved.".to_owned(),
            DisputeState::Won => {
                let back = return_to_wallet(tx.conn(), &paid, known.id, EntryKind::DisputeReturned)
                    .await?;
                format!("{} went back to the wallet.", rupees(back))
            }
            DisputeState::Lost if notice.currency == paid.currency => {
                let amount = notice.amount;
                let taken =
                    take_back(tx.conn(), &paid, amount, known.id, EntryKind::Dispute).await?;
                taken_text(&paid, amount, taken)
            }
            DisputeState::Lost => {
                "It is in another currency, so nothing was taken. Enter it by hand.".to_owned()
            }
        };
        record(
            tx.conn(),
            Action::PaymentDisputed,
            ("payment", paid.id),
            paid.tenant(),
            json!({"dispute": known.id, "state": state.as_str(),
                "amount_minor": paid.amount_for_audit(notice.amount)}),
        )
        .await?;
        let text = format!(
            "The dispute {} about the payment {} over {} is now: {}. {consequence}",
            notice.id,
            paid.id,
            rupees(notice.amount),
            state.as_str()
        );
        self.tell_staff(tx.conn(), "A payment is disputed", &text)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}
