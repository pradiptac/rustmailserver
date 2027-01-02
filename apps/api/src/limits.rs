//! Request limits per client address or user, counted in Redis in fixed windows.
//!
//! Every request is also counted in this process. While Redis is away these counts decide,
//! with half of each limit: two processes that do not know of each other then allow
//! together no more than before. So nothing is ever unlimited, and nobody is kept out
//! only because Redis is.

use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use redis::{
    Pipeline, RedisError,
    aio::{ConnectionManager, ConnectionManagerConfig},
};
use resellermail_api_common::ApiError;

/// A request waits so long for Redis, and then nobody does for `PAUSE`.
const PATIENCE: Duration = Duration::from_secs(1);
const PAUSE: Duration = Duration::from_secs(5);
/// Addresses or users that this process counts for each limit. All others share one count,
/// so that a flood of new addresses fills no memory.
const MOST_COUNTED: usize = 10_000;

#[derive(Clone)]
pub struct Limits(Arc<Shared>);

struct Shared {
    client: redis::Client,
    redis: Mutex<Link>,
    here: Here,
}

struct Link {
    connection: ConnectionManager,
    /// Redis did not answer; nobody asks it before this time.
    away_until: Option<Instant>,
}

#[derive(Clone, Copy)]
pub struct Limit {
    name: &'static str,
    max: u64,
    window_seconds: u64,
}

const fn limit(name: &'static str, max: u64, window_seconds: u64) -> Limit {
    Limit {
        name,
        max,
        window_seconds,
    }
}

