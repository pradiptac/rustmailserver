//! What buyers and the platform see of payments.

use resellermail_billing::BillingError;
use resellermail_core::{Page, PageRequest};
use resellermail_rbac::{Identity, Permission};
use resellermail_tenants::{resolve_customer, resolve_reseller};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::Payments;

macro_rules! text {
    ($(#[$meta:meta])* $name:ident { $($(#[$doc:meta])* $variant:ident = $text:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
        $(#[$meta])*
        pub enum $name { $($(#[$doc])* #[serde(rename = $text)] $variant),+ }
        impl $name {
            const ALL: &[Self] = &[$(Self::$variant),+];
            const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }
            fn parse(text: &str) -> Result<Self, BillingError> {
                Self::ALL
                    .iter()
                    .copied()
                    .find(|value| value.as_str() == text)
                    .ok_or(BillingError::Data(stringify!($name)))
            }
        }
    };
}

text!(#[schema(as = PaymentOutcome)] Outcome {
    /// Gave what was asked for.
    Applied = "applied",
    /// Came too late or twice. It is paid back.
    Unapplied = "unapplied",
    /// Fits no request. The platform looks into it.
    Unmatched = "unmatched",
});

text!(#[schema(as = PaymentRequestStatus)] RequestStatus {
    /// The payment page is being made.
    Creating = "creating",
    /// Can be paid at `url`.
    Open = "open",
    Paid = "paid",
    /// No longer wanted.
    Cancelling = "cancelling",
    Cancelled = "cancelled",
    Expired = "expired",
    Failed = "failed",
});

text!(#[schema(as = PaymentPurpose)] Purpose {
    TopUp = "top_up",
    Start = "start",
    Renewal = "renewal",
    Change = "change",
});

text!(RefundStatus {
    /// Being asked for.
    Requested = "requested",
    /// Accepted by the payment provider.
    Pending = "pending",
    Done = "done",
    /// Not possible. The amount of a top-up is back in the wallet.
    Refused = "refused",
});

text!(RefundReason {
    Request = "request",
    /// The payment gave nothing.
    Unapplied = "unapplied",
    /// Made directly at the payment provider.
    External = "external",
});

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Refund {
    pub id: Uuid,
    pub payment: Uuid,
    pub amount_minor: i64,
    pub reason: RefundReason,
    pub status: RefundStatus,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
}

/// Money that arrived online.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Payment {
    pub id: Uuid,
    /// Whoever paid: a reseller or a customer. Neither if that is not known.
    pub reseller: Option<Uuid>,
    pub customer: Option<Uuid>,
    pub payer_name: Option<String>,
    pub request: Option<Uuid>,
    pub purpose: Option<Purpose>,
    pub description: Option<String>,
    /// In paise, or the smallest unit of `currency`.
    pub amount_minor: i64,
    pub currency: String,
    pub outcome: Outcome,
    /// At Razorpay, to ask about it there.
    pub provider_payment_id: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// Newest first.
    pub refunds: Vec<Refund>,
}

/// An amount that can be paid online.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct PaymentRequest {
    pub id: Uuid,
    pub reseller: Option<Uuid>,
    pub customer: Option<Uuid>,
    pub payer_name: Option<String>,
    pub subscription: Option<Uuid>,
    pub purpose: Purpose,
    pub description: String,
    /// In paise, with tax.
    pub amount_minor: i64,
    pub currency: String,
    pub status: RequestStatus,
    /// Page of the payment provider, while the request is `open`.
    pub url: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub paid_at: Option<OffsetDateTime>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PaymentFilter {
    pub id: Option<Uuid>,
    pub outcome: Option<Outcome>,
    /// Whoever paid.
    pub reseller: Option<Uuid>,
    pub customer: Option<Uuid>,
    pub from: Option<OffsetDateTime>,
    /// Not included.
    pub to: Option<OffsetDateTime>,
}

struct PaymentRow {
    id: Uuid,
    reseller: Option<Uuid>,
    customer: Option<Uuid>,
    payer_name: Option<String>,
    request: Option<Uuid>,
    purpose: Option<String>,
    description: Option<String>,
    amount_minor: i64,
    currency: String,
    outcome: String,
    provider_payment_id: String,
    created_at: OffsetDateTime,
}

