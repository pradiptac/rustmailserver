//! What signed-in users see of wallets and do with them. Each wallet is kept by
//! whoever is right above the reseller: the platform or its master.

use std::sync::Arc;

use resellermail_audit::{Action, Event};
use resellermail_auth::Auth;
use resellermail_core::{Client, Page, PageRequest, ResellerId};
use resellermail_rbac::{Identity, Permission, ScopedTx, SystemTx, Tenant};
use resellermail_tenants::resolve_reseller;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    BillingError,
    charge::Buyer,
    documents,
    period::today,
    renew, sold_here, tax,
    wallet::{self, EntryKind, Posted},
};

const MAX_AMOUNT: i64 = 100_000_000_000;
/// The provider does not accept less.
const MIN_TOP_UP: i64 = 100;
/// How long a payment link for a top-up can be used.
const TOP_UP_DAYS: i32 = 7;
const KEY_USED: BillingError = BillingError::Conflict(
    "This Idempotency-Key was already used for something else. Use a new one.",
);

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct Wallet {
    pub reseller: Uuid,
    pub reseller_name: String,
    pub currency: String,
    /// In paise. Below zero if credit is used.
    pub balance_minor: i64,
    /// How far the balance may fall below zero.
    pub credit_limit_minor: i64,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Clone, Debug, Default)]
