//! Tells Bulwark which brands it has, and the reverse proxy which hosts exist.
//!
//! Bulwark shows a visitor of a host it does not know the list of all others. So
//! the proxy learns of a new host after Bulwark, and forgets one before it.

use std::{collections::BTreeSet, io, path::Path, time::Duration};

use resellermail_brands::{Colors, LiveBrand, LiveLogo, Tone};
use resellermail_config::{Portals, WebmailSettings};
use resellermail_metrics::Job;
use serde_json::{Map, Value, json};
use url::{Host, Url};

/// How often the database is asked.
const EVERY: Duration = Duration::from_secs(20);
/// Longer than Bulwark (5 s) and Traefik (2 s) need to notice a new file.
const NOTICED: Duration = Duration::from_secs(8);
/// Logos are served from here, by Bulwark on the host of the brand.
const LOGOS: &str = "branding";
/// What only administrators of Bulwark use. It is off as well: there is no
/// password for it. The logos, the rules for users and our add-on stay reachable.
const CLOSED: &str = "PathRegexp(`(?i)^/+(admin|setup|connector|api/(setup|metrics|connector|admin))(/|$)`) \
     && !PathPrefix(`/api/admin/branding/`) && !Path(`/api/admin/policy`) \
     && !((Method(`GET`) || Method(`HEAD`)) \
     && PathRegexp(`^/api/admin/plugins/resellermail-warning/(bundle|bundle/signature|config)$`))";
/// `policy.json` of Bulwark. Our add-on shows the notice about false names and cannot be turned
/// off. Nobody can bring add-ons of his own.
const POLICY: &str = r#"{"features":{"pluginsEnabled":true,"pluginsUploadEnabled":false},"forceEnabledPlugins":["resellermail-warning"]}"#;
/// The webmail has one address for this link, and each brand a portal of its own.
const SECURITY: &str = "Path(`/mailbox-security`)";
const MAIL: &str = "(Path(`/jmap`) || PathPrefix(`/jmap/`) || Path(`/.well-known/jmap`))";
/// Calendars and contacts for phones and programs. Both short addresses are where they begin to
/// look. The gateway decides what of it is open, see `domains.lua`.
const DAV: &str = "(Path(`/dav`) || PathPrefix(`/dav/`) || Path(`/.well-known/caldav`) \
     || Path(`/.well-known/carddav`))";

/// The one address of ActiveSync, which phones write in different ways.
const ACTIVE_SYNC: &str = "PathRegexp(`(?i)^/microsoft-server-activesync$`)";
/// Of the gateway, see `haproxy.cfg`.
const PHONES_PORT: u16 = 8082;

#[derive(Debug, thiserror::Error)]
pub enum WebmailError {
    #[error("{0} is not an address of a webmail")]
    Origin(String),
    #[error("cannot write the configuration of the webmail: {0}")]
    Write(#[from] io::Error),
}

/// One address of the webmail.
#[derive(Clone, Debug)]
pub struct Site {
    origin: String,
    host: String,
    /// Addresses from before, which lead here.
    former: Vec<String>,
    /// The page of the portal for a forgotten password.
    forgot: String,
    /// The page of the portal where owners set up two-step sign-in.
    security: String,
    /// Without one, Bulwark shows its own name and colours.
    look: Option<Look>,
}

#[derive(Clone, Debug)]
struct Look {
    name: String,
    colors: Colors,
    logo: Option<LiveLogo>,
}

impl Look {
    fn of(brand: LiveBrand) -> Self {
        Self {
            name: brand.name,
            colors: brand.colors,
            logo: brand.logo,
        }
    }
}

/// For a brand without a logo: nothing, so that only the name is there.
const NO_LOGO: &str = "none.svg";
const NOTHING: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>"#;

/// An envelope in the colour of the brand, for the tab of the browser: name and content.
fn tab_icon(tone: &Tone) -> (String, String) {
    let (color, text) = (&tone.color, &tone.text);
    let name = format!(
        "mail-{}-{}.svg",
        color.trim_start_matches('#'),
        text.trim_start_matches('#')
    );
    let icon = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="24" height="24" rx="5" fill="{color}"/><path d="M5.5 7.5h13v9h-13zl6.5 5 6.5-5" fill="none" stroke="{text}" stroke-width="1.6" stroke-linejoin="round"/></svg>"#
    );
    (name, icon)
}

