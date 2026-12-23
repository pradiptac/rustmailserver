//! PostgreSQL access for the platform database. Stalwart's database is never
//! opened from this codebase.

use std::{str::FromStr, time::Duration};

use secrecy::{ExposeSecret, SecretString};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

pub use sqlx::PgPool;

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations");

#[derive(Debug, thiserror::Error)]
pub enum DatabaseError {
    #[error("database error: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("migration error: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
}

/// Creates a pool without connecting, so a process can start (and report
/// itself as not ready) while the database is still unavailable.
pub fn connect_lazy(url: &SecretString, max_connections: u32) -> Result<PgPool, DatabaseError> {
    // One slow query must not hold a connection that sign-ins wait for. Compiling
    // costs more than it saves on queries this short.
    let options = PgConnectOptions::from_str(url.expose_secret())?
        .options([("statement_timeout", "5s"), ("jit", "off")]);
    Ok(PgPoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(5))
        .connect_lazy_with(options))
}

pub async fn ping(pool: &PgPool) -> Result<(), DatabaseError> {
    sqlx::query("SELECT 1").execute(pool).await?;
    Ok(())
}

/// Applies pending migrations. Must run as the schema owner.
pub async fn migrate(url: &SecretString) -> Result<(), DatabaseError> {
    // Without the time limit: an index on a large table takes longer.
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(PgConnectOptions::from_str(url.expose_secret())?)
        .await?;
    MIGRATOR.run(&pool).await?;
    pool.close().await;
    Ok(())
}
