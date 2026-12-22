//! Process lifecycle shared by the API and the workers: logging, dependency
//! health checks, graceful shutdown.

use anyhow::Context;
use axum::Router;
use resellermail_api_common::health::{self, HealthCheck};
use resellermail_config::{Environment, Settings};
use resellermail_database::PgPool;
use secrecy::ExposeSecret;
use tokio::signal::unix::{SignalKind, signal};
use tracing_subscriber::EnvFilter;

pub fn init_logging(environment: Environment) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    match environment {
        Environment::Development => builder.init(),
        Environment::Production => builder.json().init(),
    }
}

pub struct PostgresCheck(pub PgPool);

#[async_trait::async_trait]
impl HealthCheck for PostgresCheck {
    fn name(&self) -> &'static str {
        "postgres"
    }
    async fn check(&self) -> Result<(), String> {
        resellermail_database::ping(&self.0)
            .await
            .map_err(|e| e.to_string())
    }
}

pub struct RedisCheck(redis::Client);

#[async_trait::async_trait]
impl HealthCheck for RedisCheck {
    fn name(&self) -> &'static str {
        "redis"
    }
    async fn check(&self) -> Result<(), String> {
        let mut connection = self
            .0
            .get_multiplexed_async_connection()
            .await
            .map_err(|e| e.to_string())?;
        redis::cmd("PING")
            .query_async::<()>(&mut connection)
            .await
            .map_err(|e| e.to_string())
    }
}

/// PostgreSQL and Redis checks, which every process needs.
pub fn base_checks(settings: &Settings) -> anyhow::Result<Vec<Box<dyn HealthCheck>>> {
    let pool = resellermail_database::connect_lazy(
        &settings.database.url,
        settings.database.max_connections,
    )?;
    let redis = redis::Client::open(settings.redis.url.expose_secret())
        .map_err(|_| anyhow::anyhow!("redis.url is not a valid Redis URL"))?;
    Ok(vec![
        Box::new(PostgresCheck(pool)),
        Box::new(RedisCheck(redis)),
    ])
}

/// Serves `router` until SIGTERM or SIGINT, then finishes open requests.
pub async fn serve(settings: &Settings, router: Router) -> anyhow::Result<()> {
    let address = settings.http.bind;
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .with_context(|| format!("cannot bind {address}"))?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    tracing::info!(%address, "listening");
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            tokio::select! {
                _ = terminate.recv() => {}
                _ = interrupt.recv() => {}
            }
            tracing::info!("shutting down");
        })
        .await?;
    Ok(())
}

/// Entry point of a background worker.
pub async fn run_worker(name: &'static str) -> anyhow::Result<()> {
    let settings = Settings::load()?;
    init_logging(settings.environment);
    tracing::info!(worker = name, "starting");
    let router = health::router(base_checks(&settings)?);
    serve(&settings, router).await
}
