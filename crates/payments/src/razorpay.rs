//! Razorpay's API for payment links, payments and refunds.
//!
//! Endpoints, fields and errors are those of Razorpay's documentation for India.
//! Its samples differ in many places (`notes` is an object, a list or null), so
//! only what is needed is read. `samples/` has them word for word.

use std::time::Duration;

use async_trait::async_trait;
use reqwest::{RequestBuilder, StatusCode};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::{Value, json};
use time::OffsetDateTime;
use url::Url;
use uuid::Uuid;

use crate::{
    http,
    provider::{
        Link, LinkState, NewLink, Payment, PaymentProvider, ProviderError, Refund, RefundState,
        reference,
    },
};

pub const RAZORPAY_API: &str = "https://api.razorpay.com/v1";

const MAX_BODY: usize = 2 * 1024 * 1024;
const REFUNDS_PER_PAGE: usize = 100;
const MAX_PAGES: usize = 10;
/// The documented maximum of both lists.
const PER_PAGE: usize = 100;
/// Of the payments since a restore: a million would take days.
const MAX_LIST_PAGES: usize = 1_000;
const MAX_MESSAGE: usize = 200;

pub struct Razorpay {
    http: reqwest::Client,
    base: Url,
    key_id: String,
    key_secret: SecretString,
}

#[derive(Deserialize)]
struct Failure {
    error: FailureDetail,
}

#[derive(Deserialize)]
struct FailureDetail {
    #[serde(default)]
    description: Option<String>,
}

#[derive(Deserialize)]
struct LinkAnswer {
    id: String,
    amount: i64,
    currency: String,
    status: String,
    #[serde(default)]
    short_url: Option<String>,
    #[serde(default)]
    reference_id: Option<String>,
    #[serde(default)]
    order_id: Option<String>,
    #[serde(default, deserialize_with = "list_or_nothing")]
    payments: Vec<LinkPayment>,
}

#[derive(Deserialize)]
struct LinkPayment {
    payment_id: String,
}

#[derive(Deserialize)]
struct Links {
    payment_links: Vec<LinkAnswer>,
}

#[derive(Deserialize)]
struct PaymentAnswer {
    id: String,
    amount: i64,
    currency: String,
    status: String,
    #[serde(default)]
    captured: Option<bool>,
    #[serde(default)]
    amount_refunded: Option<i64>,
    #[serde(default)]
    order_id: Option<String>,
}

#[derive(Deserialize)]
struct RefundAnswer {
    id: String,
    amount: i64,
    payment_id: String,
    status: String,
    #[serde(default)]
    receipt: Option<String>,
}

#[derive(Deserialize)]
struct Refunds {
    items: Vec<RefundAnswer>,
}

#[derive(Deserialize)]
struct Page<T> {
    items: Vec<T>,
}

#[derive(Deserialize)]
struct RefundOf {
    payment_id: String,
}

/// `null`, `[]` or a list, depending on the call.
fn list_or_nothing<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<LinkPayment>, D::Error> {
    Ok(Option::deserialize(from)?.unwrap_or_default())
}

impl TryFrom<LinkAnswer> for Link {
    type Error = ProviderError;
    fn try_from(link: LinkAnswer) -> Result<Self, ProviderError> {
        let state = match link.status.as_str() {
            "created" | "issued" => LinkState::Open,
            // Cannot happen: our links have to be paid at once.
            "paid" | "partially_paid" => LinkState::Paid,
            "expired" => LinkState::Expired,
            "cancelled" => LinkState::Cancelled,
            _ => return Err(ProviderError::Unclear("unknown status of a link")),
        };
        // People follow it, so it must be a web address.
        let url = link.short_url.unwrap_or_default();
        let fits = url.len() <= 500 && Url::parse(&url).is_ok_and(|url| http::is_protected(&url));
        if state == LinkState::Open && !fits {
            return Err(ProviderError::Unclear("a link without an address"));
        }
        Ok(Self {
            id: known_id(link.id)?,
            reference: link.reference_id,
            amount: link.amount,
            currency: link.currency,
            state,
            url,
            order: link.order_id,
            payments: link
                .payments
                .into_iter()
                .map(|payment| known_id(payment.payment_id))
                .collect::<Result<_, _>>()?,
        })
    }
}