/// Nobody can guess it, and other bytes get another name.
fn file_name(logo: &LiveLogo) -> Option<String> {
    let end = match logo.kind.as_str() {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        _ => return None,
    };
    Some(format!("{}.{end}", logo.hash))
}

impl Site {
    /// The host goes into a rule of the proxy, so it must be nothing but a name.
    pub fn new(origin: &str, portal: &str) -> Result<Self, WebmailError> {
        let wrong = || WebmailError::Origin(origin.to_owned());
        let url = Url::parse(origin).map_err(|_| wrong())?;
        let Some(Host::Domain(host)) = url.host() else {
            return Err(wrong());
        };
        let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "-.".contains(c);
        let clean = url.origin().ascii_serialization();
        if !["http", "https"].contains(&url.scheme())
            || clean != origin.trim_end_matches('/')
            || !host.chars().all(plain)
        {
            return Err(wrong());
        }
        Ok(Self {
            host: host.to_owned(),
            origin: clean,
            former: Vec::new(),
            forgot: format!("{portal}/mailbox/forgot"),
            security: format!("{portal}/mailbox/security"),
            look: None,
        })
    }
}

/// Where phones find ActiveSync, if the operator offers it.
#[derive(Clone, Debug)]
pub struct PhoneSite {
    site: Site,
    /// The gateway.
    url: String,
}

impl PhoneSite {
    pub fn new(origin: &str, mail_url: &str) -> Result<Self, WebmailError> {
        let wrong = || WebmailError::Origin(mail_url.to_owned());
        let mut url = Url::parse(mail_url).map_err(|_| wrong())?;
        url.set_port(Some(PHONES_PORT)).map_err(|()| wrong())?;
        Ok(Self {
            site: Site::new(origin, "")?,
            url: url.origin().ascii_serialization(),
        })
    }
}

/// The webmail of the platform, and one for each brand with an address.
pub fn sites(brands: Vec<LiveBrand>, portals: &Portals) -> Result<Vec<Site>, WebmailError> {
    let mut platform = Site::new(&portals.webmail(), &portals.customer())?;
    let mut sites = Vec::new();
    for brand in brands {
        if brand.reseller_id.is_none() {
            platform.look = Some(Look::of(brand));
        } else if let Some(name) = &brand.subdomain {
            let mut site = Site::new(&portals.brand_webmail(name), &portals.brand(name))?;
            for old in &brand.old_subdomains {
                let old = Site::new(&portals.brand_webmail(old), "")?;
                site.former.push(old.host);
            }
            site.look = Some(Look::of(brand));
            sites.push(site);
        }
    }
    sites.insert(0, platform);
    Ok(sites)
}

/// `config.json` of Bulwark. Each host is bound to a server entry of its own, or
/// it would offer those of the others.
fn bulwark(sites: &[Site], mail_url: &str) -> Value {
    let branding: Vec<Value> = sites
        .iter()
        .map(|site| {
            let mut entry = Map::new();
            entry.insert("host".into(), json!(site.host));
            entry.insert("loginServerId".into(), json!(server_id(site)));
            entry.insert("loginForgotPasswordUrl".into(), json!(site.forgot));
            // "Help" below the sign-in, also while it asks for a code: the way on without the phone.
            entry.insert("helpUrl".into(), json!(site.security));
            if let Some(look) = &site.look {
                for key in ["appName", "appShortName", "loginCompanyName"] {
                    entry.insert(key.into(), json!(look.name));
                }
                let palette =
                    |tone: &Tone| json!({"primary": tone.color, "primary-foreground": tone.text});
                let (light, dark) = (palette(&look.colors.light), palette(&look.colors.dark));
                entry.insert("palette".into(), json!({"light": light, "dark": dark}));
                entry.insert("pwaThemeColor".into(), json!(look.colors.light.color));
            }
            let logo = site.look.as_ref().and_then(|look| look.logo.as_ref());
            if let Some(logo) = logo.and_then(file_name) {
                let url = format!("/api/admin/{LOGOS}/{logo}");
                for key in [
                    "loginLogoLightUrl",
                    "loginLogoDarkUrl",
                    "appLogoLightUrl",
                    "appLogoDarkUrl",
                    "faviconUrl",
                ] {
                    entry.insert(key.into(), json!(url));
                }
            }
            // Or it shows its own, a red castle.
            if let Some(look) = site.look.as_ref().filter(|look| look.logo.is_none()) {
                for key in ["loginLogoLightUrl", "loginLogoDarkUrl"] {
                    entry.insert(key.into(), json!(format!("/api/admin/{LOGOS}/{NO_LOGO}")));
                }
                let icon = format!("/api/admin/{LOGOS}/{}", tab_icon(&look.colors.light).0);
                entry.insert("faviconUrl".into(), json!(icon));
            }
            Value::Object(entry)
        })
        .collect();
    let servers: Vec<Value> = sites
        .iter()
        .map(|site| {
            json!({"id": server_id(site), "label": site.host, "url": site.origin,
                   "internalUrl": mail_url, "oauth": {"issuerUrl": mail_url}})
        })
        .collect();
    json!({"domainBranding": branding, "jmapServers": servers})
}

