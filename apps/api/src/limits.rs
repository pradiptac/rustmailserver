use std::{net::IpAddr, time::Duration};

use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use resellermail_api_common::{ApiError, ErrorCode};

/// Request limits per client address, counted in Redis in fixed windows.
#[derive(Clone)]
pub struct Limits(ConnectionManager);

#[derive(Clone, Copy)]
pub struct Limit {
    name: &'static str,
    max: u64,
    window_seconds: u64,
    /// What to do while Redis is down.
    fail_open: bool,
}

const fn limit(name: &'static str, max: u64, window_seconds: u64) -> Limit {
    Limit {
        name,
        max,
        window_seconds,
        fail_open: false,
    }
}

pub const LOGIN: Limit = limit("login", 30, 300);
pub const CODE: Limit = limit("code", 30, 300);
pub const LINK: Limit = limit("link", 20, 600);
pub const FORGOT: Limit = limit("forgot", 10, 3600);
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
/// Changes of mailboxes and forwarding addresses per user. Each is work for the
/// mail server. Blocking must also be possible without Redis.
pub const MAILBOX_CHANGE: Limit = Limit {
    fail_open: true,
    ..limit("mailbox-change", 600, 3600)
};
/// Blocks of sending and cases of abuse, per user. Blocking must also be possible
/// without Redis.
pub const ABUSE: Limit = Limit {
    fail_open: true,
    ..limit("abuse", 300, 3600)
};
/// New passwords of mailboxes per user. Each is hashed.
pub const MAILBOX_PASSWORD: Limit = limit("mailbox-password", 60, 3600);
/// Each hashes up to 200 passwords.
pub const IMPORT: Limit = limit("import", 10, 3600);
/// Asking for a check of a domain, per user.
pub const CHECK: Limit = limit("check", 60, 600);
/// Calls to Cloudflare per user. Each brings a token, so this also keeps the
/// API from being used to try tokens out.
pub const CLOUDFLARE: Limit = limit("cloudflare", 20, 600);
/// Orders, changes and their previews, per user.
pub const BILLING: Limit = limit("billing", 300, 3600);
/// Reading and changing the mail queue, per user.
pub const QUEUE: Limit = limit("queue", 60, 60);
/// Plans and changes of moves between mail servers, per user. Each tells a customer.
pub const MOVE: Limit = limit("move", 300, 3600);
/// Must also be possible without Redis.
pub const CANCEL_MOVE: Limit = Limit {
    fail_open: true,
    ..limit("cancel-move", 300, 3600)
};
/// Setting up mail servers, per user.
pub const MAIL_NODE: Limit = limit("mail-node", 120, 3600);
/// Entries, credit limits and top-ups of wallets, per user.
pub const WALLET: Limit = limit("wallet", 120, 3600);
/// Reading lists, per user. A page of a portal needs several.
pub const LIST: Limit = Limit {
    fail_open: true,
    ..limit("list", 300, 60)
};
/// Files of documents, per user.
pub const DOWNLOAD: Limit = Limit {
    fail_open: true,
    ..limit("download", 120, 60)
};
/// Searching by a part of a name, per user: reads whole tables.
pub const SEARCH: Limit = Limit {
    fail_open: true,
    ..limit("search", 60, 60)
};
/// The figures of the first page, per user: counts whole tables.
pub const SUMMARY: Limit = Limit {
    fail_open: true,
    ..limit("summary", 60, 60)
};
/// Files with the usage of all tenants, per user: read up to 400 days of each.
pub const EXPORT: Limit = limit("export", 20, 3600);
/// The limit for a list, which can also be searched.
pub fn reading(search: Option<&str>) -> Limit {
    if search.is_some_and(|text| !text.is_empty()) {
        SEARCH
    } else {
        LIST
    }
}
/// Looks and logos for pages without a sign-in, per address.
pub const BRAND: Limit = Limit {
    fail_open: true,
    ..limit("brand", 600, 60)
};
/// Opening customers for support, per user, also for those without a daily limit.
pub const SUPPORT: Limit = limit("support", 60, 3600);
/// Changes of brands and support contacts, per user.
pub const BRANDING: Limit = limit("branding", 60, 3600);
/// Asking whether an address is free, per user. Keeps people from listing all.
pub const SUBDOMAIN: Limit = limit("subdomain", 60, 600);
/// Notifications of the payment provider, per address. Each is signed, and
/// refusing them for long would make the provider stop.
pub const WEBHOOK: Limit = Limit {
    fail_open: true,
    ..limit("webhook", 1200, 60)
};
/// Paying back, per user.
pub const REFUND: Limit = limit("refund", 60, 3600);
/// Requests with one API key. Works without Redis, like other requests of people
/// who are signed in.
pub const API_KEY: Limit = Limit {
    fail_open: true,
    ..limit("api-key", 300, 60)
};
/// Unknown API keys per address. Nobody can guess one, so requests may go on
/// without Redis.
pub const UNKNOWN_KEY: Limit = Limit {
    fail_open: true,
    ..limit("unknown-key", 30, 300)
};
/// People who are signed in stay so without Redis.
pub const REFRESH: Limit = Limit {
    fail_open: true,
    ..limit("refresh", 120, 60)
};

