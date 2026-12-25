//! Invoices, credit notes and vouchers of the platform.
//!
//! All functions that issue one need the system scope and may be repeated: the
//! second time they return what was issued the first time. Nothing here
//! calculates tax again: an invoice only adds up what was charged.
//!
//! Charges of zero are on no invoice, because nothing was sold.

use resellermail_core::{Page, PageRequest, UserId};
use resellermail_rbac::{Db, Identity, Permission, ScopeFilter, SystemTx};
use resellermail_tenants::{resolve_customer, resolve_reseller};
use serde::{Deserialize, Serialize};
use sqlx::{Connection, PgConnection, types::Json};
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{
    BillingError,
    charge::Buyer,
    gstin::{Party, state_name},
    money::{Tax, sum},
    period::{fiscal_year, time_is_sure, today},
    tax,
};

/// Of one invoice. What is left goes on another one for the same month. A PDF file
/// with so many needs 460 MB of memory and three seconds.
const MAX_ITEMS: i64 = 3_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DocumentKind {
    Invoice,
    CreditNote,
    /// For money that was paid in advance.
    ReceiptVoucher,
    /// For an advance that was paid back.
    RefundVoucher,
}

impl DocumentKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Invoice => "invoice",
            Self::CreditNote => "credit_note",
            Self::ReceiptVoucher => "receipt_voucher",
            Self::RefundVoucher => "refund_voucher",
        }
    }
    fn parse(text: &str) -> Result<Self, BillingError> {
        match text {
            "invoice" => Ok(Self::Invoice),
            "credit_note" => Ok(Self::CreditNote),
            "receipt_voucher" => Ok(Self::ReceiptVoucher),
            "refund_voucher" => Ok(Self::RefundVoucher),
            _ => Err(BillingError::Data("kind of a document")),
        }
    }
    const fn prefix(self) -> &'static str {
        match self {
            Self::Invoice => "INV",
            Self::CreditNote => "CRN",
            Self::ReceiptVoucher => "RCV",
            Self::RefundVoucher => "RFV",
        }
    }
}

/// `INV/26-27/000001`: at most 16 characters, and different every year.
fn number(kind: DocumentKind, year: i32, count: i32) -> String {
    format!(
        "{}/{:02}-{:02}/{count:06}",
        kind.prefix(),
        year.rem_euclid(100),
        (year + 1).rem_euclid(100)
    )
}

/// One document at a time for each buyer. Comes after the locks of wallets and
/// payments and before the one of the number series.
pub(crate) async fn lock_buyer(conn: &mut PgConnection, buyer: Buyer) -> Result<(), sqlx::Error> {
    let (Buyer::Reseller(id) | Buyer::Customer(id)) = buyer;
    sqlx::query!(
        "SELECT pg_advisory_xact_lock(hashtextextended('documents:' || $1::uuid::text, 0))",
        id
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub(crate) struct NewItem {
    pub position: i16,
    pub charge: Option<Uuid>,
    pub description: String,
    pub sac: String,
    pub net: i64,
    pub tax: Tax,
}

pub(crate) struct NewDocument<'a> {
    pub id: Uuid,
    pub kind: DocumentKind,
    pub issued_on: Date,
    pub buyer: Buyer,
    pub seller_party: &'a Party,
    pub buyer_party: &'a Party,
    pub place_of_supply: &'a str,
    pub items: &'a [NewItem],
    /// Vouchers and how much of each an invoice uses up.
    pub advances: &'a [(Uuid, i64)],
    pub corrects: Option<Uuid>,
    pub reason: Option<&'a str>,
    pub payment: Option<Uuid>,
    pub refund: Option<Uuid>,
    pub ledger_entry: Option<Uuid>,
    pub month: Option<Date>,
    pub request_key: Option<&'a str>,
    pub actor: Option<UserId>,
}

impl<'a> NewDocument<'a> {
    pub fn new(
        kind: DocumentKind,
        issued_on: Date,
        buyer: Buyer,
        (seller_party, buyer_party): (&'a Party, &'a Party),
        items: &'a [NewItem],
    ) -> Self {
        Self {
            id: Uuid::now_v7(),
            kind,
            issued_on,
            buyer,
            seller_party,
            buyer_party,
            place_of_supply: &buyer_party.state_code,
            items,
            advances: &[],
            corrects: None,
            reason: None,
            payment: None,
            refund: None,
            ledger_entry: None,
            month: None,
            request_key: None,
            actor: None,
        }
    }

    /// Takes the next number and stores the document. The series stays locked
    /// until the transaction ends, so a rollback leaves no gap.
    pub async fn issue(&self, conn: &mut PgConnection) -> Result<Uuid, BillingError> {
        let add = |part: fn(&NewItem) -> i64| sum(self.items.iter().map(part));
        let (net, cgst) = (add(|item| item.net)?, add(|item| item.tax.cgst)?);
        let (sgst, igst) = (add(|item| item.tax.sgst)?, add(|item| item.tax.igst)?);
        let year = fiscal_year(self.issued_on);
        let count = sqlx::query_scalar!(
            "INSERT INTO billing.number_series AS s (kind, fiscal_year, last_number)
             VALUES ($1, $2, 1)
             ON CONFLICT (kind, fiscal_year) DO UPDATE SET last_number = s.last_number + 1
             RETURNING last_number",
            self.kind.as_str(),
            i16::try_from(year).map_err(|_| BillingError::Data("financial year"))?
        )
        .fetch_one(&mut *conn)
        .await?;
        sqlx::query!(
            "INSERT INTO billing.documents (id, kind, number, issued_on, buyer_reseller_id,
                 buyer_customer_id, seller, buyer, place_of_supply, net_minor, cgst_minor,
                 sgst_minor, igst_minor, total_minor, corrects_id, reason, payment_id, refund_id,
                 ledger_entry_id, month, request_key, created_by)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                 $18, $19, $20, $21, $22)",
            self.id,
            self.kind.as_str(),
            number(self.kind, year, count),
            self.issued_on,
            self.buyer.reseller(),
            self.buyer.customer(),
            Json(self.seller_party) as _,
            Json(self.buyer_party) as _,
            self.place_of_supply,
            net,
            cgst,
            sgst,
            igst,
            sum([net, cgst, sgst, igst])?,
            self.corrects,
            self.reason,
            self.payment,
            self.refund,
            self.ledger_entry,
            self.month,
            self.request_key,
            self.actor.map(UserId::as_uuid)
        )
        .execute(&mut *conn)
        .await?;
        self.store_items(&mut *conn).await?;
        for (voucher, amount) in self.advances {
            sqlx::query!(
                "INSERT INTO billing.document_advances (document_id, voucher_id, amount_minor)
                 VALUES ($1, $2, $3)",
                self.id,
                voucher,
                amount
            )
            .execute(&mut *conn)
            .await?;
        }
        Ok(self.id)
    }

    /// All at once: a master can have thousands.
    async fn store_items(&self, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        let items = self.items;
        let numbers = |part: fn(&NewItem) -> i64| -> Vec<i64> { items.iter().map(part).collect() };
        let positions: Vec<i16> = items.iter().map(|item| item.position).collect();
        let charges: Vec<Option<Uuid>> = items.iter().map(|item| item.charge).collect();
        let descriptions: Vec<&str> = items.iter().map(|item| &*item.description).collect();
        let sacs: Vec<&str> = items.iter().map(|item| &*item.sac).collect();
        let rates: Vec<i32> = items.iter().map(|item| item.tax.rate_bp).collect();
        sqlx::query!(
            "INSERT INTO billing.document_items (document_id, position, charge_id, description,
                 sac, tax_rate_bp, net_minor, cgst_minor, sgst_minor, igst_minor)
             SELECT $1, * FROM unnest($2::smallint[], $3::uuid[], $4::text[], $5::text[],
                 $6::integer[], $7::bigint[], $8::bigint[], $9::bigint[], $10::bigint[])",
            self.id,
            &positions,
            &charges as _,
            &descriptions as _,
            &sacs as _,
            &rates,
            &numbers(|item| item.net),
            &numbers(|item| item.tax.cgst),
            &numbers(|item| item.tax.sgst),
            &numbers(|item| item.tax.igst)
        )
        .execute(conn)
        .await?;
        Ok(())
    }
}