pub const LOGIN: Limit = limit("login", 30, 300);
pub const CODE: Limit = limit("code", 30, 300);
pub const LINK: Limit = limit("link", 20, 600);
pub const FORGOT: Limit = limit("forgot", 10, 3600);
/// Codes and links for forgotten mailbox passwords, per address of the network and per browser.
/// How many emails a mailbox gets is counted in the database.
pub const MAILBOX_FORGOT: Limit = limit("mailbox-forgot", 20, 3600);
pub const MAILBOX_BROWSER: Limit = limit("mailbox-browser", 5, 3600);
/// Codes that somebody tries, per address of the network.
pub const MAILBOX_CODE: Limit = limit("mailbox-code", 30, 300);
/// Links to mailboxes cannot be guessed. A whole company opens its invitations in one office.
pub const MAILBOX_LINK: Limit = limit("mailbox-link", 300, 600);
/// Sign-ins to the page of owners: per address of the network, per mailbox from one address, and
/// per mailbox in a day. After 100 wrong passwords for one name in a day the mail server shuts out
/// whoever makes one more mistake, so less gets there.
pub const MAILBOX_OPEN: Limit = limit("mailbox-open", 60, 900);
pub const MAILBOX_OPEN_ONE: Limit = limit("mailbox-open-one", 10, 900);
pub const MAILBOX_OPEN_DAY: Limit = limit("mailbox-open-day", 60, 86_400);
/// The same from each network where the owner has signed in before, and for each link. Strangers
/// cannot use these up, and the budget of a link is only for this one.
pub const MAILBOX_OPEN_KNOWN: Limit = limit("mailbox-open-known", 20, 86_400);
pub const MAILBOX_OPEN_LINK: Limit = limit("mailbox-open-link", 10, 86_400);
/// What an owner does there, per mailbox, and what asks for the password again. Strangers never
/// get so far, so they cannot use these up.
pub const MAILBOX_OWNER: Limit = limit("mailbox-owner", 300, 900);
pub const MAILBOX_OWNER_PASSWORD: Limit = limit("mailbox-owner-password", 30, 900);
pub const INVITE: Limit = limit("invite", 100, 3600);
/// New resellers and customers per user.
pub const CREATE: Limit = limit("create", 200, 3600);
/// Per user: each password check is expensive.
pub const CONFIRM: Limit = limit("confirm", 20, 600);
/// Codes by email for the first setup of two-step sign-in, per user.
pub const EMAIL_CODE: Limit = limit("email-code", 10, 3600);
/// Own name and contact, per user.
pub const OWN_DATA: Limit = limit("own-data", 60, 3600);
/// New mailboxes and forwarding addresses per user.
pub const MAILBOX: Limit = limit("mailbox", 300, 3600);
/// Changes of mailboxes, forwarding addresses, second domains and catch-all per user.
/// Each is work for the mail server.
pub const MAILBOX_CHANGE: Limit = limit("mailbox-change", 600, 3600);
/// Blocks of sending and cases of abuse, per user.
pub const ABUSE: Limit = limit("abuse", 300, 3600);
/// New passwords of mailboxes per user. Each is hashed.
pub const MAILBOX_PASSWORD: Limit = limit("mailbox-password", 60, 3600);
/// Each hashes up to 200 passwords.
pub const IMPORT: Limit = limit("import", 10, 3600);
/// New imports of old mail, and ways to Microsoft, per user. Each brings up to 200 passwords
/// that the worker tries at foreign servers.
pub const MAIL_IMPORT: Limit = limit("mail-import", 20, 3600);
/// Changes of these imports per user. The worker counts what fails at the old servers.
pub const MAIL_IMPORT_CHANGE: Limit = limit("mail-import-change", 300, 3600);
/// Asking for a check of a domain, per user.
pub const CHECK: Limit = limit("check", 60, 600);
/// Calls to Cloudflare per user. Each brings a token, so this also keeps the
/// API from being used to try tokens out.
pub const CLOUDFLARE: Limit = limit("cloudflare", 20, 600);
/// Orders, changes and their previews, per user.
pub const BILLING: Limit = limit("billing", 300, 3600);
/// Totals of resellers and shares of customers, per user or key. Another portal may set those of
/// all customers in one go.
pub const SHARES: Limit = limit("shares", 3000, 3600);
/// Reading and changing the mail queue, per user.
pub const QUEUE: Limit = limit("queue", 60, 60);
/// Plans and changes of moves between mail servers, per user. Each tells a customer.
pub const MOVE: Limit = limit("move", 300, 3600);
/// Taking back a planned move, per user.
pub const CANCEL_MOVE: Limit = limit("cancel-move", 300, 3600);
/// Setting up mail servers, per user.
pub const MAIL_NODE: Limit = limit("mail-node", 120, 3600);
/// Entries, credit limits and top-ups of wallets, per user.
pub const WALLET: Limit = limit("wallet", 120, 3600);
/// Reading lists, per user. A page of a portal needs several.
pub const LIST: Limit = limit("list", 300, 60);
/// Files of documents, per user.
pub const DOWNLOAD: Limit = limit("download", 120, 60);
/// Searching by a part of a name, per user: reads whole tables.
pub const SEARCH: Limit = limit("search", 60, 60);
/// The figures of the first page, per user. The bell on every page of a portal needs them
/// too, so each page that is loaded anew counts.
pub const FRONT: Limit = limit("front", 120, 60);
/// Figures over time, per user: add up whole tables.
pub const SUMMARY: Limit = limit("summary", 60, 60);
/// Files with the usage of all tenants, per user: read up to 400 days of each.
pub const EXPORT: Limit = limit("export", 20, 3600);
/// Files with a list, per user: up to 100,000 lines.
pub const LIST_EXPORT: Limit = limit("list-export", 10, 3600);
/// Looking into the mail log, per user. Each is noted for the customer.
pub const MAIL_LOG: Limit = limit("mail-log", 30, 60);
/// The limit for a list, which can also be searched.
pub fn reading(search: Option<&str>) -> Limit {
    if search.is_some_and(|text| !text.is_empty()) {
        SEARCH
    } else {
        LIST
    }
}
/// Looks and logos for pages without a sign-in, per address.
pub const BRAND: Limit = limit("brand", 600, 60);
/// Opening customers for support, per user, also for those without a daily limit.
pub const SUPPORT: Limit = limit("support", 60, 3600);
/// Changes of brands and support contacts, per user.
pub const BRANDING: Limit = limit("branding", 60, 3600);
/// Asking whether an address is free, per user. Keeps people from listing all.
pub const SUBDOMAIN: Limit = limit("subdomain", 60, 600);
/// Notifications of the payment provider, per address. Each is signed, and
/// refusing them for long would make the provider stop.
pub const WEBHOOK: Limit = limit("webhook", 1200, 60);
/// Test messages to the selling portal, and sending one again, per user.
pub const WEBHOOK_TEST: Limit = limit("webhook-test", 10, 600);
pub const WEBHOOK_AGAIN: Limit = limit("webhook-again", 600, 3600);
/// Paying back, per user.
pub const REFUND: Limit = limit("refund", 60, 3600);
/// Requests with one API key.
pub const API_KEY: Limit = limit("api-key", 300, 60);
/// Unknown API keys per address.
pub const UNKNOWN_KEY: Limit = limit("unknown-key", 30, 300);
/// New tokens for people who are signed in, per address.
pub const REFRESH: Limit = limit("refresh", 120, 60);

