//! Process lifecycle shared by the API and the workers: logging, dependency
//! health checks, graceful shutdown.

mod recovery;

use std::{
    collections::BTreeMap,
    fmt::Display,
    net::SocketAddr,
    path::Path,
    sync::{Arc, LazyLock},
    time::Duration,
};

use anyhow::Context;
use axum::{Router, extract::State, routing::get};
use resellermail_api_common::health::{self, Checks, HealthCheck, HealthStatus};
pub use resellermail_config::Settings;
use resellermail_config::{Environment, MailSettings};
pub use resellermail_database::PgPool;
use resellermail_metrics::{Gauges, Job};
use secrecy::ExposeSecret;
use tokio::signal::unix::{SignalKind, signal};
use tracing_subscriber::EnvFilter;

pub use recovery::{Recovery, guarded};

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
    /// Without it the API counts requests itself, see its `limits.rs`.
    fn needed(&self) -> bool {
        false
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
    // For `rediss://`. Two are in the tree, so the library cannot choose. An error means that
    // one was chosen before.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    redis::Client::open(settings.redis()?.url.expose_secret())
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

/// The check of PostgreSQL, which every process needs, and of Redis for the API.
pub fn base_checks(pool: PgPool, redis: Option<redis::Client>) -> Vec<Box<dyn HealthCheck>> {
    let mut checks: Vec<Box<dyn HealthCheck>> = vec![Box::new(PostgresCheck(pool))];
    if let Some(redis) = redis {
        checks.push(Box::new(RedisCheck(redis)));
    }
    checks
}

static COMPONENTS: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_component_up",
        "Whether a dependency of this process answers",
        &["component"],
    )
});
static BUILD: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_build_info",
        "Always 1; the version is in the label",
        &["version"],
    )
});

fn show(components: &BTreeMap<&'static str, HealthStatus>) {
    COMPONENTS.clear();
    for (name, status) in components {
        let up = *status == HealthStatus::Up;
        COMPONENTS.set(&[name], if up { 1.0 } else { 0.0 });
    }
}

async fn metrics(State(checks): State<Checks>) -> String {
    show(&health::evaluate(&checks).await);
    BUILD.set(&[env!("CARGO_PKG_VERSION")], 1.0);
    resellermail_metrics::text()
}

/// `/metrics` with everything this process measures. Never on an address that is
/// reachable from outside.
fn metrics_router(checks: Checks) -> Router {
    Router::new()
        .route("/metrics", get(metrics))
        .with_state(checks)
}

/// Serves `router` until SIGTERM or SIGINT, then finishes open requests. The metrics
/// have a port of their own, if one is set.
pub async fn serve(settings: &Settings, router: Router, checks: Checks) -> anyhow::Result<()> {
    if let Some(address) = settings.http.metrics_bind {
        let listener = tokio::net::TcpListener::bind(address)
            .await
            .with_context(|| format!("cannot bind {address} for the metrics"))?;
        let router = metrics_router(checks);
        tokio::spawn(async move {
            if let Err(error) = axum::serve(listener, router).await {
                tracing::error!(%error, "the metrics are gone");
            }
        });
    }
    let address = settings.http.bind;
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .with_context(|| format!("cannot bind {address}"))?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    tracing::info!(%address, "listening");
    let stop = async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
        tracing::info!("shutting down");
    };
    serve_until(listener, router, stop, OPEN_REQUESTS).await
}

/// How long open requests may take after the end was asked for. `stop_grace_period` in
/// infrastructure/compose is longer, so that Docker never has to kill.
const OPEN_REQUESTS: Duration = Duration::from_secs(20);

