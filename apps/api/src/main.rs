use std::{collections::BTreeMap, io::Write, sync::Arc, time::Duration};

use anyhow::{Context, bail};
use resellermail_api::{AppState, Limits, contract, router};
use resellermail_auth::Auth;
use resellermail_config::{Environment, Settings};
use resellermail_countries::Countries;
use resellermail_crypto::Sealer;
use resellermail_dns::Cloudflare;
use resellermail_domains::{Domains, ReservedNames};
use resellermail_mail_engine::{Owners, StalwartOwners, StalwartQueue};
use resellermail_mail_imports::{Imports, Setup};
use resellermail_mailboxes::{OwnPage, PhoneServer};
use resellermail_monitoring::{Monitoring, Prometheus};
use resellermail_nodes::{Nodes, Queues};
use resellermail_payments::WebhookSecrets;
use resellermail_rbac::Db;
use secrecy::ExposeSecret;

/// For emails that were queued with the key of an older version, and for keys that somebody
/// replaced.
const RENEW_ENCRYPTION_EVERY: Duration = Duration::from_secs(60);
/// The secrets that this process needs. It faces the internet.
const SECRETS: [&str; 6] = [
    "auth",
    "emails.encryption_keys",
    "imports.encryption_keys",
    "mail_nodes.api_key",
    "mailboxes.encryption_keys",
    "razorpay.webhook_secret",
];

/// Well below the time limit of a request, so that a failure is still recorded.
const QUEUE_TIMEOUT: Duration = Duration::from_secs(15);

/// A mail server that is down does not make the API unready: it only needs one to
/// show its queue. The monitoring worker watches them.
fn queues(settings: &Settings) -> anyhow::Result<Queues> {
    let mut queues = Queues::new();
    for (name, mail) in settings.mail_nodes()? {
        let ca = resellermail_runtime::mail_ca(mail)?;
        let queue = StalwartQueue::new(&mail.base_url, mail.api_key.clone(), ca.as_deref())?;
        queues.insert(name.clone(), Arc::new(queue));
    }
    Ok(queues)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Needs no settings, so that it also runs where there is no platform.
    if std::env::args().nth(1).as_deref() == Some("openapi") {
        let text = serde_json::to_string_pretty(&contract())?;
        return Ok(writeln!(std::io::stdout(), "{text}")?);
    }
    let settings = Settings::load()?;
    resellermail_runtime::init_logging(settings.environment);

    let argument = std::env::args().nth(2);
    match std::env::args().nth(1).as_deref() {
        None | Some("serve") => serve(settings).await,
        Some("migrate") => {
            let url = settings
                .database
                .migration_url
                .as_ref()
                .context("database.migration_url is required to migrate")?;
            resellermail_database::migrate(url).await?;
            tracing::info!("migrations applied");
            Ok(())
        }
        // Whoever can run these commands has the database credentials anyway.
        Some("create-admin") => {
            let email = argument.context("usage: create-admin <email>")?;
            let link = resellermail_users::create_admin(&auth(&settings)?, &email).await?;
            writeln!(
                std::io::stdout(),
                "Open this link within three days to set the password. It works once:\n{}",
                link.expose_secret()
            )?;
            Ok(())
        }
        Some("reset-admin-mfa") => {
            let email = argument.context("usage: reset-admin-mfa <email>")?;
            resellermail_users::reset_admin_mfa(&auth(&settings)?, &email).await?;
            tracing::info!("two-step sign-in removed; all sessions of this user ended");
            Ok(())
        }
        Some("mfa-setup-code") => {
            let email = argument.context("usage: mfa-setup-code <email>")?;
            let code = resellermail_users::mfa_setup_code(&auth(&settings)?, &email).await?;
            writeln!(
                std::io::stdout(),
                "This code sets up two-step sign-in. It works once, for 15 minutes:\n{}",
                code.expose_secret()
            )?;
            Ok(())
        }
        Some("export-customer") => {
            let id = argument.context("usage: export-customer <ID of the customer>")?;
            let id = id.parse().context("this is not an ID")?;
            let db = Db::new(resellermail_runtime::database_pool(&settings)?);
            let mut out = std::io::BufWriter::new(std::io::stdout());
            resellermail_tenants::export_customer(&db, id, &mut out).await?;
            Ok(())
        }
        Some("renew-encryption") => {
            let auth = Arc::new(auth(&settings)?);
            let imports = Imports::new(Arc::clone(&auth), import_setup(&settings)?);
            renew_encryption(&auth, &imports).await
        }
        Some("check-encryption") => {
            let auth = Arc::new(auth(&settings)?);
            let imports = Imports::new(Arc::clone(&auth), import_setup(&settings)?);
            check_encryption(&auth, &imports).await
        }
        Some(other) => bail!(
            "unknown command `{other}`; expected `serve`, `migrate`, `openapi`, \
             `create-admin`, `reset-admin-mfa`, `mfa-setup-code`, \
             `export-customer`, `renew-encryption` or `check-encryption`"
        ),
    }
}

