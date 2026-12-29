//! What a phone needs to reach a mailbox, as data and as the profile that sets up an iPhone.
//!
//! The profile is not signed: the certificate that Apple would trust belongs to the proxy, and
//! its key never leaves it. The iPhone says "Not Signed" (docs/14). No password is ever in it,
//! because everybody who gets hold of the file could read it; the iPhone asks for it.

use std::fmt::Write;

use resellermail_crypto::sha256;
use resellermail_rbac::SystemTx;
use secrecy::{ExposeSecret, SecretString};
use serde::Serialize;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    MailboxError,
    links::{Owner, PHONE, end_links, look, refusal, write_link},
    own_page::MayUse,
    phones::PhoneServer,
    told::Post,
};

/// Long enough to scan it and to find the settings of the iPhone.
const LINK_MINUTES: i32 = 10;
/// Below the address of the portal.
const LINK: &str = "/api/v1/mailbox-phone-profile/";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct PhoneMailServer {
    pub server: String,
    /// Encrypted from the first byte (SSL/TLS).
    pub port: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct PhoneMail {
    /// Absent if reading by IMAP is switched off.
    pub imap: Option<PhoneMailServer>,
    /// Absent if sending is switched off.
    pub smtp: Option<PhoneMailServer>,
}

/// For CalDAV or CardDAV.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct PhoneDav {
    /// For programs that ask for the name of a server.
    pub server: String,
    /// For programs that ask for an address.
    pub url: String,
    pub username: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct PhoneActiveSync {
    pub server: String,
    pub username: String,
    /// Always empty. Many phones have a field for it.
    pub domain: String,
}

/// What a phone needs. What is absent is switched off.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct PhoneSettings {
    pub username: String,
    pub mail: PhoneMail,
    pub calendars: Option<PhoneDav>,
    pub contacts: Option<PhoneDav>,
    /// Mail, calendar and contacts in one, called "Exchange" on most phones.
    pub active_sync: Option<PhoneActiveSync>,
}

impl PhoneSettings {
    /// `may.active_sync` has all three switches in it.
    #[must_use]
    pub fn new(
        address: &str,
        mail_server: Option<&str>,
        webmail_url: &str,
        may: MayUse,
        phones: &PhoneServer,
    ) -> Self {
        let mail = |allowed: bool, port| {
            let server = mail_server.filter(|_| allowed)?.to_owned();
            Some(PhoneMailServer { server, port })
        };
        let webmail = webmail_url.trim_end_matches('/');
        let host = webmail.split_once("://").map(|(_, host)| host.to_owned());
        let dav = |part: &str| {
            Some(PhoneDav {
                server: host.clone().filter(|_| may.dav)?,
                url: format!("{webmail}/dav/{part}"),
                username: address.to_owned(),
            })
        };
        Self {
            username: address.to_owned(),
            mail: PhoneMail {
                imap: mail(may.imap, 993),
                smtp: mail(may.sending, 465),
            },
            calendars: dav("cal"),
            contacts: dav("card"),
            active_sync: phones
                .host()
                .filter(|_| may.active_sync)
                .map(|server| PhoneActiveSync {
                    server: server.to_owned(),
                    username: address.to_owned(),
                    domain: String::new(),
                }),
        }
    }

    /// The profile has only what works without ActiveSync.
    const fn fills_a_profile(&self) -> bool {
        self.mail.imap.is_some() || self.calendars.is_some() || self.contacts.is_some()
    }
}

/// Where an iPhone gets its profile.
#[derive(Debug)]
pub struct PhoneProfileLink {
    /// Only for the owner. Whoever has it learns the address and the names of the servers.
    pub url: SecretString,
    pub expires_at: OffsetDateTime,
}

/// A value in a property list, as XML.
enum Value<'a> {
    Text(&'a str),
    Number(u16),
    Yes,
}

fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            // XML 1.0 cannot have them, not even escaped.
            c if c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}') => {}
            c => out.push(c),
        }
    }
    out
}

