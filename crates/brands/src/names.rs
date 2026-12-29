//! Which names a brand and its address may have. Both are shown to people who
//! are about to type a password, so neither may pass for somebody else.

use std::sync::Arc;

use resellermail_config::Portals;
use resellermail_notifications::PRODUCT;

/// Addresses no reseller gets. Compared by [`key`], so `l0gin` is one of them, and
/// also refused if a name consists of nothing else, such as `secure-login`.
const RESERVED: &[&str] = &[
    // Portals and what sounds like them.
    "admin",
    "administrator",
    "app",
    "apps",
    "account",
    "accounts",
    "client",
    "clients",
    "console",
    "control",
    "cpanel",
    "customer",
    "customers",
    "dashboard",
    "home",
    "id",
    "login",
    "logout",
    "manage",
    "master",
    "my",
    "panel",
    "partner",
    "partners",
    "platform",
    "portal",
    "portals",
    "profile",
    "reseller",
    "resellers",
    "root",
    "signin",
    "signup",
    "sso",
    "auth",
    "oauth",
    "user",
    "users",
    "whm",
    "whmcs",
    "www",
    "web",
    // Trust and money.
    "abuse",
    "alert",
    "alerts",
    "bank",
    "billing",
    "checkout",
    "contact",
    "help",
    "helpdesk",
    "info",
    "invoice",
    "invoices",
    "legal",
    "notice",
    "notifications",
    "official",
    "password",
    "pay",
    "payment",
    "payments",
    "privacy",
    "recovery",
    "reset",
    "safe",
    "sales",
    "secure",
    "security",
    "service",
    "services",
    "support",
    "system",
    "team",
    "terms",
    "trust",
    "update",
    "updates",
    "verify",
    "verification",
    "wallet",
    // Mail.
    "autoconfig",
    "autodiscover",
    "bounce",
    "bounces",
    "calendar",
    "contacts",
    "dav",
    "phone",
    "phones",
    "activesync",
    "exchange",
    "caldav",
    "carddav",
    "dkim",
    "dmarc",
    "email",
    "emails",
    "imap",
    "imaps",
    "jmap",
    "mail",
    "mails",
    "mailer",
    "mailserver",
    "mailbox",
    "mda",
    "mta",
    "mta-sts",
    "mua",
    "mx",
    "newsletter",
    "noreply",
    "no-reply",
    "pop",
    "pop3",
    "postmaster",
    "hostmaster",
    "webmaster",
    "relay",
    "sieve",
    "smtp",
    "smtps",
    "spam",
    "spf",
    "submission",
    "webmail",
    // Machines.
    "api",
    "assets",
    "backup",
    "beta",
    "blog",
    "cache",
    "cdn",
    "ci",
    "cloud",
    "data",
    "database",
    "db",
    "demo",
    "dev",
    "dns",
    "docs",
    "download",
    "downloads",
    "files",
    "ftp",
    "gateway",
    "git",
    "grafana",
    "graphql",
    "host",
    "hosting",
    "images",
    "img",
    "internal",
    "intranet",
    "localhost",
    "local",
    "logs",
    "media",
    "metrics",
    "monitor",
    "monitoring",
    "net",
    "network",
    "node",
    "ns",
    "ntp",
    "origin",
    "preview",
    "prod",
    "production",
    "proxy",
    "redis",
    "sandbox",
    "server",
    "sftp",
    "shop",
    "ssh",
    "ssl",
    "stage",
    "staging",
    "static",
    "stats",
    "status",
    "store",
    "test",
    "testing",
    "tls",
    "vpn",
    "webhook",
    "webhooks",
    "wildcard",
    "wpad",
    "ws",
];

/// The first letters, for all that end in digits: `mx1`, `ns2`, `web03`.
fn without_digits(label: &str) -> &str {
    label.trim_end_matches(|c: char| c.is_ascii_digit())
}