struct RefundRow {
    id: Uuid,
    payment_id: Uuid,
    amount_minor: i64,
    reason: String,
    status: String,
    created_at: OffsetDateTime,
    finished_at: Option<OffsetDateTime>,
}

struct RequestRow {
    id: Uuid,
    reseller: Option<Uuid>,
    customer: Option<Uuid>,
    payer_name: Option<String>,
    subscription: Option<Uuid>,
    purpose: String,
    description: String,
    amount_minor: i64,
    currency: String,
    status: String,
    url: Option<String>,
    expires_at: OffsetDateTime,
    created_at: OffsetDateTime,
    paid_at: Option<OffsetDateTime>,
}

impl TryFrom<RefundRow> for Refund {
    type Error = BillingError;
    fn try_from(row: RefundRow) -> Result<Self, BillingError> {
        Ok(Self {
            id: row.id,
            payment: row.payment_id,
            amount_minor: row.amount_minor,
            reason: RefundReason::parse(&row.reason)?,
            status: RefundStatus::parse(&row.status)?,
            created_at: row.created_at,
            finished_at: row.finished_at,
        })
    }
}

impl TryFrom<RequestRow> for PaymentRequest {
    type Error = BillingError;
    fn try_from(row: RequestRow) -> Result<Self, BillingError> {
        let status = RequestStatus::parse(&row.status)?;
        Ok(Self {
            id: row.id,
            reseller: row.reseller,
            customer: row.customer,
            payer_name: row.payer_name,
            subscription: row.subscription,
            purpose: Purpose::parse(&row.purpose)?,
            description: row.description,
            amount_minor: row.amount_minor,
            currency: row.currency,
            status,
            url: row.url.filter(|_| status == RequestStatus::Open),
            expires_at: row.expires_at,
            created_at: row.created_at,
            paid_at: row.paid_at,
        })
    }
}

