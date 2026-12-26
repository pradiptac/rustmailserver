//! What must happen although the move worker does not run. Part of a process that
//! always does, and has no keys of the mail servers.

use resellermail_config::Portals;
use resellermail_crypto::Sealer;
use resellermail_notifications::QueueError;
use resellermail_rbac::Db;

use crate::{
    CLOSED_MINUTES, SILENCE_SECONDS,
    change::{self, Cancel},
};

pub struct Watch {
    db: Db,
    sealer: Sealer,
    portals: Portals,
}

impl Watch {
    pub const fn new(db: Db, sealer: Sealer, portals: Portals) -> Self {
        Self {
            db,
            sealer,
            portals,
        }
    }

    /// Opens one domain again that was closed for too long. `false` if there is none.
    pub async fn cancel_once(&self) -> Result<bool, QueueError> {
        let mut tx = self.db.begin_system().await?;
        let overdue = sqlx::query_scalar!(
            "SELECT id FROM infrastructure.mail_moves m
             WHERE status = 'closing' AND main_move_id IS NULL AND held_since IS NULL
               AND NOT EXISTS (SELECT 1 FROM infrastructure.mail_moves f
                               WHERE f.main_move_id = m.id AND f.held_since IS NOT NULL
                                 AND f.ended_at IS NULL)
               AND closed_at < now() - make_interval(mins => $1)
             ORDER BY closed_at LIMIT 1",
            CLOSED_MINUTES
        )
        .fetch_optional(tx.conn())
        .await?;
        let Some(id) = overdue else {
            return Ok(false);
        };
        // It changes nothing if the worker was faster.
        let why = Cancel {
            reason: "took_too_long",
            person: None,
            sealer: &self.sealer,
            portals: &self.portals,
        };
        let cancelled = change::cancel(tx.conn(), id, why).await?;
        tx.commit().await?;
        if cancelled {
            tracing::error!(move_id = %id,
                "a move was cancelled, because its domain was closed for too long");
        }
        Ok(cancelled)
    }

    /// Reports domains that only the move worker can open, while it does not run.
    pub async fn report(&self) -> Result<(), sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        let stuck = sqlx::query!(
            r#"SELECT m.id, d.name FROM infrastructure.mail_moves m
               JOIN mail.domains d ON d.id = m.domain_id
               WHERE m.status = 'redirecting' AND m.held_since IS NULL AND NOT EXISTS (
                   SELECT 1 FROM infrastructure.move_worker w
                   WHERE w.instance IS NOT NULL
                     AND w.seen_at > now() - make_interval(secs => $1))
               ORDER BY m.id"#,
            SILENCE_SECONDS
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        for stuck in stuck {
            tracing::error!(move_id = %stuck.id, domain = stuck.name,
                "nobody can sign in to this domain until the move worker is started");
        }
        Ok(())
    }
}