/// A request that is still open after `patience` is cut off: one browser that does not read
/// its answer must not hold up an upgrade. Its transaction is rolled back, as after a kill.
async fn serve_until(
    listener: tokio::net::TcpListener,
    router: Router,
    stop: impl Future<Output = ()> + Send + 'static,
    patience: Duration,
) -> anyhow::Result<()> {
    let (told, asked) = tokio::sync::oneshot::channel();
    let all_done = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        stop.await;
        let _ = told.send(());
    });
    let too_late = async {
        if asked.await.is_err() {
            std::future::pending::<()>().await;
        }
        tokio::time::sleep(patience).await;
    };
    tokio::select! {
        ended = all_done.into_future() => ended?,
        () = too_late => tracing::warn!("open requests were cut off"),
    }
    Ok(())
}

/// Cheap, and a mail server that went back in time is noticed soon.
const COMPARE_EVERY: Duration = Duration::from_secs(5);
const AFTER_ERROR: Duration = Duration::from_secs(10);

/// A job loop: repeats `step` while it finds something to do. Never ends. `name` stands
/// in the metrics, where a job that hangs or always fails is noticed.
pub async fn repeat<F, R, T, E>(name: &'static str, idle: Duration, step: F) -> T
where
    F: Fn() -> R,
    R: Future<Output = Result<bool, E>>,
    E: Display,
{
    repeat_after(name, idle, AFTER_ERROR, step).await
}

/// [`repeat`] with its own pause after an error.
pub async fn repeat_after<F, R, T, E>(
    name: &'static str,
    idle: Duration,
    after_error: Duration,
    step: F,
) -> T
where
    F: Fn() -> R,
    R: Future<Output = Result<bool, E>>,
    E: Display,
{
    let job = Job::new(name, idle);
    loop {
        let result = step().await;
        match result {
            Ok(_) => job.succeeded(),
            Err(_) => job.failed(),
        }
        let pause = match result {
            Ok(true) => continue,
            Ok(false) => idle,
            Err(error) => {
                tracing::error!(
                    job = name,
                    error = format!("{error:#}"),
                    "cannot read or update the work"
                );
                after_error
            }
        };
        tokio::time::sleep(pause).await;
    }
}

/// What a worker consists of.
pub struct Parts<F> {
    pub jobs: F,
    /// Readiness checks besides PostgreSQL.
    pub checks: Vec<Box<dyn HealthCheck>>,
    /// What it offers to our other services, besides its health.
    pub routes: Router,
}

impl<F> Parts<F> {
    pub fn jobs(jobs: F) -> Self {
        Self {
            jobs,
            checks: Vec::new(),
            routes: Router::new(),
        }
    }
}

/// Entry point of a command that a person runs and that ends. It works also while the
/// workers are locked after a restore. `secrets` as for [`run_worker`].
pub async fn run_command(
    secrets: &[&str],
    work: impl AsyncFnOnce(&Settings, PgPool) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let settings = Settings::load()?;
    settings.refuse_secrets_except(secrets)?;
    init_logging(settings.environment);
    let pool = resellermail_database::connect_lazy(&settings.database.url, 4)?;
    work(&settings, pool).await
}

/// Entry point of a background worker. `start` builds the job loop, which is
/// dropped at an await point on shutdown: jobs must survive that. It does not run
/// after a database was restored, until `after-restore` has finished. With other secrets
/// than those in `secrets` it does not start.
pub async fn run_worker<F>(
    name: &'static str,
    secrets: &[&str],
    start: impl FnOnce(&Settings, PgPool) -> anyhow::Result<Parts<F>>,
) -> anyhow::Result<()>
where
    F: Future<Output = anyhow::Result<()>>,
{
    run_worker_until_done(name, secrets, |settings, pool| {
        let parts = start(settings, pool)?;
        let jobs = async move {
            parts
                .jobs
                .await
                .and_then(|()| anyhow::bail!("the job loop ended"))
        };
        Ok(Parts {
            jobs,
            checks: parts.checks,
            routes: parts.routes,
        })
    })
    .await
}

/// The same for a worker that ends by itself when its jobs end.
pub async fn run_worker_until_done<F>(
    name: &'static str,
    secrets: &[&str],
    start: impl FnOnce(&Settings, PgPool) -> anyhow::Result<Parts<F>>,
) -> anyhow::Result<()>
where
    F: Future<Output = anyhow::Result<()>>,
{
    let settings = Settings::load()?;
    settings.refuse_secrets_except(secrets)?;
    init_logging(settings.environment);
    tracing::info!(worker = name, "starting");
    // The checks and the comparison must work while the jobs get no connection.
    let own_pool = resellermail_database::connect_lazy(&settings.database.url, 2)?;
    let recovery = Recovery::default();
    let pool = resellermail_database::connect_lazy_for_jobs(
        &settings.database.url,
        settings.database.max_connections,
    )?;
    let parts = start(&settings, pool)?;
    let mut checks = base_checks(own_pool.clone(), None);
    checks.push(Box::new(recovery.clone()));
    checks.extend(parts.checks);
    let checks = Arc::new(checks);
    let router = health::router(Arc::clone(&checks)).merge(parts.routes);
    tokio::select! {
        served = serve(&settings, router, checks) => served,
        stopped = guarded(&recovery, &own_pool, COMPARE_EVERY, parts.jobs) => stopped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    struct Fake(&'static str, bool);

    #[async_trait::async_trait]
    impl HealthCheck for Fake {
        fn name(&self) -> &'static str {
            self.0
        }
        async fn check(&self) -> Result<(), String> {
            self.1.then_some(()).ok_or_else(|| "secret-host".into())
        }
    }

    /// One request that ends in time, and one that never ends.
    #[tokio::test]
    async fn open_requests_are_finished_but_not_waited_for_without_end() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let router = Router::new()
            .route(
                "/slow",
                axum::routing::get(async || {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    "done"
                }),
            )
            .route("/never", axum::routing::get(std::future::pending::<()>));
        for (path, answer) in [("/slow", "done"), ("/never", "")] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let (stop, asked) = tokio::sync::oneshot::channel::<()>();
            let server = tokio::spawn(serve_until(
                listener,
                router.clone(),
                async move { asked.await.unwrap() },
                Duration::from_secs(1),
            ));
            let mut client = tokio::net::TcpStream::connect(address).await.unwrap();
            let request = format!("GET {path} HTTP/1.1\r\nhost: a\r\n\r\n");
            client.write_all(request.as_bytes()).await.unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            stop.send(()).unwrap();
            let began = std::time::Instant::now();
            server.await.unwrap().unwrap();
            assert!(began.elapsed() < Duration::from_secs(3), "{path}");
            if !answer.is_empty() {
                assert!(began.elapsed() < Duration::from_secs(1), "{path}");
                let mut all = String::new();
                client.read_to_string(&mut all).await.unwrap();
                assert!(all.ends_with(answer), "{all}");
            }
        }
    }

    #[tokio::test]
    async fn metrics_show_components_and_jobs() {
        let failing = repeat("failing", Duration::from_secs(60), async || {
            Err::<bool, _>("no")
        });
        let _: Result<(), _> = tokio::time::timeout(Duration::from_millis(50), failing).await;
        let checks: Vec<Box<dyn HealthCheck>> =
            vec![Box::new(Fake("a", true)), Box::new(Fake("b", false))];
        let answer = metrics_router(Arc::new(checks))
            .oneshot(Request::get("/metrics").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let body = axum::body::to_bytes(answer.into_body(), 1 << 20)
            .await
            .unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        for line in [
            "resellermail_component_up{component=\"a\"} 1",
            "resellermail_component_up{component=\"b\"} 0",
            "resellermail_job_failures_total{job=\"failing\"} 1",
            &format!(
                "resellermail_build_info{{version=\"{}\"}} 1",
                env!("CARGO_PKG_VERSION")
            ),
        ] {
            assert!(text.contains(line), "{line} in {text}");
        }
        assert!(!text.contains("secret-host"), "{text}");
    }
}
