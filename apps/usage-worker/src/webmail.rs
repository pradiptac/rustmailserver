//! Tells Bulwark which brands it has, and the reverse proxy which hosts exist.
//!
//! Bulwark shows a visitor of a host it does not know the list of all others. So
//! the proxy learns of a new host after Bulwark, and forgets one before it.

use std::{collections::BTreeSet, future::Future, io, path::Path, time::Duration};

use resellermail_config::WebmailSettings;
use serde_json::{Map, Value, json};
use url::{Host, Url};

/// How often the database is asked.
const EVERY: Duration = Duration::from_secs(20);
/// Longer than Bulwark (5 s) and Traefik (2 s) need to notice a new file.
const NOTICED: Duration = Duration::from_secs(8);
/// Logos are served from here, by Bulwark on the host of the brand.
const LOGOS: &str = "branding";
/// What only administrators of Bulwark use. It is off as well: there is no
/// password for it. The logos and the rules for users stay reachable.
const CLOSED: &str = "PathRegexp(`(?i)^/+(admin|setup|connector|api/(setup|metrics|connector|admin))(/|$)`) \
     && !PathPrefix(`/api/admin/branding/`) && !Path(`/api/admin/policy`)";
const MAIL: &str = "(Path(`/jmap`) || PathPrefix(`/jmap/`) || Path(`/.well-known/jmap`))";

#[derive(Debug, thiserror::Error)]
pub enum WebmailError {
    #[error("{0} is not an address of a webmail")]
    Origin(String),
    #[error("cannot write the configuration of the webmail: {0}")]
    Write(#[from] io::Error),
}

/// Colours as `#rrggbb`, and the text on top of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tone {
    pub color: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tones {
    pub light: Tone,
    pub dark: Tone,
}

/// One address of the webmail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    origin: String,
    host: String,
    pub name: Option<String>,
    pub tones: Option<Tones>,
    /// Name of a file in the directory for logos.
    pub logo: Option<String>,
}

