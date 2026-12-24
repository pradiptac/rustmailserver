//! Process lifecycle shared by the API and the workers: logging, dependency
//! health checks, graceful shutdown.

use std::{fmt::Display, net::SocketAddr, path::Path, time::Duration};

use anyhow::Context;
use axum::Router;
use resellermail_api_common::health::{self, HealthCheck};
use resellermail_config::{Environment, MailSettings, Settings};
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

pub fn database_pool(settings: &Settings) -> anyhow::Result<PgPool> {
    Ok(resellermail_database::connect_lazy(
        &settings.database.url,
        settings.database.max_connections,
    )?)
}

pub fn redis_client(settings: &Settings) -> anyhow::Result<redis::Client> {
    redis::Client::open(settings.redis.url.expose_secret())
        .map_err(|_| anyhow::anyhow!("redis.url is not a valid Redis URL"))
}

/// The private CA of a mail node, if one is configured.
pub fn mail_ca(settings: &MailSettings) -> anyhow::Result<Option<Vec<u8>>> {
    ca(settings.ca_certificate_path.as_deref())
}

pub fn ca(path: Option<&Path>) -> anyhow::Result<Option<Vec<u8>>> {
    path.map(|path| std::fs::read(path).with_context(|| format!("cannot read {}", path.display())))
        .transpose()
}

/// PostgreSQL and Redis checks, which every process needs.
pub fn base_checks(pool: PgPool, redis: redis::Client) -> Vec<Box<dyn HealthCheck>> {
    vec![Box::new(PostgresCheck(pool)), Box::new(RedisCheck(redis))]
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
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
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

const AFTER_ERROR: Duration = Duration::from_secs(10);

/// A job loop: repeats `step` while it finds something to do. Never ends.
pub async fn repeat<F, R, T, E>(idle: Duration, step: F) -> T
where
    F: Fn() -> R,
    R: Future<Output = Result<bool, E>>,
    E: Display,
{
    loop {
        let pause = match step().await {
            Ok(true) => continue,
            Ok(false) => idle,
            Err(error) => {
                tracing::error!(%error, "cannot read or update the work");
                AFTER_ERROR
            }
        };
        tokio::time::sleep(pause).await;
    }
}

/// Entry point of a background worker without jobs.
pub async fn run_worker(name: &'static str) -> anyhow::Result<()> {
    run_worker_with(name, |_, _| Ok(std::future::pending())).await
}

/// Entry point of a background worker. `start` builds the job loop, which is
/// dropped at an await point on shutdown: jobs must survive that.
pub async fn run_worker_with<F>(
    name: &'static str,
    start: impl FnOnce(&Settings, PgPool) -> anyhow::Result<F>,
) -> anyhow::Result<()>
where
    F: Future<Output = anyhow::Result<()>>,
{
    let start = |settings: &Settings, pool| Ok((start(settings, pool)?, Vec::new()));
    run_worker_with_checks(name, start).await
}

/// The same with readiness checks of its own.
pub async fn run_worker_with_checks<F>(
    name: &'static str,
    start: impl FnOnce(&Settings, PgPool) -> anyhow::Result<(F, Vec<Box<dyn HealthCheck>>)>,
) -> anyhow::Result<()>
where
    F: Future<Output = anyhow::Result<()>>,
{
    run_worker_until_done(name, |settings, pool| {
        let (jobs, checks) = start(settings, pool)?;
        let jobs = async move {
            jobs.await
                .and_then(|()| anyhow::bail!("the job loop ended"))
        };
        Ok((jobs, checks))
    })
    .await
}

/// The same for a worker that ends by itself when its jobs end.
pub async fn run_worker_until_done<F>(
    name: &'static str,
    start: impl FnOnce(&Settings, PgPool) -> anyhow::Result<(F, Vec<Box<dyn HealthCheck>>)>,
) -> anyhow::Result<()>
where
    F: Future<Output = anyhow::Result<()>>,
{
    let settings = Settings::load()?;
    init_logging(settings.environment);
    tracing::info!(worker = name, "starting");
    let pool = database_pool(&settings)?;
    let (jobs, own) = start(&settings, pool.clone())?;
    let mut checks = base_checks(pool, redis_client(&settings)?);
    checks.extend(own);
    let router = health::router(checks);
    tokio::select! {
        served = serve(&settings, router) => served,
        stopped = jobs => stopped,
    }
}
