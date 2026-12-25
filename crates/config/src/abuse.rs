//! When a mailbox looks stolen: `RM__ABUSE__...`, for the monitoring worker.

use std::net::SocketAddr;

use serde::Deserialize;

use crate::ConfigError;

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct AbuseSettings {
    /// Recipients per hour that the mail servers allow a mailbox. The same number as in
    /// `scripts/stalwart_bootstrap.py`, or nobody ever reaches it here.
    pub hourly_recipients: u32,
    /// A mailbox that reaches it in so many hours of a day is blocked.
    pub hours_at_limit: u32,
    /// So many refused recipients within six hours...
    pub refused_recipients: u32,
    /// ...block a mailbox if they are more than this share of all.
    pub refused_percent: u32,
    /// Sign-ins of mail programs from so many networks within an hour...
    pub networks: u32,
    /// ...block a mailbox that meanwhile writes to so many recipients elsewhere.
    pub networks_recipients: u32,
    /// So many mailboxes of one customer that were blocked automatically...
    pub customer_mailboxes: u32,
    /// ...or this share of all its mailboxes, if that is more...
    pub customer_percent: u32,
    /// ...but never more than this number are needed...
    pub customer_mailboxes_most: u32,
    /// ...within so many hours, to stop the whole customer from sending.
    pub customer_hours: u32,
    /// Comma-separated blocklists for addresses of mail servers. Empty: none is asked.
    pub blocklists: String,
    /// Address and port of a resolver of our own that asks them, on a private network. Many
    /// lists, zen.spamhaus.org too, do not answer the public resolvers that are asked without
    /// it.
    pub blocklist_resolver: Option<SocketAddr>,
}

impl Default for AbuseSettings {
    fn default() -> Self {
        Self {
            hourly_recipients: 100,
            hours_at_limit: 2,
            refused_recipients: 20,
            refused_percent: 25,
            networks: 6,
            networks_recipients: 30,
            customer_mailboxes: 3,
            customer_percent: 10,
            customer_mailboxes_most: 20,
            customer_hours: 24,
            blocklists: "zen.spamhaus.org,bl.spamcop.net,psbl.surriel.com".into(),
            blocklist_resolver: None,
        }
    }
}

impl AbuseSettings {
    pub fn blocklists(&self) -> Vec<String> {
        self.blocklists
            .split(',')
            .map(|list| list.trim().to_lowercase())
            .filter(|list| !list.is_empty())
            .collect()
    }

    pub(crate) fn validate(&self) -> Result<(), ConfigError> {
        let numbers = [
            self.hourly_recipients,
            self.refused_recipients,
            self.networks_recipients,
        ];
        if numbers.contains(&0) || self.refused_percent >= 100 {
            return Err(ConfigError::Invalid(
                "abuse: numbers of recipients start at 1, and refused_percent is below 100",
            ));
        }
        // With one, a single newsletter or a day on the train would be enough.
        if self.hours_at_limit < 2 || self.networks < 3 {
            return Err(ConfigError::Invalid(
                "abuse: hours_at_limit is at least 2 and networks at least 3",
            ));
        }
        // Two can be a family with the same password.
        if self.customer_mailboxes < 3
            || self.customer_mailboxes_most < self.customer_mailboxes
            || !(1..=100).contains(&self.customer_percent)
            || !(1..=168).contains(&self.customer_hours)
        {
            return Err(ConfigError::Invalid(
                "abuse: customer_mailboxes is at least 3 and not above customer_mailboxes_most, \
                 customer_percent is 1 to 100, and customer_hours 1 to 168",
            ));
        }
        let name = |list: &String| {
            list.contains('.')
                && list
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        };
        if !self.blocklists().iter().all(name) {
            return Err(ConfigError::Invalid(
                "abuse.blocklists: comma-separated names such as bl.spamcop.net",
            ));
        }
        // Its answers are not protected on the way.
        let far = |address: SocketAddr| !crate::production::is_near(&address.ip().to_string());
        if self.blocklist_resolver.is_some_and(far) {
            return Err(ConfigError::Invalid(
                "abuse.blocklist_resolver: a resolver of your own at a private address",
            ));
        }
        Ok(())
    }
}
