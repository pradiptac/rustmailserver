//! Addresses of the portals. Links in emails and the check of the `Origin`
//! header use these, never what a request says about itself.

use serde::Deserialize;
use url::{Host, Url};

use crate::ConfigError;

/// Stands for the subdomain in the addresses of brands.
const PLACEHOLDER: &str = "{brand}";
/// Follows the subdomain of a brand in the address of its webmail. No brand may
/// have a subdomain that ends like this.
const WEBMAIL: &str = "-mail";
/// The subdomain for phones.
const PHONES: &str = "phones";

#[derive(Clone, Debug, Deserialize)]
pub struct PortalSettings {
    /// For the staff of the platform, for example `https://admin.example.com`.
    pub admin_url: String,
    /// For masters and resellers.
    pub reseller_url: String,
    /// For customers whose reseller has no address of its own.
    pub customer_url: String,
    /// For customers of a brand: `https://{brand}.example.com`.
    pub brand_url: String,
    /// Webmail of the platform, for example `https://webmail.example.com`.
    pub webmail_url: String,
    /// Webmail of a brand: `https://{brand}-mail.example.com`. Below the same
    /// domain as `brand_url`, so that one wildcard certificate covers both.
    pub brand_webmail_url: String,
}

/// Which portal an address belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place<'a> {
    Admin,
    Reseller,
    Customer,
    /// The subdomain. Whether a brand has it, only the database knows.
    Brand(&'a str),
}

/// The checked settings. All addresses are origins, without a slash at the end.
#[derive(Clone, Debug)]
pub struct Portals {
    admin: Url,
    reseller: Url,
    customer: Url,
    /// `https://example.com`, for the pattern `https://{brand}.example.com`.
    base: Url,
    base_host: String,
    webmail: Url,
    /// Like `base`, perhaps with another port.
    webmail_base: Url,
}

/// The base of an address in which only the subdomain is open: exactly one label
/// more than the base, which ends in `suffix`.
fn pattern(text: &str, suffix: &str) -> Option<(Url, String)> {
    let (scheme, rest) = text.trim().split_once("://")?;
    let rest = rest.strip_prefix(PLACEHOLDER)?;
    let rest = rest.strip_prefix(suffix)?.strip_prefix('.')?;
    if rest.contains(['{', '}', '%']) {
        return None;
    }
    let base = origin(&format!("{scheme}://{rest}"))?;
    let Some(Host::Domain(host)) = base.host() else {
        return None;
    };
    let host = host.to_owned();
    (!host.ends_with('.')).then_some((base, host))
}

fn branded(base: &Url, host: &str, label: &str) -> String {
    let port = base.port().map(|port| format!(":{port}"));
    let port = port.unwrap_or_default();
    format!("{}://{label}.{host}{port}", base.scheme())
}

fn invalid<T>(message: &'static str) -> Result<T, ConfigError> {
    Err(ConfigError::Invalid(message))
}

/// Nothing but scheme, host and port.
fn origin(text: &str) -> Option<Url> {
    let url = Url::parse(text.trim()).ok()?;
    let plain = url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none();
    (plain && ["http", "https"].contains(&url.scheme())).then_some(url)
}

fn text(url: &Url) -> String {
    url.origin().ascii_serialization()
}

impl PortalSettings {
    pub fn check(&self, production: bool) -> Result<Portals, ConfigError> {
        let (Some(admin), Some(reseller), Some(customer)) = (
            origin(&self.admin_url),
            origin(&self.reseller_url),
            origin(&self.customer_url),
        ) else {
            return invalid(
                "portals.admin_url, portals.reseller_url and portals.customer_url must be \
                 addresses without a path, such as https://admin.example.com",
            );
        };
        let Some((base, base_host)) = pattern(&self.brand_url, "") else {
            return invalid("portals.brand_url must look like https://{brand}.example.com");
        };
        let Some((webmail_base, _)) =
            pattern(&self.brand_webmail_url, WEBMAIL).filter(|(_, host)| *host == base_host)
        else {
            return invalid(
                "portals.brand_webmail_url must look like https://{brand}-mail.example.com, with \
                 the domain of portals.brand_url",
            );
        };
        let Some(webmail) = origin(&self.webmail_url) else {
            return invalid(
                "portals.webmail_url must be an address without a path, such as \
                 https://webmail.example.com",
            );
        };
        let all = [&admin, &reseller, &customer, &webmail, &base];
        if production {
            if all.iter().any(|url| url.scheme() != "https") || webmail_base.scheme() != "https" {
                return invalid("all addresses in portals must use https in production");
            }
            if !base_host.contains('.') {
                return invalid("portals.brand_url needs a real domain in production");
            }
            // A browser sends a cookie to every port of a host.
            let hosts = all.map(|url| url.host_str());
            if (1..hosts.len()).any(|i| hosts[..i].contains(&hosts[i])) {
                return invalid(
                    "the portals, the webmail and the base of portals.brand_url need different hosts",
                );
            }
        }
        let fixed = [&admin, &reseller, &customer, &webmail].map(text);
        if (1..fixed.len()).any(|i| fixed[..i].contains(&fixed[i])) {
            return invalid("the three portals and the webmail need different addresses");
        }
        Ok(Portals {
            admin,
            reseller,
            customer,
            base,
            base_host,
            webmail,
            webmail_base,
        })
    }
}