/// Up to 64 letters, digits and dashes.
fn server_id(site: &Site) -> String {
    let id = site.host.replace('.', "_");
    // Long names differ at the front: the rest is the same for all.
    id.chars().take(64).collect()
}

fn in_rule(host: &str) -> String {
    format!("Host(`{host}`)")
}

/// Rules for Traefik. Whatever they do not name is not found.
fn traefik(sites: &[&Site], settings: &WebmailSettings, phones: Option<&PhoneSite>) -> Value {
    if sites.is_empty() {
        return json!({});
    }
    let https = sites.iter().any(|site| site.origin.starts_with("https:"));
    let known: Vec<String> = sites.iter().map(|site| in_rule(&site.host)).collect();
    let known = format!("({})", known.join(" || "));
    let router = |rule: String, service: &str, middleware: &str| {
        let mut router = json!({"rule": rule, "service": service, "middlewares": [middleware],
            "entryPoints": ["web"]});
        if https {
            router["entryPoints"] = json!(["websecure"]);
            router["tls"] = json!({});
        }
        router
    };
    let service = |url: &str| json!({"loadBalancer": {"servers": [{"url": url}]}});
    let mut common = json!({"X-Content-Type-Options": "nosniff"});
    if https {
        common["Strict-Transport-Security"] = json!("max-age=31536000");
    }
    let mut mail = common.clone();
    // A downloaded attachment is never a page of the webmail.
    mail["Content-Security-Policy"] = json!("default-src 'none'; frame-ancestors 'none'; sandbox");
    mail["Referrer-Policy"] = json!("no-referrer");
    // Programs for calendars need the question for a password, which the next line takes away.
    let dav = mail.clone();
    // Without it, browsers do not open a sign-in window of their own.
    mail["WWW-Authenticate"] = json!("");
    let mut rules = json!({"http": {
        "routers": {
            "mail": router(format!("{known} && {MAIL}"), "mail", "mail"),
            "dav": router(format!("{known} && {DAV}"), "mail", "dav"),
            "webmail": router(
                format!("{known} && !{MAIL} && !{DAV} && !{SECURITY} && !({CLOSED})"), "webmail", "webmail"),
        },
        "middlewares": {
            "mail": {"headers": {"customResponseHeaders": mail}},
            "dav": {"headers": {"customResponseHeaders": dav}},
            "webmail": {"headers": {"customResponseHeaders": common}},
        },
        "services": {
            "mail": service(&settings.mail_url),
            "webmail": service(&settings.server_url),
        },
    }});
    for site in sites {
        let name = format!("security-{}", server_id(site));
        let rule = format!("{} && {SECURITY}", in_rule(&site.host));
        rules["http"]["routers"][&name] = router(rule, "webmail", &name);
        rules["http"]["middlewares"][&name] = json!({"redirectRegex": {
            "regex": "^.*$", "replacement": site.security}});
    }
    for site in sites.iter().filter(|site| !site.former.is_empty()) {
        let name = format!("former-{}", server_id(site));
        let hosts: Vec<String> = site.former.iter().map(|host| in_rule(host)).collect();
        rules["http"]["routers"][&name] = router(hosts.join(" || "), "webmail", &name);
        // Not for ever: the brand can take an old name again.
        rules["http"]["middlewares"][&name] = json!({"redirectRegex": {
            "regex": "^https?://[^/]+(.*)$", "replacement": format!("{}${{1}}", site.origin)}});
    }
    if let Some(phones) = phones {
        let rule = format!("{} && {ACTIVE_SYNC}", in_rule(&phones.site.host));
        rules["http"]["routers"]["phones"] = router(rule, "phones", "dav");
        rules["http"]["services"]["phones"] = service(&phones.url);
    }
    rules
}

