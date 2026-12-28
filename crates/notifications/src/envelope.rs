use resellermail_config::Portals;
use resellermail_core::{CustomerId, UserId};
use sqlx::PgConnection;

use crate::Message;

/// Name of the product while the platform has not chosen another.
pub const PRODUCT: &str = "ResellerMail";

/// Where links in an email lead, and under which name it is sent. Follows from
/// the recipient's place in the hierarchy, never from a request: otherwise
/// whoever asks for a password link for somebody else could choose its address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Envelope {
    /// Origin of the portal, without a slash at the end.
    pub portal: String,
    /// Origin of the webmail that goes with it.
    pub webmail: String,
    /// What the recipient knows the product as.
    pub product: String,
    /// `None`: the sender as configured.
    from_name: Option<String>,
}

fn webmail(portals: &Portals, subdomain: Option<&str>) -> String {
    subdomain.map_or_else(|| portals.webmail(), |name| portals.brand_webmail(name))
}

impl Envelope {
    /// For this user as the database knows them now, after a move as well.
    pub async fn of(
        conn: &mut PgConnection,
        portals: &Portals,
        user: UserId,
    ) -> Result<Self, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT u.tenant_kind, b.name AS "name?", b.subdomain
               FROM identity.users u
               LEFT JOIN LATERAL reseller.applicable_brand(u.customer_id, NULL) b ON true
               WHERE u.id = $1"#,
            user.as_uuid()
        )
        .fetch_one(conn)
        .await?;
        let portal = match (row.tenant_kind.as_str(), &row.subdomain) {
            ("platform", _) => portals.admin(),
            ("master" | "reseller", _) => portals.reseller(),
            (_, Some(subdomain)) => portals.brand(subdomain),
            (_, None) => portals.customer(),
        };
        Ok(Self {
            portal,
            webmail: webmail(portals, row.subdomain.as_deref()),
            product: row.name.clone().unwrap_or_else(|| PRODUCT.to_owned()),
            from_name: row.name,
        })
    }

    /// For somebody who has a mailbox of this customer, but no account in a portal.
    pub async fn of_customer(
        conn: &mut PgConnection,
        portals: &Portals,
        customer: CustomerId,
    ) -> Result<Self, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT b.name AS "name?", b.subdomain AS "subdomain?"
               FROM (SELECT 1) one
               LEFT JOIN LATERAL reseller.applicable_brand($1, NULL) b ON true"#,
            customer.as_uuid()
        )
        .fetch_one(conn)
        .await?;
        Ok(Self {
            portal: match &row.subdomain {
                Some(subdomain) => portals.brand(subdomain),
                None => portals.customer(),
            },
            webmail: webmail(portals, row.subdomain.as_deref()),
            product: row.name.clone().unwrap_or_else(|| PRODUCT.to_owned()),
            from_name: row.name,
        })
    }

    pub fn message(&self, to: &str, subject: &str, text: String) -> Message {
        Message {
            to: to.to_owned(),
            subject: subject.to_owned(),
            text,
            from_name: self.from_name.clone(),
        }
    }
}
