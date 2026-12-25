//! Mailboxes that look stolen, complaints, blocklists, and whether the mail servers still
//! report what happens.

use std::sync::LazyLock;

use resellermail_metrics::Gauges;
use resellermail_rbac::SystemTx;

use super::Conditions;

static BLOCKS: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_abuse_blocks",
        "Mailboxes that were stopped from sending within the last hour",
        &[],
    )
});
static CUSTOMERS: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_abuse_customers_blocked",
        "Customers of which nothing may leave, because several mailboxes look stolen",
        &[],
    )
});
static CASES: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_abuse_cases",
        "Cases that are not closed",
        &["kind", "state"],
    )
});
static COMPLAINTS: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_abuse_complaints",
        "Complaints of others about our mail within the last day",
        &[],
    )
});
static BLOCKLISTS: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_abuse_blocklisted",
        "Addresses of a mail server by what a blocklist says about them",
        &["node", "list", "state"],
    )
});
static EVENTS_AGE: LazyLock<Gauges> = LazyLock::new(|| {
    Gauges::new(
        "resellermail_abuse_events_age_seconds",
        "Since a mail server that is up last reported events; it does so every five minutes",
        &["node"],
    )
});

pub struct Abuse;

#[async_trait::async_trait]
#[expect(clippy::cast_precision_loss, reason = "figures for charts")]
impl Conditions for Abuse {
    fn part(&self) -> &'static str {
        "abuse"
    }

    async fn collect(&self, tx: &mut SystemTx) -> Result<(), sqlx::Error> {
        let recent = sqlx::query!(
            r#"SELECT count(*) FILTER (WHERE kind = 'blocked'
                          AND at > now() - interval '1 hour') AS "blocks!",
                      count(*) FILTER (WHERE kind = 'complaint') AS "complaints!"
               FROM abuse.case_events WHERE at > now() - interval '1 day'"#
        )
        .fetch_one(tx.conn())
        .await?;
        let cases = sqlx::query!(
            r#"SELECT k.kind AS "kind!", s.state AS "state!",
                   (SELECT count(*) FROM abuse.cases c
                    WHERE c.kind = k.kind AND c.state = s.state) AS "count!"
               FROM (VALUES ('sending'), ('complaint')) k (kind),
                    (VALUES ('open'), ('blocked')) s (state)
               WHERE k.kind = 'sending' OR s.state = 'open'"#
        )
        .fetch_all(tx.conn())
        .await?;
        let customers = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM customer.customers
               WHERE sending_blocked_at IS NOT NULL AND status <> 'closed'"#
        )
        .fetch_one(tx.conn())
        .await?;
        let blocklists = sqlx::query!(
            r#"SELECT n.name, b.list, s.state AS "state!",
                   count(*) FILTER (WHERE b.state = s.state) AS "count!"
               FROM abuse.blocklist_states b
               JOIN infrastructure.mail_nodes n ON n.id = b.mail_node_id
               CROSS JOIN (VALUES ('clean'), ('listed'), ('unknown')) s (state)
               WHERE b.ended_at IS NULL GROUP BY n.name, b.list, s.state"#
        )
        .fetch_all(tx.conn())
        .await?;
        // One that never reported anything counts from the day on which it was added.
        let ages = sqlx::query!(
            r#"SELECT n.name,
                   extract(epoch FROM now() - coalesce(e.last_at, n.created_at))::float8 AS "age!"
               FROM infrastructure.mail_nodes n
               LEFT JOIN abuse.event_sources e ON e.mail_node_id = n.id
               WHERE n.status <> 'removed' AND EXISTS (
                   SELECT 1 FROM monitoring.mail_node_checks c
                   WHERE c.mail_node_id = n.id AND c.reachable
                     AND c.checked_at > now() - interval '2 minutes')"#
        )
        .fetch_all(tx.conn())
        .await?;
        BLOCKS.set(&[], recent.blocks as f64);
        CUSTOMERS.set(&[], customers as f64);
        COMPLAINTS.set(&[], recent.complaints as f64);
        for case in cases {
            CASES.set(&[&case.kind, &case.state], case.count as f64);
        }
        BLOCKLISTS.clear();
        for list in blocklists {
            BLOCKLISTS.set(&[&list.name, &list.list, &list.state], list.count as f64);
        }
        EVENTS_AGE.clear();
        for node in ages {
            EVENTS_AGE.set(&[&node.name], node.age);
        }
        Ok(())
    }

    fn clear(&self) {
        for gauges in [
            &BLOCKS,
            &CUSTOMERS,
            &CASES,
            &COMPLAINTS,
            &BLOCKLISTS,
            &EVENTS_AGE,
        ] {
            gauges.clear();
        }
    }
}