/// A Latin letter without its accent.
fn plain(c: char) -> char {
    const FOLDS: &[(char, &str)] = &[
        ('a', "àáâãäåāăą"),
        ('c', "çćĉċč"),
        ('d', "ďđð"),
        ('e', "èéêëēĕėęě"),
        ('g', "ĝğġģ"),
        ('h', "ĥħ"),
        ('i', "ìíîïĩīĭįı"),
        ('j', "ĵ"),
        ('k', "ķĸ"),
        ('l', "ĺļľŀł"),
        ('n', "ñńņňŉŋ"),
        ('o', "òóôõöøōŏő"),
        ('r', "ŕŗř"),
        ('s', "śŝşšſß"),
        ('t', "ţťŧ"),
        ('u', "ùúûüũūŭůűų"),
        ('w', "ŵ"),
        ('y', "ýÿŷ"),
        ('z', "źżž"),
        ('b', "þ"),
    ];
    FOLDS
        .iter()
        .find_map(|(to, from)| from.contains(c).then_some(*to))
        .unwrap_or(c)
}

/// The digits of the scripts of India as the usual ones. Each script has a
/// block of 128 characters with its digits at the same place.
fn digit(c: char) -> char {
    let place = u32::from(c) % 0x80;
    if INDIAN.contains(&c) && (0x66..=0x6f).contains(&place) {
        char::from_digit(place - 0x66, 10).unwrap_or(c)
    } else {
        c
    }
}

/// What is left of a name when everything that looks alike is the same.
pub fn key(name: &str) -> String {
    name.chars()
        .flat_map(char::to_lowercase)
        .map(digit)
        .map(plain)
        .filter(|c| c.is_alphanumeric())
        .map(|c| match c {
            '0' => 'o',
            '1' | 'i' => 'l',
            '3' => 'e',
            '4' => 'a',
            '5' => 's',
            '8' => 'b',
            other => other,
        })
        .collect::<String>()
        .replace('æ', "ae")
        .replace('œ', "oe")
        .replace("rn", "m")
        .replace("vv", "w")
}

/// Letters of the scripts of India, with their signs.
const INDIAN: std::ops::RangeInclusive<char> = '\u{900}'..='\u{dff}';
/// Latin letters with accents. Others look like Latin ones but are not.
const LATIN: std::ops::RangeInclusive<char> = '\u{c0}'..='\u{17f}';

fn is_letter(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || (LATIN.contains(&c) && c.is_alphabetic())
        || (INDIAN.contains(&c) && !matches!(c, '\u{964}' | '\u{965}'))
}

/// The name with single spaces, or why it cannot be used.
pub fn brand_name(text: &str) -> Result<String, &'static str> {
    if text.chars().any(|c| c.is_control()) {
        return Err("A name cannot contain line breaks or control characters.");
    }
    let name = text.split(' ').filter(|word| !word.is_empty());
    let name = name.collect::<Vec<_>>().join(" ");
    if !(2..=40).contains(&name.chars().count()) {
        return Err("Enter a name of 2 to 40 characters.");
    }
    if !name
        .chars()
        .all(|c| is_letter(c) || " &'+-,.!()".contains(c))
    {
        return Err("Use Latin or Indian letters, digits, spaces and & ' + - , . ! ( ) only.");
    }
    // `\u{966}` in a Latin word looks like an o, and some signs hardly show.
    let mixed = |word: &str| {
        word.contains(|c| INDIAN.contains(&c))
            && word.contains(|c: char| c.is_alphabetic() && !INDIAN.contains(&c))
    };
    if name.split(|c| !is_letter(c)).any(mixed) {
        return Err("Do not mix Latin and Indian letters or digits within a word.");
    }
    // Mail programs turn it into a link.
    let mut parts = name.split('.').skip(1);
    if parts.any(|after| after.starts_with(is_letter))
        || name.to_lowercase().split(' ').any(|word| word == "www")
    {
        return Err("A name cannot be a web address.");
    }
    if name.chars().filter(|c| c.is_alphanumeric()).count() < 2 {
        return Err("Enter a name with at least two letters.");
    }
    Ok(name)
}

/// Names that belong to the platform, from the settings and the list above.
#[derive(Clone, Debug)]
pub struct Reserved(Arc<[String]>);

