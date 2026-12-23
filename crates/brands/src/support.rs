//! Whom people ask for help: always whoever sells to them, never a level above
//! that, which they may not even know.

use resellermail_audit::{Action, Event, record};
use resellermail_auth::normalize_email;
use resellermail_core::Client;
use resellermail_notifications::PRODUCT;
use resellermail_rbac::{Identity, Permission};
use serde::{Deserialize, Serialize};
use serde_json::json;
use url::{Host, Url};

use crate::{BrandError, Brands, invalid, lock};

/// What a seller enters. Whatever is empty or missing is not shown.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[schema(as = SupportContact)]
pub struct Contact {
    pub email: Option<String>,
    pub phone: Option<String>,
    /// A web address with `https`.
    pub help_url: Option<String>,
    /// Free text, up to 200 characters.
    pub opening_hours: Option<String>,
}

/// Whom somebody can ask.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = SupportSeller)]
pub struct Seller {
    /// Brand of the seller, or the name of the reseller without one.
    pub name: String,
    /// `null` if the seller has not entered anything.
    pub contact: Option<Contact>,
}

fn filled(text: Option<String>) -> Option<String> {
    text.map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

impl Contact {
    fn validate(self) -> Result<Self, BrandError> {
        let email = filled(self.email)
            .map(|email| {
                normalize_email(&email)
                    .ok_or_else(|| invalid("email", "Enter a valid email address."))
            })
            .transpose()?;
        let phone = filled(self.phone);
        if let Some(phone) = &phone {
            let known = |c: char| c.is_ascii_digit() || "+-() ./".contains(c);
            let digits = phone.chars().filter(char::is_ascii_digit).count();
            if phone.len() > 30 || digits < 5 || !phone.chars().all(known) {
                return Err(invalid(
                    "phone",
                    "Enter a phone number of up to 30 characters.",
                ));
            }
        }
        let help_url = filled(self.help_url)
            .map(|url| help_url(&url))
            .transpose()?;
        let opening_hours = filled(self.opening_hours);
        if opening_hours
            .as_ref()
            .is_some_and(|text| text.chars().count() > 200 || text.chars().any(char::is_control))
        {
            return Err(invalid(
                "opening_hours",
                "Enter up to 200 characters in one line.",
            ));
        }
        Ok(Self {
            email,
            phone,
            help_url,
            opening_hours,
        })
    }

    const fn is_empty(&self) -> bool {
        self.email.is_none()
            && self.phone.is_none()
            && self.help_url.is_none()
            && self.opening_hours.is_none()
    }
}

/// The address as a browser understands it, so that what is checked is what opens.
fn help_url(text: &str) -> Result<String, BrandError> {
    let wrong = || {
        invalid(
            "help_url",
            "Enter a web address that starts with https://, up to 300 characters.",
        )
    };
    let url = Url::parse(text).map_err(|_| wrong())?;
    let public = matches!(url.host(), Some(Host::Domain(host)) if host.contains('.'));
    let clean = url.username().is_empty()
        && url.password().is_none()
        && !text.chars().any(|c| c.is_control() || c.is_whitespace());
    let address = url.to_string();
    if url.scheme() == "https" && public && clean && address.len() <= 300 {
        Ok(address)
    } else {
        Err(wrong())
    }
}

impl Brands {
    /// What the caller's own tenant has entered.
    pub async fn support_contact(&self, actor: &Identity) -> Result<Contact, BrandError> {
        actor.require(Permission::BrandingManage)?;
        let mut tx = self.db().begin(actor.scope()).await?;
        let contact = sqlx::query_as!(
            Contact,
            "SELECT email, phone, help_url, opening_hours FROM reseller.support_contacts
             WHERE reseller_id IS NOT DISTINCT FROM $1",
            actor.tenant.reseller_id()
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(contact.unwrap_or_default())
    }

    pub async fn put_support_contact(
        &self,
        actor: &Identity,
        contact: Contact,
        client: &Client,
    ) -> Result<Contact, BrandError> {
        actor.require(Permission::BrandingManage)?;
        let new = contact.validate()?;
        let mut tx = self.db().begin(actor.scope()).await?;
        lock(tx.conn(), actor.tenant).await?;
        let reseller = actor.tenant.reseller_id();
        let before = sqlx::query_as!(
            Contact,
            "SELECT email, phone, help_url, opening_hours FROM reseller.support_contacts
             WHERE reseller_id IS NOT DISTINCT FROM $1",
            reseller
        )
        .fetch_optional(tx.conn())
        .await?;
        sqlx::query!(
            "INSERT INTO reseller.support_contacts (reseller_id, email, phone, help_url,
                 opening_hours)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (reseller_id) DO UPDATE
             SET email = $2, phone = $3, help_url = $4, opening_hours = $5, updated_at = now()",
            reseller,
            new.email,
            new.phone,
            new.help_url,
            new.opening_hours
        )
        .execute(tx.conn())
        .await?;
        record(
            tx.conn(),
            Event {
                action: Action::SupportContactChanged,
                actor: Some(actor.user_id),
                resource: ("support_contact", reseller.unwrap_or_default()),
                tenant: actor.tenant,
                client: Some(client),
                detail: json!({"from": before, "to": new}),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(new)
    }

    /// Whom the caller can ask. `None` for the platform, which has no seller.
    pub async fn seller(&self, actor: &Identity) -> Result<Option<Seller>, BrandError> {
        let mut tx = self.db().begin(actor.scope()).await?;
        let row = sqlx::query!(
            r#"SELECT by_platform AS "by_platform!", name, email, phone, help_url, opening_hours
               FROM reseller.seller_of_scope()"#
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let name = match row.name {
            Some(name) => name,
            None if row.by_platform => PRODUCT.to_owned(),
            None => return Err(BrandError::Data("seller")),
        };
        let contact = Contact {
            email: row.email,
            phone: row.phone,
            help_url: row.help_url,
            opening_hours: row.opening_hours,
        };
        Ok(Some(Seller {
            name,
            contact: (!contact.is_empty()).then_some(contact),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_plain_https_links() {
        assert_eq!(
            help_url("https://help.acme.test/a?b=c").unwrap(),
            "https://help.acme.test/a?b=c"
        );
        // What the browser would make of it.
        assert_eq!(
            help_url("https://acme.test/\"><script>").unwrap(),
            "https://acme.test/%22%3E%3Cscript%3E"
        );
        for text in [
            "http://acme.test",
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)//https://acme.test",
            "data:text/html,<script>alert(1)</script>",
            "//acme.test",
            "acme.test",
            "https://",
            "https://localhost",
            "https://192.0.2.1/",
            "https://bank.test@evil.test/",
            "https://user:pass@acme.test/",
            "https://acme.test/\nX: y",
            "java\nscript:alert(1)",
        ] {
            assert!(help_url(text).is_err(), "{text}");
        }
        assert!(help_url(&format!("https://acme.test/{}", "a".repeat(300))).is_err());
    }

    #[test]
    fn checks_contacts() {
        let empty = Contact {
            email: Some(" ".into()),
            phone: Some(String::new()),
            ..Contact::default()
        };
        assert!(empty.validate().unwrap().is_empty());
        for wrong in [
            Contact {
                email: Some("a@b.test\r\nBcc: c@d.test".into()),
                ..Contact::default()
            },
            Contact {
                phone: Some("call me".into()),
                ..Contact::default()
            },
            Contact {
                opening_hours: Some("Mon\nFri".into()),
                ..Contact::default()
            },
        ] {
            assert!(wrong.validate().is_err());
        }
    }
}