impl TryFrom<PaymentAnswer> for Payment {
    type Error = ProviderError;
    fn try_from(payment: PaymentAnswer) -> Result<Self, ProviderError> {
        // `refunded` without `captured` is a payment that never arrived.
        let captured = match payment.status.as_str() {
            "captured" => true,
            "refunded" => payment.captured == Some(true),
            "created" | "authorized" | "failed" => false,
            _ => return Err(ProviderError::Unclear("unknown status of a payment")),
        };
        if payment.amount <= 0 || payment.currency.len() != 3 {
            return Err(ProviderError::Unclear("amount of a payment"));
        }
        Ok(Self {
            id: known_id(payment.id)?,
            amount: payment.amount,
            currency: payment.currency,
            captured,
            refunded: payment.amount_refunded.unwrap_or_default(),
            order: payment.order_id,
        })
    }
}

impl RefundAnswer {
    fn read(self, payment: &str) -> Result<Refund, ProviderError> {
        if self.payment_id != payment || self.amount <= 0 {
            return Err(ProviderError::Unclear("a refund of something else"));
        }
        Ok(Refund {
            id: known_id(self.id)?,
            amount: self.amount,
            state: match self.status.as_str() {
                "pending" => RefundState::Pending,
                "processed" => RefundState::Done,
                "failed" => RefundState::Failed,
                _ => return Err(ProviderError::Unclear("unknown status of a refund")),
            },
            receipt: self.receipt,
        })
    }
}

/// IDs become part of addresses.
fn is_id(id: &str) -> bool {
    (1..=100).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn known_id(id: String) -> Result<String, ProviderError> {
    if is_id(&id) {
        Ok(id)
    } else {
        Err(ProviderError::Unclear("invalid ID"))
    }
}

impl Razorpay {
    /// `base_url` is normally [`RAZORPAY_API`]. Uses the proxy of the
    /// environment, through which the connection stays encrypted.
    pub fn new(
        base_url: &str,
        key_id: &str,
        key_secret: SecretString,
    ) -> Result<Self, ProviderError> {
        Self::build(base_url, key_id, key_secret, true, Duration::from_secs(20))
    }

    /// For tests.
    pub fn without_proxy(
        base_url: &str,
        key_id: &str,
        key_secret: SecretString,
        timeout: Duration,
    ) -> Result<Self, ProviderError> {
        Self::build(base_url, key_id, key_secret, false, timeout)
    }

    fn build(
        base_url: &str,
        key_id: &str,
        key_secret: SecretString,
        system_proxy: bool,
        timeout: Duration,
    ) -> Result<Self, ProviderError> {
        let base =
            Url::parse(base_url).map_err(|_| ProviderError::Invalid("not an API address"))?;
        if !http::is_protected(&base) {
            return Err(ProviderError::Invalid("the API address must be HTTPS"));
        }
        if !is_id(key_id) || key_secret.expose_secret().is_empty() {
            return Err(ProviderError::Invalid("the key is incomplete"));
        }
        Ok(Self {
            http: http::client(timeout, system_proxy)
                .map_err(|_| ProviderError::Invalid("HTTP client setup failed"))?,
            base,
            key_id: key_id.to_owned(),
            key_secret,
        })
    }

    fn url(&self, path: &[&str], query: &[(&str, &str)]) -> Result<Url, ProviderError> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|()| ProviderError::Invalid("not an API address"))?
            .pop_if_empty()
            .extend(path);
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        Ok(url)
    }

    /// The status decides first: a 429 also carries the code
    /// `BAD_REQUEST_ERROR`. Bodies are not logged, they have personal data.
    async fn call<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T, ProviderError> {
        let response = request
            .basic_auth(&self.key_id, Some(self.key_secret.expose_secret()))
            .send()
            .await
            .map_err(|e| http::unreachable(&e))?;
        let status = response.status();
        tracing::debug!(status = status.as_u16(), "Razorpay call");
        match status {
            StatusCode::UNAUTHORIZED => return Err(ProviderError::NotNow("wrong key")),
            StatusCode::TOO_MANY_REQUESTS => {
                return Err(ProviderError::NotNow("too many requests"));
            }
            StatusCode::CONFLICT => return Err(ProviderError::InProgress),
            _ if status.is_success() || status.is_client_error() => {}
            _ => return Err(ProviderError::Unreachable("server error")),
        }
        let body = http::read_body(response, MAX_BODY).await?;
        if status.is_client_error() {
            // Without its envelope the answer comes from something in between.
            let failure = serde_json::from_slice::<Failure>(&body)
                .map_err(|_| ProviderError::Unreachable("an error that is not documented"))?;
            let text = failure.error.description.unwrap_or_default();
            if text.to_lowercase().contains("in progress") {
                return Err(ProviderError::InProgress);
            }
            return Err(ProviderError::Refused(clean(&text)));
        }
        serde_json::from_slice(&body)
            .map_err(|_| ProviderError::Unclear("not the documented answer"))
    }

    /// Everything of a list with a time. The order is not documented, so nothing relies
    /// on it: `to` is fixed, and what comes twice does no harm.
    async fn between<T: DeserializeOwned>(
        &self,
        list: &str,
        from: OffsetDateTime,
        to: OffsetDateTime,
    ) -> Result<Vec<T>, ProviderError> {
        let mut all = Vec::new();
        for page in 0..MAX_LIST_PAGES {
            let query = [
                ("from", from.unix_timestamp().to_string()),
                ("to", to.unix_timestamp().to_string()),
                ("count", PER_PAGE.to_string()),
                ("skip", (page * PER_PAGE).to_string()),
            ];
            let query = query
                .each_ref()
                .map(|(name, value)| (*name, value.as_str()));
            let url = self.url(&[list], &query)?;
            let answer: Page<T> = self.call(self.http.get(url)).await?;
            let full = answer.items.len() >= PER_PAGE;
            all.extend(answer.items);
            if !full {
                return Ok(all);
            }
        }
        Err(ProviderError::Unclear("too many payments in this time"))
    }

    async fn links(&self, filter: (&str, &str)) -> Result<Vec<Link>, ProviderError> {
        let url = self.url(&["payment_links", ""], &[filter])?;
        let links: Links = self.call(self.http.get(url)).await?;
        // Old links of others may look odd; ours do not.
        Ok(links
            .payment_links
            .into_iter()
            .filter_map(|link| Link::try_from(link).ok())
            .collect())
    }
}