/// A charge of the platform that goes on an invoice.
struct Charge {
    id: Uuid,
    description: String,
    sac: Option<String>,
    tax_rate_bp: i32,
    net_minor: i64,
    cgst_minor: i64,
    sgst_minor: i64,
    igst_minor: i64,
    total_minor: i64,
    seller_state: Option<String>,
    buyer_state: Option<String>,
    /// The settings it was charged with.
    settings: Option<Uuid>,
    /// Of these settings.
    gstin: Option<String>,
}

const INCOMPLETE: BillingError = BillingError::Data("a charge without tax details");

fn items(charges: &[Charge]) -> Result<Vec<NewItem>, BillingError> {
    charges
        .iter()
        .zip(1_i16..)
        .map(|(charge, position)| {
            Ok(NewItem {
                position,
                charge: Some(charge.id),
                description: charge.description.clone(),
                sac: charge.sac.clone().ok_or(INCOMPLETE)?,
                net: charge.net_minor,
                tax: Tax {
                    rate_bp: charge.tax_rate_bp,
                    cgst: charge.cgst_minor,
                    sgst: charge.sgst_minor,
                    igst: charge.igst_minor,
                },
            })
        })
        .collect()
}

/// Seller and buyer as they belong to these charges, which all have the same
/// states. The seller is the one of the last charge. The buyer is described as
/// it was last while it had this state, so that a corrected name or address
/// counts, but not one in another state.
async fn parties(
    conn: &mut PgConnection,
    buyer: Buyer,
    charges: &[Charge],
) -> Result<(Party, Party), BillingError> {
    let last = charges.last().ok_or(INCOMPLETE)?;
    let seller = sqlx::query_as!(
        Party,
        "SELECT legal_name, address, state_code, gstin FROM billing.tax_settings WHERE id = $1",
        last.settings
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(INCOMPLETE)?;
    let buyer = sqlx::query_as!(
        Party,
        "SELECT v.legal_name, v.address, v.state_code, v.gstin
         FROM billing.profiles p JOIN billing.profile_versions v ON v.profile_id = p.id
         WHERE (p.reseller_id = $1 OR p.customer_id = $2) AND v.state_code = $3
         ORDER BY v.id DESC LIMIT 1",
        buyer.reseller(),
        buyer.customer(),
        last.buyer_state
    )
    .fetch_optional(conn)
    .await?
    .ok_or(BillingError::Data("a buyer never had this state"))?;
    if last.seller_state.as_deref() != Some(&seller.state_code) {
        return Err(BillingError::Data("the platform never had this state"));
    }
    Ok((seller, buyer))
}

/// Tax invoice for an applied payment of a direct customer, from its charges,
/// which must exist already. `None` if the payment needs no invoice.
pub async fn for_payment(
    conn: &mut PgConnection,
    payment: Uuid,
) -> Result<Option<Uuid>, BillingError> {
    let paid = sqlx::query!(
        "SELECT buyer_customer_id, amount_minor, outcome FROM billing.payments WHERE id = $1",
        payment
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(BillingError::NotFound)?;
    let (Some(customer), "applied") = (paid.buyer_customer_id, paid.outcome.as_str()) else {
        return Ok(None);
    };
    let buyer = Buyer::Customer(customer);
    lock_buyer(conn, buyer).await?;
    if let Some(known) = of_payment(conn, DocumentKind::Invoice, payment).await? {
        return Ok(Some(known));
    }
    // A payment covers the charges that its request was made for. Between the
    // request and the charge, the settings may have changed: the ones that fit
    // the calculated tax count.
    let charges = sqlx::query_as!(
        Charge,
        r#"SELECT c.id, c.description, c.sac, c.tax_rate_bp, c.net_minor, c.cgst_minor,
                  c.sgst_minor, c.igst_minor, c.total_minor, c.seller_state, c.buyer_state,
                  s.id AS "settings?", s.gstin AS "gstin?"
           FROM billing.payments p
           JOIN billing.payment_requests r ON r.id = p.request_id
           JOIN billing.charges c ON c.subscription_id = r.subscription_id
               AND c.seller_id IS NULL AND c.buyer_customer_id = p.buyer_customer_id
               AND c.reference IN (SELECT line ->> 'reference'
                                   FROM jsonb_array_elements(r.charges) line)
           LEFT JOIN LATERAL (
               SELECT t.id, t.gstin FROM billing.tax_settings t
               WHERE t.valid_from <= (c.created_at AT TIME ZONE 'Asia/Kolkata')::date
               ORDER BY (t.state_code = c.seller_state AND t.rate_bp = c.tax_rate_bp) DESC,
                        t.valid_from DESC, t.id DESC LIMIT 1) s ON true
           WHERE p.id = $1 AND c.total_minor > 0 ORDER BY c.id"#,
        payment
    )
    .fetch_all(&mut *conn)
    .await?;
    if sum(charges.iter().map(|charge| charge.total_minor))? != paid.amount_minor {
        return Err(BillingError::Data("a payment differs from its charges"));
    }
    let states = |charge: &Charge| (charge.seller_state.clone(), charge.buyer_state.clone());
    if charges
        .iter()
        .any(|charge| charges.first().map(states) != Some(states(charge)))
    {
        return Err(BillingError::Data("a payment for several states"));
    }
    let (seller, party) = parties(conn, buyer, &charges).await?;
    let items = items(&charges)?;
    let invoice = NewDocument {
        payment: Some(payment),
        ..NewDocument::new(
            DocumentKind::Invoice,
            today(conn).await?,
            buyer,
            (&seller, &party),
            &items,
        )
    };
    invoice.issue(conn).await.map(Some)
}

async fn of_payment(
    conn: &mut PgConnection,
    kind: DocumentKind,
    payment: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        "SELECT id FROM billing.documents WHERE kind = $1 AND payment_id = $2",
        kind.as_str(),
        payment
    )
    .fetch_optional(conn)
    .await
}

/// Receipt voucher for an applied top-up. `None` if vouchers are switched off,
/// or if the platform is not registered for GST. The reseller must have a
/// billing profile: check that before asking for money.
pub async fn for_top_up(
    conn: &mut PgConnection,
    payment: Uuid,
) -> Result<Option<Uuid>, BillingError> {
    let paid = sqlx::query!(
        r#"SELECT buyer_reseller_id, amount_minor, outcome,
                  (created_at AT TIME ZONE 'Asia/Kolkata')::date AS "day!"
           FROM billing.payments WHERE id = $1"#,
        payment
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(BillingError::NotFound)?;
    let (Some(reseller), "applied") = (paid.buyer_reseller_id, paid.outcome.as_str()) else {
        return Ok(None);
    };
    let buyer = Buyer::Reseller(reseller);
    lock_buyer(conn, buyer).await?;
    if let Some(known) = of_payment(conn, DocumentKind::ReceiptVoucher, payment).await? {
        return Ok(Some(known));
    }
    let source = (Some(payment), None);
    receipt_voucher(conn, reseller, paid.amount_minor, paid.day, source).await
}

/// Receipt voucher for money that a person entered in a wallet. `None` for any
/// other entry, for a reseller that pays its master, and as in [`for_top_up`].
pub async fn for_manual_payment(
    conn: &mut PgConnection,
    ledger_entry: Uuid,
) -> Result<Option<Uuid>, BillingError> {
    let paid = sqlx::query!(
        r#"SELECT l.reseller_id, l.credit_minor, l.kind, r.parent_id,
                  (l.created_at AT TIME ZONE 'Asia/Kolkata')::date AS "day!"
           FROM reseller.wallet_ledger l
           JOIN reseller.resellers r ON r.id = l.reseller_id WHERE l.id = $1"#,
        ledger_entry
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(BillingError::NotFound)?;
    if paid.kind != "manual_payment" || paid.parent_id.is_some() {
        return Ok(None);
    }
    lock_buyer(conn, Buyer::Reseller(paid.reseller_id)).await?;
    let known = sqlx::query_scalar!(
        "SELECT id FROM billing.documents WHERE ledger_entry_id = $1",
        ledger_entry
    )
    .fetch_optional(&mut *conn)
    .await?;
    if known.is_some() {
        return Ok(known);
    }
    let source = (None, Some(ledger_entry));
    receipt_voucher(conn, paid.reseller_id, paid.credit_minor, paid.day, source).await
}

/// The same in the transaction of the entry. If it fails, everything else in
/// the transaction stays, and the worker tries again.
pub(crate) async fn try_manual_payment(
    conn: &mut PgConnection,
    ledger_entry: Uuid,
) -> Result<(), sqlx::Error> {
    let mut inner = conn.begin().await?;
    match for_manual_payment(&mut inner, ledger_entry).await {
        Ok(_) => inner.commit().await,
        Err(error) => {
            tracing::error!(%ledger_entry, %error, "a receipt voucher could not be written");
            inner.rollback().await
        }
    }
}

/// Refund voucher for a payment that a person entered and that a correction took
/// back, for the part of the advance that no invoice has used. `None` if nothing
/// was unused, or if the payment has no receipt voucher. How much that is, is
/// decided once.
pub async fn for_reversal(
    conn: &mut PgConnection,
    correction: Uuid,
) -> Result<Option<Uuid>, BillingError> {
    let reversal = sqlx::query!(
        "SELECT r.payment_entry_id, l.reseller_id, l.debit_minor
         FROM billing.payment_reversals r JOIN reseller.wallet_ledger l ON l.id = r.entry_id
         WHERE r.entry_id = $1",
        correction
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(BillingError::NotFound)?;
    let buyer = Buyer::Reseller(reversal.reseller_id);
    // Invoices use up advances under the same lock.
    lock_buyer(conn, buyer).await?;
    let settled = sqlx::query_scalar!(
        r#"SELECT settled_at IS NOT NULL AS "settled!" FROM billing.payment_reversals
           WHERE entry_id = $1"#,
        correction
    )
    .fetch_one(&mut *conn)
    .await?;
    if settled {
        return Ok(sqlx::query_scalar!(
            "SELECT id FROM billing.documents WHERE ledger_entry_id = $1",
            correction
        )
        .fetch_optional(conn)
        .await?);
    }
    // Written now if it is still missing.
    let voucher = for_manual_payment(conn, reversal.payment_entry_id).await?;
    let unused = match voucher {
        Some(voucher) => unused(
            &open_vouchers(conn, reversal.reseller_id).await?,
            voucher,
            reversal.debit_minor,
        )?,
        None => 0,
    };
    let document = match voucher.filter(|_| unused > 0) {
        Some(voucher) => {
            let money = (None, None, Some(correction));
            Some(refund_voucher(conn, buyer, voucher, unused, money).await?)
        }
        None => None,
    };
    sqlx::query!(
        "UPDATE billing.payment_reversals SET settled_at = now() WHERE entry_id = $1",
        correction
    )
    .execute(conn)
    .await?;
    Ok(document)
}

/// The same in the transaction of the correction, as [`try_manual_payment`].
pub(crate) async fn try_reversal(
    conn: &mut PgConnection,
    correction: Uuid,
) -> Result<(), sqlx::Error> {
    let mut inner = conn.begin().await?;
    match for_reversal(&mut inner, correction).await {
        Ok(_) => inner.commit().await,
        Err(error) => {
            tracing::error!(%correction, %error, "a refund voucher could not be written");
            inner.rollback().await
        }
    }
}

/// How much of `amount` can be taken back from a voucher. Not more than what is
/// open in all of them: a refund may have taken more than its own voucher had.
fn unused(vouchers: &[(Uuid, i64)], voucher: Uuid, amount: i64) -> Result<i64, BillingError> {
    let own = vouchers
        .iter()
        .find(|known| known.0 == voucher)
        .map_or(0, |known| known.1);
    let all = sum(vouchers.iter().map(|known| known.1))?;
    Ok(amount.min(own).min(all).max(0))
}

/// For money from a payment or an entry in the wallet. The tax was due on the
/// `day` on which it came, however late the voucher is written.
async fn receipt_voucher(
    conn: &mut PgConnection,
    reseller: Uuid,
    amount: i64,
    day: Date,
    (payment, ledger_entry): (Option<Uuid>, Option<Uuid>),
) -> Result<Option<Uuid>, BillingError> {
    let buyer = Buyer::Reseller(reseller);
    let settings = sqlx::query!(
        "SELECT legal_name, address, state_code, gstin, receipt_vouchers FROM billing.tax_settings
         WHERE valid_from <= $1 ORDER BY valid_from DESC, id DESC LIMIT 1",
        day
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(settings) = settings.filter(|s| s.receipt_vouchers && s.gstin.is_some()) else {
        return Ok(None);
    };
    let seller = Party {
        legal_name: settings.legal_name,
        address: settings.address,
        state_code: settings.state_code,
        gstin: settings.gstin,
    };
    let rule = tax::rule(conn, buyer, day).await?;
    let party = sqlx::query_as!(
        Party,
        "SELECT legal_name, address, state_code, gstin FROM billing.profiles
         WHERE reseller_id = $1",
        reseller
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(BillingError::NoProfile(buyer))?;
    let items = [advance(
        "Advance for email services",
        amount,
        rule.within(amount)?,
        rule.sac,
    )?];
    let voucher = NewDocument {
        payment,
        ledger_entry,
        ..NewDocument::new(
            DocumentKind::ReceiptVoucher,
            today(conn).await?,
            buyer,
            (&seller, &party),
            &items,
        )
    };
    voucher.issue(conn).await.map(Some)
}

/// The only line of a voucher. The tax is contained in `total`.
fn advance(description: &str, total: i64, tax: Tax, sac: String) -> Result<NewItem, BillingError> {
    Ok(NewItem {
        position: 1,
        charge: None,
        description: description.to_owned(),
        sac,
        net: sum([total, -tax.total()?])?,
        tax,
    })
}

/// Refund voucher for a refund with status `done`. `None` if the payment has no
/// receipt voucher.
pub async fn for_refund(
    conn: &mut PgConnection,
    refund: Uuid,
) -> Result<Option<Uuid>, BillingError> {
    let paid_back = sqlx::query!(
        "SELECT r.payment_id, r.amount_minor, r.status, p.buyer_reseller_id
         FROM billing.refunds r JOIN billing.payments p ON p.id = r.payment_id WHERE r.id = $1",
        refund
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(BillingError::NotFound)?;
    // A document cannot be taken back if the provider refuses later.
    if paid_back.status != "done" {
        return Err(BillingError::Data("a voucher for an unfinished refund"));
    }
    let Some(reseller) = paid_back.buyer_reseller_id else {
        return Ok(None);
    };
    let buyer = Buyer::Reseller(reseller);
    lock_buyer(conn, buyer).await?;
    let known = sqlx::query_scalar!(
        "SELECT id FROM billing.documents WHERE refund_id = $1",
        refund
    )
    .fetch_optional(&mut *conn)
    .await?;
    if known.is_some() {
        return Ok(known);
    }
    let voucher = of_payment(conn, DocumentKind::ReceiptVoucher, paid_back.payment_id).await?;
    let Some(voucher) = voucher else {
        return Ok(None);
    };
    let money = (Some(paid_back.payment_id), Some(refund), None);
    refund_voucher(conn, buyer, voucher, paid_back.amount_minor, money)
        .await
        .map(Some)
}

/// For money that belongs to a payment and its refund, or to an entry in the
/// ledger. With the tax of the receipt voucher.
async fn refund_voucher(
    conn: &mut PgConnection,
    buyer: Buyer,
    voucher: Uuid,
    total: i64,
    (payment, refund, ledger_entry): (Option<Uuid>, Option<Uuid>, Option<Uuid>),
) -> Result<Uuid, BillingError> {
    let voucher = sqlx::query!(
        r#"SELECT d.id, d.seller AS "seller: Json<Party>", d.buyer AS "buyer: Json<Party>",
                  d.place_of_supply, i.sac, i.tax_rate_bp
           FROM billing.documents d JOIN billing.document_items i ON i.document_id = d.id
           WHERE d.kind = 'receipt_voucher' AND d.id = $1"#,
        voucher
    )
    .fetch_one(&mut *conn)
    .await?;
    let same_state = voucher.seller.state_code == voucher.place_of_supply;
    let items = [advance(
        "Refund of an advance",
        total,
        Tax::within(total, voucher.tax_rate_bp, same_state)?,
        voucher.sac,
    )?];
    let document = NewDocument {
        corrects: Some(voucher.id),
        payment,
        refund,
        ledger_entry,
        ..NewDocument::new(
            DocumentKind::RefundVoucher,
            today(conn).await?,
            buyer,
            (&voucher.seller, &voucher.buyer),
            &items,
        )
    };
    document.issue(conn).await
}

/// Writes one missing monthly invoice of a reseller; `false` if none is left.
/// Only months that were over before `today`. Tax details cannot change within
/// one invoice, so a month in which they did gets several.
pub async fn monthly(db: &Db, today: Date) -> Result<bool, BillingError> {
    monthly_in(db.begin_system().await?, today).await
}

/// The same in a transaction from which `today` comes: otherwise the clock could jump
/// between them.
pub(crate) async fn monthly_in(mut tx: SystemTx, today: Date) -> Result<bool, BillingError> {
    let this_month = today
        .replace_day(1)
        .map_err(|_| BillingError::Data("month"))?;
    let conn = tx.conn();
    if !time_is_sure(conn).await? {
        return Ok(false);
    }
    let open = sqlx::query!(
        r#"SELECT c.buyer_reseller_id AS "reseller!", c.seller_state, c.buyer_state, c.tax_rate_bp,
                  date_trunc('month', c.created_at AT TIME ZONE 'Asia/Kolkata')::date AS "month!"
           FROM billing.charges c
           WHERE c.seller_id IS NULL AND c.buyer_reseller_id IS NOT NULL AND c.total_minor > 0
             AND num_nonnulls(c.sac, c.seller_state, c.buyer_state) = 3
             AND c.created_at < $1::date::timestamp AT TIME ZONE 'Asia/Kolkata'
             AND NOT EXISTS (SELECT 1 FROM billing.document_items i WHERE i.charge_id = c.id)
           ORDER BY c.created_at, c.id LIMIT 1"#,
        this_month
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(open) = open else {
        // After all others, so that one bad charge does not hold them up.
        let incomplete = sqlx::query_scalar!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM billing.charges c
                   WHERE c.seller_id IS NULL AND c.buyer_reseller_id IS NOT NULL
                     AND c.total_minor > 0
                     AND num_nonnulls(c.sac, c.seller_state, c.buyer_state) < 3
                     AND c.created_at < $1::date::timestamp AT TIME ZONE 'Asia/Kolkata')
               AS "exists!""#,
            this_month
        )
        .fetch_one(conn)
        .await?;
        return if incomplete {
            Err(INCOMPLETE)
        } else {
            Ok(false)
        };
    };
    let buyer = Buyer::Reseller(open.reseller);
    lock_buyer(conn, buyer).await?;
    let mut charges = sqlx::query_as!(
        Charge,
        r#"SELECT c.id, c.description, c.sac, c.tax_rate_bp, c.net_minor, c.cgst_minor,
                  c.sgst_minor, c.igst_minor, c.total_minor, c.seller_state, c.buyer_state,
                  s.id AS "settings?", s.gstin AS "gstin?"
           FROM billing.charges c
           LEFT JOIN LATERAL (
               SELECT t.id, t.gstin FROM billing.tax_settings t
               WHERE t.valid_from <= (c.created_at AT TIME ZONE 'Asia/Kolkata')::date
               ORDER BY (t.state_code = c.seller_state AND t.rate_bp = c.tax_rate_bp) DESC,
                        t.valid_from DESC, t.id DESC LIMIT 1) s ON true
           WHERE c.seller_id IS NULL AND c.buyer_reseller_id = $1 AND c.total_minor > 0
             AND c.sac IS NOT NULL AND c.seller_state = $2 AND c.buyer_state = $3
             AND c.tax_rate_bp = $4
             AND c.created_at >= $5::date::timestamp AT TIME ZONE 'Asia/Kolkata'
             AND c.created_at < ($5::date + interval '1 month') AT TIME ZONE 'Asia/Kolkata'
             AND NOT EXISTS (SELECT 1 FROM billing.document_items i WHERE i.charge_id = c.id)
           ORDER BY c.id LIMIT $6"#,
        open.reseller,
        open.seller_state,
        open.buyer_state,
        open.tax_rate_bp,
        open.month,
        MAX_ITEMS
    )
    .fetch_all(&mut *conn)
    .await?;
    let Some(gstin) = charges.first().map(|charge| charge.gstin.clone()) else {
        return Ok(true); // Another worker was faster.
    };
    // Another registration of the platform is another seller.
    charges.retain(|charge| charge.gstin == gstin);
    let (seller, party) = parties(conn, buyer, &charges).await?;
    let items = items(&charges)?;
    let total = sum(charges.iter().map(|charge| charge.total_minor))?;
    let advances = use_up(total, &open_vouchers(conn, open.reseller).await?)?;
    let invoice = NewDocument {
        advances: &advances,
        month: Some(open.month),
        ..NewDocument::new(
            DocumentKind::Invoice,
            today,
            buyer,
            (&seller, &party),
            &items,
        )
    };
    invoice.issue(conn).await?;
    tx.commit().await?;
    Ok(true)
}

/// Receipt vouchers, oldest first, and what no invoice or refund has used up.
/// Negative if a payment was refunded whose voucher an invoice had used.
async fn open_vouchers(
    conn: &mut PgConnection,
    reseller: Uuid,
) -> Result<Vec<(Uuid, i64)>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT v.id, (v.total_minor
                   - coalesce((SELECT sum(a.amount_minor) FROM billing.document_advances a
                               WHERE a.voucher_id = v.id), 0)
                   - coalesce((SELECT sum(r.total_minor) FROM billing.documents r
                               WHERE r.corrects_id = v.id), 0))::bigint AS "open!"
           FROM billing.documents v
           WHERE v.kind = 'receipt_voucher' AND v.buyer_reseller_id = $1 ORDER BY v.id"#,
        reseller
    )
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().map(|row| (row.id, row.open)).collect())
}

/// Spreads an invoice over the vouchers. What they do not cover was paid in
/// another way or on credit.
fn use_up(total: i64, vouchers: &[(Uuid, i64)]) -> Result<Vec<(Uuid, i64)>, BillingError> {
    let mut left = sum(vouchers.iter().map(|voucher| voucher.1))?.min(total);
    let mut used = Vec::new();
    for &(voucher, open) in vouchers {
        let part = open.min(left);
        if part > 0 {
            used.push((voucher, part));
            left -= part;
        }
    }
    Ok(used)
}

/// Complete in itself: seller, buyer and tax as they were.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Document {
    pub id: Uuid,
    pub kind: DocumentKind,
    pub number: String,
    pub issued_on: Date,
    /// Buyer, if it is a reseller.
    pub reseller: Option<Uuid>,
    /// Buyer, if it is a customer directly under the platform.
    pub customer: Option<Uuid>,
    pub seller: Party,
    pub buyer: Party,
    /// GST code of the state that gets the tax.
    pub place_of_supply: String,
    pub place_of_supply_name: String,
    pub currency: String,
    pub net_minor: i64,
    pub cgst_minor: i64,
    pub sgst_minor: i64,
    pub igst_minor: i64,
    pub total_minor: i64,
    /// The invoice of a credit note, or the receipt voucher of a refund voucher.
    pub corrects: Option<Uuid>,
    pub corrects_number: Option<String>,
    /// Day on which that document was issued.
    pub corrects_date: Option<Date>,
    pub reason: Option<String>,
    /// Payment that belongs to a voucher or to the invoice of a customer.
    pub payment: Option<Uuid>,
    /// First day of the month that an invoice is about.
    pub month: Option<Date>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// Whether the PDF file can be downloaded. It is written in the background,
    /// usually within seconds.
    pub pdf_ready: bool,
}

struct Row {
    id: Uuid,
    kind: String,
    number: String,
    issued_on: Date,
    buyer_reseller_id: Option<Uuid>,
    buyer_customer_id: Option<Uuid>,
    seller: Json<Party>,
    buyer: Json<Party>,
    place_of_supply: String,
    currency: String,
    net_minor: i64,
    cgst_minor: i64,
    sgst_minor: i64,
    igst_minor: i64,
    total_minor: i64,
    corrects_id: Option<Uuid>,
    corrects_number: Option<String>,
    corrects_date: Option<Date>,
    reason: Option<String>,
    payment_id: Option<Uuid>,
    month: Option<Date>,
    created_at: OffsetDateTime,
    pdf_ready: bool,
}

impl TryFrom<Row> for Document {
    type Error = BillingError;
    fn try_from(row: Row) -> Result<Self, BillingError> {
        Ok(Self {
            id: row.id,
            kind: DocumentKind::parse(&row.kind)?,
            number: row.number,
            issued_on: row.issued_on,
            reseller: row.buyer_reseller_id,
            customer: row.buyer_customer_id,
            seller: row.seller.0,
            buyer: row.buyer.0,
            place_of_supply_name: state_name(&row.place_of_supply)
                .unwrap_or_default()
                .to_owned(),
            place_of_supply: row.place_of_supply,
            currency: row.currency,
            net_minor: row.net_minor,
            cgst_minor: row.cgst_minor,
            sgst_minor: row.sgst_minor,
            igst_minor: row.igst_minor,
            total_minor: row.total_minor,
            corrects: row.corrects_id,
            corrects_number: row.corrects_number,
            corrects_date: row.corrects_date,
            reason: row.reason,
            payment: row.payment_id,
            month: row.month,
            created_at: row.created_at,
            pdf_ready: row.pdf_ready,
        })
    }
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct DocumentItem {
    /// In a credit note, the same as in its invoice.
    pub position: i16,
    pub charge: Option<Uuid>,
    pub description: String,
    pub period_start: Option<Date>,
    /// The first day that is not included.
    pub period_end: Option<Date>,
    pub sac: String,
    pub tax_rate_bp: i32,
    pub net_minor: i64,
    pub cgst_minor: i64,
    pub sgst_minor: i64,
    pub igst_minor: i64,
}

/// Part of an advance that an invoice uses up.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct UsedAdvance {
    pub voucher: Uuid,
    pub number: String,
    /// Of the voucher.
    pub issued_on: Date,
    /// With tax.
    pub amount_minor: i64,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct DocumentDetail {
    #[serde(flatten)]
    pub document: Document,
    pub items: Vec<DocumentItem>,
    pub advances: Vec<UsedAdvance>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DocumentFilter {
    pub kind: Option<DocumentKind>,
    /// The buyer.
    pub reseller: Option<Uuid>,
    pub customer: Option<Uuid>,
    /// Days of issue, both included.
    pub from: Option<Date>,
    pub to: Option<Date>,
}

/// Newest first, or only the one with this ID. A reseller sees its own and those
/// below it, a customer only its own: the reseller of one that has moved does not
/// see what it bought from the platform.
async fn select(
    conn: &mut PgConnection,
    scope: ScopeFilter,
    id: Option<Uuid>,
    filter: DocumentFilter,
    page: PageRequest,
) -> Result<Vec<Row>, sqlx::Error> {
    sqlx::query_as!(
        Row,
        r#"SELECT d.id, d.kind, d.number, d.issued_on, d.buyer_reseller_id, d.buyer_customer_id,
                  d.seller AS "seller: Json<Party>", d.buyer AS "buyer: Json<Party>",
                  d.place_of_supply, d.currency, d.net_minor, d.cgst_minor, d.sgst_minor,
                  d.igst_minor, d.total_minor, d.corrects_id,
                  (SELECT o.number FROM billing.documents o WHERE o.id = d.corrects_id)
                      AS corrects_number,
                  (SELECT o.issued_on FROM billing.documents o WHERE o.id = d.corrects_id)
                      AS corrects_date,
                  d.reason, d.payment_id, d.month, d.created_at,
                  EXISTS (SELECT 1 FROM billing.document_files f WHERE f.document_id = d.id)
                      AS "pdf_ready!"
           FROM billing.documents d
           WHERE ($1 OR d.buyer_customer_id = $3
                  OR d.buyer_reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                             WHERE ancestor_id = $2))
             AND ($4::uuid IS NULL OR d.id = $4)
             AND ($5::text IS NULL OR d.kind = $5)
             AND ($6::uuid IS NULL OR d.id < $6)
             AND ($8::uuid IS NULL OR d.buyer_reseller_id = $8)
             AND ($9::uuid IS NULL OR d.buyer_customer_id = $9)
             AND ($10::date IS NULL OR d.issued_on >= $10)
             AND ($11::date IS NULL OR d.issued_on <= $11)
           ORDER BY d.id DESC LIMIT $7"#,
        scope.all,
        scope.reseller,
        scope.customer,
        id,
        filter.kind.map(DocumentKind::as_str),
        page.before,
        page.limit + 1,
        filter.reseller,
        filter.customer,
        filter.from,
        filter.to
    )
    .fetch_all(conn)
    .await
}

pub(crate) async fn find(
    conn: &mut PgConnection,
    scope: ScopeFilter,
    id: Uuid,
) -> Result<DocumentDetail, BillingError> {
    let one = PageRequest {
        limit: 1,
        before: None,
    };
    let document = select(conn, scope, Some(id), DocumentFilter::default(), one)
        .await?
        .pop()
        .ok_or(BillingError::NotFound)?
        .try_into()?;
    let items = sqlx::query_as!(
        DocumentItem,
        r#"SELECT i.position, i.charge_id AS charge, i.description,
                  c.period_start AS "period_start?", c.period_end AS "period_end?", i.sac,
                  i.tax_rate_bp, i.net_minor, i.cgst_minor, i.sgst_minor, i.igst_minor
           FROM billing.document_items i LEFT JOIN billing.charges c ON c.id = i.charge_id
           WHERE i.document_id = $1 ORDER BY i.position"#,
        id
    )
    .fetch_all(&mut *conn)
    .await?;
    let advances = sqlx::query_as!(
        UsedAdvance,
        "SELECT a.voucher_id AS voucher, v.number, v.issued_on, a.amount_minor
         FROM billing.document_advances a JOIN billing.documents v ON v.id = a.voucher_id
         WHERE a.document_id = $1 ORDER BY v.id",
        id
    )
    .fetch_all(conn)
    .await?;
    Ok(DocumentDetail {
        document,
        items,
        advances,
    })
}

pub async fn list(
    db: &Db,
    actor: &Identity,
    filter: DocumentFilter,
    page: PageRequest,
) -> Result<Page<Document>, BillingError> {
    actor.require(Permission::BillingRead)?;
    let mut tx = db.begin(actor.scope()).await?;
    if let Some(reseller) = filter.reseller {
        resolve_reseller(&mut tx, reseller).await?;
    }
    if let Some(customer) = filter.customer {
        resolve_customer(&mut tx, customer).await?;
    }
    let rows = select(tx.conn(), actor.scope().filter(), None, filter, page).await?;
    tx.commit().await?;
    let page = Page::from_rows(rows, page.limit, |row| row.id);
    Ok(Page {
        next: page.next,
        items: page
            .items
            .into_iter()
            .map(Document::try_from)
            .collect::<Result<_, _>>()?,
    })
}

pub async fn get(db: &Db, actor: &Identity, id: Uuid) -> Result<DocumentDetail, BillingError> {
    actor.require(Permission::BillingRead)?;
    let mut tx = db.begin(actor.scope()).await?;
    let document = find(tx.conn(), actor.scope().filter(), id).await?;
    tx.commit().await?;
    Ok(document)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KINDS: [DocumentKind; 4] = [
        DocumentKind::Invoice,
        DocumentKind::CreditNote,
        DocumentKind::ReceiptVoucher,
        DocumentKind::RefundVoucher,
    ];

    #[test]
    fn numbers_change_with_the_financial_year() {
        let day =
            |text| Date::parse(text, &time::format_description::well_known::Iso8601::DATE).unwrap();
        let on = |text| number(DocumentKind::Invoice, fiscal_year(day(text)), 7);
        assert_eq!(on("2027-03-31"), "INV/26-27/000007");
        assert_eq!(on("2027-04-01"), "INV/27-28/000007");
        assert_eq!(on("2099-04-01"), "INV/99-00/000007");
    }

    #[test]
    fn numbers_are_short_and_differ_by_kind() {
        let numbers = KINDS.map(|kind| number(kind, 2026, 999_999));
        for (index, text) in numbers.iter().enumerate() {
            assert_eq!(text.len(), 16);
            assert!(
                text.bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b"-/".contains(&b))
            );
            assert!(!numbers[..index].contains(text));
        }
        for kind in KINDS {
            assert_eq!(DocumentKind::parse(kind.as_str()).unwrap(), kind);
        }
    }

    #[test]
    fn an_invoice_uses_the_oldest_advance_first() {
        let [a, b, c] = [1, 2, 3].map(Uuid::from_u128);
        let used = |total, open: &[(Uuid, i64)]| use_up(total, open).unwrap();
        assert_eq!(used(150, &[(a, 100), (b, 100)]), [(a, 100), (b, 50)]);
        assert_eq!(used(100, &[(a, 0), (b, 100), (c, 5)]), [(b, 100)]);
        assert_eq!(used(500, &[(a, 100)]), [(a, 100)]);
        assert_eq!(used(500, &[]), []);
        // The refund of an advance that was used up takes from the others.
        assert_eq!(used(500, &[(a, -60), (b, 100)]), [(b, 40)]);
        assert_eq!(used(500, &[(a, -100), (b, 100)]), []);
        assert_eq!(used(500, &[(a, -200), (b, 100)]), []);
    }

    #[test]
    fn only_the_unused_part_of_a_voucher_goes_back() {
        let [a, b] = [1, 2].map(Uuid::from_u128);
        let part = |open: &[(Uuid, i64)], amount| unused(open, a, amount).unwrap();
        assert_eq!(part(&[(a, 100)], 100), 100);
        assert_eq!(part(&[(a, 100)], 30), 30);
        assert_eq!(part(&[(a, 40), (b, 500)], 100), 40);
        assert_eq!(part(&[(a, 0), (b, 500)], 100), 0);
        assert_eq!(part(&[(a, 100), (b, -60)], 100), 40);
        assert_eq!(part(&[(a, 100), (b, -200)], 100), 0);
        assert_eq!(part(&[], 100), 0);
    }

    #[test]
    fn the_tax_in_an_advance_is_never_more_than_the_advance() {
        for total in (1..500).chain([99_999, 118_000, 100_000_000_000]) {
            for rate in [0, 2, 1800, 10_000] {
                for same_state in [true, false] {
                    let tax = Tax::within(total, rate, same_state).unwrap();
                    let item = advance("x", total, tax, String::new()).unwrap();
                    assert!(item.net >= 0, "{total} {rate}");
                    assert_eq!(item.net + tax.total().unwrap(), total);
                }
            }
        }
    }
}
