//! Who signed in to which mailbox, added up from the reports of a mail server.

use std::{
    collections::{BTreeMap, HashMap},
    net::IpAddr,
};

use ipnetwork::IpNetwork;
use resellermail_mail_engine::id_text;
use time::{Date, Duration, OffsetDateTime, UtcOffset};
use uuid::Uuid;

use crate::{
    event::{Event, Id},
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
    /// The password was right, but the company does not allow the network.
    WrongNetwork = "wrong_network",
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

/// How long after a success the mail server still takes it back.
pub const TAKEN_BACK_WITHIN: Duration = Duration::seconds(5);

/// A refusal whose success, if there was one, came with a batch before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TakenBack {
    pub mailbox: Uuid,
    pub way: Way,
    pub address: IpAddr,
    pub at: OffsetDateTime,
}

/// Refusals because of the network, all of one hour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refusals {
    pub customer: Uuid,
    pub way: Way,
    pub since: OffsetDateTime,
    pub last: OffsetDateTime,
    pub count: i32,
}

/// Refusals that the mail server counts together before it shuts an address out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Corner {
    /// Of the clock, as there.
    pub hour: OffsetDateTime,
    /// With IPv6 the whole /64.
    pub address: IpNetwork,
    pub customer: Uuid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Near {
    pub count: i32,
    /// How many of them had the right password.
    pub networks: i32,
    pub last: OffsetDateTime,
}

#[derive(Debug, Default)]
pub struct SignIns {
    pub counts: BTreeMap<Key, Count>,
    pub taken_back: Vec<TakenBack>,
    /// The worst hour of each mailbox.
    pub wrong_networks: BTreeMap<Uuid, Refusals>,
    pub refused_addresses: BTreeMap<Corner, Near>,
}

/// A success that could still be taken back.
struct Success {
    span: Option<i64>,
    key: Key,
    at: OffsetDateTime,
}

/// The success that this refusal takes back. With an app password the server reports one before
/// it looks at the network or at the state of the mailbox. Two connections of a program can
/// overlap, so the number of the connection decides where there is one.
fn take_back(successes: &mut Vec<Success>, span: Option<i64>, at: OffsetDateTime) -> Option<Key> {
    let near = |one: &Success| (at - one.at).abs() <= TAKEN_BACK_WITHIN;
    let same = |one: &Success| span.is_some() && one.span == span;
    let unsure = |one: &Success| span.is_none() || one.span.is_none();
    let found = successes
        .iter()
        .rposition(|one| near(one) && same(one))
        .or_else(|| successes.iter().rposition(|one| near(one) && unsure(one)))?;
    Some(successes.remove(found).key)
}

