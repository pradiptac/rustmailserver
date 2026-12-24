//! Looks at the figures of all mailboxes once a minute, and blocks those that look
//! stolen. Nobody has to agree.

use std::sync::Arc;

use resellermail_config::{AbuseSettings, Portals};
use resellermail_crypto::Sealer;
use resellermail_rbac::{Db, SystemTx};
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    AbuseError,
    block::{Block, Entry, Outbox, Target, block, follow_recreated, lock, note},
    judge::{Hour, Judgement, Signs, judge},
};

#[derive(Clone)]
pub struct Detector {
    db: Db,
    sealer: Arc<Sealer>,
    portals: Portals,
    limits: AbuseSettings,
}

impl Detector {
    pub fn new(db: Db, sealer: Sealer, portals: Portals, limits: AbuseSettings) -> Self {
        Self {
            db,
            sealer: Arc::new(sealer),
            portals,
            limits,
        }
    }

    /// The number of mailboxes that were blocked. One that cannot be judged does not keep
    /// the others from being judged; the last error is returned afterwards.
    pub async fn run_once(&self) -> Result<usize, AbuseError> {
        let mut tx = self.db.begin_system().await?;
        follow_recreated(tx.conn()).await?;
        let suspects = self.suspects(&mut tx).await?;
        tx.commit().await?;
        let mut blocked = 0;
        let mut problem = None;
        for mailbox in suspects {
            match self.look_at(mailbox).await {
                Ok(true) => blocked += 1,
                Ok(false) => {}
                Err(error) => {
                    tracing::error!(mailbox_id = %mailbox, %error, "cannot judge a mailbox");
                    problem = Some(error);
                }
            }
        }
        problem.map_or(Ok(blocked), Err)
    }

    /// Those with any sign at all.
    async fn suspects(&self, tx: &mut SystemTx) -> Result<Vec<Uuid>, sqlx::Error> {
        sqlx::query_scalar!(
            r#"SELECT s.mailbox_id AS "mailbox_id!" FROM (
                   SELECT c.mailbox_id FROM abuse.sending_counts c
                   WHERE c.hour > now() - interval '1 day'
                   GROUP BY c.mailbox_id
                   HAVING max(c.recipients - c.judged_recipients) >= $1
                       OR sum(c.limited - c.judged_limited) > 0
                       OR sum(c.refused + c.unknown - c.judged_refused - c.judged_unknown) >= $2
                   UNION
                   SELECT n.mailbox_id FROM abuse.sign_in_networks n
                   WHERE n.last_at > now() - interval '1 hour'
                   GROUP BY n.mailbox_id HAVING count(DISTINCT n.network) >= $3) s
               JOIN mail.mailboxes m ON m.id = s.mailbox_id
               WHERE m.sending_blocked_at IS NULL AND m.status <> 'deleted'"#,
            i32::try_from(self.limits.hourly_recipients).unwrap_or(i32::MAX),
            i64::from(self.limits.refused_recipients),
            i64::from(self.limits.networks)
        )
        .fetch_all(tx.conn())
        .await
    }

    async fn look_at(&self, id: Uuid) -> Result<bool, AbuseError> {
        let mut tx = self.db.begin_system().await?;
        let mailbox = match lock(tx.conn(), id).await {
            Ok(mailbox) if mailbox.blocked_at.is_none() => mailbox,
            Ok(_) | Err(AbuseError::NotFound) => return Ok(false),
            Err(error) => return Err(error),
        };
        let hours = sqlx::query_as!(
            Hour,
            r#"SELECT hour AS start, recipients - judged_recipients AS "recipients!",
                   outside - judged_outside AS "outside!", refused - judged_refused AS "refused!",
                   unknown - judged_unknown AS "unknown!", limited - judged_limited AS "limited!"
               FROM abuse.sending_counts
               WHERE mailbox_id = $1 AND hour > now() - interval '1 day'"#,
            id
        )
        .fetch_all(tx.conn())
        .await?;
        let networks = sqlx::query_scalar!(
            r#"SELECT count(DISTINCT network) AS "count!" FROM abuse.sign_in_networks
               WHERE mailbox_id = $1
                 AND last_at > greatest(now() - interval '1 hour',
                     (SELECT max(closed_at) FROM abuse.cases
                      WHERE mailbox_id = $1 AND kind = 'sending'))"#,
            id
        )
        .fetch_one(tx.conn())
        .await?;
        let blocked = match judge(&hours, networks, OffsetDateTime::now_utc(), &self.limits) {
            Judgement::Nothing => return Ok(false),
            Judgement::Case(signs) => {
                open(&mut tx, &mailbox, &signs).await?;
                false
            }
            Judgement::Block(signs) => {
                let request = Block {
                    actor: None,
                    reason: None,
                    signs,
                    platform_only: false,
                };
                let outbox = Outbox {
                    sealer: &self.sealer,
                    portals: &self.portals,
                };
                let case = block(tx.conn(), outbox, &mailbox, request).await?;
                tracing::warn!(mailbox_id = %id, case_id = %case,
                    "a mailbox looks stolen and can no longer send");
                true
            }
        };
        tx.commit().await?;
        Ok(blocked)
    }
}

/// Opens a case, or brings the figures of the open one up to date.
async fn open(tx: &mut SystemTx, mailbox: &Target, signs: &Signs) -> Result<(), AbuseError> {
    let figures = json!(signs);
    let severity = if signs.contains_key("networks_in_an_hour") || signs.len() > 5 {
        "medium"
    } else {
        "low"
    };
    let id = Uuid::now_v7();
    let case = sqlx::query!(
        r#"INSERT INTO abuse.cases AS k (id, customer_id, mailbox_id, kind, severity, state, signs)
           VALUES ($1, $2, $3, 'sending', $4, 'open', $5)
           ON CONFLICT (mailbox_id, kind) WHERE state <> 'closed' DO UPDATE
               SET signs = k.signs || excluded.signs,
                   severity = CASE WHEN excluded.severity = 'medium' AND k.severity = 'low'
                                   THEN 'medium' ELSE k.severity END,
                   updated_at = CASE WHEN k.signs @> excluded.signs THEN k.updated_at ELSE now() END
           RETURNING id, coalesce(old.signs ?& ARRAY(SELECT jsonb_object_keys($5)), false)
               AS "known!""#,
        id,
        mailbox.customer,
        mailbox.id,
        severity,
        figures
    )
    .fetch_one(tx.conn())
    .await?;
    if case.known {
        return Ok(());
    }
    let entry = Entry {
        case: case.id,
        customer: mailbox.customer,
        kind: if case.id == id { "opened" } else { "sign" },
        actor: None,
        text: None,
        signs: Some(&figures),
    };
    note(tx.conn(), entry).await?;
    Ok(())
}
