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
    block::{
        Block, Entry, Outbox, Target, block, block_whole, follow_recreated, lock, lock_whole, note,
    },
    judge::{Hour, Judgement, Signs, judge, needed},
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
        for customer in self.customers_to_stop().await? {
            if let Err(error) = self.stop_customer(customer).await {
                tracing::error!(customer_id = %customer, %error, "cannot stop a customer");
                problem = Some(error);
            }
        }
        problem.map_or(Ok(blocked), Err)
    }

    /// How many mailboxes of a customer were blocked by themselves lately, and how many it
    /// has. What happened before the platform allowed it to send again is over.
    async fn stolen(
        &self,
        tx: &mut SystemTx,
        customer: Option<Uuid>,
    ) -> Result<Vec<(Uuid, i64, i64)>, sqlx::Error> {
        let rows = sqlx::query!(
            r#"SELECT k.customer_id, count(DISTINCT k.mailbox_id) AS "stolen!",
                   (SELECT count(*) FROM mail.mailboxes m
                    WHERE m.customer_id = k.customer_id AND m.status <> 'deleted') AS "all!"
               FROM abuse.case_events e JOIN abuse.cases k ON k.id = e.case_id
               JOIN customer.customers c ON c.id = k.customer_id
               WHERE e.kind = 'blocked' AND e.actor_id IS NULL AND e.signs IS NOT NULL
                 AND e.at > now() - make_interval(hours => $1)
                 AND k.mailbox_id IS NOT NULL AND c.sending_blocked_at IS NULL
                 AND ($3::uuid IS NULL OR k.customer_id = $3)
                 AND NOT EXISTS (SELECT 1 FROM abuse.cases o
                     WHERE o.customer_id = k.customer_id AND o.mailbox_id IS NULL
                       AND o.kind = 'sending' AND o.closed_at > e.at)
               GROUP BY k.customer_id HAVING count(DISTINCT k.mailbox_id) >= $2"#,
            i32::try_from(self.limits.customer_hours).unwrap_or(i32::MAX),
            i64::from(self.limits.customer_mailboxes),
            customer
        )
        .fetch_all(tx.conn())
        .await?;
        let rows = rows.into_iter();
        Ok(rows
            .map(|row| (row.customer_id, row.stolen, row.all))
            .filter(|(_, stolen, all)| *stolen >= needed(*all, &self.limits))
            .collect())
    }

    async fn customers_to_stop(&self) -> Result<Vec<Uuid>, AbuseError> {
        let mut tx = self.db.begin_system().await?;
        let found = self.stolen(&mut tx, None).await?;
        tx.commit().await?;
        Ok(found.into_iter().map(|(customer, ..)| customer).collect())
    }

    async fn stop_customer(&self, id: Uuid) -> Result<(), AbuseError> {
        let mut tx = self.db.begin_system().await?;
        let customer = lock_whole(tx.conn(), id).await?;
        // Somebody may have decided meanwhile.
        let Some((_, stolen, all)) = self.stolen(&mut tx, Some(id)).await?.pop() else {
            return Ok(());
        };
        let signs = Signs::from([
            ("stolen_mailboxes", stolen),
            ("mailboxes", all),
            ("within_hours", i64::from(self.limits.customer_hours)),
        ]);
        let case = block_whole(tx.conn(), self.outbox(), &customer, None, None, &signs).await?;
        tx.commit().await?;
        tracing::warn!(customer_id = %id, case_id = %case,
            "several mailboxes of a customer look stolen, so nothing of it is sent any more");
        Ok(())
    }

    fn outbox(&self) -> Outbox<'_> {
        Outbox {
            sealer: &self.sealer,
            portals: &self.portals,
        }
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
                let case = block(tx.conn(), self.outbox(), &mailbox, request).await?;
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