impl Portals {
    pub fn admin(&self) -> String {
        text(&self.admin)
    }

    pub fn reseller(&self) -> String {
        text(&self.reseller)
    }

    pub fn customer(&self) -> String {
        text(&self.customer)
    }

    /// Address of the brand with this subdomain, which must be a valid one.
    pub fn brand(&self, subdomain: &str) -> String {
        branded(&self.base, &self.base_host, subdomain)
    }

    pub fn webmail(&self) -> String {
        text(&self.webmail)
    }

    /// Webmail of the brand with this subdomain.
    pub fn brand_webmail(&self, subdomain: &str) -> String {
        let label = format!("{subdomain}{WEBMAIL}");
        branded(&self.webmail_base, &self.base_host, &label)
    }

    /// The host for phones that use ActiveSync, and its address. The certificate of the brands
    /// covers it, and no brand can have this name.
    pub fn phones(&self) -> String {
        branded(&self.base, &self.base_host, PHONES)
    }

    /// The domain above all brands.
    pub fn base_host(&self) -> &str {
        &self.base_host
    }

    /// All host names that belong to the portals. Customers cannot add them, or
    /// anything below, as domains for mail.
    pub fn hosts(&self) -> impl Iterator<Item = &str> {
        [&self.admin, &self.reseller, &self.customer, &self.webmail]
            .into_iter()
            .filter_map(Url::host_str)
            .chain([self.base_host()])
    }

    /// For what the proxy needs a certificate: a word for each, and the name. That of the
    /// brands stands for all of them.
    pub fn certificate_names(&self) -> impl Iterator<Item = (&'static str, String)> {
        [
            ("admin", &self.admin),
            ("reseller", &self.reseller),
            ("customer", &self.customer),
            ("webmail", &self.webmail),
        ]
        .into_iter()
        .filter_map(|(word, url)| Some((word, url.host_str()?.to_owned())))
        .chain([("brands", format!("any-brand.{}", self.base_host))])
    }

