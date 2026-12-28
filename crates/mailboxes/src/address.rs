use std::collections::BTreeSet;

use resellermail_domains::normalize_name;
use resellermail_mail_engine::is_reserved;
use resellermail_rbac::ScopedTx;
use resellermail_tenants::refuse_while_moving;
use uuid::Uuid;

use crate::{MailboxError, contacts::give_way, invalid};

/// An address in the form of the database: lower case, domain in punycode.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Address {
    pub local_part: String,
    pub domain: String,
}

impl Address {
    pub fn parse(text: &str) -> Result<Self, MailboxError> {
        let (local_part, domain) = text.rsplit_once('@').ok_or(invalid(
            "address",
            "Enter a complete address, like name@example.com.",
        ))?;
        let domain = normalize_name(domain)
            .map_err(|_| invalid("address", "The part after @ is not a valid domain."))?;
        Ok(Self {
            local_part: local_part_of(local_part, "address")?,
            domain,
        })
    }
}

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}@{}", self.local_part, self.domain)
    }
}

/// The mail server keeps lists, marks of mailboxes and mailboxes without an address under such
/// names, see [`resellermail_mail_engine::is_reserved`].
pub(crate) const RESERVED: &str = "Addresses that begin with \"resellermail-list-\", \
    \"resellermail-id-\" or \"resellermail-closed-\" are reserved. Choose another one.";

fn local_part_of(text: &str, field: &'static str) -> Result<String, MailboxError> {
    let text = text.trim().to_ascii_lowercase();
    let separator = |byte: Option<&u8>| byte.is_none_or(|byte| b"._-".contains(byte));
    let bytes = text.as_bytes();
    let valid = text.len() <= 64
        && !text.contains("..")
        && !separator(bytes.first())
        && !separator(bytes.last())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(byte));
    if is_reserved(&text) {
        Err(invalid(field, RESERVED))
    } else if valid {
        Ok(text)
    } else {
        Err(invalid(
            field,
            "Before @, use up to 64 letters and digits, with . _ or - only in between.",
        ))
    }
}

/// Names of further addresses in `domain`, complete or only the part before @.
/// Sorted and without repetitions.
pub(crate) fn parse_aliases(
    aliases: &[String],
    address: &Address,
) -> Result<Vec<String>, MailboxError> {
    let mut names = Vec::new();
    for alias in aliases {
        let name = match alias.rsplit_once('@') {
            Some((name, domain)) => {
                if normalize_name(domain).ok().as_ref() != Some(&address.domain) {
                    return Err(invalid(
                        "aliases",
                        "Aliases must be in the same domain as the mailbox.",
                    ));
                }
                name
            }
            None => alias,
        };
        let name = local_part_of(name, "aliases")?;
        if name == address.local_part {
            return Err(invalid(
                "aliases",
                "An alias must differ from the address of the mailbox.",
            ));
        }
        names.push(name);
    }
    names.sort();
    names.dedup();
    if names.len() > crate::MAX_ALIASES {
        return Err(invalid(
            "aliases",
            "A mailbox can have at most 100 aliases.",
        ));
    }
    Ok(names)
}

/// Where new addresses go. Both the customer and the domain are locked: nobody
/// else adds addresses for this customer or deletes the domain meanwhile.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Place {
    pub customer: Uuid,
    pub domain: Uuid,
}

/// Locks are taken from the customer down to the mailbox.
pub(crate) async fn lock_customer(tx: &mut ScopedTx, customer: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "SELECT id FROM customer.customers WHERE id = $1 FOR NO KEY UPDATE",
        customer
    )
    .fetch_optional(tx.conn())
    .await?;
    Ok(())
}

pub(crate) async fn place(tx: &mut ScopedTx, domain: &str) -> Result<Place, MailboxError> {
    let scope = tx.scope().filter();
    let found = sqlx::query!(
        "SELECT d.id, d.customer_id
         FROM mail.domains d JOIN customer.customers c ON c.id = d.customer_id
         WHERE d.name = $4 AND d.status <> 'deleted' AND ($1 OR c.id = $3
             OR c.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                  WHERE ancestor_id = $2))
         ORDER BY d.status <> 'active', d.id LIMIT 1",
        scope.all,
        scope.reseller,
        scope.customer,
        domain
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(invalid(
        "address",
        "This domain is not known here. Add it first.",
    ))?;
    lock_customer(tx, found.customer_id).await?;
    let state = sqlx::query!(
        r#"SELECT d.state AS "state!", identity.tenant_active(NULL, d.customer_id) AS "active!",
                  d.main_domain_id IS NOT NULL AS "second!"
           FROM mail.domains d WHERE d.id = $1 FOR SHARE OF d"#,
        found.id
    )
    .fetch_one(tx.conn())
    .await?;
    if !state.active {
        return Err(MailboxError::Conflict(
            "This customer is suspended or closed.",
        ));
    }
    refuse_while_moving(tx.conn(), found.id).await?;
    match state.state.as_str() {
        "active" if state.second => Err(MailboxError::Conflict(
            "This domain is a second name of another one. Create the address in the main domain, \
             and it exists in both.",
        )),
        "active" => Ok(Place {
            customer: found.customer_id,
            domain: found.id,
        }),
        "pending" | "verified" => Err(MailboxError::Conflict(
            "This domain is not ready yet. Finish the proof of ownership first.",
        )),
        "suspended" => Err(MailboxError::Conflict("This domain is suspended.")),
        _ => Err(MailboxError::Conflict("This domain is being deleted.")),
    }
}

