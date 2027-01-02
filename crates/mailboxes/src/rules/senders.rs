//! Senders that a company blocks or trusts: single addresses or whole domains.

use resellermail_audit::Action;
use resellermail_core::{Client, CustomerId, Page, PageRequest};
use resellermail_domains::normalize_name;
use resellermail_rbac::{Identity, Permission, ScopedTx, Tenant};
use resellermail_tenants::resolve_customer;
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use super::{by_itself, complete_address, lock_rules, touch};
use crate::{Entry, MailboxError, Mailboxes, invalid, links::hint};

const MOST: i64 = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = RuleSenderKind)]
pub enum SenderKind {
    /// Mail from there is refused, and the sender hears that.
    Blocked,
    /// Never junk, and an address wins against a blocked domain: both only if SPF or DMARC prove
    /// the sender.
    Allowed,
}

impl SenderKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Blocked => "blocked",
            Self::Allowed => "allowed",
        }
    }

    fn parse(text: &str) -> Result<Self, MailboxError> {
        match text {
            "blocked" => Ok(Self::Blocked),
            "allowed" => Ok(Self::Allowed),
            _ => Err(MailboxError::Data("kind of a sender")),
        }
    }
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct RuleSender {
    pub id: Uuid,
    /// An address, or `@` and a domain. Its subdomains are not meant.
    pub sender: String,
    pub kind: SenderKind,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

pub struct NewSender {
    /// An address or a domain.
    pub sender: String,
    pub kind: SenderKind,
}

#[derive(Clone, Debug, Default)]
pub struct SenderFilter {
    pub kind: Option<SenderKind>,
    /// Part of the address or domain.
    pub search: Option<String>,
}

struct Row {
    id: Uuid,
    sender: String,
    kind: String,
    created_at: OffsetDateTime,
}

impl TryFrom<Row> for RuleSender {
    type Error = MailboxError;
    fn try_from(row: Row) -> Result<Self, MailboxError> {
        Ok(Self {
            id: row.id,
            sender: row.sender,
            kind: SenderKind::parse(&row.kind)?,
            created_at: row.created_at,
        })
    }
}

const WRONG: MailboxError = invalid(
    "sender",
    "Enter a complete address, like name@example.com, or a domain, like example.com.",
);

/// As the lists of the mail server have it, and its domain.
fn parse(text: &str) -> Result<(String, String), MailboxError> {
    let text = text.trim();
    let domain = text.strip_prefix('@').unwrap_or(text);
    if !domain.contains('@') {
        let domain = normalize_name(domain).map_err(|_| WRONG)?;
        return Ok((format!("@{domain}"), domain));
    }
    let address = complete_address(text).ok_or(WRONG)?;
    let domain = address.rsplit_once('@').ok_or(WRONG)?.1.to_owned();
    Ok((address, domain))
}

/// For the log: a person's address is not written out.
fn in_short(sender: &str) -> String {
    if sender.starts_with('@') {
        sender.to_owned()
    } else {
        hint(sender)
    }
}

impl Mailboxes {
    /// Newest first.
    pub async fn rule_senders(
        &self,
        actor: &Identity,
        customer: CustomerId,
        filter: &SenderFilter,
        page: PageRequest,
    ) -> Result<Page<RuleSender>, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        resolve_customer(&mut tx, customer.as_uuid()).await?;
        let rows = sqlx::query_as!(
            Row,
            "SELECT id, sender, kind, created_at FROM mail.rule_senders
             WHERE customer_id = $1 AND ($2::text IS NULL OR kind = $2)
               AND ($3::text IS NULL OR strpos(sender, lower($3)) > 0)
               AND ($4::uuid IS NULL OR id < $4)
             ORDER BY id DESC LIMIT $5",
            customer.as_uuid(),
            filter.kind.map(SenderKind::as_str),
            filter.search.as_deref(),
            page.before,
            page.limit + 1
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        let page = Page::from_rows(rows, page.limit, |row| row.id);
        Ok(Page {
            items: page
                .items
                .into_iter()
                .map(RuleSender::try_from)
                .collect::<Result<_, _>>()?,
            next: page.next,
        })
    }

    /// The second value says whether it is new.
    pub async fn add_rule_sender(
        &self,
        actor: &Identity,
        customer: CustomerId,
        new: NewSender,
        client: &Client,
    ) -> Result<(RuleSender, bool), MailboxError> {
        let id = customer.as_uuid();
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        resolve_customer(&mut tx, id).await?;
        by_itself(actor)?;
        let (sender, domain) = parse(&new.sender)?;
        lock_rules(&mut tx, id).await?;
        let own = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM mail.domains WHERE customer_id = $1 AND name = $2
                              AND status <> 'deleted') AS "own!""#,
            id,
            domain
        )
        .fetch_one(tx.conn())
        .await?;
        if own {
            return Err(invalid(
                "sender",
                "This is your own domain. Mail inside the company is never blocked, and nobody \
                 outside can write with its addresses.",
            ));
        }
        let known = sqlx::query_as!(
            Row,
            "SELECT id, sender, kind, created_at FROM mail.rule_senders
             WHERE customer_id = $1 AND sender = $2",
            id,
            sender
        )
        .fetch_optional(tx.conn())
        .await?;
        if let Some(known) = known {
            tx.commit().await?;
            let known = RuleSender::try_from(known)?;
            return match (known.kind == new.kind, known.kind) {
                (true, _) => Ok((known, false)),
                (false, SenderKind::Blocked) => Err(invalid(
                    "sender",
                    "This sender is blocked. Take it off that list first.",
                )),
                (false, SenderKind::Allowed) => Err(invalid(
                    "sender",
                    "This sender is allowed. Take it off that list first.",
                )),
            };
        }
        let there = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM mail.rule_senders WHERE customer_id = $1 AND kind = $2"#,
            id,
            new.kind.as_str()
        )
        .fetch_one(tx.conn())
        .await?;
        if there >= MOST {
            return Err(MailboxError::Conflict(
                "There are 500 senders on this list already. Remove one first, or enter a whole \
                 domain instead of its addresses.",
            ));
        }
        let row = sqlx::query_as!(
            Row,
            "INSERT INTO mail.rule_senders (id, customer_id, sender, kind) VALUES ($1, $2, $3, $4)
             RETURNING id, sender, kind, created_at",
            Uuid::now_v7(),
            id,
            sender,
            new.kind.as_str()
        )
        .fetch_one(tx.conn())
        .await?;
        let row = RuleSender::try_from(row)?;
        touch(&mut tx, id).await?;
        let detail = json!({"sender": in_short(&row.sender), "kind": row.kind});
        note(
            &mut tx,
            actor,
            client,
            customer,
            Action::MailRulesSenderAdded,
            detail,
        )
        .await?;
        tx.commit().await?;
        Ok((row, true))
    }

    /// Twice is fine.
    pub async fn remove_rule_sender(
        &self,
        actor: &Identity,
        customer: CustomerId,
        sender: Uuid,
        client: &Client,
    ) -> Result<(), MailboxError> {
        let id = customer.as_uuid();
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        resolve_customer(&mut tx, id).await?;
        by_itself(actor)?;
        lock_rules(&mut tx, id).await?;
        let gone = sqlx::query!(
            "DELETE FROM mail.rule_senders WHERE customer_id = $1 AND id = $2 RETURNING sender, kind",
            id,
            sender
        )
        .fetch_optional(tx.conn())
        .await?;
        if let Some(gone) = gone {
            touch(&mut tx, id).await?;
            let detail = json!({"sender": in_short(&gone.sender), "kind": gone.kind});
            note(
                &mut tx,
                actor,
                client,
                customer,
                Action::MailRulesSenderRemoved,
                detail,
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

async fn note(
    tx: &mut ScopedTx,
    actor: &Identity,
    client: &Client,
    customer: CustomerId,
    action: Action,
    detail: serde_json::Value,
) -> Result<(), sqlx::Error> {
    let entry = Entry {
        actor,
        resource: Tenant::Customer(customer).as_resource(),
        customer: customer.as_uuid(),
        client,
    };
    entry.record(tx, action, detail).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn senders_have_the_form_that_the_mail_server_compares() {
        let parsed = |text: &str| parse(text).ok().map(|(sender, _)| sender);
        for (text, sender) in [
            (" Shop.Example ", "@shop.example"),
            ("@shop.example.", "@shop.example"),
            ("Ann@Shop.Example", "ann@shop.example"),
            ("a+b@shop.example", "a+b@shop.example"),
            ("münchen.example", "@xn--mnchen-3ya.example"),
        ] {
            assert_eq!(parsed(text).as_deref(), Some(sender), "{text}");
        }
        for text in [
            "",
            "@",
            "shop",
            "a|b@shop.example",
            "a b@shop.example",
            "@a@b.example",
        ] {
            assert_eq!(parsed(text), None, "{text}");
        }
        assert_eq!(in_short("ann@shop.example"), "a•••@shop.example");
        assert_eq!(in_short("@shop.example"), "@shop.example");
    }
}