impl Site {
    /// The host goes into a rule of the proxy, so it must be nothing but a name.
    pub fn new(origin: &str) -> Result<Self, WebmailError> {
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
            name: None,
            tones: None,
            logo: None,
        })
    }

    /// The webmail that belongs to no reseller.
    pub fn platform(origin: &str) -> Result<Self, WebmailError> {
        Self::new(origin)
    }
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
            if let Some(name) = &site.name {
                for key in ["appName", "appShortName", "loginCompanyName"] {
                    entry.insert(key.into(), json!(name));
                }
            }
            if let Some(tones) = &site.tones {
                let palette =
                    |tone: &Tone| json!({"primary": tone.color, "primary-foreground": tone.text});
                let both = json!({"light": palette(&tones.light), "dark": palette(&tones.dark)});
                entry.insert("palette".into(), both);
                entry.insert("pwaThemeColor".into(), json!(tones.light.color));
            }
            if let Some(logo) = &site.logo {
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
            Value::Object(entry)
        })
        .collect();
    let servers: Vec<Value> = sites
        .iter()
        .map(|site| {
            json!({"id": server_id(site), "label": site.host, "url": site.origin,
                   "internalUrl": mail_url})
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
fn traefik(hosts: &BTreeSet<&str>, https: bool, settings: &WebmailSettings) -> Value {
    if hosts.is_empty() {
        return json!({});
    }
    let known: Vec<String> = hosts.iter().copied().map(in_rule).collect();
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
    // Without it, browsers do not open a sign-in window of their own.
    mail["WWW-Authenticate"] = json!("");
    json!({"http": {
        "routers": {
            "mail": router(format!("{known} && {MAIL}"), "mail", "mail"),
            "webmail": router(
                format!("{known} && !{MAIL} && !({CLOSED})"), "webmail", "webmail"),
        },
        "middlewares": {
            "mail": {"headers": {"customResponseHeaders": mail}},
            "webmail": {"headers": {"customResponseHeaders": common}},
        },
        "services": {
            "mail": service(&settings.mail_url),
            "webmail": service(&settings.server_url),
        },
    }})
}

/// Readers see the old file or the new one, never a part.
fn replace(path: &Path, text: &str) -> io::Result<()> {
    let new = path.with_extension("new");
    std::fs::write(&new, text)?;
    std::fs::rename(new, path)
}

/// Brings both programs to `sites`. Can be interrupted at any point and repeated.
async fn write(
    settings: &WebmailSettings,
    sites: &[Site],
    noticed: Duration,
) -> Result<bool, WebmailError> {
    let config = settings.config_dir.join("config.json");
    let proxy = settings.proxy_dir.join("webmail.yml");
    let read = |path: &Path| std::fs::read_to_string(path).unwrap_or_default();
    let https = sites.iter().any(|site| site.origin.starts_with("https:"));
    let rules = |hosts: &BTreeSet<&str>| traefik(hosts, https, settings).to_string();

    let wanted: BTreeSet<&str> = sites.iter().map(|site| site.host.as_str()).collect();
    let (new_config, new_proxy) = (
        bulwark(sites, &settings.mail_url).to_string(),
        rules(&wanted),
    );
    let old_proxy = read(&proxy);
    if read(&config) == new_config {
        if old_proxy == new_proxy {
            return Ok(false);
        }
    } else {
        let open: BTreeSet<&str> = wanted
            .iter()
            .copied()
            .filter(|host| old_proxy.contains(&in_rule(host)))
            .collect();
        let without_gone = rules(&open);
        if !old_proxy.is_empty() && old_proxy != without_gone {
            replace(&proxy, &without_gone)?;
            tokio::time::sleep(noticed).await;
        }
        replace(&config, &new_config)?;
        if open != wanted {
            tokio::time::sleep(noticed).await;
        }
    }
    replace(&proxy, &new_proxy)?;
    Ok(true)
}

/// Keeps both files as `sites` says. Never ends.
pub async fn keep_written<F, R>(settings: &WebmailSettings, sites: F) -> anyhow::Result<()>
where
    F: Fn() -> R,
    R: Future<Output = anyhow::Result<Vec<Site>>>,
{
    loop {
        let step = async {
            let sites = sites().await?;
            if write(settings, &sites, NOTICED).await? {
                tracing::info!(hosts = sites.len(), "configuration of the webmail written");
            }
            anyhow::Ok(())
        };
        if let Err(error) = step.await {
            tracing::error!(%error, "cannot update the webmail");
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
            origin: "https://webmail.example.com".into(),
            server_url: "http://webmail:3000".into(),
            mail_url: "http://stalwart:8080".into(),
            config_dir: made("webmail"),
            proxy_dir: made("proxy"),
        }
    }

    fn acme() -> Site {
        let tone = |color: &str, text: &str| Tone {
            color: color.into(),
            text: text.into(),
        };
        Site {
            name: Some("Acme \"Mail\"".into()),
            tones: Some(Tones {
                light: tone("#b91c1c", "#ffffff"),
                dark: tone("#f87171", "#000000"),
            }),
            logo: Some("0a1b.png".into()),
            ..Site::new("https://acme-mail.example.com").unwrap()
        }
    }

    #[test]
    fn a_host_is_nothing_but_a_name() {
        for good in [
            "http://webmail.localhost:8090",
            "https://a-mail.example.com",
        ] {
            assert_eq!(Site::new(good).unwrap().origin, good);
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
            assert!(Site::new(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn every_host_has_its_own_server_and_brand() {
        let main = Site::new("https://webmail.example.com").unwrap();
        let config = bulwark(&[main, acme()], "http://stalwart:8080");
        let acme = &config["domainBranding"][1];
        assert_eq!(acme["host"], "acme-mail.example.com");
        assert_eq!(acme["appName"], "Acme \"Mail\"");
        assert_eq!(acme["loginLogoDarkUrl"], "/api/admin/branding/0a1b.png");
        assert_eq!(acme["palette"]["dark"]["primary-foreground"], "#000000");
        for (index, origin) in [
            "https://webmail.example.com",
            "https://acme-mail.example.com",
        ]
        .into_iter()
        .enumerate()
        {
            let server = &config["jmapServers"][index];
            assert_eq!(server["url"], origin);
            assert_eq!(server["internalUrl"], "http://stalwart:8080");
            assert_eq!(
                server["id"],
                config["domainBranding"][index]["loginServerId"]
            );
        }
        // Bulwark's own name and logo stay where there is no brand.
        assert_eq!(config["domainBranding"][0].as_object().unwrap().len(), 2);
    }

    #[test]
    fn the_proxy_names_hosts_and_paths() {
        let settings = settings(&std::env::temp_dir().join("p7-rules"));
        let hosts = BTreeSet::from(["a.example.com", "b.example.com"]);
        let rules = traefik(&hosts, true, &settings);
        let rule = |name: &str| rules["http"]["routers"][name]["rule"].as_str().unwrap();
        let both = "(Host(`a.example.com`) || Host(`b.example.com`)) && ";
        assert!(rule("mail").starts_with(both) && rule("webmail").starts_with(both));
        assert_eq!(
            rules["http"]["routers"]["mail"]["entryPoints"][0],
            "websecure"
        );
        assert_eq!(traefik(&BTreeSet::new(), true, &settings), json!({}));
    }

    /// A new host is open last, one that is gone is closed first.
    #[tokio::test]
    async fn the_proxy_never_knows_more_hosts_than_the_webmail() {
        let dir = std::env::temp_dir().join(format!("p7-write-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let settings = settings(&dir);
        let main = Site::new("https://webmail.example.com").unwrap();
        let read = |path: &str| std::fs::read_to_string(dir.join(path)).unwrap_or_default();
        let has = |path: &str| read(path).contains("acme-mail.example.com");
        let state = || (has("webmail/config.json"), has("proxy/webmail.yml"));
        let main_only = [main.clone()];
        let both = [main, acme()];
        let long = Duration::from_secs(60);
        let soon = Duration::from_millis(300);

        assert!(write(&settings, &main_only, Duration::ZERO).await.unwrap());
        assert!(!write(&settings, &main_only, long).await.unwrap());
        // Interrupted while it waits, and repeated.
        let _ = tokio::time::timeout(soon, write(&settings, &both, long)).await;
        assert_eq!(state(), (true, false));
        assert!(read("proxy/webmail.yml").contains("webmail.example.com"));
        write(&settings, &both, Duration::ZERO).await.unwrap();
        assert_eq!(state(), (true, true));
        let _ = tokio::time::timeout(soon, write(&settings, &main_only, long)).await;
        assert_eq!(state(), (true, false));
        write(&settings, &main_only, Duration::ZERO).await.unwrap();
        assert_eq!(state(), (false, false));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
