//! What only a real platform needs: names that exist on the internet, passwords that
//! nobody can guess, and no plain connection that leaves the machine.

use std::net::IpAddr;

use secrecy::{ExposeSecret, SecretString};
use url::Url;

use crate::ConfigError;

/// Shorter ones are those of tests, or were typed by hand.
const LEAST_CHARACTERS: usize = 16;

fn wrong<T>(setting: &str, text: &str) -> Result<T, ConfigError> {
    Err(ConfigError::Setting(format!("{setting} {text}")))
}

/// Refuses a name that exists only on a machine for development or in examples, with
/// everything below it. `text` may have a port.
pub(crate) fn real_name(setting: &str, text: &str) -> Result<(), ConfigError> {
    let host = text.split_once(':').map_or(text, |(host, _)| host);
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let last = host.rsplit('.').next().unwrap_or_default();
    if ["test", "localhost", "example", "invalid"].contains(&last) {
        return wrong(
            setting,
            "has a name for development or examples (.test, .localhost, .example), which must \
             not be used in production",
        );
    }
    Ok(())
}

/// The same for the host of an address. One that is no address is refused elsewhere.
pub(crate) fn real_host(setting: &str, address: &str) -> Result<(), ConfigError> {
    match Url::parse(address) {
        Ok(url) => real_name(setting, url.host_str().unwrap_or_default()),
        Err(_) => Ok(()),
    }
}

pub(crate) fn not_guessable(setting: &str, secret: &SecretString) -> Result<(), ConfigError> {
    if secret.expose_secret().chars().count() < LEAST_CHARACTERS {
        return wrong(
            setting,
            "needs a password of at least 16 characters in production",
        );
    }
    Ok(())
}

/// A name without a dot is one of Docker's network on this machine, and so are private
/// addresses. Everything else may lead over cables of others.
pub(crate) fn is_near(host: &str) -> bool {
    match host.trim_matches(['[', ']']).parse::<IpAddr>() {
        Ok(IpAddr::V4(address)) => address.is_private() || address.is_loopback(),
        Ok(IpAddr::V6(address)) => address.is_unique_local() || address.is_loopback(),
        Err(_) => !host.is_empty() && !host.contains(['.', '%', ':']),
    }
}

fn parse(setting: &str, address: &SecretString) -> Result<Url, ConfigError> {
    // Not the reason: it could show a part of the password.
    Url::parse(address.expose_secret()).or_else(|_| wrong(setting, "is not a valid address"))
}

pub(crate) fn postgres(setting: &str, address: &SecretString) -> Result<(), ConfigError> {
    let url = parse(setting, address)?;
    let mut modes = Vec::new();
    for (name, value) in url.query_pairs() {
        match &*name {
            "sslmode" | "ssl-mode" => modes.push(value),
            // They would count instead of what stands in front.
            "host" | "hostaddr" | "password" => {
                return wrong(
                    setting,
                    "must have host and password in front, not behind the `?`",
                );
            }
            _ => {}
        }
    }
    not_guessable(setting, &url.password().unwrap_or_default().into())?;
    let checked = !modes.is_empty() && modes.iter().all(|mode| mode == "verify-full");
    if !checked && !is_near(url.host_str().unwrap_or_default()) {
        return wrong(
            setting,
            "leaves the private network of this machine, so it needs `?sslmode=verify-full`",
        );
    }
    Ok(())
}