    /// The label right below the base in this host name: a brand with that
    /// subdomain would take the name over, or stand above it.
    pub fn label_of<'a>(&self, host: &'a str) -> Option<&'a str> {
        let below = host
            .strip_suffix(self.base_host())
            .and_then(|rest| rest.strip_suffix('.'))?;
        below.rsplit('.').next().filter(|label| !label.is_empty())
    }

    /// Whether this is the host of one of the three portals.
    fn fixed(&self, matches: impl Fn(&Url) -> bool) -> Option<Place<'static>> {
        [
            (&self.admin, Place::Admin),
            (&self.reseller, Place::Reseller),
            (&self.customer, Place::Customer),
        ]
        .into_iter()
        .find_map(|(url, place)| matches(url).then_some(place))
    }

    fn subdomain<'a>(&self, host: &'a str) -> Option<Place<'a>> {
        self.label_of(host)
            .filter(|label| label.len() + 1 + self.base_host.len() == host.len())
            .map(Place::Brand)
    }

    /// For the `Origin` header. Only its exact form is accepted, as browsers
    /// send it: lower case, no slash at the end, no default port.
    pub fn by_origin<'a>(&self, header: &'a str) -> Option<Place<'a>> {
        let url = origin(header).filter(|url| text(url) == header)?;
        if let Some(place) = self.fixed(|fixed| fixed.origin() == url.origin()) {
            return Some(place);
        }
        let same = url.scheme() == self.base.scheme()
            && url.port_or_known_default() == self.base.port_or_known_default();
        let host = header.split_once("://")?.1;
        let host = host.split_once(':').map_or(host, |(host, _)| host);
        same.then(|| self.subdomain(host)).flatten()
    }

    /// For a host name in lower case, with its port if it has one. Two portals
    /// may differ only in the port, as in development.
    pub fn by_host<'a>(&self, host: &'a str) -> Option<Place<'a>> {
        let (name, port) = match host.split_once(':') {
            Some((name, port)) => (name, Some(port.parse::<u16>().ok()?)),
            None => (host, None),
        };
        let fits = |url: &Url| port.is_none_or(|port| url.port_or_known_default() == Some(port));
        self.fixed(|url| url.host_str() == Some(name) && fits(url))
            .or_else(|| fits(&self.base).then(|| self.subdomain(name)).flatten())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(admin: &str, reseller: &str, customer: &str, brand: &str) -> PortalSettings {
        PortalSettings {
            admin_url: admin.into(),
            reseller_url: reseller.into(),
            customer_url: customer.into(),
            brand_url: brand.into(),
            webmail_url: "https://webmail.example.com".into(),
            brand_webmail_url: "https://{brand}-mail.example.com".into(),
        }
    }

    fn production() -> Portals {
        settings(
            "https://admin.example.com",
            "https://reseller.example.com/",
            "https://my.example.com",
            "https://{brand}.example.com",
        )
        .check(true)
        .unwrap()
    }

    fn development() -> Portals {
        PortalSettings {
            webmail_url: "http://webmail.localhost:8090".into(),
            brand_webmail_url: "http://{brand}-mail.localhost:8090".into(),
            ..settings(
                "http://localhost:3000",
                "http://localhost:3001",
                "http://localhost:3002",
                "http://{brand}.localhost:3002",
            )
        }
        .check(false)
        .unwrap()
    }

    #[test]
    fn builds_addresses() {
        let portals = production();
        assert_eq!(portals.admin(), "https://admin.example.com");
        assert_eq!(portals.reseller(), "https://reseller.example.com");
        assert_eq!(portals.brand("acme"), "https://acme.example.com");
        assert_eq!(portals.webmail(), "https://webmail.example.com");
        assert_eq!(
            portals.brand_webmail("acme"),
            "https://acme-mail.example.com"
        );
        let portals_here = development();
        assert_eq!(portals_here.brand("acme"), "http://acme.localhost:3002");
        assert_eq!(portals_here.webmail(), "http://webmail.localhost:8090");
        assert_eq!(
            portals_here.brand_webmail("acme"),
            "http://acme-mail.localhost:8090"
        );
        assert_eq!(
            portals.hosts().collect::<Vec<_>>(),
            [
                "admin.example.com",
                "reseller.example.com",
                "my.example.com",
                "webmail.example.com",
                "example.com"
            ]
        );
        assert_eq!(
            portals.certificate_names().collect::<Vec<_>>(),
            [
                ("admin", "admin.example.com".to_owned()),
                ("reseller", "reseller.example.com".to_owned()),
                ("customer", "my.example.com".to_owned()),
                ("webmail", "webmail.example.com".to_owned()),
                ("brands", "any-brand.example.com".to_owned()),
            ]
        );
    }

    #[test]
    fn refuses_wrong_settings() {
        let good = [
            "https://admin.example.com",
            "https://reseller.example.com",
            "https://my.example.com",
            "https://{brand}.example.com",
        ];
        let check = |index: usize, value: &str, production| {
            let mut all = good;
            all[index] = value;
            settings(all[0], all[1], all[2], all[3]).check(production)
        };
        assert!(check(0, good[0], true).is_ok());
        for (index, value) in [
            (0, "admin.example.com"),
            (0, "https://admin.example.com/portal"),
            (0, "https://admin.example.com?x"),
            (1, "https://user@reseller.example.com"),
            (1, "ftp://reseller.example.com"),
            // The same as another one.
            (1, "https://admin.example.com"),
            (1, "https://my.example.com:443"),
            (3, "https://example.com"),
            (3, "https://brand.example.com"),
            (3, "https://{brand}example.com"),
            (3, "https://{brand}-x.example.com"),
            (3, "https://x.{brand}.example.com"),
            (3, "https://{brand}.{brand}.example.com"),
            (3, "https://{brand}.example.com/{brand}"),
            (3, "https://{brand}.example.com/x"),
            (3, "https://{brand}.example.com."),
            (3, "https://{brand}.192.0.2.1"),
            (3, "https://{brand}."),
            (3, "{brand}.example.com"),
        ] {
            for production in [true, false] {
                assert!(check(index, value, production).is_err(), "{value}");
            }
        }
        for (index, value) in [
            (0, "http://admin.example.com"),
            (3, "http://{brand}.example.com"),
            // Another port is the same place for a cookie.
            (1, "https://admin.example.com:8443"),
            (2, "https://example.com"),
            (2, "https://webmail.example.com:444"),
        ] {
            assert!(check(index, value, false).is_ok(), "{value}");
            assert!(check(index, value, true).is_err(), "{value}");
        }
    }

    #[test]
    fn refuses_a_webmail_that_the_certificate_does_not_cover() {
        let check = |own: &str, brands: &str, production| {
            let good = settings(
                "https://admin.example.com",
                "https://reseller.example.com",
                "https://my.example.com",
                "https://{brand}.example.com",
            );
            PortalSettings {
                webmail_url: own.into(),
                brand_webmail_url: brands.into(),
                ..good
            }
            .check(production)
        };
        let (own, brands) = (
            "https://webmail.example.com",
            "https://{brand}-mail.example.com",
        );
        assert!(check(own, brands, true).is_ok());
        for wrong in [
            "https://{brand}.example.com",
            "https://{brand}.mail.example.com",
            "https://{brand}-mail.other.example",
            "https://{brand}-webmail.example.com",
            "https://mail-{brand}.example.com",
            "https://{brand}-mail.example.com/x",
        ] {
            assert!(check(own, wrong, false).is_err(), "{wrong}");
        }
        for wrong in [
            "webmail.example.com",
            "https://webmail.example.com/x",
            "https://my.example.com",
        ] {
            assert!(check(wrong, brands, false).is_err(), "{wrong}");
        }
        assert!(check("http://webmail.example.com", brands, true).is_err());
        assert!(check(own, "http://{brand}-mail.example.com", true).is_err());
    }

    #[test]
    fn recognises_only_exact_origins() {
        let portals = production();
        for (origin, place) in [
            ("https://admin.example.com", Place::Admin),
            ("https://reseller.example.com", Place::Reseller),
            ("https://my.example.com", Place::Customer),
            ("https://acme.example.com", Place::Brand("acme")),
        ] {
            assert_eq!(portals.by_origin(origin), Some(place));
        }
        for origin in [
            "",
            "null",
            "https://example.com",
            "https://.example.com",
            "https://acme.example.com/",
            "https://acme.example.com:443",
            "https://acme.example.com:8443",
            "https://acme.example.com.",
            "https://acme.example.com.evil.test",
            "https://acme.example.com@evil.test",
            "https://evil.test#https://acme.example.com",
            "https://evilexample.com",
            "https://a.acme.example.com",
            "https://x.admin.example.com",
            "http://acme.example.com",
            "http://admin.example.com",
            "https://ACME.example.com",
            "https://acme.example.com, https://evil.test",
            " https://acme.example.com",
        ] {
            assert_eq!(portals.by_origin(origin), None, "{origin}");
        }
        let portals = development();
        assert_eq!(
            portals.by_origin("http://acme.localhost:3002"),
            Some(Place::Brand("acme"))
        );
        assert_eq!(
            portals.by_origin("http://localhost:3001"),
            Some(Place::Reseller)
        );
        for origin in [
            "http://acme.localhost:3000",
            "http://localhost",
            "http://acme.localhost",
        ] {
            assert_eq!(portals.by_origin(origin), None, "{origin}");
        }
    }

    #[test]
    fn finds_the_portal_of_a_host() {
        let portals = production();
        for (host, place) in [
            ("admin.example.com", Some(Place::Admin)),
            ("my.example.com:443", Some(Place::Customer)),
            ("acme.example.com", Some(Place::Brand("acme"))),
            ("acme.example.com:8443", None),
            ("acme.example.com:x", None),
            ("a.acme.example.com", None),
            ("example.com", None),
            ("evil.test", None),
            ("", None),
        ] {
            assert_eq!(portals.by_host(host), place, "{host}");
        }
        let portals = development();
        assert_eq!(portals.by_host("localhost:3002"), Some(Place::Customer));
        assert_eq!(
            portals.by_host("acme.localhost:3002"),
            Some(Place::Brand("acme"))
        );
    }

    #[test]
    fn finds_labels_that_no_brand_may_have() {
        let portals = production();
        assert_eq!(portals.label_of("mx1.example.com"), Some("mx1"));
        assert_eq!(portals.label_of("a.mail.example.com"), Some("mail"));
        for other in ["example.com", "mx.host.test", "myexample.com"] {
            assert_eq!(portals.label_of(other), None, "{other}");
        }
    }
}