fn clean(text: &str) -> String {
    let text = text.chars().filter(|c| !c.is_control());
    text.take(MAX_MESSAGE).collect()
}

fn checked(id: &str) -> Result<&str, ProviderError> {
    if is_id(id) {
        Ok(id)
    } else {
        Err(ProviderError::Invalid("not an ID of the provider"))
    }
}

#[async_trait]
impl PaymentProvider for Razorpay {
    async fn create_link(&self, link: &NewLink<'_>) -> Result<Link, ProviderError> {
        let body = json!({
            "amount": link.amount,
            "currency": "INR",
            "accept_partial": false,
            "reference_id": link.reference,
            "description": link.description,
            "expire_by": link.expires_at.unix_timestamp(),
            // Buyers get the address from us.
            "notify": {"sms": false, "email": false},
            "reminder_enable": false,
        });
        let url = self.url(&["payment_links", ""], &[])?;
        let made: LinkAnswer = self.call(self.http.post(url).json(&body)).await?;
        made.try_into()
    }

    async fn find_link(&self, reference: &str) -> Result<Option<Link>, ProviderError> {
        let links = self.links(("reference_id", reference)).await?;
        // A filter that is ignored must not hand us somebody else's link.
        Ok(links
            .into_iter()
            .find(|link| link.reference.as_deref() == Some(reference)))
    }

    async fn link(&self, id: &str) -> Result<Link, ProviderError> {
        let url = self.url(&["payment_links", checked(id)?], &[])?;
        let link: LinkAnswer = self.call(self.http.get(url)).await?;
        if link.id != id {
            return Err(ProviderError::Unclear("another link than asked for"));
        }
        link.try_into()
    }

    async fn cancel_link(&self, id: &str) -> Result<(), ProviderError> {
        let url = self.url(&["payment_links", checked(id)?, "cancel"], &[])?;
        let link: LinkAnswer = self.call(self.http.post(url)).await?;
        match Link::try_from(link)?.state {
            LinkState::Cancelled => Ok(()),
            _ => Err(ProviderError::Unclear("the link was not cancelled")),
        }
    }