pub(crate) fn redis(setting: &str, address: &SecretString) -> Result<(), ConfigError> {
    let url = parse(setting, address)?;
    not_guessable(setting, &url.password().unwrap_or_default().into())?;
    // `#insecure` accepts any certificate.
    let checked = ["rediss", "valkeys"].contains(&url.scheme()) && url.fragment().is_none();
    if !checked && !is_near(url.host_str().unwrap_or_default()) {
        return wrong(
            setting,
            "leaves the private network of this machine, so it must begin with `rediss://`",
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWORD: &str = "hidden-0123456789";

    #[test]
    fn names_for_development_are_found_in_every_form() {
        for name in [
            "mail.platform.test",
            "localhost",
            "mail.localhost:993",
            "MAIL.Test.",
            "a.example",
            "test",
        ] {
            assert!(real_name("x", name).is_err(), "{name}");
            let address = format!("https://{name}/x");
            assert!(real_host("x", &address).is_err(), "{address}");
        }
        for name in [
            "mail.example.com",
            "latest.example.com",
            "test.example.com",
            "stalwart:993",
            "10.0.0.2",
            "contest",
        ] {
            assert!(real_name("x", name).is_ok(), "{name}");
            assert!(real_host("x", &format!("https://{name}")).is_ok());
        }
    }

    fn check(
        check: fn(&str, &SecretString) -> Result<(), ConfigError>,
        address: &str,
    ) -> Result<(), String> {
        let address = SecretString::from(address.replace("PW", PASSWORD));
        check("the.setting", &address).map_err(|error| {
            let text = error.to_string();
            assert!(
                text.contains("the.setting") && !text.contains("hidden"),
                "{text}"
            );
            text
        })
    }

    #[test]
    fn postgres_leaves_the_machine_only_with_a_checked_certificate() {
        for good in [
            "postgres://app:PW@postgres/platform",
            "postgres://app:PW@postgres:5432/platform?sslmode=disable",
            "postgres://app:PW@10.1.2.3/platform",
            "postgres://app:PW@[fd00::1]/platform",
            "postgres://app:PW@db.example.com/platform?sslmode=verify-full&sslrootcert=/ca.crt",
            "postgres://app:PW@203.0.113.5/platform?sslmode=verify-full",
        ] {
            assert_eq!(check(postgres, good), Ok(()), "{good}");
        }
        for (wrong, reason) in [
            ("postgres://app:PW@db.example.com/platform", "verify-full"),
            (
                "postgres://app:PW@db.example.com/platform?sslmode=require",
                "verify-full",
            ),
            (
                "postgres://app:PW@db.example.com/platform?sslmode=verify-ca",
                "verify-full",
            ),
            // The last one counts.
            (
                "postgres://app:PW@db.example.com/p?sslmode=verify-full&ssl-mode=disable",
                "verify-full",
            ),
            ("postgres://app:PW@203.0.113.5/platform", "verify-full"),
            ("postgres://app:PW@[2001:db8::1]/platform", "verify-full"),
            (
                "postgres://app:PW@postgres/platform?host=db.example.com",
                "in front",
            ),
            (
                "postgres://app:PW@postgres/platform?hostaddr=203.0.113.5",
                "in front",
            ),
            ("postgres://app:test@postgres/platform", "16 characters"),
            ("postgres://app@postgres/platform", "16 characters"),
            ("postgres://app:PW@postgres:x/platform", "valid address"),
            ("hidden", "valid address"),
        ] {
            let text = check(postgres, wrong).unwrap_err();
            assert!(text.contains(reason), "{wrong}: {text}");
        }
    }

    #[test]
    fn redis_leaves_the_machine_only_with_a_checked_certificate() {
        for good in [
            "redis://:PW@redis/0",
            "redis://:PW@172.18.0.4:6379/0",
            "rediss://:PW@cache.example.com/0",
        ] {
            assert_eq!(check(redis, good), Ok(()), "{good}");
        }
        for (wrong, reason) in [
            ("redis://:PW@cache.example.com/0", "rediss://"),
            ("rediss://:PW@cache.example.com/0#insecure", "rediss://"),
            ("redis://redis/0", "16 characters"),
            ("redis://:none@redis/0", "16 characters"),
        ] {
            let text = check(redis, wrong).unwrap_err();
            assert!(text.contains(reason), "{wrong}: {text}");
        }
    }
}