/// For `scripts/after-restore.sh`: says which keys the database needs and the settings do not
/// have, by their names only. Ends with an error if people could not sign in.
async fn check_encryption(auth: &Auth, imports: &Imports) -> anyhow::Result<()> {
    let mut out = std::io::stdout();
    let missing = auth.missing_keys().await?;
    for (setting, what, keys) in [
        (
            "AUTH_ENCRYPTION_KEYS",
            "secrets of two-step sign-in",
            &missing.two_step,
        ),
        ("EMAILS_ENCRYPTION_KEYS", "waiting emails", &missing.emails),
        (
            "EMAILS_ENCRYPTION_KEYS",
            "secrets for messages to the selling portal",
            &missing.webhook,
        ),
    ] {
        for (key, count) in keys {
            // Whatever is in the database: this goes to a terminal.
            let id = key.id.as_deref().map(str::escape_debug);
            match (id, key.wrong) {
                (Some(id), false) => {
                    writeln!(
                        out,
                        "{setting} has no key named {id}. {what}: {count} need it."
                    )?;
                }
                (Some(id), true) => writeln!(
                    out,
                    "{setting} has a key named {id}, but not the right one. {what}: {count} need it."
                )?,
                (None, _) => writeln!(out, "{what}: {count} are damaged.")?,
            }
        }
    }
    for (id, count) in imports.missing_keys().await? {
        let id = id.as_deref().map(str::escape_debug);
        match id {
            Some(id) => writeln!(
                out,
                "IMPORTS_ENCRYPTION_KEYS has no right key named {id}. Passwords of old mailboxes: \
                 {count} need it. Without it, customers have to enter them again."
            )?,
            None => writeln!(out, "Passwords of old mailboxes: {count} are damaged.")?,
        }
    }
    if !missing.two_step.is_empty() {
        bail!("nobody whose secret cannot be opened could sign in with a code");
    }
    Ok(())
}

/// After a new key was put in front. When it ends without an error, nothing in the database
/// needs an older one.
async fn renew_encryption(auth: &Auth, imports: &Imports) -> anyhow::Result<()> {
    let mut out = std::io::stdout();
    let first = auth.renew_encryption().await?;
    let first_imports = imports.renew_encryption().await?;
    // A process with the former settings may have written meanwhile.
    let second = auth.renew_encryption().await?;
    let second_imports = imports.renew_encryption().await?;
    let (mut renewed, mut unreadable) = (0, 0);
    for (what, again, lost) in [
        (
            "Two-step sign-in",
            first.two_step.renewed + second.two_step.renewed,
            second.two_step.unreadable,
        ),
        (
            "Waiting emails",
            first.emails.renewed + second.emails.renewed,
            second.emails.unreadable,
        ),
        (
            "Secrets for messages to the selling portal",
            first.webhook.renewed + second.webhook.renewed,
            second.webhook.unreadable,
        ),
        (
            "Passwords of old mailboxes",
            first_imports.renewed + second_imports.renewed,
            second_imports.unreadable,
        ),
    ] {
        unreadable += lost;
        renewed += again;
        writeln!(
            out,
            "{what}: {again} still had an older key and were encrypted again, {lost} cannot be opened by any key"
        )?;
    }
    if unreadable > 0 {
        bail!(
            "keep all keys: one that is still needed is missing in AUTH_ENCRYPTION_KEYS, \
             EMAILS_ENCRYPTION_KEYS or IMPORTS_ENCRYPTION_KEYS"
        );
    }
    if renewed == 0 {
        writeln!(
            out,
            "Nothing was left to do. That is right: the API itself does this in the first minute \
             after it has started with a new key."
        )?;
    }
    writeln!(
        out,
        "Nothing uses an older key. Keep only the first of each."
    )?;
    Ok(())
}

fn auth(settings: &Settings) -> anyhow::Result<Auth> {
    let pool = resellermail_runtime::database_pool(settings)?;
    auth_with(settings, Db::new(pool))
}

fn auth_with(settings: &Settings, db: Db) -> anyhow::Result<Auth> {
    let portals = settings.portals()?;
    Ok(Auth::new(
        db,
        settings.auth()?,
        settings.emails()?,
        portals,
    )?)
}

/// What the API needs for imports of old mail: it seals the passwords, and the worker opens
/// them.
fn import_setup(settings: &Settings) -> anyhow::Result<Option<Setup>> {
    let Some(imports) = &settings.imports else {
        return Ok(None);
    };
    let microsoft = imports.microsoft_client_id.clone();
    Ok(Some(Setup {
        sealer: Sealer::new(&imports.encryption_keys).context("imports.encryption_keys")?,
        microsoft: microsoft.map(|id| (id, imports.microsoft_login_url.clone())),
    }))
}

/// Needs no key: owners of mailboxes sign in with their own password.
fn owners(settings: &Settings) -> anyhow::Result<BTreeMap<String, Arc<dyn Owners>>> {
    let mut owners = BTreeMap::new();
    for (name, mail) in settings.mail_nodes()? {
        let ca = resellermail_runtime::mail_ca(mail)?;
        let owner: Arc<dyn Owners> = Arc::new(StalwartOwners::new(&mail.base_url, ca.as_deref())?);
        owners.insert(name.clone(), owner);
    }
    Ok(owners)
}

