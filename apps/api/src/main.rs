use std::{io::Write, sync::Arc, time::Duration};

use anyhow::{Context, bail};
use resellermail_api::{AppState, Limits, contract, router};
use resellermail_api_common::health::HealthCheck;
use resellermail_auth::Auth;
use resellermail_config::Settings;
use resellermail_dns::Cloudflare;
use resellermail_domains::{Domains, ReservedNames};
use resellermail_mail_engine::{MailQueue, StalwartQueue};
use resellermail_nodes::Nodes;
use resellermail_payments::WebhookSecrets;
use resellermail_rbac::Db;
use secrecy::ExposeSecret;

/// Well below the time limit of a request, so that a failure is still recorded.
const QUEUE_TIMEOUT: Duration = Duration::from_secs(15);

struct MailEngineCheck(Arc<dyn MailQueue>);

#[async_trait::async_trait]
impl HealthCheck for MailEngineCheck {
    fn name(&self) -> &'static str {
        "mail_engine"
    }
    async fn check(&self) -> Result<(), String> {
        let length = self.0.queue_length().await;
        length.map(drop).map_err(|e| e.to_string())
    }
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
            tracing::info!("two-step verification removed; all sessions of this user ended");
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
    let mail = settings
        .mail
        .as_ref()
        .context("the API needs mail.base_url and mail.api_key")?;
    let ca = resellermail_runtime::mail_ca(mail)?;
    let queue: Arc<dyn MailQueue> = Arc::new(StalwartQueue::new(
        &mail.base_url,
        mail.api_key.clone(),
        ca.as_deref(),
    )?);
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
    let nodes = Nodes::new(
        Db::new(pool.clone()),
        Arc::clone(&queue),
        &mail.node_name,
        QUEUE_TIMEOUT,
    );
    let node_host = mail.hostname()?;
    let own_hosts = || {
        let reserved = settings.dns.reserved_names.split(',');
        reserved.chain([node_host.as_str()])
    };
    let domains = Domains::new(
        Db::new(pool.clone()),
        Cloudflare::new(&settings.dns.cloudflare_url)?,
        ReservedNames::new(own_hosts().chain(portals.hosts()))?,
    );
    let limits = Limits::new(redis.clone())?;
    let mut state = AppState::new(auth, domains, nodes, limits, trusted_proxies, own_hosts())
        .with_mail_host(mail.node_hostname.as_deref());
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

    let mut checks = resellermail_runtime::base_checks(pool, redis);
    checks.push(Box::new(MailEngineCheck(queue)));
    resellermail_runtime::serve(&settings, router(state, checks)).await
}