/// `now`: the clock of a mail server can be ahead.
pub fn sign_ins(events: &[Event], known: &Directory, now: OffsetDateTime) -> SignIns {
    let mut all = SignIns::default();
    let mut successes: HashMap<(Uuid, Option<IpAddr>), Vec<Success>> = HashMap::new();
    let mut refused: BTreeMap<Uuid, Vec<(OffsetDateTime, Uuid, Way)>> = BTreeMap::new();
    let begin = events.iter().map(|event| event.at).min().unwrap_or(now);
    for event in events {
        let result = match event.kind.as_str() {
            "auth.success" => SignInResult::Ok,
            "auth.failed" => SignInResult::WrongPassword,
            "auth.mfa-required" => SignInResult::CodeMissing,
            "security.unauthorized" if event.data.reason.as_deref() == Some("authenticate") => {
                SignInResult::Suspended
            }
            "security.ip-unauthorized" => SignInResult::WrongNetwork,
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
        let span = data.span().filter(|span| *span != 0);
        let way = match (listener, &data.id) {
            // Reported without the listener. Only IMAP names the command.
            (None, Some(Id::Command(_))) if result == SignInResult::WrongNetwork => Way::Imap,
            _ => Way::of(listener),
        };
        let mut key = Key {
            mailbox: *id,
            day: at.date(),
            way,
            result,
            address,
            app_password: data
                .app_password()
                .filter(|_| result == SignInResult::Ok)
                .map(id_text),
        };
        if result == SignInResult::Ok {
            let key = key.clone();
            let success = Success { span, key, at };
            successes.entry(place).or_default().push(success);
        }
        if matches!(result, SignInResult::Suspended | SignInResult::WrongNetwork) {
            let of = successes.get_mut(&place);
            if let Some(ok) = of.and_then(|of| take_back(of, span, at)) {
                key.way = ok.way;
                key.address = ok.address;
                if let Some(count) = all.counts.get_mut(&ok) {
                    count.count -= 1;
                    if count.count == 0 {
                        all.counts.remove(&ok);
                    }
                }
            } else if let Some(address) = address
                && at - TAKEN_BACK_WITHIN <= begin
            {
                all.taken_back.push(TakenBack {
                    mailbox: *id,
                    way,
                    address,
                    at,
                });
            }
        }
        if result == SignInResult::WrongNetwork {
            refused
                .entry(*id)
                .or_default()
                .push((at, *customer, key.way));
        }
        // The mail server counts no others.
        if matches!(
            result,
            SignInResult::WrongPassword | SignInResult::WrongNetwork
        ) && let Some(corner) = key.address.and_then(|ip| corner(ip, at, *customer))
        {
            let near = all.refused_addresses.entry(corner).or_insert(Near {
                count: 0,
                networks: 0,
                last: at,
            });
            near.count += 1;
            near.networks += i32::from(result == SignInResult::WrongNetwork);
            near.last = near.last.max(at);
        }
        let count = all.counts.entry(key).or_insert(Count {
            customer: *customer,
            count: 0,
            first: at,
            last: at,
        });
        count.count += 1;
        count.first = count.first.min(at);
        count.last = count.last.max(at);
    }
    for (mailbox, mut times) in refused {
        times.sort_unstable_by_key(|(at, ..)| *at);
        if let Some(worst) = worst_hour(&times) {
            all.wrong_networks.insert(mailbox, worst);
        }
    }
    all
}

fn corner(address: IpAddr, at: OffsetDateTime, customer: Uuid) -> Option<Corner> {
    let whole = IpNetwork::new(address, if address.is_ipv4() { 32 } else { 64 }).ok()?;
    Some(Corner {
        hour: at
            - Duration::seconds(at.unix_timestamp().rem_euclid(3600))
            - Duration::nanoseconds(at.nanosecond().into()),
        address: IpNetwork::new(whole.network(), whole.prefix()).ok()?,
        customer,
    })
}

/// After a pause one batch can have many hours. The last one, if two are as bad: more may follow.
fn worst_hour(times: &[(OffsetDateTime, Uuid, Way)]) -> Option<Refusals> {
    let mut hours: Vec<Refusals> = Vec::new();
    for (at, customer, way) in times {
        match hours.last_mut() {
            Some(hour) if *at - hour.since < Duration::HOUR => {
                hour.count += 1;
                hour.last = *at;
                hour.way = *way;
            }
            _ => hours.push(Refusals {
                customer: *customer,
                way: *way,
                since: *at,
                last: *at,
                count: 1,
            }),
        }
    }
    hours.into_iter().max_by_key(|hour| hour.count)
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

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use time::macros::datetime;

    use super::*;

    const ANNA: u64 = 7;
    const NOW: OffsetDateTime = datetime!(2026-12-25 12:00 UTC);

    fn known() -> Directory {
        let holder = Holder {
            id: Uuid::from_u128(1),
            customer: Uuid::from_u128(2),
            domain: Uuid::from_u128(3),
        };
        Directory {
            accounts: HashMap::from([(ANNA, holder)]),
            ..Directory::default()
        }
    }

    /// `at` in milliseconds after ten.
    fn event(at: i64, kind: &str, data: &Value) -> Event {
        let time = datetime!(2026-12-25 10:00 UTC) + Duration::milliseconds(at);
        let mut all = json!({"accountId": ANNA, "remoteIp": "198.51.100.7",
            "listenerId": "submissions"});
        let fields = all.as_object_mut().unwrap();
        fields.extend(data.as_object().unwrap().clone());
        fields.retain(|_, value| !value.is_null());
        let time = time.format(&time::format_description::well_known::Rfc3339);
        serde_json::from_value(json!({"type": kind, "createdAt": time.unwrap(), "data": all}))
            .unwrap()
    }

    fn success(at: i64, span: u64) -> Event {
        event(at, "auth.success", &json!({"spanId": span, "id": 12}))
    }

    fn refused(at: i64, span: u64) -> Event {
        event(at, "security.ip-unauthorized", &json!({"spanId": span}))
    }

    fn found(all: &SignIns) -> Vec<(Way, SignInResult, i32)> {
        all.counts
            .iter()
            .map(|(key, count)| (key.way, key.result, count.count))
            .collect()
    }

    use SignInResult::{Ok as Good, Suspended, WrongNetwork};

    #[test]
    fn a_success_that_the_server_takes_back_is_none() {
        let all = sign_ins(&[success(0, 5), refused(400, 5)], &known(), NOW);
        assert_eq!(found(&all), [(Way::Sending, WrongNetwork, 1)]);
        assert!(all.taken_back.is_empty());
        let (key, _) = all.counts.first_key_value().unwrap();
        assert_eq!(key.address, Some("198.51.100.7".parse().unwrap()));
        assert_eq!(key.app_password, None);
    }

    #[test]
    fn connections_that_overlap_are_told_apart() {
        // Both of the forbidden ones, and the one of a mail server that knows the network again.
        let events = [
            success(0, 5),
            success(100, 6),
            refused(200, 5),
            refused(500, 6),
            success(900, 7),
            refused(1000, 8),
        ];
        let all = sign_ins(&events, &known(), NOW);
        assert_eq!(
            found(&all),
            [(Way::Sending, Good, 1), (Way::Sending, WrongNetwork, 3)]
        );
        // The success of the last one may have come before.
        assert_eq!(all.taken_back.len(), 1);
        assert_eq!(all.taken_back[0].way, Way::Sending);
    }

    #[test]
    fn what_is_long_ago_is_not_taken_back() {
        let all = sign_ins(&[success(0, 0), refused(6000, 0)], &known(), NOW);
        assert_eq!(
            found(&all),
            [(Way::Sending, Good, 1), (Way::Sending, WrongNetwork, 1)]
        );
        assert!(
            all.taken_back.is_empty(),
            "nothing before this batch either"
        );
        let blocked = event(
            100,
            "security.unauthorized",
            &json!({"reason": "authenticate"}),
        );
        let all = sign_ins(&[success(0, 5), blocked], &known(), NOW);
        assert_eq!(found(&all), [(Way::Sending, Suspended, 1)]);
    }

    #[test]
    fn imap_does_not_say_where_it_listens() {
        let nowhere = json!({"id": "NDHG0", "listenerId": null, "remoteIp": null});
        let all = sign_ins(
            &[event(0, "security.ip-unauthorized", &nowhere)],
            &known(),
            NOW,
        );
        assert_eq!(found(&all), [(Way::Imap, WrongNetwork, 1)]);
        assert!(all.taken_back.is_empty());
    }

    /// From a running server: a connection of IMAP that stays open and one of HTTP that makes an
    /// app password. Each way with the main password while everything is allowed. Then with a
    /// rule the open IMAP connection, and each way with the main and with an app password. Last a
    /// wrong password.
    #[test]
    fn the_server_says_it_like_this() {
        let batches = include_str!("../tests/networks.jsonl");
        let events: Vec<Event> = batches
            .lines()
            .flat_map(|line| crate::event::read(line.as_bytes()).unwrap())
            .collect();
        let account = events[0].data.account_id.unwrap();
        let mut known = known();
        let holder = known.accounts.remove(&ANNA).unwrap();
        known.accounts.insert(account, holder);
        let now = datetime!(2027-01-01 0:00 UTC);
        let all = sign_ins(&events, &known, now);
        let mut found: BTreeMap<(&str, &str), i32> = BTreeMap::new();
        for (key, count) in &all.counts {
            *found
                .entry((key.result.as_str(), key.way.as_str()))
                .or_default() += count.count;
        }
        let ways = ["imap", "other", "pop3", "sending", "webmail"];
        let of = |result: &'static str| -> Vec<i32> {
            let count = |way| found.get(&(result, way)).copied().unwrap_or_default();
            ways.into_iter().map(count).collect()
        };
        // ManageSieve is the other one, and HTTP is how the webmail comes.
        assert_eq!(of("ok"), [2, 1, 1, 1, 2]);
        assert_eq!(of("wrong_network"), [3, 2, 2, 2, 2]);
        assert_eq!(of("wrong_password"), [0, 0, 1, 0, 0]);
        assert_eq!(all.wrong_networks[&Uuid::from_u128(1)].count, 11);
    }

    /// As the mail server counts before it shuts an address out.
    #[test]
    fn refusals_are_counted_for_each_address() {
        let minute = 60_000;
        let wrong = |at, ip: &str| event(at, "auth.failed", &json!({"remoteIp": ip}));
        let mut events: Vec<Event> = (0..4).map(|n| refused(n * 20 * minute, 0)).collect();
        events.push(wrong(1, "::ffff:192.0.2.9"));
        events.push(wrong(2, "2001:db8:1:7::1"));
        events.push(wrong(3, "2001:db8:1:7:ffff::1"));
        events.push(wrong(4, "2001:db8:1:8::1"));
        // Neither counts there.
        events.push(success(5, 0));
        events.push(event(6, "auth.mfa-required", &json!({})));
        let all = sign_ins(&events, &known(), NOW);
        let by_network: Vec<(u8, i32)> = all
            .refused_addresses
            .iter()
            .filter(|(_, near)| near.networks > 0)
            .map(|(at, near)| (at.hour.hour(), near.networks))
            .collect();
        assert_eq!(by_network, [(10, 3), (11, 1)]);
        let by_password: Vec<(String, i32)> = all
            .refused_addresses
            .iter()
            .filter(|(_, near)| near.networks == 0)
            .map(|(at, near)| (at.address.to_string(), near.count))
            .collect();
        let of = |address: &str, count| (address.to_owned(), count);
        assert_eq!(
            by_password,
            [
                of("192.0.2.9/32", 1),
                of("2001:db8:1:7::/64", 2),
                of("2001:db8:1:8::/64", 1)
            ]
        );
        let late = datetime!(2026-12-25 10:59:59.9 UTC);
        let found = corner("::1".parse().unwrap(), late, Uuid::nil()).unwrap();
        assert_eq!(found.hour, datetime!(2026-12-25 10:00 UTC));
    }

    #[test]
    fn refusals_are_counted_by_the_hour() {
        let minute = 60_000;
        let mut events: Vec<Event> = (0..5).map(|n| refused(n * 20 * minute, 0)).collect();
        // Three in the first hour, two after it.
        let all = sign_ins(&events, &known(), NOW);
        let hour = all.wrong_networks[&Uuid::from_u128(1)];
        assert_eq!(hour.count, 3);
        assert_eq!(hour.since, datetime!(2026-12-25 10:00 UTC));
        assert_eq!(hour.last, datetime!(2026-12-25 10:40 UTC));
        events.push(refused(100 * minute, 0));
        events.push(refused(101 * minute, 0));
        let all = sign_ins(&events, &known(), NOW);
        let hour = all.wrong_networks[&Uuid::from_u128(1)];
        assert_eq!((hour.count, hour.since.hour()), (4, 11));
    }
}
