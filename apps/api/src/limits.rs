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
/// New mailboxes and forwarding addresses per user.
pub const MAILBOX: Limit = limit("mailbox", 300, 3600);
/// Changes of mailboxes and forwarding addresses per user. Each is work for the
/// mail server. Blocking must also be possible without Redis.
pub const MAILBOX_CHANGE: Limit = Limit {
    fail_open: true,
    ..limit("mailbox-change", 600, 3600)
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
/// Entries, credit limits and top-ups of wallets, per user.
pub const WALLET: Limit = limit("wallet", 120, 3600);
pub const SEARCH: Limit = Limit {
    fail_open: true,
    ..limit("search", 60, 60)
};
/// Notifications of the payment provider, per address. Each is signed, and
/// refusing them for long would make the provider stop.
pub const WEBHOOK: Limit = Limit {
    fail_open: true,
    ..limit("webhook", 1200, 60)
};
/// Paying back, per user.
pub const REFUND: Limit = limit("refund", 60, 3600);
/// People who are signed in stay so without Redis.
pub const REFRESH: Limit = Limit {
    fail_open: true,
    ..limit("refresh", 120, 60)
};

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
        match result {
            Ok((count, _)) if count <= limit.max => Ok(()),
            Ok((_, ttl)) => Err(ApiError::rate_limited(
                u64::try_from(ttl).unwrap_or(1).max(1),
            )),
            Err(error) => {
                tracing::error!(%error, limit = limit.name, "rate limit unavailable");
                if limit.fail_open {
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
