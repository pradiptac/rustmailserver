use resellermail_config::Portals;
use resellermail_core::UserId;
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
    /// What the recipient knows the product as.
    pub product: String,
    /// `None`: the sender as configured.
    from_name: Option<String>,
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