/// New logos before anything mentions them.
fn write_logos(dir: &Path, sites: &[Site]) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    for logo in logos(sites) {
        if let Some(name) = file_name(logo) {
            let path = dir.join(name);
            if !path.exists() {
                let new = path.with_extension("new");
                std::fs::write(&new, &logo.bytes)?;
                std::fs::rename(new, path)?;
            }
        }
    }
    for (name, icon) in drawn(sites) {
        if !dir.join(&name).exists() {
            replace(&dir.join(name), &icon)?;
        }
    }
    Ok(())
}

/// What stands in the place of a logo that a brand does not have.
fn drawn(sites: &[Site]) -> Vec<(String, String)> {
    let looks = sites.iter().filter_map(|site| site.look.as_ref());
    let without = looks.filter(|look| look.logo.is_none());
    let mut drawn: Vec<_> = without.map(|look| tab_icon(&look.colors.light)).collect();
    if !drawn.is_empty() {
        drawn.push((NO_LOGO.to_owned(), NOTHING.to_owned()));
    }
    drawn
}

/// Those that no brand uses any more.
fn remove_logos(dir: &Path, sites: &[Site]) -> io::Result<()> {
    let mut used: BTreeSet<String> = logos(sites).filter_map(file_name).collect();
    used.extend(drawn(sites).into_iter().map(|(name, _)| name));
    for file in std::fs::read_dir(dir)? {
        let file = file?;
        if !file
            .file_name()
            .to_str()
            .is_some_and(|name| used.contains(name))
        {
            std::fs::remove_file(file.path())?;
        }
    }
    Ok(())
}

fn logos(sites: &[Site]) -> impl Iterator<Item = &LiveLogo> {
    let looks = sites.iter().filter_map(|site| site.look.as_ref());
    looks.filter_map(|look| look.logo.as_ref())
}

/// Readers see the old file or the new one, never a part.
pub fn replace(path: &Path, text: &str) -> io::Result<()> {
    let new = path.with_extension("new");
    std::fs::write(&new, text)?;
    std::fs::rename(new, path)
}

/// Brings both programs to `sites`. Can be interrupted at any point and repeated.
async fn write(
    settings: &WebmailSettings,
    phones: Option<&PhoneSite>,
    sites: &[Site],
    noticed: Duration,
) -> Result<bool, WebmailError> {
    let config = settings.config_dir.join("config.json");
    let proxy = settings.proxy_dir.join("webmail.yml");
    let read = |path: &Path| std::fs::read_to_string(path).unwrap_or_default();
    let rules = |sites: &[&Site]| traefik(sites, settings, phones).to_string();

    let new_config = bulwark(sites, &settings.mail_url).to_string();
    let new_proxy = rules(&sites.iter().collect::<Vec<_>>());
    let old_proxy = read(&proxy);
    let logos = settings.config_dir.join(LOGOS);
    write_logos(&logos, sites)?;
    let policy = settings.config_dir.join("policy.json");
    if read(&policy) != POLICY {
        replace(&policy, POLICY)?;
    }
    if read(&config) == new_config {
        if old_proxy == new_proxy {
            return Ok(false);
        }
    } else {
        let old: Value = serde_json::from_str(&old_proxy).unwrap_or_default();
        let old = old["http"]["routers"]["webmail"]["rule"].as_str();
        let old = old.unwrap_or_default();
        let open: Vec<&Site> = sites
            .iter()
            .filter(|site| old.contains(&in_rule(&site.host)))
            .collect();
        let without_gone = rules(&open);
        if !old_proxy.is_empty() && old_proxy != without_gone {
            replace(&proxy, &without_gone)?;
            tokio::time::sleep(noticed).await;
        }
        replace(&config, &new_config)?;
        if open.len() != sites.len() {
            tokio::time::sleep(noticed).await;
        }
    }
    replace(&proxy, &new_proxy)?;
    remove_logos(&logos, sites)?;
    Ok(true)
}

