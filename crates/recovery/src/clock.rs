//! After the clock jumped, nothing happens for three days only because time has passed. A
//! person who has compared the clock can end that.

use resellermail_audit::{Action, Event};
use resellermail_rbac::{Db, Tenant};
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::RecoveryError;

/// What a person has confirmed.
#[derive(Debug, PartialEq, Eq)]
pub struct Confirmed {
    /// The time that counts as the right one now.
    pub now: OffsetDateTime,
    /// Until when the work would have waited. `None` if it did not.
    pub waited_until: Option<OffsetDateTime>,
}

/// The clock is right: the work goes on at once. Refused if no worker has seen this time.
pub async fn confirm_clock(db: &Db, reason: &str) -> Result<Confirmed, RecoveryError> {
    let reason = reason.trim();
    if !(3..=200).contains(&reason.chars().count()) {
        return Err(RecoveryError::Refused(
            "say in 3 to 200 letters who compared the clock with what".into(),
        ));
    }
    let mut tx = db.begin_system().await?;
    let found = sqlx::query!(
        r#"SELECT now() AS "now!", seen AS "seen!", waited_until
           FROM infrastructure.confirm_clock()"#
    )
    .fetch_one(tx.conn())
    .await?;
    if !found.seen {
        return Err(RecoveryError::Refused(
            "no worker has looked at this clock within the last five minutes. See that \
             monitoring-worker or billing-worker runs, wait a minute, and compare the clock again"
                .into(),
        ));
    }
    if let Some(until) = found.waited_until {
        let event = Event {
            action: Action::ClockConfirmed,
            actor: None,
            resource: ("platform", Uuid::nil()),
            tenant: Tenant::Platform,
            client: None,
            detail: json!({"reason": reason, "waited_until": until.unix_timestamp()}),
        };
        resellermail_audit::record(tx.conn(), event).await?;
        tx.commit().await?;
    }
    Ok(Confirmed {
        now: found.now,
        waited_until: found.waited_until,
    })
}