impl Limit {
    /// From the count including this request, and the seconds until it ends.
    fn decide(max: u64, (count, seconds): (u64, i64)) -> Result<(), ApiError> {
        if count <= max {
            return Ok(());
        }
        let seconds = u64::try_from(seconds).unwrap_or(1).max(1);
        Err(ApiError::rate_limited(seconds))
    }
}

/// The counts of this process.
#[derive(Default)]
struct Here(Mutex<HashMap<&'static str, HashMap<String, Window>>>);

struct Window {
    count: u64,
    ends: Instant,
}

impl Here {
    /// As [`Limits::ask`]: the count including this request, and the seconds until it ends.
    fn count(&self, limit: Limit, who: &str, now: Instant, add: u64) -> (u64, i64) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let counted = all.entry(limit.name).or_default();
        if counted.len() >= MOST_COUNTED && !counted.contains_key(who) {
            counted.retain(|_, window| window.ends > now);
        }
        let who = if counted.len() >= MOST_COUNTED && !counted.contains_key(who) {
            "all others"
        } else {
            who
        };
        let fresh = || Window {
            count: 0,
            ends: now + Duration::from_secs(limit.window_seconds),
        };
        let window = counted.entry(who.to_owned()).or_insert_with(fresh);
        if window.ends <= now {
            *window = fresh();
        }
        window.count += add;
        let left = window.ends.duration_since(now).as_secs();
        (
            window.count + 1 - add,
            i64::try_from(left).unwrap_or(i64::MAX),
        )
    }
}

impl Limits {
    /// Connects on first use.
    pub fn new(client: redis::Client) -> Result<Self, RedisError> {
        let connection = connection(&client)?;
        Ok(Self(Arc::new(Shared {
            client,
            redis: Mutex::new(Link {
                connection,
                away_until: None,
            }),
            here: Here::default(),
        })))
    }

    pub async fn check_ip(&self, limit: Limit, ip: IpAddr) -> Result<(), ApiError> {
        self.check(limit, &network(ip)).await
    }

    /// Whether an address has reached the limit, without counting this request.
    pub async fn check_reached(&self, limit: Limit, ip: IpAddr) -> Result<(), ApiError> {
        let who = network(ip);
        let here = self.0.here.count(limit, &who, Instant::now(), 0);
        let key = format!("limit:{}:{who}", limit.name);
        let mut pipe = redis::pipe();
        pipe.cmd("GET").arg(&key).cmd("TTL").arg(&key);
        match self.ask::<(Option<u64>, i64)>(&pipe).await {
            Some((count, ttl)) => Limit::decide(limit.max, (count.map_or(0, |n| n + 1), ttl)),
            None => Limit::decide(limit.max.div_ceil(2), here),
        }
    }

    pub async fn check(&self, limit: Limit, who: &str) -> Result<(), ApiError> {
        // Also while Redis answers, so that nobody begins anew when it stops.
        let here = self.0.here.count(limit, who, Instant::now(), 1);
        let key = format!("limit:{}:{who}", limit.name);
        // The expiry is set together with the first count, so a crash in
        // between cannot leave a counter that never ends.
        let mut pipe = redis::pipe();
        pipe.atomic()
            .cmd("SET")
            .arg(&key)
            .arg(0)
            .arg("EX")
            .arg(limit.window_seconds)
            .arg("NX")
            .ignore()
            .cmd("INCR")
            .arg(&key)
            .cmd("TTL")
            .arg(&key);
        match self.ask(&pipe).await {
            Some(counted) => Limit::decide(limit.max, counted),
            None => Limit::decide(limit.max.div_ceil(2), here),
        }
    }