impl Limit {
    /// From the count including this request, and the seconds until it ends.
    fn decide(self, counted: Result<(u64, i64), redis::RedisError>) -> Result<(), ApiError> {
        match counted {
            Ok((count, _)) if count <= self.max => Ok(()),
            Ok((_, ttl)) => Err(ApiError::rate_limited(
                u64::try_from(ttl).unwrap_or(1).max(1),
            )),
            Err(error) => {
                tracing::error!(%error, limit = self.name, "rate limit unavailable");
                if self.fail_open {
                    Ok(())
                } else {
                    Err(ApiError::new(
                        ErrorCode::ServiceUnavailable,
                        "This is temporarily unavailable. Try again in a few minutes.",
                    ))
                }
            }
        }
    }
}

impl Limits {
    /// Connects on first use.
    pub fn new(client: redis::Client) -> Result<Self, redis::RedisError> {
        let config = ConnectionManagerConfig::new()
            .set_connection_timeout(Some(Duration::from_secs(1)))
            .set_response_timeout(Some(Duration::from_secs(1)))
            .set_number_of_retries(1);
        Ok(Self(ConnectionManager::new_lazy_with_config(
            client, config,
        )?))
    }

    pub async fn check_ip(&self, limit: Limit, ip: IpAddr) -> Result<(), ApiError> {
        self.check(limit, &network(ip)).await
    }

    /// Whether an address has reached the limit, without counting this request.
    pub async fn check_reached(&self, limit: Limit, ip: IpAddr) -> Result<(), ApiError> {
        let key = format!("limit:{}:{}", limit.name, network(ip));
        let result: Result<(Option<u64>, i64), _> = redis::pipe()
            .cmd("GET")
            .arg(&key)
            .cmd("TTL")
            .arg(&key)
            .query_async(&mut self.0.clone())
            .await;
        limit.decide(result.map(|(count, ttl)| (count.map_or(0, |n| n + 1), ttl)))
    }

    pub async fn check(&self, limit: Limit, who: &str) -> Result<(), ApiError> {
        let key = format!("limit:{}:{who}", limit.name);
        // The expiry is set together with the first count, so a crash in
        // between cannot leave a counter that never ends.
        let result: Result<(u64, i64), _> = redis::pipe()
            .atomic()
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
            .arg(&key)
            .query_async(&mut self.0.clone())
            .await;
        limit.decide(result)
    }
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
    use super::network;

    #[test]
    fn groups_ipv6_by_network() {
        let of = |text: &str| network(text.parse().unwrap());
        assert_eq!(of("2001:db8:1:2::1"), of("2001:db8:1:2:ffff::9"));
        assert_ne!(of("2001:db8:1:2::1"), of("2001:db8:1:3::1"));
        assert_eq!(of("::ffff:192.0.2.1"), "192.0.2.1");
    }
}