/// Runs beside the API, because no other process has the keys of two-step sign-in.
async fn keep_renewing(auth: Arc<Auth>, imports: Imports, own_page: OwnPage) {
    let unreadable = std::sync::atomic::AtomicU64::new(0);
    resellermail_runtime::repeat::<_, _, (), _>(
        "encryption_keys",
        RENEW_ENCRYPTION_EVERY,
        async || -> anyhow::Result<bool> {
            let done = auth.renew_encryption().await?;
            let old_mail = imports.renew_encryption().await?;
            own_page.show_key().await?;
            let emails = done.emails.renewed + done.webhook.renewed;
            let renewed = done.two_step.renewed + emails + old_mail.renewed;
            if renewed > 0 {
                tracing::info!(
                    two_step = done.two_step.renewed,
                    emails,
                    imports = old_mail.renewed,
                    "encrypted with the newest key"
                );
            }
            // Once, not every minute.
            let emails = done.emails.unreadable + done.webhook.unreadable;
            let now = done.two_step.unreadable + emails + old_mail.unreadable;
            if unreadable.swap(now, std::sync::atomic::Ordering::Relaxed) != now && now > 0 {
                tracing::error!(
                    two_step = done.two_step.unreadable,
                    emails,
                    imports = old_mail.unreadable,
                    "no key opens these; one is missing in the settings"
                );
            }
            Ok(false)
        },
    )
    .await;
}

async fn serve(settings: Settings) -> anyhow::Result<()> {
    settings.refuse_secrets_except(&SECRETS)?;
    let trusted_proxies = settings
        .http
        .trusted_proxies
        .split(',')
        .map(str::trim)
        .filter(|network| !network.is_empty())
        .map(|network| {
            network
                .parse()
                .with_context(|| format!("http.trusted_proxies: `{network}` is not a network"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let pool = resellermail_runtime::database_pool(&settings)?;
    let redis = resellermail_runtime::redis_client(&settings)?;
    let portals = settings.portals()?;
    let countries = Countries::load(&settings.countries.directory);
    let auth = auth_with(&settings, Db::new(pool.clone()))?.with_countries(countries);
    let mut nodes = Nodes::new(Db::new(pool.clone()), queues(&settings)?, QUEUE_TIMEOUT);
    if settings.environment == Environment::Production {
        nodes = nodes.with_public_addresses_only();
    }
    let node_hosts = settings
        .mail_nodes()?
        .values()
        .map(resellermail_config::MailSettings::hostname)
        .collect::<Result<Vec<_>, _>>()?;
    let own_hosts = || {
        let reserved = settings.dns.reserved_names.split(',');
        reserved
            .chain(node_hosts.iter().map(String::as_str))
            .chain(settings.mail_names.zone.as_deref())
    };
    let domains = Domains::new(
        Db::new(pool.clone()),
        Cloudflare::new(&settings.dns.cloudflare_url)?,
        ReservedNames::new(own_hosts().chain(portals.hosts()))?,
    );
    let limits = Limits::new(redis.clone())?;
    let mut state = AppState::new(auth, domains, nodes, limits, trusted_proxies, own_hosts());
    if let Some(most) = settings.support.grants_per_day {
        state = state.with_support_grants_per_day(most);
    }
    state = state.with_mail_log_days(settings.mail_log.days);
    state = state.with_selling(&settings.selling);
    if let Some(url) = &settings.monitoring.prometheus_url {
        let prometheus = Prometheus::new(url).context("monitoring.prometheus_url")?;
        state = state.with_monitoring(Monitoring::new(Db::new(pool.clone()), Some(prometheus)));
    }
    match settings.razorpay.webhook_secret.clone() {
        Some(current) => {
            let previous = settings.razorpay.previous_webhook_secret.clone();
            state = state.with_online_payment(WebhookSecrets { current, previous });
        }
        None => tracing::info!("no razorpay.webhook_secret: online payment is off"),
    }

    let sealer = settings.mailboxes.as_ref();
    let sealer = sealer.map(|mailboxes| Sealer::new(&mailboxes.encryption_keys));
    let sealer = sealer.transpose().context("mailboxes.encryption_keys")?;
    if sealer.is_none() {
        tracing::info!("no mailboxes.encryption_keys: owners cannot set up two-step sign-in");
    }
    state = state.with_owners(owners(&settings)?, sealer);
    if settings.phones.offered() {
        let address = portals.phones();
        let host = address.split_once("://").map_or("", |(_, host)| host);
        state = state.with_phones(PhoneServer::at(host));
    }

    match import_setup(&settings)? {
        Some(setup) => state = state.with_mail_imports(setup),
        None => tracing::info!("no imports.encryption_keys: old mail cannot be imported"),
    }

    tokio::spawn(keep_renewing(
        Arc::clone(&state.auth),
        state.imports.clone(),
        state.own_page.clone(),
    ));
    let checks = Arc::new(resellermail_runtime::base_checks(pool, Some(redis)));
    let router = router(state, Arc::clone(&checks));
    resellermail_runtime::serve(&settings, router, checks).await
}
