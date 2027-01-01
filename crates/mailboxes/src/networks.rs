//! The networks from which a company lets its mailboxes be opened: which lists are allowed, and
//! whom one would keep out.

use std::net::IpAddr;

use ipnetwork::IpNetwork;
use resellermail_audit::Action;
use resellermail_core::{Client, CustomerId};
use resellermail_countries::{CountrySource, private};
use resellermail_mail_log::Way;
use resellermail_rbac::{Identity, Permission};
use resellermail_tenants::resolve_customer;
use serde::Serialize;
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{MailboxError, Mailboxes, invalid};

const MOST: usize = 20;
/// Wider ones are a mistake, and would let half the world in.
const WIDEST_V4: u8 = 8;
const WIDEST_V6: u8 = 16;
/// So far back a preview looks, if the log is kept for so long.
const DAYS: u16 = 30;
const MOST_SIGN_INS: i64 = 200;

/// The list as it is stored: in order, each network once, and without what stands behind it.
pub fn check(networks: &[String]) -> Result<Vec<IpNetwork>, MailboxError> {
    if networks.len() > MOST {
        return Err(invalid("networks", "Enter at most 20 networks."));
    }
    let mut valid = networks
        .iter()
        .map(|text| one(text.trim()))
        .collect::<Result<Vec<_>, _>>()?;
    valid.sort_unstable();
    valid.dedup();
    Ok(valid)
}

fn one(text: &str) -> Result<IpNetwork, MailboxError> {
    let unknown = || {
        invalid(
            "networks",
            "Enter addresses or networks, for example 203.0.113.7 or 2001:db8:1::/48.",
        )
    };
    let network: IpNetwork = text.parse().map_err(|_| unknown())?;
    // The mail server compares the IPv4 form, so this would never match.
    if network.ip().to_canonical().is_ipv4() != network.is_ipv4() {
        return Err(unknown());
    }
    let widest = if network.is_ipv4() {
        WIDEST_V4
    } else {
        WIDEST_V6
    };
    if network.prefix() < widest {
        return Err(invalid(
            "networks",
            "This network is too large. Enter only the networks of your company. To allow all \
             networks, leave the list empty.",
        ));
    }
    if private(network.ip()) {
        return Err(invalid(
            "networks",
            "Addresses such as 192.168.1.0/24 are only known inside your own network. Enter the \
             address that your office has on the internet.",
        ));
    }
    IpNetwork::new(network.network(), network.prefix()).map_err(|_| unknown())
}

/// Whether the list lets this address in. An empty one lets everybody in.
pub fn covers(networks: &[IpNetwork], address: IpAddr) -> bool {
    let address = address.to_canonical();
    networks.is_empty() || networks.iter().any(|network| network.contains(address))
}

/// Somebody who signed in from outside the list, or tried to with the right password.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct OutsideSignIn {
    pub mailbox: Uuid,
    pub address: String,
    #[schema(inline)]
    pub way: Way,
    /// The network around the address: mobile phones change the rest all the time.
    pub network: String,
    pub last_address: String,
    /// Two letters. Absent if it is not known.
    pub country: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub last_at: OffsetDateTime,
    /// The last time the networks that are allowed now refused it already.
    pub refused: bool,
    /// From where in the list the same mailbox was opened, if that was with the other kind of
    /// address. Most often both are the same office, which has one for IPv4 and one for IPv6.
    pub also_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct NetworksPreview {
    /// As they would be stored.
    pub networks: Vec<String>,
    /// From where you are asking.
    pub your_address: String,
    pub covers_you: bool,
    /// So many days the mail log was looked at: 30, or fewer if it is not kept for so long.
    pub days: u16,
    /// Mailboxes that the list would hold for.
    pub mailboxes_limited: i64,
    /// How many of them were opened from outside the list in these days, or were to be opened
    /// with the right password.
    pub mailboxes_outside: i64,
    /// Newest first, at most 200: one for each mailbox, way and network. Absent without the
    /// right to see the mail log.
    pub sign_ins: Option<Vec<OutsideSignIn>>,
    /// How many there are. Absent as well.
    pub total: Option<i64>,
    /// To be shown wherever a country is. Absent: this platform has no list of countries.
    pub country_source: Option<CountrySource>,
}

