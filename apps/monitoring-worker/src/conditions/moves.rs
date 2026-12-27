//! Domains that are closed because a move does not go on.

use std::sync::LazyLock;

use resellermail_metrics::Gauges;
use resellermail_rbac::SystemTx;

use super::{Conditions, figure};

/// Usually it takes seconds. A worker that is alive but fails tries for this long first.
const TAKES_AT_MOST_MINUTES: i32 = 10;

static STUCK: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_moves_stuck",
        "Domains after the redirection that nobody can open: no move worker runs, or it fails",
        &["reason"],
    )
});

pub struct Moves;

#[async_trait::async_trait]
impl Conditions for Moves {
    fn part(&self) -> &'static str {
        "moves"
    }

    async fn collect(&self, tx: &mut SystemTx) -> Result<(), sqlx::Error> {
        let found = sqlx::query!(
            r#"SELECT count(*) FILTER (WHERE NOT works.alive) AS "no_worker!",
                      count(*) FILTER (WHERE works.alive AND m.redirected_at
                          < now() - make_interval(mins => $2)) AS "fails!"
               FROM infrastructure.mail_moves m
               CROSS JOIN (SELECT EXISTS (
                   SELECT 1 FROM infrastructure.move_worker w
                   WHERE w.instance IS NOT NULL
                     AND w.seen_at > now() - make_interval(secs => $1)) AS alive) works
               WHERE m.status = 'redirecting' AND m.main_move_id IS NULL"#,
            resellermail_mail_moves::SILENCE_SECONDS,
            TAKES_AT_MOST_MINUTES
        )
        .fetch_one(tx.conn())
        .await?;
        STUCK.set(&["no_worker"], figure(found.no_worker));
        STUCK.set(&["fails"], figure(found.fails));
        Ok(())
    }

    fn clear(&self) {
        STUCK.clear();
    }
}
