//! The history of alarms, figures for the portal, and problems that one process finds
//! and all should know. Nothing here tells anybody: the Alertmanager does, and it must
//! work without the platform.

mod alerts;
mod figures;
mod findings;

pub use alerts::{
    AlertFilter, AlertState, Report, ServiceAlert, Severity, clean_up, store as store_alerts,
};
pub use figures::{Figure, Figures, Line, Prometheus, Range, Unit};
pub use findings::{Finding, report};

use resellermail_core::{Page, PageRequest};
use resellermail_rbac::{Db, Identity, Permission, RbacError};

#[derive(Debug, thiserror::Error)]
pub enum MonitoringError {
    #[error(transparent)]
    Rbac(#[from] RbacError),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("unexpected value in the database: {0}")]
    Data(&'static str),
    #[error("not the address of a Prometheus server")]
    Address,
}

/// What signed-in users can see.
#[derive(Clone)]
pub struct Monitoring {
    db: Db,
    prometheus: Option<Prometheus>,
}

impl Monitoring {
    pub const fn new(db: Db, prometheus: Option<Prometheus>) -> Self {
        Self { db, prometheus }
    }

    pub async fn alerts(
        &self,
        actor: &Identity,
        filter: &AlertFilter,
        page: PageRequest,
    ) -> Result<Page<ServiceAlert>, MonitoringError> {
        actor.require(Permission::MonitoringRead)?;
        let mut tx = self.db.begin(actor.scope()).await?;
        let page = alerts::list(&mut tx, filter, page).await?;
        tx.commit().await?;
        Ok(page)
    }

    /// Never fails because of Prometheus: then nothing is available.
    pub async fn figures(
        &self,
        actor: &Identity,
        range: Range,
    ) -> Result<Figures, MonitoringError> {
        actor.require(Permission::MonitoringRead)?;
        Ok(match &self.prometheus {
            Some(prometheus) => prometheus.figures(range).await,
            None => Figures::unavailable(range),
        })
    }
}