/// Keeps both files as `sites` says. Never ends.
pub async fn keep_written(
    settings: &WebmailSettings,
    phones: Option<PhoneSite>,
    sites: impl AsyncFn() -> anyhow::Result<Vec<Site>>,
) -> anyhow::Result<()> {
    let job = Job::new("webmail_settings", EVERY);
    loop {
        let step = async {
            let sites = sites().await?;
            if write(settings, phones.as_ref(), &sites, NOTICED).await? {
                tracing::info!(hosts = sites.len(), "configuration of the webmail written");
            }
            anyhow::Ok(())
        };
        match step.await {
            Ok(()) => job.succeeded(),
            Err(error) => {
                job.failed();
                tracing::error!(%error, "cannot update the webmail");
            }
        }
        tokio::time::sleep(EVERY).await;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn settings(dir: &Path) -> WebmailSettings {
        let made = |name: &str| {
            let path = dir.join(name);
            std::fs::create_dir_all(&path).unwrap();
            path
        };
        WebmailSettings {
            server_url: "http://webmail:3000".into(),
            mail_url: "http://stalwart:8080".into(),
            config_dir: made("webmail"),
            proxy_dir: made("proxy"),
            domains_dir: made("domains"),
        }
    }

    fn platform() -> Vec<Site> {
        vec![Site::new("https://webmail.example.com", "https://my.example.com").unwrap()]
    }

    fn brand(subdomain: Option<&str>) -> LiveBrand {
        let tone = |color: &str, text: &str| Tone {
            color: color.into(),
            text: text.into(),
        };
        LiveBrand {
            reseller_id: Some(uuid::Uuid::nil()),
            name: "Acme & Söhne".into(),
            colors: Colors {
                color: "#b91c1c".into(),
                text_color: "#ffffff".into(),
                light: tone("#b91c1c", "#ffffff"),
                dark: tone("#f87171", "#0a0a0a"),
            },
            logo: Some(LiveLogo {
                kind: "image/png".into(),
                hash: "0a1b".into(),
                bytes: b"image".to_vec(),
            }),
            subdomain: subdomain.map(str::to_owned),
            old_subdomains: Vec::new(),
        }
    }

    fn portals() -> Portals {
        let portals = resellermail_config::PortalSettings {
            admin_url: "https://admin.example.com".into(),
            reseller_url: "https://reseller.example.com".into(),
            customer_url: "https://my.example.com".into(),
            brand_url: "https://{brand}.example.com".into(),
            webmail_url: "https://webmail.example.com".into(),
            brand_webmail_url: "https://{brand}-mail.example.com".into(),
        };
        portals.check(true).unwrap()
    }

    /// The platform without a look, and Acme.
    fn both() -> Vec<Site> {
        sites(vec![brand(Some("acme"))], &portals()).unwrap()
    }

    #[test]
    fn brands_become_sites() {
        // One without an address uses that of the platform.
        assert_eq!(sites(vec![brand(None)], &portals()).unwrap().len(), 1);
        let own = LiveBrand {
            reseller_id: None,
            ..brand(None)
        };
        let moved = LiveBrand {
            old_subdomains: vec!["old".into()],
            ..brand(Some("acme"))
        };
        let sites = sites(vec![own, moved], &portals()).unwrap();
        assert_eq!(sites[0].origin, "https://webmail.example.com");
        assert_eq!(sites[0].look.as_ref().unwrap().name, "Acme & Söhne");
        assert_eq!(sites[1].former, ["old-mail.example.com"]);

        let settings = settings(&std::env::temp_dir().join("p7-former"));
        let rules = traefik(&sites.iter().collect::<Vec<_>>(), &settings, None);
        let name = "former-acme-mail_example_com";
        let (router, to) = (
            &rules["http"]["routers"][name],
            &rules["http"]["middlewares"][name],
        );
        assert_eq!(router["rule"], "Host(`old-mail.example.com`)");
        let target = &to["redirectRegex"]["replacement"];
        assert_eq!(target, "https://acme-mail.example.com${1}");
    }

    #[test]
    fn owners_get_from_the_webmail_to_the_page_of_their_own_brand() {
        let settings = settings(&std::env::temp_dir().join("p14-security"));
        let sites = both();
        let rules = traefik(&sites.iter().collect::<Vec<_>>(), &settings, None);
        for (host, page) in [
            (
                "webmail.example.com",
                "https://my.example.com/mailbox/security",
            ),
            (
                "acme-mail.example.com",
                "https://acme.example.com/mailbox/security",
            ),
        ] {
            let name = format!("security-{}", host.replace('.', "_"));
            let router = &rules["http"]["routers"][&name];
            let rule = format!("Host(`{host}`) && Path(`/mailbox-security`)");
            assert_eq!(router["rule"], rule);
            assert_eq!(router["middlewares"], json!([name]));
            let to = &rules["http"]["middlewares"][&name]["redirectRegex"];
            assert_eq!(to["regex"], "^.*$");
            assert_eq!(to["replacement"], page);
        }
        // The longer rule would win otherwise.
        let webmail = rules["http"]["routers"]["webmail"]["rule"].as_str();
        assert!(webmail.unwrap().contains("!Path(`/mailbox-security`)"));
    }

    #[test]
    fn a_host_is_nothing_but_a_name() {
        for good in [
            "http://webmail.localhost:8090",
            "https://a-mail.example.com",
        ] {
            assert_eq!(Site::new(good, "").unwrap().origin, good);
        }
        for bad in [
            "",
            "webmail.example.com",
            "ftp://webmail.example.com",
            "https://192.0.2.1",
            "https://[::1]",
            "https://a.example.com/path",
            "https://user@a.example.com",
            "https://a`) || Host(`b.example.com",
            "https://*.example.com",
            "https://{brand}-mail.example.com",
        ] {
            assert!(Site::new(bad, "").is_err(), "{bad}");
        }
    }

    #[test]
    fn every_host_has_its_own_server_and_brand() {
        let config = bulwark(&both(), "http://stalwart:8080");
        let acme = &config["domainBranding"][1];
        assert_eq!(acme["host"], "acme-mail.example.com");
        assert_eq!(acme["appName"], "Acme & Söhne");
        assert_eq!(acme["loginLogoDarkUrl"], "/api/admin/branding/0a1b.png");
        assert_eq!(acme["palette"]["dark"]["primary-foreground"], "#0a0a0a");
        for (index, origin) in [
            "https://webmail.example.com",
            "https://acme-mail.example.com",
        ]
        .into_iter()
        .enumerate()
        {
            let server = &config["jmapServers"][index];
            // Where Bulwark renews tokens.
            assert_eq!(
                server["oauth"],
                json!({"issuerUrl": "http://stalwart:8080"})
            );
            assert_eq!(server["url"], origin);
            assert_eq!(server["internalUrl"], "http://stalwart:8080");
            assert_eq!(
                server["id"],
                config["domainBranding"][index]["loginServerId"]
            );
        }
        // Each leads to the portal under the same name, never to that of another brand.
        for (index, page) in [
            "https://my.example.com/mailbox/forgot",
            "https://acme.example.com/mailbox/forgot",
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(
                config["domainBranding"][index]["loginForgotPasswordUrl"],
                page
            );
        }
        // "Help" is there while the webmail asks for a code, and leads to where one gets on.
        assert_eq!(acme["helpUrl"], "https://acme.example.com/mailbox/security");
        // Bulwark's own name and logo stay where there is no brand.
        assert_eq!(config["domainBranding"][0].as_object().unwrap().len(), 4);
    }

    #[test]
    fn a_brand_without_a_logo_shows_only_its_name() {
        let plain = LiveBrand {
            logo: None,
            ..brand(Some("acme"))
        };
        let sites = sites(vec![plain], &portals()).unwrap();
        let config = bulwark(&sites, "http://stalwart:8080");
        let acme = &config["domainBranding"][1];
        for key in ["loginLogoLightUrl", "loginLogoDarkUrl"] {
            assert_eq!(acme[key], "/api/admin/branding/none.svg");
        }
        let icon = "/api/admin/branding/mail-b91c1c-ffffff.svg";
        assert_eq!(acme["faviconUrl"], icon);

        let dir = std::env::temp_dir().join(format!("p14-plain-{}", std::process::id()));
        write_logos(&dir, &sites).unwrap();
        remove_logos(&dir, &sites).unwrap();
        let drawn = std::fs::read_to_string(dir.join("mail-b91c1c-ffffff.svg")).unwrap();
        assert!(drawn.contains("fill=\"#b91c1c\"") && dir.join("none.svg").exists());
        // With a logo, or without the brand, they go.
        remove_logos(&dir, &both()).unwrap();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_proxy_names_hosts_and_paths() {
        let settings = settings(&std::env::temp_dir().join("p7-rules"));
        let sites = ["https://a.example.com", "https://b.example.com"];
        let sites = sites.map(|origin| Site::new(origin, "").unwrap());
        let rules = traefik(&sites.iter().collect::<Vec<_>>(), &settings, None);
        let rule = |name: &str| rules["http"]["routers"][name]["rule"].as_str().unwrap();
        let both = "(Host(`a.example.com`) || Host(`b.example.com`)) && ";
        assert!(rule("mail").starts_with(both) && rule("webmail").starts_with(both));
        assert_eq!(
            rules["http"]["routers"]["mail"]["entryPoints"][0],
            "websecure"
        );
        assert_eq!(traefik(&[], &settings, None), json!({}));

        // Calendars and contacts go to the gateway too, and ask for a password.
        assert!(
            rule("dav").starts_with(both) && rule("dav").contains("Path(`/.well-known/caldav`)")
        );
        assert!(rule("webmail").contains("!(Path(`/dav`) || PathPrefix(`/dav/`)"));
        assert_eq!(rules["http"]["routers"]["dav"]["service"], "mail");
        let headers = |name: &str| {
            rules["http"]["middlewares"][name]["headers"]["customResponseHeaders"].clone()
        };
        assert_eq!(headers("mail")["WWW-Authenticate"], "");
        assert!(headers("dav").get("WWW-Authenticate").is_none());
        assert_eq!(
            headers("dav")["Content-Security-Policy"],
            headers("mail")["Content-Security-Policy"]
        );
    }

    #[test]
    fn phones_have_a_host_with_one_address() {
        let settings = settings(&std::env::temp_dir().join("p14-phones"));
        let sites = both();
        let sites: Vec<_> = sites.iter().collect();
        let phones = PhoneSite::new("https://phones.example.com", "http://gateway:8080").unwrap();
        let rules = traefik(&sites, &settings, Some(&phones));
        let router = &rules["http"]["routers"]["phones"];
        assert_eq!(
            router["rule"],
            "Host(`phones.example.com`) && PathRegexp(`(?i)^/microsoft-server-activesync$`)"
        );
        assert_eq!(router["entryPoints"][0], "websecure");
        let to = &rules["http"]["services"]["phones"]["loadBalancer"]["servers"][0]["url"];
        assert_eq!(to, "http://gateway:8082");
        let off = traefik(&sites, &settings, None).to_string();
        assert!(
            !off.contains("phones") && !off.contains("activesync"),
            "{off}"
        );
    }

    /// A new host is open last, one that is gone is closed first.
    #[tokio::test]
    async fn the_proxy_never_knows_more_hosts_than_the_webmail() {
        let dir = std::env::temp_dir().join(format!("p7-write-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let settings = settings(&dir);
        let read = |path: &str| std::fs::read_to_string(dir.join(path)).unwrap_or_default();
        let has = |path: &str| read(path).contains("acme-mail.example.com");
        let state = || (has("webmail/config.json"), has("proxy/webmail.yml"));
        let (main_only, both) = (platform(), both());
        let logo = || dir.join("webmail/branding/0a1b.png").exists();
        let long = Duration::from_secs(60);
        let soon = Duration::from_millis(300);

        assert!(
            write(&settings, None, &main_only, Duration::ZERO)
                .await
                .unwrap()
        );
        assert!(!write(&settings, None, &main_only, long).await.unwrap());
        // Interrupted while it waits, and repeated.
        let _ = tokio::time::timeout(soon, write(&settings, None, &both, long)).await;
        assert_eq!(state(), (true, false));
        assert!(read("proxy/webmail.yml").contains("webmail.example.com"));
        write(&settings, None, &both, Duration::ZERO).await.unwrap();
        assert_eq!(state(), (true, true));
        assert!(logo());
        assert_eq!(read("webmail/policy.json"), POLICY);
        serde_json::from_str::<Value>(POLICY).unwrap();
        let _ = tokio::time::timeout(soon, write(&settings, None, &main_only, long)).await;
        assert_eq!(state(), (true, false));
        write(&settings, None, &main_only, Duration::ZERO)
            .await
            .unwrap();
        assert_eq!(state(), (false, false));
        assert!(!logo());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