    /// `None`: Redis does not answer.
    async fn ask<T: redis::FromRedisValue>(&self, pipe: &Pipeline) -> Option<T> {
        let mut connection = {
            let mut link = self.link();
            if let Some(until) = link.away_until {
                let now = Instant::now();
                if now < until {
                    return None;
                }
                // Only this request tries whether it is back.
                link.away_until = Some(now + PAUSE);
            }
            link.connection.clone()
        };
        let asked = async {
            match pipe.query_async(&mut connection).await {
                // It started again since the last request.
                Err(error) if error.is_unrecoverable_error() => {
                    connection = self.renew()?;
                    pipe.query_async(&mut connection).await
                }
                answer => answer,
            }
        };
        let error = match tokio::time::timeout(PATIENCE, asked).await {
            Ok(Ok(counted)) => {
                if self.link().away_until.take().is_some() {
                    tracing::info!("Redis answers again");
                }
                return Some(counted);
            }
            Ok(Err(error)) => error.to_string(),
            Err(_) => "timed out".into(),
        };
        // One that only waits for its answer would never notice that the other side is gone.
        let _ = self.renew();
        if self
            .link()
            .away_until
            .replace(Instant::now() + PAUSE)
            .is_none()
        {
            tracing::error!(%error, "Redis does not answer; this process counts the requests");
        }
        None
    }

    fn link(&self) -> std::sync::MutexGuard<'_, Link> {
        self.0.redis.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn renew(&self) -> Result<ConnectionManager, RedisError> {
        let connection = connection(&self.0.client)?;
        self.link().connection = connection.clone();
        Ok(connection)
    }
}

fn connection(client: &redis::Client) -> Result<ConnectionManager, RedisError> {
    let config = ConnectionManagerConfig::new()
        .set_connection_timeout(Some(PATIENCE))
        .set_response_timeout(Some(PATIENCE))
        .set_number_of_retries(1);
    ConnectionManager::new_lazy_with_config(client.clone(), config)
}

/// One IPv6 customer has a whole /64, so it counts as one address.
fn network(ip: IpAddr) -> String {
    match ip.to_canonical() {
        IpAddr::V4(ip) => ip.to_string(),
        IpAddr::V6(ip) => {
            let [a, b, c, d, ..] = ip.segments();
            format!("{a:x}:{b:x}:{c:x}:{d:x}::/64")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: Limit = limit("test", 4, 60);

    #[test]
    fn a_window_ends() {
        let (here, now) = (Here::default(), Instant::now());
        for count in 1..=3 {
            assert_eq!(here.count(LIMIT, "a", now, 1), (count, 60));
        }
        // Only looks.
        assert_eq!(here.count(LIMIT, "a", now, 0), (4, 60));
        assert_eq!(here.count(LIMIT, "a", now, 0), (4, 60));
        assert_eq!(here.count(LIMIT, "b", now, 1), (1, 60));
        let later = now + Duration::from_secs(60);
        assert_eq!(here.count(LIMIT, "a", later, 1), (1, 60));
    }

    #[test]
    fn a_flood_of_addresses_fills_no_memory_and_is_limited() {
        let (here, now) = (Here::default(), Instant::now());
        here.count(LIMIT, "known", now, 1);
        for number in 0..MOST_COUNTED {
            here.count(LIMIT, &number.to_string(), now, 1);
        }
        let new: Vec<u64> = (0..3)
            .map(|number| here.count(LIMIT, &format!("new{number}"), now, 1).0)
            .collect();
        // After the last number, which had no room either.
        assert_eq!(new, [2, 3, 4]);
        assert_eq!(here.count(LIMIT, "known", now, 1).0, 2);
        let sizes = |here: &Here| here.0.lock().unwrap()["test"].len();
        assert!(sizes(&here) <= MOST_COUNTED + 1);
        // Another limit is not touched, and everything is forgotten in time.
        assert_eq!(here.count(limit("other", 4, 60), "new", now, 1).0, 1);
        here.count(LIMIT, "later", now + Duration::from_secs(61), 1);
        assert_eq!(sizes(&here), 1);
    }

    #[test]
    fn groups_ipv6_by_network() {
        let of = |text: &str| network(text.parse().unwrap());
        assert_eq!(of("2001:db8:1:2::1"), of("2001:db8:1:2:ffff::9"));
        assert_ne!(of("2001:db8:1:2::1"), of("2001:db8:1:3::1"));
        assert_eq!(of("::ffff:192.0.2.1"), "192.0.2.1");
    }
}
