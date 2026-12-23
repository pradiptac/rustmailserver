//! Collecting money online: payment links, what happens when one is paid, and
//! paying back.
//!
//! The API only stores what the provider reports ([`Payments::receive`]) and
//! what users ask for. The billing worker ([`Worker`]), the only process with
//! the key of the provider, does the rest. It takes a notification as a hint and
//! asks the provider what is true: the secret of the notifications lies in a
//! process that faces the internet, and whoever gets it must not be able to
//! credit money. This also makes order and repetition irrelevant, and the same
//! code finds payments whose notification was lost.
//!
//! Locks as in `resellermail_billing::charge`: customer, subscription,
//! resellers, wallets, then payment request, refund or dispute.

mod disputes;
mod http;
mod links;
mod provider;
mod razorpay;
mod refunds;
mod settle;
mod view;
mod webhook;
mod work;

pub use provider::{
    Link, LinkState, NewLink, Payment as ProviderPayment, PaymentProvider, ProviderError,
    Refund as ProviderRefund, RefundState,
};
pub use razorpay::{RAZORPAY_API, Razorpay};
pub use refunds::RefundOrder;
pub use view::{Outcome, Payment, PaymentFilter, PaymentRequest, Refund, RequestStatus};
pub use webhook::{Refusal, WebhookSecrets};
pub use work::{Lane, Worker};

use std::sync::Arc;

use resellermail_auth::Auth;
use resellermail_billing::BillingError;
use resellermail_rbac::{Identity, Permission, ScopedTx};

/// What the API does with payments.
#[derive(Clone)]
pub struct Payments {
    auth: Arc<Auth>,
    secrets: Option<Arc<WebhookSecrets>>,
}

impl Payments {
    /// Without `secrets`, nothing can be paid online: nobody would tell us.
    pub fn new(auth: Arc<Auth>, secrets: Option<WebhookSecrets>) -> Self {
        Self {
            auth,
            secrets: secrets.map(Arc::new),
        }
    }

    /// Call this before asking somebody for money online.
    pub fn require_online(&self) -> Result<(), BillingError> {
        match self.secrets {
            Some(_) => Ok(()),
            None => Err(BillingError::Conflict(
                "Online payment is not set up on this platform.",
            )),
        }
    }

    async fn begin(&self, actor: &Identity, needs: Permission) -> Result<ScopedTx, BillingError> {
        actor.require(needs)?;
        Ok(self.auth.db().begin(actor.scope()).await?)
    }
}
