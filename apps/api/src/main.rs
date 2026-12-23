use std::{io::Write, sync::Arc};

use anyhow::{Context, bail};
use resellermail_api::{AppState, Limits, router};
use resellermail_api_common::health::HealthCheck;
use resellermail_auth::Auth;
use resellermail_config::{MailSettings, Settings};
use resellermail_mail_engine::{MailEngine, StalwartEngine};
use resellermail_rbac::Db;
use secrecy::ExposeSecret;

struct MailEngineCheck(Arc<dyn MailEngine>);

#[async_trait::async_trait]
impl HealthCheck for MailEngineCheck {
    fn name(&self) -> &'static str {
        "mail_engine"
    }
    async fn check(&self) -> Result<(), String> {
        self.0.health().await.map_err(|e| e.to_string())
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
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
            "unknown command `{other}`; expected `serve`, `migrate`, `create-admin` or \
             `reset-admin-mfa`"
        ),
    }
}

fn auth(settings: &Settings) -> anyhow::Result<Auth> {
    let pool = resellermail_runtime::database_pool(settings)?;
    let settings = settings
        .auth
        .as_ref()
        .context("the auth settings are missing")?;
    Ok(Auth::new(Db::new(pool), settings)?)
}

async fn serve(settings: Settings) -> anyhow::Result<()> {
    let mail = settings
        .mail
        .as_ref()
        .context("the API needs mail.base_url and mail.api_key")?;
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
    let auth = Auth::new(Db::new(pool.clone()), auth_settings)?;
    let state = AppState::new(auth, Limits::new(redis.clone())?, trusted_proxies);

    let mut checks = resellermail_runtime::base_checks(pool, redis);
    checks.push(Box::new(MailEngineCheck(mail_engine(mail)?)));
    resellermail_runtime::serve(&settings, router(state, checks)).await
}

fn mail_engine(settings: &MailSettings) -> anyhow::Result<Arc<dyn MailEngine>> {
    let ca = settings
        .ca_certificate_path
        .as_ref()
        .map(|path| std::fs::read(path).with_context(|| format!("cannot read {}", path.display())))
        .transpose()?;
    Ok(Arc::new(StalwartEngine::new(
        &settings.base_url,
        settings.api_key.clone(),
        ca.as_deref(),
    )?))
}
