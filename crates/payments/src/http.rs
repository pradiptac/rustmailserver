use std::time::Duration;

use reqwest::{Client, Response, redirect};
use url::{Host, Url};

/// Unencrypted connections only stay within this machine, for tests.
pub(crate) fn is_protected(url: &Url) -> bool {
    let local = match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    url.scheme() == "https" || url.scheme() == "http" && local
}

/// Redirects are off, so that the key only reaches the configured host.
pub(crate) fn client(timeout: Duration, system_proxy: bool) -> Result<Client, reqwest::Error> {
    let builder = Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(timeout)
        .user_agent("mail-billing/1")
        .redirect(redirect::Policy::none());
    if system_proxy {
        builder
    } else {
        builder.no_proxy()
    }
    .build()
}

/// Stops as soon as the body exceeds `max` bytes. The time limit of the client
/// covers this too.
pub(crate) async fn read_body(mut response: Response, max: usize) -> Result<Vec<u8>, &'static str> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| reason(&e))? {
        if body.len() + chunk.len() > max {
            return Err("the answer is too large");
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// The errors of reqwest name the URL, so only the kind is passed on.
pub(crate) fn reason(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "timed out"
    } else if error.is_connect() {
        "connection failed"
    } else {
        "connection lost"
    }
}
