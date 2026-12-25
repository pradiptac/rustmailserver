use std::sync::Arc;

use resellermail_dns::MAX_LABELS;
use url::Host;

use crate::DomainError;

/// Leaves room for the longest name of a record below the domain.
const MAX_LENGTH: usize = 200;

/// The form in which DNS and the mail server know a name.
pub fn normalize(name: &str) -> Result<String, DomainError> {
    let invalid = DomainError::Invalid {
        field: "name",
        message: "Enter a domain such as example.com.",
    };
    let name = name.trim();
    let name = name.strip_suffix('.').unwrap_or(name);
    // The parser also decodes `%65xample.com`, which nobody means.
    if name.contains('%') {
        return Err(invalid);
    }
    let Ok(Host::Domain(name)) = Host::parse(name) else {
        return Err(invalid);
    };
    let labels: Vec<&str> = name.split('.').collect();
    let valid = |label: &&str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    if !(2..=MAX_LABELS).contains(&labels.len())
        || name.len() > MAX_LENGTH
        || !labels.iter().all(valid)
    {
        return Err(invalid);
    }
    Ok(name)
}

/// Names of the platform itself, which no customer can add.
#[derive(Clone, Debug, Default)]
pub struct ReservedNames(Arc<[String]>);

impl ReservedNames {
    /// Each name covers everything below it. Unlike a customer's domain it can
    /// be a single label. Addresses are skipped, because nobody can add those.
    pub fn new<'a>(names: impl IntoIterator<Item = &'a str>) -> Result<Self, DomainError> {
        let mut reserved = Vec::new();
        for name in names {
            let name = name.trim();
            let name = name.strip_suffix('.').unwrap_or(name);
            if name.is_empty() {
                continue;
            }
            match Host::parse(name) {
                Ok(Host::Domain(name)) => reserved.push(name),
                Ok(_) => {}
                Err(_) => {
                    return Err(DomainError::Invalid {
                        field: "dns.reserved_names",
                        message: "One of the reserved names is invalid.",
                    });
                }
            }
        }
        Ok(Self(reserved.into()))
    }

    pub fn contains(&self, name: &str) -> bool {
        self.0.iter().any(|reserved| {
            name.strip_suffix(reserved.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_names() {
        for (input, expected) in [
            (" Example.COM. ", "example.com"),
            ("mail.example.co.uk", "mail.example.co.uk"),
            ("Bücher.example", "xn--bcher-kva.example"),
            ("xn--bcher-kva.example", "xn--bcher-kva.example"),
        ] {
            assert_eq!(normalize(input).unwrap(), expected, "{input}");
        }
    }

    #[test]
    fn refuses_what_is_no_domain() {
        let long = format!("{}.example", vec!["a"; 100].join("."));
        // As deep as the records can be set at Cloudflare.
        assert!(normalize("a.b.c.d.e.f.g.h.example.com").is_ok());
        assert!(normalize("a.b.c.d.e.f.g.h.i.example.com").is_err());
        for input in [
            "",
            "example",
            "example..com",
            ".example.com",
            "example.com..",
            "192.0.2.1",
            "[2001:db8::1]",
            "a@example.com",
            "https://example.com",
            "example.com/x",
            "example.com:25",
            "exa mple.com",
            "_dmarc.example.com",
            "-a.example.com",
            "*.example.com",
            "ex%61mple.com",
            "a\0.example",
            &long,
        ] {
            assert!(normalize(input).is_err(), "{input:?}");
        }
    }

    #[test]
    fn reserves_names_with_everything_below() {
        let names = [
            "Platform.test.",
            "",
            "mx.host.example",
            "Bücher.example",
            "localhost",
            "127.0.0.1",
        ];
        let reserved = ReservedNames::new(names).unwrap();
        for name in [
            "platform.test",
            "a.b.platform.test",
            "mx.host.example",
            "xn--bcher-kva.example",
        ] {
            assert!(reserved.contains(name), "{name}");
        }
        for name in ["myplatform.test", "host.example", "platform.test.example"] {
            assert!(!reserved.contains(name), "{name}");
        }
        assert!(!ReservedNames::default().contains("example.com"));
        assert!(ReservedNames::new(["not a name"]).is_err());
    }

    proptest::proptest! {
        #[test]
        fn whatever_is_accepted_has_one_form(input in "\\PC{0,40}|[a-zA-Z0-9.ü-]{1,30}\\.[a-z]{2,8}\\.?") {
            if let Ok(name) = normalize(&input) {
                assert_eq!(normalize(&name).unwrap(), name);
                assert!(name.len() <= MAX_LENGTH && name.contains('.'));
                assert!(name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b".-".contains(&b)));
            }
        }

        #[test]
        fn no_spelling_gets_around_a_reserved_name(
            below in "([a-zA-Z0-9]{1,8}\\.){0,3}", capitals in proptest::collection::vec(proptest::bool::ANY, 16), dot in proptest::bool::ANY,
        ) {
            let reserved = ReservedNames::new(["bücher.example"]).unwrap();
            for name in ["bücher.example", "xn--bcher-kva.example"] {
                let spelled: String = name.chars().zip(capitals.iter().cycle())
                    .map(|(c, up)| if *up { c.to_uppercase().next().unwrap() } else { c }).collect();
                let input = format!("{below}{spelled}{}", if dot { "." } else { "" });
                assert!(reserved.contains(&normalize(&input).unwrap()), "{input}");
            }
        }
    }
}
