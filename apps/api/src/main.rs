use std::{io::Write, sync::Arc, time::Duration};

use anyhow::{Context, bail};
use resellermail_api::{AppState, Limits, contract, router};
use resellermail_auth::Auth;
use resellermail_config::{Environment, Settings};
use resellermail_dns::Cloudflare;
use resellermail_domains::{Domains, ReservedNames};
use resellermail_mail_engine::StalwartQueue;
use resellermail_monitoring::{Monitoring, Prometheus};
use resellermail_nodes::{Nodes, Queues};
use resellermail_payments::WebhookSecrets;
use resellermail_rbac::Db;
use secrecy::ExposeSecret;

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
        Some(other) => bail!(
            "unknown command `{other}`; expected `serve`, `migrate`, `openapi`, \
             `create-admin` or `reset-admin-mfa`"
        ),
    }
}

fn auth(settings: &Settings) -> anyhow::Result<Auth> {
    let pool = resellermail_runtime::database_pool(settings)?;
    let auth = settings
        .auth
        .as_ref()
        .context("the auth settings are missing")?;
    Ok(Auth::new(Db::new(pool), auth, settings.portals()?)?)
}

async fn serve(settings: Settings) -> anyhow::Result<()> {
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
    let auth_settings = settings
        .auth
        .as_ref()
        .context("the API needs auth settings")?;
    let portals = settings.portals()?;
    let auth = Auth::new(Db::new(pool.clone()), auth_settings, portals.clone())?;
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
    if let Some(url) = &settings.monitoring.prometheus_url {
        let prometheus = Prometheus::new(url).context("monitoring.prometheus_url")?;
        state = state.with_monitoring(Monitoring::new(Db::new(pool.clone()), Some(prometheus)));
    }
    if !settings.move_nodes.is_empty() {
        bail!("move_nodes is only for the move worker; this process faces the internet");
    }
    if settings.mail_names.cloudflare_token.is_some() {
        bail!(
            "mail_names.cloudflare_token is only for the provisioning worker; this process faces \
             the internet"
        );
    }
    if settings.razorpay.key_secret.is_some() {
        bail!(
            "razorpay.key_secret is only for the billing worker; this process faces the internet"
        );
    }
    match settings.razorpay.webhook_secret.clone() {
        Some(current) => {
            let previous = settings.razorpay.previous_webhook_secret.clone();
            state = state.with_online_payment(WebhookSecrets { current, previous });
        }
        None => tracing::info!("no razorpay.webhook_secret: online payment is off"),
    }

    let checks = Arc::new(resellermail_runtime::base_checks(pool, redis));
    let router = router(state, Arc::clone(&checks));
    resellermail_runtime::serve(&settings, router, checks).await
}