pub struct WalletFilter {
    /// Only balances below this amount.
    pub below_minor: Option<i64>,
    /// Part of the name of the reseller.
    pub search: Option<String>,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct WalletEntry {
    pub id: Uuid,
    /// Counts the entries of this wallet.
    pub sequence: i64,
    /// `top_up`, `manual_payment`, `manual_credit`, `manual_debit`, `charge`, `refund`,
    /// `refund_returned`, `dispute` or `dispute_returned`.
    pub kind: String,
    /// Either this or the debit is 0.
    pub credit_minor: i64,
    pub debit_minor: i64,
    pub balance_after_minor: i64,
    /// The charge, the payment, or what a person entered.
    pub reference: String,
    pub description: String,
    /// The payment that this correction takes back.
    pub reverses: Option<Uuid>,
    /// The correction that took this payment back.
    pub reversed_by: Option<Uuid>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Credit,
    Debit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AdjustmentKind {
    /// Money arrived outside of the platform. Always a credit.
    Payment,
    /// No money moved.
    Correction,
}

pub struct Adjustment {
    pub kind: AdjustmentKind,
    pub direction: Direction,
    pub amount: i64,
    /// For example the number of a bank transfer. Used once for payments, for
    /// credits and for debits.
    pub reference: String,
    pub description: Option<String>,
    /// A payment in the same wallet that did not last.
    pub reverses: Option<Uuid>,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct TopUp {
    pub id: Uuid,
    pub reseller: Uuid,
    pub amount_minor: i64,
    pub currency: String,
    /// `creating`, `open`, `paid`, `cancelling`, `cancelled`, `expired` or
    /// `failed`.
    pub status: String,
    /// Where to pay, while the status is `open`.
    pub url: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub paid_at: Option<OffsetDateTime>,
}

const fn invalid(field: &'static str, message: &'static str) -> BillingError {
    BillingError::Invalid { field, message }
}

fn valid_key(key: Option<&str>) -> Result<&str, BillingError> {
    key.filter(|key| (1..=100).contains(&key.len()))
        .ok_or(invalid(
            "Idempotency-Key",
            "This header is needed here, with 1 to 100 characters.",
        ))
}

fn valid_text(text: &str, longest: usize, error: BillingError) -> Result<String, BillingError> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > longest || text.chars().any(char::is_control) {
        return Err(error);
    }
    Ok(text.to_owned())
}

/// A reseller inside the scope, and who is right above it.
struct Owner {
    tenant: Tenant,
    parent: Option<Uuid>,
}

async fn owner(tx: &mut ScopedTx, reseller: Uuid) -> Result<Owner, BillingError> {
    let tenant = resolve_reseller(tx, reseller).await?;
    let parent = sqlx::query_scalar!(
        "SELECT parent_id FROM reseller.resellers WHERE id = $1",
        reseller
    )
    .fetch_one(tx.conn())
    .await?;
    Ok(Owner { tenant, parent })
}

/// Keeps the reseller from being closed until the transaction ends.
async fn lock_open(tx: &mut ScopedTx, reseller: Uuid) -> Result<(), BillingError> {
    let status = sqlx::query_scalar!(
        "SELECT status FROM reseller.resellers WHERE id = $1 FOR SHARE",
        reseller
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(BillingError::NotFound)?;
    if status == "closed" {
        return Err(BillingError::Conflict(
            "This reseller is closed. Restore it first.",
        ));
    }
    Ok(())
}

async fn find(conn: &mut PgConnection, reseller: Uuid) -> Result<Wallet, BillingError> {
    Ok(sqlx::query_as!(
        Wallet,
        r#"SELECT w.reseller_id AS reseller, r.name AS reseller_name, w.currency, w.balance_minor,
                  w.credit_limit_minor, w.updated_at
           FROM reseller.reseller_wallets w JOIN reseller.resellers r ON r.id = w.reseller_id
           WHERE w.reseller_id = $1"#,
        reseller
    )
    .fetch_one(conn)
    .await?)
}

async fn lock(conn: &mut PgConnection, reseller: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "SELECT reseller_id FROM reseller.reseller_wallets WHERE reseller_id = $1 FOR UPDATE",
        reseller
    )
    .fetch_one(conn)
    .await?;
    Ok(())
}

#[derive(Clone)]
pub struct Wallets {
    auth: Arc<Auth>,
    elsewhere: bool,
}

impl Wallets {
    pub const fn new(auth: Arc<Auth>) -> Self {
        Self {
            auth,
            elsewhere: false,
        }
    }

    /// Another portal bills: what is left in a wallet can be paid back, and no more comes in.
    #[must_use]
    pub const fn sold_elsewhere(mut self) -> Self {
        self.elsewhere = true;
        self
    }

    async fn begin(&self, actor: &Identity, needs: Permission) -> Result<ScopedTx, BillingError> {
        actor.require(needs)?;
        Ok(self.auth.db().begin(actor.scope()).await?)
    }

    /// The wallets in the scope, that of the newest reseller first.
    pub async fn list(
        &self,
        actor: &Identity,
        filter: &WalletFilter,
        page: PageRequest,
    ) -> Result<Page<Wallet>, BillingError> {
        let mut tx = self.begin(actor, Permission::BillingRead).await?;
        let scope = tx.scope().filter();
        let rows = sqlx::query_as!(
            Wallet,
            r#"SELECT w.reseller_id AS reseller, r.name AS reseller_name, w.currency,
                      w.balance_minor, w.credit_limit_minor, w.updated_at
               FROM reseller.reseller_wallets w JOIN reseller.resellers r ON r.id = w.reseller_id
               WHERE ($1 OR w.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                              WHERE ancestor_id = $2))
                 AND ($3::bigint IS NULL OR w.balance_minor < $3)
                 AND ($4::text IS NULL OR strpos(lower(r.name), lower($4)) > 0)
                 AND ($5::uuid IS NULL OR w.reseller_id < $5)
               ORDER BY w.reseller_id DESC LIMIT $6"#,
            scope.all,
            scope.reseller,
            filter.below_minor,
            filter.search.as_deref(),
            page.before,
            page.limit + 1
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(Page::from_rows(rows, page.limit, |row| row.reseller))
    }

    pub async fn get(
        &self,
        actor: &Identity,
        reseller: ResellerId,
    ) -> Result<Wallet, BillingError> {
        let mut tx = self.begin(actor, Permission::BillingRead).await?;
        owner(&mut tx, reseller.as_uuid()).await?;
        let wallet = find(tx.conn(), reseller.as_uuid()).await?;
        tx.commit().await?;
        Ok(wallet)
    }

    /// Newest first.
    pub async fn entries(
        &self,
        actor: &Identity,
        reseller: ResellerId,
        page: PageRequest,
    ) -> Result<Page<WalletEntry>, BillingError> {
        let mut tx = self.begin(actor, Permission::BillingRead).await?;
        owner(&mut tx, reseller.as_uuid()).await?;
        let rows = sqlx::query_as!(
            WalletEntry,
            r#"SELECT e.id, e.sequence, e.kind, e.credit_minor, e.debit_minor, e.balance_after_minor,
                    e.reference, e.description, r.payment_entry_id AS "reverses?",
                    b.entry_id AS "reversed_by?", e.created_at
             FROM reseller.wallet_ledger e
             LEFT JOIN billing.payment_reversals r ON r.entry_id = e.id
             LEFT JOIN billing.payment_reversals b ON b.payment_entry_id = e.id
             WHERE e.reseller_id = $1
               AND ($2::uuid IS NULL OR e.sequence < (SELECT l.sequence FROM reseller.wallet_ledger l
                                                    WHERE l.reseller_id = $1 AND l.id = $2))
             ORDER BY e.sequence DESC LIMIT $3"#,
            reseller.as_uuid(),
            page.before,
            page.limit + 1
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(Page::from_rows(rows, page.limit, |row| row.id))
    }

    /// For a change that only the seller right above the reseller may make.
    async fn begin_as_keeper(
        &self,
        actor: &Identity,
        reseller: Uuid,
    ) -> Result<(SystemTx, Tenant), BillingError> {
        let mut tx = self.begin(actor, Permission::WalletsManage).await?;
        let owner = owner(&mut tx, reseller).await?;
        if actor.tenant.reseller_id() == Some(reseller) {
            return Err(BillingError::Forbidden(
                "You cannot change your own wallet. Ask whoever is above you.",
            ));
        }
        if actor.tenant.reseller_id() != owner.parent {
            return Err(BillingError::Forbidden(
                "This wallet is kept by the master reseller above it.",
            ));
        }
        lock_open(&mut tx, reseller).await?;
        let mut tx = tx.into_system().await?;
        lock(tx.conn(), reseller).await?;
        Ok((tx, owner.tenant))
    }

    /// Enters money that was paid outside of the platform, or a correction. The
    /// same request is booked once.
    pub async fn adjust(
        &self,
        actor: &Identity,
        reseller: ResellerId,
        wanted: Adjustment,
        key: Option<&str>,
        client: &Client,
    ) -> Result<WalletEntry, BillingError> {
        let reseller = reseller.as_uuid();
        let (mut tx, tenant) = self.begin_as_keeper(actor, reseller).await?;
        let key = valid_key(key)?;
        if !(1..=MAX_AMOUNT).contains(&wanted.amount) {
            return Err(invalid(
                "amount_minor",
                "Enter an amount of more than ₹0 and at most ₹1,00,00,00,000.",
            ));
        }
        let reference = valid_text(
            &wanted.reference,
            100,
            invalid("reference", "Enter a reference of up to 100 characters."),
        )?;
        let (kind, usual) = match (wanted.kind, wanted.direction) {
            (AdjustmentKind::Payment, Direction::Credit) => {
                (EntryKind::ManualPayment, "Payment received")
            }
            (AdjustmentKind::Payment, Direction::Debit) => {
                return Err(invalid(
                    "direction",
                    "A payment is a credit. Use a correction to take money away.",
                ));
            }
            (AdjustmentKind::Correction, Direction::Credit) => {
                (EntryKind::ManualCredit, "Correction")
            }
            (AdjustmentKind::Correction, Direction::Debit) => {
                (EntryKind::ManualDebit, "Correction")
            }
        };
        if wanted.reverses.is_some() && kind != EntryKind::ManualDebit {
            return Err(invalid(
                "reverses",
                "Only a correction that takes money away can take a payment back.",
            ));
        }
        let name = kind.as_str();
        let description = valid_text(
            wanted.description.as_deref().unwrap_or(usual),
            500,
            invalid(
                "description",
                "Enter a description of up to 500 characters.",
            ),
        )?;
        if let Some(known) = with_key(tx.conn(), reseller, key).await? {
            let same = known.kind == name
                && known.credit_minor + known.debit_minor == wanted.amount
                && known.reference == reference
                && known.reverses == wanted.reverses;
            return if same { Ok(known) } else { Err(KEY_USED) };
        }
        if self.elsewhere {
            // Without this a wallet that was not empty could never be closed.
            let balance = find(tx.conn(), reseller).await?.balance_minor;
            let settles = match wanted.direction {
                Direction::Credit => wanted.amount <= balance.saturating_neg(),
                Direction::Debit => wanted.amount <= balance,
            };
            if !settles {
                return Err(BillingError::Elsewhere);
            }
        }
        if let Some(payment) = wanted.reverses {
            reversible(tx.conn(), reseller, payment, wanted.amount).await?;
        }
        let entry = wallet::Entry {
            kind,
            amount: wanted.amount,
            reference: &reference,
            description: &description,
            actor: Some(actor.user_id),
        };
        match wallet::post_with_key(tx.conn(), reseller, &entry, Some(key)).await? {
            Posted::Done => {}
            Posted::Repeated => {
                return Err(BillingError::Conflict(
                    "This reference was already entered in this wallet.",
                ));
            }
            Posted::Insufficient => {
                return Err(BillingError::Conflict(
                    "The balance and the credit limit do not cover this amount.",
                ));
            }
        }
        if wanted.direction == Direction::Credit {
            renew::wake(tx.conn(), reseller).await?;
        }
        let mut detail =
            json!({"kind": name, "amount_minor": wanted.amount, "reference": reference});
        if let Some(payment) = wanted.reverses {
            detail["reverses"] = json!(payment);
        }
        self.record(
            &mut tx,
            actor,
            (reseller, tenant),
            Action::WalletAdjusted,
            detail,
            client,
        )
        .await?;
        let entry = with_key(tx.conn(), reseller, key)
            .await?
            .ok_or(BillingError::Data("wallet entry"))?;
        if kind == EntryKind::ManualPayment {
            documents::try_manual_payment(tx.conn(), entry.id).await?;
        }
        if let Some(payment) = wanted.reverses {
            sqlx::query!(
                "INSERT INTO billing.payment_reversals (entry_id, payment_entry_id) VALUES ($1, $2)",
                entry.id,
                payment
            )
            .execute(tx.conn())
            .await?;
            documents::try_reversal(tx.conn(), entry.id).await?;
        }
        let entry = WalletEntry {
            reverses: wanted.reverses,
            ..entry
        };
        tx.commit().await?;
        Ok(entry)
    }

    /// A lower limit than what is already used only stops further charges.
    pub async fn set_credit_limit(
        &self,
        actor: &Identity,
        reseller: ResellerId,
        limit: i64,
        client: &Client,
    ) -> Result<Wallet, BillingError> {
        let reseller = reseller.as_uuid();
        let (mut tx, tenant) = self.begin_as_keeper(actor, reseller).await?;
        sold_here(self.elsewhere)?;
        if !(0..=MAX_AMOUNT).contains(&limit) {
            return Err(invalid(
                "credit_limit_minor",
                "Enter an amount from ₹0 to ₹1,00,00,00,000.",
            ));
        }
        let before = find(tx.conn(), reseller).await?;
        if before.credit_limit_minor == limit {
            return Ok(before);
        }
        sqlx::query!(
            "UPDATE reseller.reseller_wallets SET credit_limit_minor = $2, updated_at = now()
             WHERE reseller_id = $1",
            reseller,
            limit
        )
        .execute(tx.conn())
        .await?;
        if limit > before.credit_limit_minor {
            renew::wake(tx.conn(), reseller).await?;
        }
        let detail = json!({"from_minor": before.credit_limit_minor, "to_minor": limit});
        let action = Action::WalletCreditLimitChanged;
        self.record(&mut tx, actor, (reseller, tenant), action, detail, client)
            .await?;
        let wallet = find(tx.conn(), reseller).await?;
        tx.commit().await?;
        Ok(wallet)
    }

    /// Asks for money online. The billing worker makes the payment link.
    pub async fn top_up(
        &self,
        actor: &Identity,
        reseller: ResellerId,
        amount: i64,
        key: Option<&str>,
        client: &Client,
    ) -> Result<TopUp, BillingError> {
        let reseller = reseller.as_uuid();
        let mut tx = self.begin(actor, Permission::BillingManage).await?;
        let owner = owner(&mut tx, reseller).await?;
        sold_here(self.elsewhere)?;
        if owner.parent.is_some() {
            return Err(BillingError::Forbidden(
                "This wallet cannot be topped up online. The master reseller above it enters \
                 payments.",
            ));
        }
        let key = valid_key(key)?;
        if !(MIN_TOP_UP..=MAX_AMOUNT).contains(&amount) {
            return Err(invalid(
                "amount_minor",
                "Enter an amount from ₹1 to ₹1,00,00,00,000.",
            ));
        }
        lock_open(&mut tx, reseller).await?;
        let mut tx = tx.into_system().await?;
        let day = today(tx.conn()).await?;
        // The state decides about the tax, so it is needed before any payment.
        tax::rule(tx.conn(), Buyer::Reseller(reseller), day)
            .await
            .map_err(|error| match error {
                BillingError::NoProfile(_) => {
                    BillingError::Conflict("Enter the billing address of this reseller first.")
                }
                other => other,
            })?;
        let id = Uuid::now_v7();
        let added = sqlx::query!(
            "INSERT INTO billing.payment_requests (id, buyer_reseller_id, purpose, description,
                 amount_minor, expires_at, request_key, created_by)
             VALUES ($1, $2, 'top_up', 'Wallet top-up', $3, now() + make_interval(days => $4), $5,
                 $6)
             ON CONFLICT (buyer_reseller_id, request_key) WHERE request_key IS NOT NULL
                 DO NOTHING",
            id,
            reseller,
            amount,
            TOP_UP_DAYS,
            key,
            actor.user_id.as_uuid()
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
        if added == 0 {
            let known = sqlx::query_scalar!(
                "SELECT id FROM billing.payment_requests
                 WHERE buyer_reseller_id = $1 AND request_key = $2",
                reseller,
                key
            )
            .fetch_one(tx.conn())
            .await?;
            let known = find_top_up(tx.conn(), known)
                .await?
                .filter(|known| known.amount_minor == amount);
            return known.ok_or(KEY_USED);
        }
        let detail = json!({"amount_minor": amount});
        let action = Action::WalletTopUpRequested;
        self.record(
            &mut tx,
            actor,
            (reseller, owner.tenant),
            action,
            detail,
            client,
        )
        .await?;
        let top_up = find_top_up(tx.conn(), id)
            .await?
            .ok_or(BillingError::Data("payment request"))?;
        tx.commit().await?;
        Ok(top_up)
    }

    pub async fn top_up_state(&self, actor: &Identity, id: Uuid) -> Result<TopUp, BillingError> {
        let mut tx = self.begin(actor, Permission::BillingRead).await?;
        let top_up = find_top_up(tx.conn(), id)
            .await?
            .ok_or(BillingError::NotFound)?;
        // Also without the row policies nobody sees a foreign one.
        resolve_reseller(&mut tx, top_up.reseller).await?;
        tx.commit().await?;
        Ok(top_up)
    }

    async fn record(
        &self,
        tx: &mut SystemTx,
        actor: &Identity,
        (reseller, tenant): (Uuid, Tenant),
        action: Action,
        detail: serde_json::Value,
        client: &Client,
    ) -> Result<(), sqlx::Error> {
        resellermail_audit::record(
            tx.conn(),
            Event {
                action,
                actor: Some(actor.user_id),
                resource: ("wallet", reseller),
                tenant,
                client: Some(client),
                detail,
            },
        )
        .await
    }
}

async fn with_key(
    conn: &mut PgConnection,
    reseller: Uuid,
    key: &str,
) -> Result<Option<WalletEntry>, sqlx::Error> {
    sqlx::query_as!(
        WalletEntry,
        r#"SELECT e.id, e.sequence, e.kind, e.credit_minor, e.debit_minor, e.balance_after_minor,
                e.reference, e.description, r.payment_entry_id AS "reverses?",
                b.entry_id AS "reversed_by?", e.created_at
         FROM reseller.wallet_ledger e
         LEFT JOIN billing.payment_reversals r ON r.entry_id = e.id
         LEFT JOIN billing.payment_reversals b ON b.payment_entry_id = e.id
         WHERE e.reseller_id = $1 AND e.request_key = $2"#,
        reseller,
        key
    )
    .fetch_optional(conn)
    .await
}

/// Whether `amount` of this payment can be taken back. The wallet is locked, so
/// nobody else does it meanwhile.
async fn reversible(
    conn: &mut PgConnection,
    reseller: Uuid,
    payment: Uuid,
    amount: i64,
) -> Result<(), BillingError> {
    let found = sqlx::query!(
        r#"SELECT l.credit_minor,
                  EXISTS (SELECT 1 FROM billing.payment_reversals r
                          WHERE r.payment_entry_id = l.id) AS "reversed!"
           FROM reseller.wallet_ledger l
           WHERE l.id = $1 AND l.reseller_id = $2 AND l.kind = 'manual_payment'"#,
        payment,
        reseller
    )
    .fetch_optional(conn)
    .await?
    .ok_or(invalid(
        "reverses",
        "This wallet has no payment with this ID that was entered by hand.",
    ))?;
    if found.reversed {
        return Err(BillingError::Conflict(
            "This payment was already taken back.",
        ));
    }
    if amount > found.credit_minor {
        return Err(BillingError::Conflict(
            "This is more than the payment that is taken back.",
        ));
    }
    Ok(())
}

async fn find_top_up(conn: &mut PgConnection, id: Uuid) -> Result<Option<TopUp>, sqlx::Error> {
    sqlx::query_as!(
        TopUp,
        r#"SELECT id, buyer_reseller_id AS "reseller!", amount_minor, currency, status,
                  CASE WHEN status = 'open' THEN url END AS url, expires_at, created_at, paid_at
           FROM billing.payment_requests WHERE id = $1 AND purpose = 'top_up'"#,
        id
    )
    .fetch_optional(conn)
    .await
}