    async fn link_of(&self, payment: &Payment) -> Result<Option<Link>, ProviderError> {
        let candidates = self.links(("payment_id", &payment.id)).await?;
        for candidate in candidates {
            // The list leaves the payments out, but both name the same order.
            if payment.order.is_none() || candidate.order != payment.order {
                continue;
            }
            return self.link(&candidate.id).await.map(Some);
        }
        Ok(None)
    }

    async fn payment(&self, id: &str) -> Result<Payment, ProviderError> {
        let url = self.url(&["payments", checked(id)?], &[])?;
        let payment: PaymentAnswer = self.call(self.http.get(url)).await?;
        if payment.id != id {
            return Err(ProviderError::Unclear("another payment than asked for"));
        }
        payment.try_into()
    }

    async fn payments_between(
        &self,
        from: OffsetDateTime,
        to: OffsetDateTime,
    ) -> Result<Vec<Payment>, ProviderError> {
        let found: Vec<PaymentAnswer> = self.between("payments", from, to).await?;
        found.into_iter().map(Payment::try_from).collect()
    }

    async fn refunded_between(
        &self,
        from: OffsetDateTime,
        to: OffsetDateTime,
    ) -> Result<Vec<String>, ProviderError> {
        let found: Vec<RefundOf> = self.between("refunds", from, to).await?;
        found
            .into_iter()
            .map(|refund| known_id(refund.payment_id))
            .collect()
    }

    async fn refund(&self, payment: &str, amount: i64, id: Uuid) -> Result<Refund, ProviderError> {
        let url = self.url(&["payments", checked(payment)?, "refund"], &[])?;
        let body = json!({
            "amount": amount,
            // Otherwise a setting of the account decides, and that may cost.
            "speed": "normal",
            "receipt": reference(id),
        });
        let request = self
            .http
            .post(url)
            .header("X-Refund-Idempotency", reference(id))
            .json(&body);
        let refund = self.call::<RefundAnswer>(request).await?.read(payment)?;
        if refund.amount != amount {
            return Err(ProviderError::Unclear("another amount than asked for"));
        }
        Ok(refund)
    }

    async fn refunds(&self, payment: &str) -> Result<Vec<Refund>, ProviderError> {
        let mut all: Vec<Refund> = Vec::new();
        for page in 0..MAX_PAGES {
            let query = [
                ("count", REFUNDS_PER_PAGE.to_string()),
                ("skip", (page * REFUNDS_PER_PAGE).to_string()),
            ];
            let query = query
                .each_ref()
                .map(|(name, value)| (*name, value.as_str()));
            let url = self.url(&["payments", checked(payment)?, "refunds"], &query)?;
            let answer: Refunds = self.call(self.http.get(url)).await?;
            let full = answer.items.len() >= REFUNDS_PER_PAGE;
            for refund in answer.items {
                all.push(refund.read(payment)?);
            }
            if !full {
                return Ok(all);
            }
        }
        Err(ProviderError::Unclear("too many refunds of one payment"))
    }
}

// Notifications -----------------------------------------------------------------

/// What a notification is about. Only disputes are believed as they are, because
/// everything else can be asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Notice {
    Link(String),
    Payment(String),
    /// Of this payment.
    Refund(String),
    Dispute(DisputeNotice),
    /// Nothing that concerns us.
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DisputeNotice {
    pub id: String,
    pub payment: String,
    pub amount: i64,
    pub currency: String,
    pub state: DisputeState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DisputeState {
    Open,
    Won,
    Lost,
    Closed,
}

impl DisputeState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Won => "won",
            Self::Lost => "lost",
            Self::Closed => "closed",
        }
    }
}