async fn refunds_of(
    conn: &mut PgConnection,
    payments: &[Uuid],
) -> Result<Vec<Refund>, BillingError> {
    sqlx::query_as!(
        RefundRow,
        "SELECT id, payment_id, amount_minor, reason, status, created_at, finished_at
         FROM billing.refunds WHERE payment_id = ANY($1) ORDER BY id DESC",
        payments
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(Refund::try_from)
    .collect()
}

pub(crate) async fn refund(conn: &mut PgConnection, id: Uuid) -> Result<Refund, BillingError> {
    sqlx::query_as!(
        RefundRow,
        "SELECT id, payment_id, amount_minor, reason, status, created_at, finished_at
         FROM billing.refunds WHERE id = $1",
        id
    )
    .fetch_one(conn)
    .await?
    .try_into()
}

impl Payments {
    /// Newest first.
    pub async fn list(
        &self,
        actor: &Identity,
        filter: PaymentFilter,
        page: PageRequest,
    ) -> Result<Page<Payment>, BillingError> {
        let mut tx = self.begin(actor, Permission::BillingRead).await?;
        let scope = tx.scope().filter();
        if let Some(reseller) = filter.reseller {
            resolve_reseller(&mut tx, reseller).await?;
        }
        if let Some(customer) = filter.customer {
            resolve_customer(&mut tx, customer).await?;
        }
        // What a customer paid the platform is not for a later reseller of it.
        let rows = sqlx::query_as!(
            PaymentRow,
            r#"SELECT p.id, p.buyer_reseller_id AS reseller, p.buyer_customer_id AS customer,
                   p.request_id AS request, r.purpose AS "purpose?", r.description AS "description?",
                   p.amount_minor, p.currency, p.outcome, p.provider_payment_id, p.created_at,
                   coalesce(
                       (SELECT b.name FROM reseller.resellers b WHERE b.id = p.buyer_reseller_id),
                       (SELECT b.name FROM customer.customers b WHERE b.id = p.buyer_customer_id))
                       AS payer_name
               FROM billing.payments p LEFT JOIN billing.payment_requests r ON r.id = p.request_id
               WHERE ($1 OR p.buyer_customer_id = $3 OR p.buyer_reseller_id IN (
                         SELECT descendant_id FROM reseller.reseller_hierarchy
                         WHERE ancestor_id = $2))
                 AND ($4::uuid IS NULL OR p.id = $4)
                 AND ($5::text IS NULL OR p.outcome = $5)
                 AND ($6::uuid IS NULL OR p.id < $6)
                 AND ($8::uuid IS NULL OR p.buyer_reseller_id = $8)
                 AND ($9::uuid IS NULL OR p.buyer_customer_id = $9)
                 AND ($10::timestamptz IS NULL OR p.created_at >= $10)
                 AND ($11::timestamptz IS NULL OR p.created_at < $11)
               ORDER BY p.id DESC LIMIT $7"#,
            scope.all,
            scope.reseller,
            scope.customer,
            filter.id,
            filter.outcome.map(Outcome::as_str),
            page.before,
            page.limit + 1,
            filter.reseller,
            filter.customer,
            filter.from,
            filter.to
        )
        .fetch_all(tx.conn())
        .await?;
        let page = Page::from_rows(rows, page.limit, |row| row.id);
        let ids: Vec<Uuid> = page.items.iter().map(|row| row.id).collect();
        let refunds = refunds_of(tx.conn(), &ids).await?;
        let items = page.items.into_iter().map(|row| {
            Ok(Payment {
                refunds: refunds
                    .iter()
                    .filter(|refund| refund.payment == row.id)
                    .cloned()
                    .collect(),
                id: row.id,
                reseller: row.reseller,
                customer: row.customer,
                payer_name: row.payer_name,
                request: row.request,
                purpose: row.purpose.as_deref().map(Purpose::parse).transpose()?,
                description: row.description,
                amount_minor: row.amount_minor,
                currency: row.currency,
                outcome: Outcome::parse(&row.outcome)?,
                provider_payment_id: row.provider_payment_id,
                created_at: row.created_at,
            })
        });
        Ok(Page {
            items: items.collect::<Result<_, BillingError>>()?,
            next: page.next,
        })
    }

    pub async fn get(&self, actor: &Identity, id: Uuid) -> Result<Payment, BillingError> {
        let filter = PaymentFilter {
            id: Some(id),
            ..PaymentFilter::default()
        };
        let one = PageRequest {
            limit: 1,
            before: None,
        };
        let page = self.list(actor, filter, one).await?;
        page.items.into_iter().next().ok_or(BillingError::NotFound)
    }

    /// Newest first.
    pub async fn requests(
        &self,
        actor: &Identity,
        id: Option<Uuid>,
        status: Option<RequestStatus>,
        page: PageRequest,
    ) -> Result<Page<PaymentRequest>, BillingError> {
        let mut tx = self.begin(actor, Permission::BillingRead).await?;
        let scope = tx.scope().filter();
        let rows = sqlx::query_as!(
            RequestRow,
            r#"SELECT id, buyer_reseller_id AS reseller, buyer_customer_id AS customer,
                 subscription_id AS subscription, purpose, description, amount_minor, currency,
                 status, url, expires_at, created_at, paid_at,
                   coalesce(
                       (SELECT b.name FROM reseller.resellers b WHERE b.id = buyer_reseller_id),
                       (SELECT b.name FROM customer.customers b WHERE b.id = buyer_customer_id))
                       AS payer_name
             FROM billing.payment_requests
             WHERE ($1 OR buyer_customer_id = $3 OR buyer_reseller_id IN (
                       SELECT descendant_id FROM reseller.reseller_hierarchy
                       WHERE ancestor_id = $2))
               AND ($4::uuid IS NULL OR id = $4)
               AND ($5::text IS NULL OR status = $5)
               AND ($6::uuid IS NULL OR id < $6)
             ORDER BY id DESC LIMIT $7"#,
            scope.all,
            scope.reseller,
            scope.customer,
            id,
            status.map(RequestStatus::as_str),
            page.before,
            page.limit + 1
        )
        .fetch_all(tx.conn())
        .await?;
        let page = Page::from_rows(rows, page.limit, |row| row.id);
        let items = page.items.into_iter().map(PaymentRequest::try_from);
        Ok(Page {
            items: items.collect::<Result<_, _>>()?,
            next: page.next,
        })
    }

    pub async fn request(
        &self,
        actor: &Identity,
        id: Uuid,
    ) -> Result<PaymentRequest, BillingError> {
        let one = PageRequest {
            limit: 1,
            before: None,
        };
        let page = self.requests(actor, Some(id), None, one).await?;
        page.items.into_iter().next().ok_or(BillingError::NotFound)
    }
}
