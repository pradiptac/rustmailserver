//! Who signed in to which mailbox, added up from the reports of a mail server.

use std::{
    collections::{BTreeMap, HashMap},
    net::IpAddr,
};

use resellermail_mail_engine::id_text;
use time::{Date, Duration, OffsetDateTime, UtcOffset};
use uuid::Uuid;

use crate::{
    event::Event,
    story::{Directory, Holder},
};

/// Of a day and a mailbox. Whoever tries passwords from everywhere must not fill the table.
pub const MOST_ADDRESSES: usize = 50;

macro_rules! words {
    ($(#[$meta:meta])* $name:ident { $($(#[$inner:meta])* $variant:ident = $text:tt),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, utoipa::ToSchema)]
        pub enum $name { $($(#[$inner])* #[serde(rename = $text)] $variant),+ }
        impl $name {
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }
            pub fn parse(text: &str) -> Option<Self> {
                match text { $($text => Some(Self::$variant),)+ _ => None }
            }
        }
    };
}

words!(Way {
    Webmail = "webmail",
    Imap = "imap",
    Pop3 = "pop3",
    Sending = "sending",
    Other = "other",
});

words!(SignInResult {
    Ok = "ok",
    WrongPassword = "wrong_password",
    /// Two-step sign-in is on, so a mail program needs an app password.
    CodeMissing = "code_missing",
    Suspended = "suspended",
});

impl Way {
    fn of(listener: Option<&str>) -> Self {
        match listener {
            Some(name) if name.starts_with("http") || name == WEBMAIL => Self::Webmail,
            Some(name) if name.starts_with("imap") => Self::Imap,
            Some(name) if name.starts_with("pop3") => Self::Pop3,
            Some(name) if name.starts_with("submission") || name.starts_with("smtp") => {
                Self::Sending
            }
            _ => Self::Other,
        }
    }
}

/// The listener that learns the address of a visitor from our gateway. On the others for the
/// web, one connection of the gateway serves several people.
pub const WEBMAIL: &str = "webmail";

/// Whether this is the address of a person. What the webmail asks for itself has the address
/// of our gateway, which is a private one.
pub fn of_a_person(listener: Option<&str>, address: IpAddr) -> bool {
    match listener {
        Some(name) if name.starts_with("http") => false,
        Some(WEBMAIL) => match address.to_canonical() {
            IpAddr::V4(address) => !address.is_private(),
            IpAddr::V6(address) => !address.is_unique_local(),
        },
        _ => true,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    pub mailbox: Uuid,
    pub day: Date,
    pub way: Way,
    pub result: SignInResult,
    pub address: Option<IpAddr>,
    pub app_password: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Count {
    pub customer: Uuid,
    pub count: i32,
    pub first: OffsetDateTime,
    pub last: OffsetDateTime,
}

/// `now`: the clock of a mail server can be ahead.
pub fn sign_ins(events: &[Event], known: &Directory, now: OffsetDateTime) -> BTreeMap<Key, Count> {
    let mut found: BTreeMap<Key, Count> = BTreeMap::new();
    let mut last_ok: HashMap<(Uuid, Option<IpAddr>), (Key, OffsetDateTime)> = HashMap::new();
    for event in events {
        let result = match event.kind.as_str() {
            "auth.success" => SignInResult::Ok,
            "auth.failed" => SignInResult::WrongPassword,
            "auth.mfa-required" => SignInResult::CodeMissing,
            "security.unauthorized" if event.data.reason.as_deref() == Some("authenticate") => {
                SignInResult::Suspended
            }
            _ => continue,
        };
        let data = &event.data;
        let Some(Holder { id, customer, .. }) =
            data.account_id.and_then(|id| known.accounts.get(&id))
        else {
            continue;
        };
        let at = event.at.to_offset(UtcOffset::UTC).min(now);
        let listener = data.listener_id.as_deref();
        // That was the platform, which copies its mail for whoever takes over.
        let internal = listener.is_some_and(|name| name.starts_with("http"));
        if internal && data.account_id.is_some_and(|id| known.closed.contains(&id)) {
            continue;
        }
        let address = data
            .remote_ip
            .map(|ip| ip.to_canonical())
            .filter(|ip| of_a_person(listener, *ip));
        let place = (*id, data.remote_ip);
        let mut key = Key {
            mailbox: *id,
            day: at.date(),
            way: Way::of(listener),
            result,
            address,
            app_password: data.id.filter(|_| result == SignInResult::Ok).map(id_text),
        };
        match result {
            SignInResult::Ok => {
                last_ok.insert(place, (key.clone(), at));
            }
            // The password was right, so the server first reported a success.
            SignInResult::Suspended => {
                if let Some((ok, _)) = last_ok
                    .remove(&place)
                    .filter(|(_, then)| (at - *then).abs() <= Duration::seconds(5))
                {
                    key.way = ok.way;
                    key.address = ok.address;
                    if let Some(count) = found.get_mut(&ok) {
                        count.count -= 1;
                        if count.count == 0 {
                            found.remove(&ok);
                        }
                    }
                }
            }
            _ => {}
        }
        let count = found.entry(key).or_insert(Count {
            customer: *customer,
            count: 0,
            first: at,
            last: at,
        });
        count.count += 1;
        count.first = count.first.min(at);
        count.last = count.last.max(at);
    }
    found
}

/// Mail to names that nobody has: domain, address, and the server that sent it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Unknown {
    pub domain: Uuid,
    pub day: Date,
    pub address: String,
    pub server: Option<IpAddr>,
}

/// The address in a name that `scripts/stalwart_bootstrap.py` made of it. For a domain whose
/// mail goes to another provider, a rule there asks for `resellermail-unknown-name=domain` on
/// the domain of the platform, so that the server refuses it itself.
pub(crate) fn asked_for(address: &str) -> Option<String> {
    let (name, _) = address.rsplit_once('@')?;
    let (name, domain) = name
        .strip_prefix("resellermail-unknown-")?
        .rsplit_once('=')?;
    Some(format!("{name}@{domain}"))
}

pub fn unknown(
    events: &[Event],
    known: &Directory,
    now: OffsetDateTime,
) -> BTreeMap<Unknown, Count> {
    let mut found: BTreeMap<Unknown, Count> = BTreeMap::new();
    for event in events {
        if event.kind != "smtp.mailbox-does-not-exist" {
            continue;
        }
        let at = event.at.to_offset(UtcOffset::UTC).min(now);
        // Own people are not named here. Their mail program has told them.
        let from_outside = event
            .data
            .listener_id
            .as_deref()
            .is_some_and(|name| name.starts_with("smtp"));
        let domain_of = |address: &str| known.domains.get(address.rsplit_once('@')?.1);
        for mut address in event.data.recipients() {
            if domain_of(&address).is_none() {
                address = asked_for(&address).unwrap_or(address);
            }
            let Some((domain, customer)) = domain_of(&address) else {
                continue;
            };
            let key = Unknown {
                domain: *domain,
                day: at.date(),
                address,
                server: event
                    .data
                    .remote_ip
                    .map(|ip| ip.to_canonical())
                    .filter(|_| from_outside),
            };
            let count = found.entry(key).or_insert(Count {
                customer: *customer,
                count: 0,
                first: at,
                last: at,
            });
            count.count += 1;
            count.first = count.first.min(at);
            count.last = count.last.max(at);
        }
    }
    found
}