/// `None` if an event we need lacks what its documentation promises.
pub(crate) fn read_notice(body: &Value) -> Option<Notice> {
    let event = body["event"].as_str()?;
    let field = |entity: &str, name: &str| {
        body["payload"][entity]["entity"][name]
            .as_str()
            .filter(|id| is_id(id))
            .map(str::to_owned)
    };
    Some(match event {
        "payment_link.paid"
        | "payment_link.partially_paid"
        | "payment_link.cancelled"
        | "payment_link.expired" => Notice::Link(field("payment_link", "id")?),
        "payment.captured" | "order.paid" => Notice::Payment(field("payment", "id")?),
        "refund.created" | "refund.processed" | "refund.failed" => {
            Notice::Refund(field("refund", "payment_id")?)
        }
        _ => match event.strip_prefix("payment.dispute.") {
            Some(state) => {
                let state = match state {
                    "won" => DisputeState::Won,
                    "lost" => DisputeState::Lost,
                    "closed" => DisputeState::Closed,
                    _ => DisputeState::Open,
                };
                let dispute = &body["payload"]["dispute"]["entity"];
                let deducted = dispute["amount_deducted"].as_i64().filter(|&a| a > 0);
                let amount = match state {
                    DisputeState::Lost => deducted.or(dispute["amount"].as_i64()),
                    _ => dispute["amount"].as_i64(),
                };
                Notice::Dispute(DisputeNotice {
                    id: field("dispute", "id")?,
                    payment: field("dispute", "payment_id")?,
                    amount: amount.filter(|&amount| amount > 0)?,
                    currency: dispute["currency"].as_str()?.to_owned(),
                    state,
                })
            }
            None => Notice::Other,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! sample {
        ($name:literal) => {
            include_str!(concat!("../samples/", $name, ".json"))
        };
    }

    fn link(text: &str) -> Link {
        serde_json::from_str::<LinkAnswer>(text)
            .unwrap()
            .try_into()
            .unwrap()
    }
    fn payment(text: &str) -> Payment {
        serde_json::from_str::<PaymentAnswer>(text)
            .unwrap()
            .try_into()
            .unwrap()
    }
    fn notice(text: &str) -> Notice {
        read_notice(&serde_json::from_str(text).unwrap()).unwrap()
    }

    #[test]
    fn reads_every_form_of_a_link() {
        let made = link(sample!("payment_link_create_response"));
        assert_eq!(
            (made.id.as_str(), made.reference.as_deref(), made.state),
            ("plink_ExjpAUN3gVHrPJ", Some("TS1989"), LinkState::Open)
        );
        assert_eq!((made.amount, made.payments.len()), (1000, 0));
        let paid = link(sample!("payment_link_fetch_response"));
        assert_eq!(paid.state, LinkState::Paid);
        assert_eq!(paid.payments, ["pay_KBnebtRrhTEatJ"]);
        let gone = link(sample!("payment_link_cancel_response"));
        assert_eq!(gone.state, LinkState::Cancelled);
        let list: Links = serde_json::from_str(sample!("payment_link_list_response")).unwrap();
        let states: Vec<_> = list
            .payment_links
            .into_iter()
            .map(|answer| Link::try_from(answer).unwrap().state)
            .collect();
        assert_eq!(states, [LinkState::Paid; 2]);
    }

    #[test]
    fn a_link_must_lead_to_a_web_page() {
        for url in ["javascript:alert(1)", "http://rzp.example/x", ""] {
            let mut answer: Value =
                serde_json::from_str(sample!("payment_link_create_response")).unwrap();
            answer["short_url"] = json!(url);
            let answer: LinkAnswer = serde_json::from_value(answer).unwrap();
            assert!(Link::try_from(answer).is_err(), "{url}");
        }
    }

    #[test]
    fn reads_payments_of_every_method() {
        for text in [
            sample!("payment_fetch_card"),
            sample!("payment_fetch_upi"),
            sample!("payment_fetch_netbanking"),
            sample!("payment_fetch_wallet"),
            sample!("payment_fetch_pay_later"),
        ] {
            assert!(payment(text).id.starts_with("pay_"));
        }
        let mut answer: Value = serde_json::from_str(sample!("payment_fetch_card")).unwrap();
        for (status, captured, arrived) in [
            ("captured", json!(true), true),
            ("refunded", json!(true), true),
            ("refunded", json!(false), false),
            ("refunded", Value::Null, false),
            ("authorized", json!(false), false),
            ("failed", json!(false), false),
        ] {
            answer["status"] = json!(status);
            answer["captured"] = captured;
            assert_eq!(payment(&answer.to_string()).captured, arrived, "{status}");
        }
    }

    #[test]
    fn reads_refunds() {
        let made: RefundAnswer = serde_json::from_str(sample!("refund_create_response")).unwrap();
        let made = made.read("pay_29QQoUBi66xm2f").unwrap();
        assert_eq!((made.amount, made.state), (500_100, RefundState::Done));
        assert_eq!(made.receipt.as_deref(), Some("Receipt No. 31"));
        let list: Refunds =
            serde_json::from_str(sample!("refund_list_for_payment_response")).unwrap();
        assert_eq!(list.items.len(), 2);
        for refund in list.items {
            assert!(refund.read("pay_another").is_err());
        }
    }

    #[test]
    fn every_error_has_the_same_envelope() {
        for text in [
            sample!("error_sample"),
            sample!("payment_link_fetch_error"),
            sample!("payment_fetch_error"),
            sample!("refund_create_error"),
        ] {
            let failure: Failure = serde_json::from_str(text).unwrap();
            assert!(failure.error.description.is_some());
        }
    }

    #[test]
    fn knows_what_each_notification_is_about() {
        let plink = |id: &str| Notice::Link(id.to_owned());
        assert_eq!(
            notice(sample!("webhook_payment_link.paid")),
            plink("plink_QflcnnZqCekuvL")
        );
        for text in [
            sample!("webhook_payment_link.paid_upi_link"),
            sample!("webhook_payment_link.partially_paid"),
            sample!("webhook_payment_link.cancelled"),
            sample!("webhook_payment_link.expired"),
        ] {
            assert!(matches!(notice(text), Notice::Link(_)));
        }
        assert_eq!(
            notice(sample!("webhook_payment.captured_card")),
            Notice::Payment("pay_DESp9bgForNoUd".into())
        );
        for text in [
            sample!("webhook_payment.captured_upi"),
            sample!("webhook_order.paid"),
        ] {
            assert!(matches!(notice(text), Notice::Payment(_)));
        }
        for text in [
            sample!("webhook_refund.created"),
            sample!("webhook_refund.processed"),
            sample!("webhook_refund.failed"),
        ] {
            assert!(matches!(notice(text), Notice::Refund(id) if id.starts_with("pay_")));
        }
        // No money moved.
        for text in [
            sample!("webhook_payment.failed_upi"),
            sample!("webhook_payment.authorized_card"),
            sample!("webhook_refund.speed_changed"),
        ] {
            assert_eq!(notice(text), Notice::Other);
        }
    }

    #[test]
    fn reads_disputes() {
        for (text, state, amount) in [
            (
                sample!("webhook_payment.dispute.created"),
                DisputeState::Open,
                39_000,
            ),
            (
                sample!("webhook_payment.dispute.action_required"),
                DisputeState::Open,
                390_000,
            ),
            (
                sample!("webhook_payment.dispute.under_review"),
                DisputeState::Open,
                130_000,
            ),
            (
                sample!("webhook_payment.dispute.lost"),
                DisputeState::Lost,
                39_000,
            ),
            (
                sample!("webhook_payment.dispute.won"),
                DisputeState::Won,
                130_000,
            ),
            (
                sample!("webhook_payment.dispute.closed"),
                DisputeState::Closed,
                10_000,
            ),
        ] {
            let Notice::Dispute(dispute) = notice(text) else {
                panic!("not a dispute");
            };
            assert_eq!(dispute.state, state);
            assert_eq!(dispute.amount, amount, "{state:?}");
        }
    }

    #[test]
    fn an_incomplete_notification_is_noticed() {
        for body in [
            json!({"event": "payment_link.paid"}),
            json!({"event": "payment.captured", "payload": {"payment": {"entity": {"id": "../x"}}}}),
            json!({"payload": {}}),
            json!([]),
        ] {
            assert_eq!(read_notice(&body), None, "{body}");
        }
    }

    #[test]
    fn the_key_stays_secret_and_the_connection_encrypted() {
        let new = |url: &str, id: &str, secret: &str| Razorpay::new(url, id, secret.into());
        assert!(new(RAZORPAY_API, "rzp_test_a", "s").is_ok());
        assert!(new("http://api.razorpay.com/v1", "rzp_test_a", "s").is_err());
        assert!(new(RAZORPAY_API, "", "s").is_err());
        assert!(new(RAZORPAY_API, "rzp_test_a", "").is_err());
    }
}