/// Whose these domains are, as [`place`] sees it but without locks. Unknown ones
/// are left out.
pub(crate) async fn customers_of(
    tx: &mut ScopedTx,
    domains: &BTreeSet<&str>,
) -> Result<BTreeSet<Uuid>, sqlx::Error> {
    let scope = tx.scope().filter();
    let names: Vec<String> = domains.iter().map(|&name| name.to_owned()).collect();
    let customers = sqlx::query_scalar!(
        "SELECT DISTINCT ON (d.name) d.customer_id
         FROM mail.domains d JOIN customer.customers c ON c.id = d.customer_id
         WHERE d.name = ANY($4) AND d.status <> 'deleted' AND ($1 OR c.id = $3
             OR c.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                  WHERE ancestor_id = $2))
         ORDER BY d.name, d.status <> 'active', d.id",
        scope.all,
        scope.reseller,
        scope.customer,
        &names
    )
    .fetch_all(tx.conn())
    .await?;
    Ok(customers.into_iter().collect())
}

/// Who uses an address.
#[derive(Clone, Copy)]
pub(crate) enum Owner {
    Mailbox(Uuid),
    Alias(Uuid),
    Forwarder(Uuid),
}

/// `false` if one of the names is taken; the transaction must then not be
/// committed. An automatic `postmaster@` or `abuse@` gives way.
pub(crate) async fn reserve(
    tx: &mut ScopedTx,
    place: Place,
    owner: Owner,
    names: &[String],
) -> Result<bool, sqlx::Error> {
    let (mailbox, forwarder, alias) = match owner {
        Owner::Mailbox(id) => (Some(id), None, false),
        Owner::Alias(id) => (Some(id), None, true),
        Owner::Forwarder(id) => (None, Some(id), false),
    };
    give_way(tx, place, names).await?;
    let added = sqlx::query!(
        "INSERT INTO mail.addresses
             (domain_id, customer_id, local_part, mailbox_id, forwarder_id, alias)
         SELECT $1, $2, name, $4, $5, $6 FROM unnest($3::text[]) name
         ON CONFLICT DO NOTHING",
        place.domain,
        place.customer,
        names,
        mailbox,
        forwarder,
        alias
    )
    .execute(tx.conn())
    .await?
    .rows_affected();
    Ok(added == names.len() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MAX_ALIASES;

    fn parse(text: &str) -> Option<String> {
        Address::parse(text).ok().map(|address| address.to_string())
    }

    #[test]
    fn addresses_have_one_form() {
        assert_eq!(
            parse(" Anna.Berg@Example.COM. ").unwrap(),
            "anna.berg@example.com"
        );
        assert_eq!(
            parse("a@münchen.example").unwrap(),
            "a@xn--mnchen-3ya.example"
        );
        for text in [
            "anna",
            "@example.com",
            "a@b@example.com",
            "a+b@example.com",
            "a..b@example.com",
            ".a@example.com",
            "a-@example.com",
            "ä@example.com",
            "a b@example.com",
            "*@example.com",
            "a@example",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
        assert!(parse(&format!("{}@example.com", "a".repeat(64))).is_some());
        assert!(parse(&format!("{}@example.com", "a".repeat(65))).is_none());
    }

    #[test]
    fn the_names_of_the_mail_server_are_its_own() {
        for text in [
            "resellermail-list-1@example.com",
            " ReSellerMail-List-abc@example.com",
            "resellermail-list-1+x@example.com",
            "ResellerMail-id-0198f000-0000-7000-8000-000000000000@example.com",
            "resellermail-closed-1@example.com",
        ] {
            let refused = Address::parse(text).unwrap_err().to_string();
            assert_eq!(refused, invalid("address", RESERVED).to_string(), "{text}");
        }
        let anna = Address::parse("anna@example.com").unwrap();
        let alias = |name: &str| parse_aliases(&[name.into()], &anna);
        assert!(alias("Resellermail-list-1").is_err());
        assert!(alias("resellermail-list-1@example.com").is_err());
        assert!(alias("resellermail-lists").is_ok());
    }

    #[test]
    fn aliases_stay_in_the_domain() {
        let anna = Address::parse("anna@example.com").unwrap();
        let of = |names: &[&str]| {
            let names: Vec<String> = names.iter().map(|&name| name.into()).collect();
            parse_aliases(&names, &anna).ok()
        };
        assert_eq!(
            of(&["Sales", "info@EXAMPLE.com", "sales"]).unwrap(),
            ["info", "sales"]
        );
        assert_eq!(of(&["anna"]), None);
        assert_eq!(of(&["info@example.org"]), None);
        let many: Vec<String> = (0..=MAX_ALIASES).map(|n| format!("n{n}")).collect();
        assert!(parse_aliases(&many[..MAX_ALIASES], &anna).is_ok());
        assert!(parse_aliases(&many, &anna).is_err());
    }
}
