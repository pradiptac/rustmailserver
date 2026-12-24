use async_trait::async_trait;
use time::OffsetDateTime;
use uuid::Uuid;

/// What went wrong, and above all whether the provider did something.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    /// The provider said no and did nothing. Its own words, shortened.
    #[error("the payment provider refused: {0}")]
    Refused(String),
    /// Our key is wrong or was withdrawn. Nothing was done.
    #[error("the payment provider refuses our key")]
    WrongKey,
    /// Not the fault of the request: too many requests. Nothing was done.
    #[error("the payment provider does not accept calls now: {0}")]
    NotNow(&'static str),
    /// The same or another call about this is still being worked on.
    #[error("the payment provider is still working on it")]
    InProgress,
    /// No answer from the provider itself. It may have been done.
    #[error("the payment provider cannot be reached: {0}")]
    Unreachable(&'static str),
    /// An answer that cannot be understood. It may have been done.
    #[error("no clear answer from the payment provider: {0}")]
    Unclear(&'static str),
    #[error("payment provider: {0}")]
    Invalid(&'static str),
}

pub struct NewLink<'a> {
    /// Unique at the provider: a second link with it is refused.
    pub reference: &'a str,
    pub amount: i64,
    /// Shown to whoever pays.
    pub description: &'a str,
    pub expires_at: OffsetDateTime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkState {
    Open,
    Paid,
    Expired,
    Cancelled,
}

/// A page on which one amount can be paid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub id: String,
    pub reference: Option<String>,
    pub amount: i64,
    pub currency: String,
    pub state: LinkState,
    pub url: String,
    pub(crate) order: Option<String>,
    /// IDs of its payments. Only complete in [`PaymentProvider::link`].
    pub payments: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Payment {
    pub id: String,
    pub amount: i64,
    pub currency: String,
    /// The money arrived, even if it was paid back later.
    pub captured: bool,
    pub refunded: i64,
    pub(crate) order: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefundState {
    Pending,
    Done,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refund {
    pub id: String,
    pub amount: i64,
    pub state: RefundState,
    /// Our ID, if we asked for it.
    pub receipt: Option<String>,
}

/// Whoever collects money online. No call contains the name or an address of a
/// buyer.
#[async_trait]
pub trait PaymentProvider: Send + Sync {
    /// Not repeatable: after an unclear answer use [`Self::find_link`].
    async fn create_link(&self, link: &NewLink<'_>) -> Result<Link, ProviderError>;
    async fn find_link(&self, reference: &str) -> Result<Option<Link>, ProviderError>;
    async fn link(&self, id: &str) -> Result<Link, ProviderError>;
    /// Refused if it was paid, expired or cancelled before.
    async fn cancel_link(&self, id: &str) -> Result<(), ProviderError>;
    /// `None` if the provider knows no link that this payment belongs to.
    async fn link_of(&self, payment: &Payment) -> Result<Option<Link>, ProviderError>;
    async fn payment(&self, id: &str) -> Result<Payment, ProviderError>;
    /// All payments that were begun in this time.
    async fn payments_between(
        &self,
        from: OffsetDateTime,
        to: OffsetDateTime,
    ) -> Result<Vec<Payment>, ProviderError>;
    /// Payments of which something was paid back in this time.
    async fn refunded_between(
        &self,
        from: OffsetDateTime,
        to: OffsetDateTime,
    ) -> Result<Vec<String>, ProviderError>;
    /// The same `id` with the same amount never pays back twice.
    async fn refund(&self, payment: &str, amount: i64, id: Uuid) -> Result<Refund, ProviderError>;
    /// All refunds of a payment, whoever asked for them.
    async fn refunds(&self, payment: &str) -> Result<Vec<Refund>, ProviderError>;
}

/// How we name something at the provider: 32 characters.
pub(crate) fn reference(id: Uuid) -> String {
    id.simple().to_string()
}