impl Mailboxes {
    /// Who would be kept out by this list. Changes nothing. `kept_days`: of the mail log.
    pub async fn preview_networks(
        &self,
        actor: &Identity,
        customer: CustomerId,
        networks: &[String],
        kept_days: u16,
        client: &Client,
    ) -> Result<NetworksPreview, MailboxError> {
        let networks = check(networks)?;
        let days = kept_days.min(DAYS);
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        resolve_customer(&mut tx, customer.as_uuid()).await?;
        let names = actor.has(Permission::MailLogRead);
        if names {
            let detail = json!({"days": days, "networks": networks.len()});
            let customers = [customer.as_uuid()].into();
            let action = Action::SignInsViewed;
            self.note_sign_ins(&mut tx, actor, client, action, &customers, &detail)
                .await?;
        }
        sqlx::query!("SELECT set_config('statement_timeout', '10s', true)")
            .fetch_one(tx.conn())
            .await?;
        let mailboxes_limited = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM mail.mailboxes
               WHERE customer_id = $1 AND kind = 'person' AND NOT networks_exempt
                 AND status <> 'deleted'"#,
            customer.as_uuid()
        )
        .fetch_one(tx.conn())
        .await?;
        let rows = if networks.is_empty() {
            Vec::new()
        } else {
            sqlx::query!(
                r#"WITH outside AS (
                       SELECT s.mailbox_id, s.way,
                              network(set_masklen(s.address, CASE family(s.address) WHEN 4 THEN 24 ELSE 48 END))
                                  AS network,
                              max(s.last_at) AS last_at,
                              (array_agg(s.address ORDER BY s.last_at DESC))[1] AS address,
                              (array_agg(s.result ORDER BY s.last_at DESC))[1] AS result
                       FROM trace.sign_ins s
                       WHERE s.customer_id = $1 AND s.result IN ('ok', 'wrong_network')
                         AND s.address IS NOT NULL
                         AND s.day >= (now() AT TIME ZONE 'UTC')::date - $3::integer
                         AND NOT s.address <<= ANY($2::inet[])
                       GROUP BY 1, 2, 3)
                   SELECT o.mailbox_id AS "mailbox!", m.local_part || '@' || d.name AS "name!",
                          o.way, text(o.network) AS "network!", o.address AS "address!",
                          o.last_at AS "last_at!", o.result = 'wrong_network' AS "refused!",
                          (SELECT s.address FROM trace.sign_ins s
                           WHERE s.mailbox_id = o.mailbox_id AND s.result = 'ok'
                             AND s.day >= (now() AT TIME ZONE 'UTC')::date - $3::integer
                             AND family(s.address) <> family(o.address)
                             AND s.address <<= ANY($2::inet[])
                           ORDER BY s.last_at DESC LIMIT 1) AS also_at,
                          count(*) OVER () AS "total!",
                          (SELECT count(DISTINCT x.mailbox_id) FROM outside x
                           JOIN mail.mailboxes y ON y.id = x.mailbox_id AND y.customer_id = $1
                               AND y.kind = 'person' AND NOT y.networks_exempt
                               AND y.status <> 'deleted') AS "mailboxes!"
                   FROM outside o
                   JOIN mail.mailboxes m ON m.id = o.mailbox_id AND m.customer_id = $1
                       AND m.kind = 'person' AND NOT m.networks_exempt AND m.status <> 'deleted'
                   JOIN mail.domains d ON d.id = m.domain_id
                   ORDER BY o.last_at DESC, o.mailbox_id, o.way, o.network LIMIT $4"#,
                customer.as_uuid(),
                &networks,
                i32::from(days),
                MOST_SIGN_INS
            )
            .fetch_all(tx.conn())
            .await?
        };
        tx.commit().await?;
        let first = rows.first();
        let (total, mailboxes_outside) = first.map_or((0, 0), |row| (row.total, row.mailboxes));
        let countries = self.auth.countries();
        let sign_ins = rows.into_iter().filter_map(|row| {
            let address = row.address.ip();
            Some(OutsideSignIn {
                mailbox: row.mailbox,
                address: row.name,
                way: Way::parse(&row.way)?,
                network: row.network,
                last_address: address.to_string(),
                country: countries.of(address).map(str::to_owned),
                last_at: row.last_at,
                refused: row.refused,
                also_at: row.also_at.map(|address| address.ip().to_string()),
            })
        });
        let your_address = client.ip.to_canonical();
        Ok(NetworksPreview {
            covers_you: covers(&networks, your_address),
            your_address: your_address.to_string(),
            networks: networks.iter().map(IpNetwork::to_string).collect(),
            days,
            mailboxes_limited,
            mailboxes_outside,
            sign_ins: names.then(|| sign_ins.collect()),
            total: names.then_some(total),
            country_source: countries.source(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checked(text: &str) -> Result<String, &'static str> {
        match check(&[text.to_owned()]) {
            Ok(networks) => Ok(networks[0].to_string()),
            Err(MailboxError::Invalid { field, message }) => {
                assert_eq!(field, "networks");
                Err(message)
            }
            Err(error) => panic!("{error}"),
        }
    }

    #[test]
    fn a_network_is_stored_in_one_form() {
        assert_eq!(checked(" 203.0.113.7 ").unwrap(), "203.0.113.7/32");
        assert_eq!(checked("203.0.113.7/24").unwrap(), "203.0.113.0/24");
        assert_eq!(checked("2001:db8:1::5/48").unwrap(), "2001:db8:1::/48");
        let twice = ["203.0.113.7/24", "2001:db8::/32", "203.0.113.0/24"].map(str::to_owned);
        assert_eq!(check(&twice).unwrap().len(), 2);
        assert!(check(&[]).unwrap().is_empty());
    }

    #[test]
    fn a_list_that_keeps_nobody_or_everybody_out_is_refused() {
        for text in [
            "",
            "office",
            "203.0.113.0/33",
            "203.0.113",
            "::ffff:203.0.113.7",
        ] {
            assert!(checked(text).unwrap_err().contains("for example"), "{text}");
        }
        for text in ["0.0.0.0/0", "::/0", "64.0.0.0/7", "2000::/3"] {
            assert!(checked(text).unwrap_err().contains("too large"), "{text}");
        }
        for text in [
            "192.168.1.0/24",
            "10.0.0.0/8",
            "100.64.0.0/10",
            "fd00::/16",
            "127.0.0.1",
        ] {
            assert!(checked(text).unwrap_err().contains("inside"), "{text}");
        }
        let many: Vec<String> = (0..21).map(|n| format!("203.0.113.{n}")).collect();
        assert!(check(&many).is_err());
        assert_eq!(check(&many[..20]).unwrap().len(), 20);
    }

    #[test]
    fn an_empty_list_covers_everybody() {
        let networks = check(&["203.0.113.0/24".to_owned(), "2001:db8:1::/48".to_owned()]).unwrap();
        for (address, inside) in [
            ("203.0.113.7", true),
            ("::ffff:203.0.113.7", true),
            ("203.0.114.7", false),
            ("2001:db8:1:ffff::1", true),
            ("2001:db8:2::1", false),
        ] {
            assert_eq!(
                covers(&networks, address.parse().unwrap()),
                inside,
                "{address}"
            );
        }
        assert!(covers(&[], "203.0.114.7".parse().unwrap()));
    }
}