impl Reserved {
    /// `hosts` are all names the platform uses anywhere. Whatever stands right
    /// below the domain of the brands is taken.
    pub fn new<'a>(portals: &Portals, hosts: impl IntoIterator<Item = &'a str>) -> Self {
        let mut names: Vec<String> = RESERVED.iter().map(|name| key(name)).collect();
        let mut add = |host: &str| {
            let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
            names.extend(portals.label_of(&host).map(key));
        };
        portals.hosts().for_each(&mut add);
        hosts.into_iter().for_each(add);
        Self(names.into())
    }

    fn has(&self, word: &str) -> bool {
        [word, without_digits(word)]
            .iter()
            .any(|word| self.0.contains(&key(word)))
    }

    /// A word for which only the platform should be taken.
    fn covers(&self, text: &str) -> bool {
        // Together as well: `log-in`.
        self.has(text)
            || self.has(&text.replace(['-', ' '], ""))
            || text
                .split(['-', ' '])
                .filter(|word| !word.is_empty())
                .all(|word| self.has(word))
    }

    /// Whether a reseller's brand would pass for the platform, which is called
    /// `platform` now.
    pub fn imitates(&self, name: &str, platform: Option<&str>) -> bool {
        let wanted = key(name);
        self.covers(&name.to_lowercase())
            || [Some(PRODUCT), platform].into_iter().flatten().any(|own| {
                let own = key(own);
                // Short names appear in others by chance.
                wanted == own || (own.chars().count() >= 5 && wanted.contains(&own))
            })
    }

    /// Checks the form of a subdomain and that it is nobody's in particular.
    pub fn subdomain(&self, name: &str, platform: Option<&str>) -> Result<(), &'static str> {
        let known = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
        let formed = (3..=40).contains(&name.len())
            && name.chars().all(known)
            && name.starts_with(|c: char| c.is_ascii_lowercase())
            && !name.ends_with('-')
            // Also `xn--`, behind which any letters can hide.
            && !name.contains("--");
        if !formed {
            return Err(
                "Use 3 to 40 small letters, digits and single hyphens. Start with a letter.",
            );
        }
        // `acme-mail` is the webmail of `acme`. `mall` only has the same key.
        let last = name.rsplit_once('-').map(|(_, last)| last);
        if last.is_some_and(|last| last != "mall" && key(last) == key("mail")) {
            return Err("An address cannot end in -mail, which is for webmail.");
        }
        if self.imitates(name, platform) {
            return Err("This address is reserved. Choose another one.");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use resellermail_config::PortalSettings;

    use super::*;

    fn reserved() -> Reserved {
        let portals = PortalSettings {
            admin_url: "https://staff.example.com".into(),
            reseller_url: "https://sellers.example.com".into(),
            customer_url: "https://mine.example.com".into(),
            brand_url: "https://{brand}.example.com".into(),
            webmail_url: "https://letters.example.com".into(),
            brand_webmail_url: "https://{brand}-mail.example.com".into(),
        }
        .check(true)
        .unwrap();
        Reserved::new(
            &portals,
            ["post7.example.com", "a.deep.example.com", "other.test"],
        )
    }

    #[test]
    fn accepts_ordinary_names() {
        for (text, name) in [
            ("Acme Mail", "Acme Mail"),
            ("  Acme   Mail ", "Acme Mail"),
            ("Müller & Söhne, Inc.", "Müller & Söhne, Inc."),
            ("St. John's Hosting (Pune)", "St. John's Hosting (Pune)"),
            (
                "\u{92d}\u{93e}\u{930}\u{924} \u{92e}\u{947}\u{932}",
                "\u{92d}\u{93e}\u{930}\u{924} \u{92e}\u{947}\u{932}",
            ),
            // Two scripts, but not within a word.
            (
                "\u{92d}\u{93e}\u{930}\u{924}-Mail 24",
                "\u{92d}\u{93e}\u{930}\u{924}-Mail 24",
            ),
            (
                "\u{92d}\u{93e}\u{930}\u{924}24",
                "\u{92d}\u{93e}\u{930}\u{924}24",
            ),
        ] {
            assert_eq!(brand_name(text).unwrap(), name);
        }
    }

    #[test]
    fn refuses_names_that_mislead_or_break_headers() {
        for text in [
            "",
            " ",
            "A",
            "..",
            "Acme\r\nBcc: victim@example.com",
            "Acme\nMail",
            "Acme\tMail",
            "Acme\0",
            "Acme\u{85}Mail",
            "info@acme.com",
            "Acme <no-reply@bank.test>",
            "Acme \"Mail\"",
            "Acme\\",
            "https://acme.test",
            "acme.com",
            "Visit acme.co.in now",
            "www acme",
            "acme/login",
            "<script>alert(1)</script>",
            "Acme; rm",
            "{{7*7}}",
            // Reversed, invisible, wide and other spaces.
            "Acme\u{202e}liaM",
            "Ac\u{200b}me",
            "Ac\u{ad}me",
            "Acme\u{2028}Mail",
            "Acme\u{a0}Mail",
            "\u{ff21}cme",
            // Cyrillic and Greek letters that look like Latin ones.
            "\u{410}cme",
            "Acm\u{435}",
            "\u{391}cme",
            "Acme \u{1f512}",
            "Acme\u{3002}com",
            // Indian digits, letters and signs that look like Latin ones or
            // nearly disappear, in the middle of a Latin word.
            "Acme P\u{966}st",
            "Acme P\u{ce6}st",
            "Acme P\u{d20}st",
            "Acme\u{941} Post",
            "This name is much too long to be shown at the top",
        ] {
            assert!(brand_name(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn what_looks_alike_has_the_same_key() {
        for (a, b) in [
            ("Acme Mail", "acme-mail"),
            ("Acme", "\u{c1}cme"),
            ("Acme", "Acrne"),
            ("Google", "G00gle"),
            ("Paypal", "PaypaI"),
            ("Vision", "V1s10n"),
            ("West", "VVest"),
            (
                "\u{92e}\u{947}\u{932} 24",
                "\u{92e}\u{947}\u{932} \u{968}\u{96a}",
            ),
            ("Route 10", "Route \u{ce7}\u{ce6}"),
        ] {
            assert_eq!(key(a), key(b), "{a} {b}");
        }
        assert_ne!(key("Acme"), key("Acne"));
    }

    #[test]
    fn a_brand_cannot_pass_for_the_platform() {
        let reserved = reserved();
        for name in [
            "ResellerMail",
            "Reseller Mail Support",
            "ReseIIerMai1",
            "Admin",
            "Support Team",
            "Platform Security",
            "Northwind",
            "Northwind Billing",
        ] {
            assert!(reserved.imitates(name, Some("Northwind")), "{name}");
        }
        for name in ["Acme Mail", "Acme Support", "North Wall", "My Acme"] {
            assert!(!reserved.imitates(name, Some("Northwind")), "{name}");
        }
        // A short name of the platform only as a whole.
        assert!(reserved.imitates("Ace", Some("Ace")));
        assert!(!reserved.imitates("Palace", Some("Ace")));
    }

    #[test]
    fn reserves_addresses() {
        let reserved = reserved();
        for name in [
            "admin",
            "reseller",
            "my",
            "www",
            "mail",
            "webmail",
            "api",
            "login",
            "secure",
            "support",
            "billing",
            "status",
            "autoconfig",
            "autodiscover",
            "imap",
            "smtp",
            "mx",
            "mx1",
            "ns",
            "ns2",
            "web03",
            "l0gin",
            "log-in",
            "sign-in",
            "secure-login",
            "my-account",
            "resellermail",
            "resellermail-support",
            "reseller-mail",
            "northwind",
            "northwind-pay",
            // From the settings.
            "staff",
            "sellers",
            "mine",
            "post7",
            "deep",
            "letters",
            // The webmail of a brand.
            "acme-mail",
            "acme-mai1",
            "my-acme-mail",
            // Forms.
            "",
            "ab",
            "a--b",
            "xn--acme-9ta",
            "-acme",
            "acme-",
            "1acme",
            "Acme",
            "acme.x",
            "ac_me",
            "acme ",
            "ac\u{430}me",
            "acme/x",
            "acme:80",
            "acme@x",
            "a-name-that-is-much-longer-than-forty-chars",
        ] {
            assert!(
                reserved.subdomain(name, Some("Northwind")).is_err(),
                "{name}"
            );
        }
        for name in [
            "acme",
            "acme-post",
            "city-mall",
            "acmemail",
            "my-acme",
            "a1b",
            "acme2",
        ] {
            assert_eq!(
                reserved.subdomain(name, Some("Northwind")),
                Ok(()),
                "{name}"
            );
        }
    }
}
