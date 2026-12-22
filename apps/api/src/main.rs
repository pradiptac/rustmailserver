use std::sync::Arc;

use anyhow::{Context, bail};
use resellermail_api_common::health::HealthCheck;
use resellermail_config::{MailSettings, Settings};
use resellermail_mail_engine::{MailEngine, StalwartEngine};

mod app;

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
        Some(other) => bail!("unknown command `{other}`; expected `serve` or `migrate`"),
    }
}

async fn serve(settings: Settings) -> anyhow::Result<()> {
    let mail = settings
        .mail
        .as_ref()
        .context("the API needs mail.base_url and mail.api_key")?;
    let mut checks = resellermail_runtime::base_checks(&settings)?;
    checks.push(Box::new(MailEngineCheck(mail_engine(mail)?)));
    resellermail_runtime::serve(&settings, app::router(checks)).await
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
