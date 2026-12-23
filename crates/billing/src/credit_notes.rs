//! Taking back part of an invoice. The invoice itself never changes.

use resellermail_audit::{Action, Event, record};
use resellermail_core::{Client, CustomerId, ResellerId};
use resellermail_rbac::{Db, Identity, Permission, Tenant};
use serde_json::json;
use sqlx::types::Json;
use uuid::Uuid;

use crate::{
    BillingError,
    charge::Buyer,
    documents::{DocumentDetail, DocumentKind, NewDocument, NewItem, find, lock_buyer},
    gstin::Party,
    money::{Tax, share, sum},
    period::today,
    renew,
    wallet::{self, EntryKind, Posted},
};

pub struct NewCreditNote {
    pub invoice: Uuid,
    /// Position of the item in the invoice.
    pub item: i16,
    /// Without tax. The tax follows from the item.
    pub net_minor: i64,
    pub reason: String,
}

const fn invalid(field: &'static str, message: &'static str) -> BillingError {
    BillingError::Invalid { field, message }
}

/// The part of `tax` that belongs to `net` more, after `before` of `whole` was
/// taken back already. All parts together are exactly the tax of the item.
fn part_of(tax: i64, before: i64, net: i64, whole: i64) -> Result<i64, BillingError> {
    Ok(share(tax, sum([before, net])?, whole)? - share(tax, before, whole)?)
}

