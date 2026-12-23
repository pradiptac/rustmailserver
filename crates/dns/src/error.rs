#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DnsError {
    #[error("invalid DNS settings: {0}")]
    Settings(&'static str),
    #[error("HTTP client setup failed")]
    Client,
}

/// Never holds the token or a raw response.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CloudflareError {
    #[error("Cloudflare does not accept the token")]
    Unauthorized,
    #[error("the token lacks a permission: it needs Zone Read and DNS Write for the zone")]
    Forbidden,
    #[error("the token sees no zone for this domain")]
    ZoneNotFound,
    /// The records are no longer those of the preview. Nothing was written.
    #[error("the DNS records have changed since the preview")]
    Changed,
    #[error("too many requests to Cloudflare")]
    RateLimited {
        /// Seconds.
        retry_after: Option<u64>,
    },
    /// No usable answer. A write may or may not have been applied; repeating it
    /// is harmless.
    #[error("Cloudflare is unavailable: {0}")]
    Unavailable(&'static str),
    /// Like [`Self::Unavailable`], but repeating it will hardly help.
    #[error("unexpected response from Cloudflare: {0}")]
    Protocol(&'static str),
    /// Cloudflare's own message, shortened. Nothing was written.
    #[error("refused by Cloudflare: {0}")]
    Refused(String),
    /// The caller's domain, records or base URL make no sense.
    #[error("invalid request: {0}")]
    Invalid(&'static str),
}