fn dictionary(pairs: &[(&str, Value<'_>)]) -> String {
    let mut out = String::new();
    for (key, value) in pairs {
        let value = match value {
            Value::Text(text) => format!("<string>{}</string>", escaped(text)),
            Value::Number(number) => format!("<integer>{number}</integer>"),
            Value::Yes => "<true/>".to_owned(),
        };
        // Writing to a text cannot fail.
        let _ = writeln!(out, "<key>{key}</key>{value}");
    }
    out
}

/// Always the same for a mailbox, so that a second profile replaces the first one.
fn fixed_id(mailbox: Uuid, part: &str) -> Uuid {
    let hash = sha256(format!("phone-profile:{mailbox}:{part}").as_bytes());
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&hash[..16]);
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}

fn host_and_port(server: &str) -> (&str, u16) {
    match server.rsplit_once(':') {
        Some((host, port)) => (host, port.parse().unwrap_or(443)),
        None => (server, 443),
    }
}

/// `name` is what the iPhone calls the accounts, `sender` stands in the mail that it sends.
pub(crate) fn profile(
    mailbox: Uuid,
    settings: &PhoneSettings,
    product: &str,
    sender: Option<&str>,
) -> String {
    use Value::{Number, Text, Yes};
    let address = settings.username.as_str();
    let mut parts = String::new();
    let mut add = |kind: &str, part: &str, pairs: &[(&str, Value<'_>)]| {
        let id = fixed_id(mailbox, part).to_string();
        let identifier = format!("mailbox.{mailbox}.{part}");
        let first = dictionary(&[
            ("PayloadType", Text(kind)),
            ("PayloadVersion", Number(1)),
            ("PayloadIdentifier", Text(&identifier)),
            ("PayloadUUID", Text(&id)),
            ("PayloadDisplayName", Text(address)),
        ]);
        let _ = write!(parts, "<dict>\n{first}{}</dict>\n", dictionary(pairs));
    };
    if let Some(imap) = &settings.mail.imap {
        // An account for mail cannot be without a server for sending. Where that is switched
        // off, the server refuses to send.
        let smtp = settings.mail.smtp.as_ref();
        let out = smtp.map_or(imap.server.as_str(), |smtp| &smtp.server);
        add(
            "com.apple.mail.managed",
            "mail",
            &[
                ("EmailAccountDescription", Text(address)),
                ("EmailAccountName", Text(sender.unwrap_or(address))),
                ("EmailAccountType", Text("EmailTypeIMAP")),
                ("EmailAddress", Text(address)),
                (
                    "IncomingMailServerAuthentication",
                    Text("EmailAuthPassword"),
                ),
                ("IncomingMailServerHostName", Text(&imap.server)),
                ("IncomingMailServerPortNumber", Number(imap.port)),
                ("IncomingMailServerUseSSL", Yes),
                ("IncomingMailServerUsername", Text(address)),
                (
                    "OutgoingMailServerAuthentication",
                    Text("EmailAuthPassword"),
                ),
                ("OutgoingMailServerHostName", Text(out)),
                (
                    "OutgoingMailServerPortNumber",
                    Number(smtp.map_or(465, |smtp| smtp.port)),
                ),
                ("OutgoingMailServerUseSSL", Yes),
                ("OutgoingMailServerUsername", Text(address)),
                ("OutgoingPasswordSameAsIncomingPassword", Yes),
            ],
        );
    }
    if let Some(dav) = &settings.calendars {
        let (host, port) = host_and_port(&dav.server);
        add(
            "com.apple.caldav.account",
            "calendars",
            &[
                ("CalDAVAccountDescription", Text(address)),
                ("CalDAVHostName", Text(host)),
                ("CalDAVPort", Number(port)),
                ("CalDAVUseSSL", Yes),
                ("CalDAVUsername", Text(&dav.username)),
            ],
        );
    }
    if let Some(dav) = &settings.contacts {
        let (host, port) = host_and_port(&dav.server);
        add(
            "com.apple.carddav.account",
            "contacts",
            &[
                ("CardDAVAccountDescription", Text(address)),
                ("CardDAVHostName", Text(host)),
                ("CardDAVPort", Number(port)),
                ("CardDAVUseSSL", Yes),
                ("CardDAVUsername", Text(&dav.username)),
            ],
        );
    }
    let title = format!("{product}: {address}");
    let identifier = format!("mailbox.{mailbox}");
    let id = fixed_id(mailbox, "all").to_string();
    let last = dictionary(&[
        (
            "PayloadDescription",
            Text("Sets up mail, calendar and contacts. The iPhone asks for the app password."),
        ),
        ("PayloadDisplayName", Text(&title)),
        ("PayloadIdentifier", Text(&identifier)),
        ("PayloadOrganization", Text(product)),
        ("PayloadType", Text("Configuration")),
        ("PayloadUUID", Text(&id)),
        ("PayloadVersion", Number(1)),
    ]);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n<key>PayloadContent</key>\n<array>\n{parts}</array>\n\
         {last}</dict>\n</plist>\n"
    )
}

/// What a phone needs to know of one mailbox, from the database.
pub(crate) struct About {
    pub may: MayUse,
    pub display_name: Option<String>,
    pub mail_server: Option<String>,
    pub settings: PhoneSettings,
}

pub(crate) async fn about(
    tx: &mut SystemTx,
    mailbox: Uuid,
    phones: &PhoneServer,
    webmail: &str,
) -> Result<About, MailboxError> {
    let row = sqlx::query!(
        r#"SELECT v.address AS "address!", v.display_name,
                  v.allow_imap AS "imap!", v.allow_pop3 AS "pop3!", v.allow_sending AS "sending!",
                  v.allow_dav AS "dav!",
                  v.allow_active_sync AND v.customer_active_sync AND $2 AS "active_sync!",
                  (SELECT coalesce(
                       (SELECT h.name FROM infrastructure.mail_names h
                        WHERE h.domain_id = d.id AND h.works_since IS NOT NULL
                          AND h.value IS NOT NULL LIMIT 1), n.hostname)
                   FROM mail.domains d JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
                   WHERE d.id = v.domain_id) AS mail_server
           FROM mail.mailbox_details v WHERE v.id = $1"#,
        mailbox,
        phones.offered()
    )
    .fetch_one(tx.conn())
    .await?;
    let may = MayUse {
        imap: row.imap,
        pop3: row.pop3,
        sending: row.sending,
        dav: row.dav,
        active_sync: row.active_sync,
    };
    let server = row.mail_server.as_deref();
    let settings = PhoneSettings::new(&row.address, server, webmail, may, phones);
    Ok(About {
        may,
        display_name: row.display_name,
        mail_server: row.mail_server,
        settings,
    })
}

/// The one before stops working.
pub(crate) async fn make_link(
    tx: &mut SystemTx,
    owner: &Owner,
    phones: &PhoneServer,
    post: &Post<'_>,
) -> Result<PhoneProfileLink, MailboxError> {
    let about = about(tx, owner.id, phones, &post.envelope.webmail).await?;
    if !about.settings.fills_a_profile() {
        return Err(MailboxError::Conflict(
            "Reading with mail programs, calendar and contacts are switched off for this \
             mailbox. Ask your administrator.",
        ));
    }
    end_links(tx.conn(), owner.id, &[PHONE]).await?;
    let link = write_link(tx.conn(), owner.id, PHONE, LINK_MINUTES, None).await?;
    let url = format!(
        "{}{LINK}{}",
        post.envelope.portal,
        link.token.expose_secret()
    );
    Ok(PhoneProfileLink {
        url: url.into(),
        expires_at: OffsetDateTime::now_utc() + time::Duration::minutes(LINK_MINUTES.into()),
    })
}

/// It can be fetched again until its time is over: an iPhone asks more than once.
pub(crate) async fn open_link(tx: &mut SystemTx, token: &str) -> Result<Uuid, MailboxError> {
    let link = look(tx.conn(), token, &[PHONE]).await?;
    if refusal(tx.conn(), link.mailbox, None).await?.is_some() {
        return Err(MailboxError::NotFound);
    }
    Ok(link.mailbox)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: MayUse = MayUse {
        imap: true,
        pop3: false,
        sending: true,
        dav: true,
        active_sync: true,
    };

    fn settings(may: MayUse, phones: &PhoneServer) -> PhoneSettings {
        let webmail = "https://acme-mail.example.com:8443";
        PhoneSettings::new(
            "anna@company.test",
            Some("mx1.example.net"),
            webmail,
            may,
            phones,
        )
    }

    #[test]
    fn what_is_switched_off_is_absent() {
        let phones = PhoneServer::at("phones.example.com");
        let all = settings(ALL, &phones);
        assert_eq!(all.mail.imap.as_ref().unwrap().port, 993);
        assert_eq!(all.mail.smtp.as_ref().unwrap().port, 465);
        let calendars = all.calendars.as_ref().unwrap();
        assert_eq!(calendars.server, "acme-mail.example.com:8443");
        assert_eq!(calendars.url, "https://acme-mail.example.com:8443/dav/cal");
        assert_eq!(all.active_sync.unwrap().server, "phones.example.com");

        assert!(settings(ALL, &PhoneServer::default()).active_sync.is_none());
        let none = MayUse {
            imap: false,
            sending: false,
            dav: false,
            active_sync: false,
            ..ALL
        };
        let none = settings(none, &phones);
        assert!(none.mail.imap.is_none() && none.mail.smtp.is_none());
        assert!(none.calendars.is_none() && none.contacts.is_none() && none.active_sync.is_none());
        assert!(!none.fills_a_profile());
    }

    #[test]
    fn a_profile_has_no_password_and_nobody_can_add_to_it() {
        let id = Uuid::now_v7();
        let settings = settings(ALL, &PhoneServer::default());
        let name = "Anna </string><key>Password</key>&\u{0} K.";
        let text = profile(id, &settings, "Acme & Sons", Some(name));
        assert!(!text.contains("<key>Password</key>"), "{text}");
        assert!(!text.contains("Password</key><string>"), "{text}");
        assert!(text.contains("Acme &amp; Sons: anna@company.test"));
        assert!(text.contains("&lt;/string&gt;&lt;key&gt;Password&lt;/key&gt;&amp; K."));
        for kind in ["mail.managed", "caldav.account", "carddav.account"] {
            assert_eq!(text.matches(&format!("com.apple.{kind}<")).count(), 1);
        }
        assert!(text.contains("<key>CalDAVPort</key><integer>8443</integer>"));
        assert_eq!(
            text,
            profile(id, &settings, "Acme & Sons", Some(name)),
            "always the same"
        );
    }
}