/// Only by the platform. A reseller gets the amount in its wallet. A direct
/// customer only gets the document; the money goes back as a refund of the
/// payment.
pub async fn issue(
    db: &Db,
    actor: &Identity,
    new: &NewCreditNote,
    key: Option<&str>,
    client: &Client,
) -> Result<DocumentDetail, BillingError> {
    actor.require(Permission::BillingManage)?;
    crate::only_platform(actor)?;
    let key = key
        .filter(|key| (1..=100).contains(&key.len()))
        .ok_or(invalid(
            "Idempotency-Key",
            "Send this header with 1 to 100 characters that are new for each request.",
        ))?;
    let reason = new.reason.trim();
    if reason.is_empty() || reason.chars().count() > 500 || reason.chars().any(char::is_control) {
        return Err(invalid("reason", "Enter a reason of up to 500 characters."));
    }
    if new.net_minor <= 0 {
        return Err(invalid("net_minor", "Enter an amount above zero."));
    }
    let scope = actor.scope().filter();
    let mut tx = db.begin(actor.scope()).await?;
    let invoice = sqlx::query!(
        r#"SELECT number, buyer_reseller_id, buyer_customer_id, place_of_supply,
                  seller AS "seller: Json<Party>", buyer AS "buyer: Json<Party>"
           FROM billing.documents WHERE id = $1 AND kind = 'invoice' AND $2"#,
        new.invoice,
        scope.all
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(BillingError::NotFound)?;
    let (buyer, tenant, resource) = match (invoice.buyer_reseller_id, invoice.buyer_customer_id) {
        (Some(id), _) => (
            Buyer::Reseller(id),
            Tenant::Master(ResellerId::from_uuid(id)),
            "reseller",
        ),
        (None, Some(id)) => (
            Buyer::Customer(id),
            Tenant::Customer(CustomerId::from_uuid(id)),
            "customer",
        ),
        (None, None) => return Err(BillingError::Data("a document without a buyer")),
    };

    let mut tx = tx.into_system().await?;
    let conn = tx.conn();
    // The reseller, its wallet, then the documents: in this order everywhere.
    if let Buyer::Reseller(reseller) = buyer {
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
        .fetch_one(&mut *conn)
        .await?;
    }
    lock_buyer(conn, buyer).await?;
    let known = sqlx::query!(
        "SELECT d.id, d.reason, i.position, i.net_minor
         FROM billing.documents d JOIN billing.document_items i ON i.document_id = d.id
         WHERE d.corrects_id = $1 AND d.request_key = $2",
        new.invoice,
        key
    )
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(known) = known {
        let same = known.reason.as_deref() == Some(reason)
            && (known.position, known.net_minor) == (new.item, new.net_minor);
        if !same {
            return Err(BillingError::Conflict(
                "This Idempotency-Key was already used for another request.",
            ));
        }
        return find(conn, scope, known.id).await;
    }
    let item = sqlx::query!(
        r#"SELECT i.description, i.sac, i.tax_rate_bp, i.net_minor, i.cgst_minor, i.sgst_minor,
                  i.igst_minor,
                  (SELECT coalesce(sum(n.net_minor), 0)::bigint
                   FROM billing.documents d JOIN billing.document_items n ON n.document_id = d.id
                   WHERE d.corrects_id = i.document_id AND n.position = i.position)
                      AS "credited!"
           FROM billing.document_items i WHERE i.document_id = $1 AND i.position = $2"#,
        new.invoice,
        new.item
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(invalid("item", "The invoice has no item with this number."))?;
    if new.net_minor > item.net_minor - item.credited {
        return Err(BillingError::Conflict(
            "This is more than what is left of this item of the invoice.",
        ));
    }
    let part = |tax| part_of(tax, item.credited, new.net_minor, item.net_minor);
    let tax = Tax {
        rate_bp: item.tax_rate_bp,
        cgst: part(item.cgst_minor)?,
        sgst: part(item.sgst_minor)?,
        igst: part(item.igst_minor)?,
    };
    let items = [NewItem {
        position: new.item,
        charge: None,
        description: item.description,
        sac: item.sac,
        net: new.net_minor,
        tax,
    }];
    let mut note = NewDocument {
        place_of_supply: &invoice.place_of_supply,
        corrects: Some(new.invoice),
        reason: Some(reason),
        request_key: Some(key),
        actor: Some(actor.user_id),
        ..NewDocument::new(
            DocumentKind::CreditNote,
            today(conn).await?,
            buyer,
            (&invoice.seller, &invoice.buyer),
            &items,
        )
    };
    if let Buyer::Reseller(reseller) = buyer {
        let reference = note.id.to_string();
        let entry = wallet::Entry {
            kind: EntryKind::ManualCredit,
            amount: sum([new.net_minor, tax.total()?])?,
            reference: &reference,
            description: &format!("Credit note for invoice {}", invoice.number),
            actor: Some(actor.user_id),
        };
        if wallet::post(conn, reseller, &entry).await? != Posted::Done {
            return Err(BillingError::Data("the credit of a credit note"));
        }
        renew::wake(conn, reseller).await?;
        note.ledger_entry = sqlx::query_scalar!(
            "SELECT id FROM reseller.wallet_ledger
             WHERE reseller_id = $1 AND kind = 'manual_credit' AND reference = $2",
            reseller,
            reference
        )
        .fetch_optional(&mut *conn)
        .await?;
    }
    note.issue(conn).await?;
    let note = find(conn, scope, note.id).await?;
    let (Buyer::Reseller(id) | Buyer::Customer(id)) = buyer;
    record(
        conn,
        Event {
            action: Action::CreditNoteIssued,
            actor: Some(actor.user_id),
            resource: (resource, id),
            tenant,
            client: Some(client),
            detail: json!({"number": note.document.number, "invoice": invoice.number}),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(note)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_of_the_tax_add_up_exactly() {
        for whole in [1, 7, 100, 12_345, 99_999] {
            let tax = Tax::on(whole, 1800, true).unwrap().cgst;
            for step in [1, 3, 33, 5_000] {
                let (mut credited, mut given) = (0, 0);
                while credited < whole {
                    let net = step.min(whole - credited);
                    let part = part_of(tax, credited, net, whole).unwrap();
                    assert!(part >= 0, "{whole} {step}");
                    given += part;
                    credited += net;
                }
                assert_eq!(given, tax, "{whole} {step}");
            }
        }
    }
}
