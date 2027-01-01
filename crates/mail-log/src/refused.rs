//! Sign-ins with the right password that the mail server refuses all the same.

use std::collections::BTreeMap;

use ipnetwork::IpNetwork;
use resellermail_countries::Countries;
use resellermail_rbac::SystemTx;
use uuid::Uuid;

use crate::people::{Corner, Near, Refusals, TAKEN_BACK_WITHIN, TakenBack};

/// A success and its refusal can come in two batches, and then the first one stands in the log
/// already. Without this, everybody would read that somebody got in from a network that is not
/// allowed.
pub async fn take_back(
    tx: &mut SystemTx,
    countries: &Countries,
    refused: Vec<TakenBack>,
) -> Result<(), sqlx::Error> {
    for one in refused {
        let from = one.at - TAKEN_BACK_WITHIN;
        let address = IpNetwork::from(one.address);
        let taken = sqlx::query_scalar!(
            "WITH l AS (
                 SELECT before_at FROM trace.last_sign_ins WHERE mailbox_id = $1 AND way = $2
             ), found AS (
                 SELECT day, address, app_password, count FROM trace.sign_ins
                 WHERE mailbox_id = $1 AND day = ANY($3) AND way = $2 AND result = 'ok'
                   AND address = $4 AND last_at BETWEEN $5 AND $6
                 ORDER BY last_at DESC LIMIT 1 FOR UPDATE
             ), gone AS (
                 DELETE FROM trace.sign_ins s USING found f
                 WHERE f.count = 1 AND s.day = f.day AND s.mailbox_id = $1 AND s.way = $2
                   AND s.result = 'ok' AND s.address = $4
                   AND s.app_password IS NOT DISTINCT FROM f.app_password
                 RETURNING 1
             ), fewer AS (
                 UPDATE trace.sign_ins s SET count = s.count - 1,
                     last_at = greatest(s.first_at, (SELECT before_at FROM l))
                 FROM found f
                 WHERE f.count > 1 AND s.day = f.day AND s.mailbox_id = $1 AND s.way = $2
                   AND s.result = 'ok' AND s.address = $4
                   AND s.app_password IS NOT DISTINCT FROM f.app_password
                 RETURNING 1
             ) SELECT 1 FROM gone UNION ALL SELECT 1 FROM fewer",
            one.mailbox,
            one.way.as_str(),
            &[from.date(), one.at.date()],
            address,
            from,
            one.at
        )
        .fetch_optional(tx.conn())
        .await?;
        if taken.is_none() {
            continue;
        }
        sqlx::query!(
            "WITH never AS (
                 DELETE FROM trace.last_sign_ins
                 WHERE mailbox_id = $1 AND way = $2 AND at BETWEEN $3 AND $4 AND before_at IS NULL)
             UPDATE trace.last_sign_ins SET at = before_at
             WHERE mailbox_id = $1 AND way = $2 AND at BETWEEN $3 AND $4 AND before_at IS NOT NULL",
            one.mailbox,
            one.way.as_str(),
            from,
            one.at
        )
        .execute(tx.conn())
        .await?;
        if let Some(country) = countries.of(one.address) {
            // Only if it began with this one.
            sqlx::query!(
                "DELETE FROM trace.sign_in_countries
                 WHERE mailbox_id = $1 AND country = $2 AND NOT judged AND first_at = new_at
                   AND first_at BETWEEN $3 AND $4",
                one.mailbox,
                country,
                from,
                one.at
            )
            .execute(tx.conn())
            .await?;
        }
    }
    Ok(())
}

/// Each refusal once: a batch that comes again is not taken.
pub async fn count_addresses(
    tx: &mut SystemTx,
    near: BTreeMap<Corner, Near>,
) -> Result<(), sqlx::Error> {
    if near.is_empty() {
        return Ok(());
    }
    macro_rules! column {
        ($pattern:pat => $value:expr) => {
            near.iter().map(|$pattern| $value).collect::<Vec<_>>()
        };
    }
    sqlx::query!(
        "INSERT INTO trace.refused_addresses AS r
             (hour, address, customer_id, count, networks, last_at)
         SELECT * FROM unnest($1::timestamptz[], $2::inet[], $3::uuid[], $4::integer[],
                              $5::integer[], $6::timestamptz[])
         ON CONFLICT (hour, address, customer_id) DO UPDATE SET
             count = r.count + excluded.count, networks = r.networks + excluded.networks,
             last_at = greatest(r.last_at, excluded.last_at)",
        &column!((corner, _) => corner.hour),
        &column!((corner, _) => corner.address),
        &column!((corner, _) => corner.customer),
        &column!((_, near) => near.count),
        &column!((_, near) => near.networks),
        &column!((_, near) => near.last),
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// Adds to the hour that a mailbox is in, or begins a new one.
pub async fn count(
    tx: &mut SystemTx,
    refused: BTreeMap<Uuid, Refusals>,
) -> Result<(), sqlx::Error> {
    if refused.is_empty() {
        return Ok(());
    }
    macro_rules! column {
        ($pattern:pat => $value:expr) => {
            refused.iter().map(|$pattern| $value).collect::<Vec<_>>()
        };
    }
    sqlx::query!(
        "INSERT INTO trace.wrong_networks AS w (mailbox_id, customer_id, since, last_at, count, way)
         SELECT * FROM unnest($1::uuid[], $2::uuid[], $3::timestamptz[], $4::timestamptz[],
                              $5::integer[], $6::text[])
         ON CONFLICT (mailbox_id) DO UPDATE SET customer_id = excluded.customer_id,
             count = excluded.count + CASE WHEN w.since > excluded.last_at - interval '1 hour'
                                            AND w.since <= excluded.last_at THEN w.count ELSE 0 END,
             since = CASE WHEN w.since > excluded.last_at - interval '1 hour'
                           AND w.since <= excluded.last_at THEN w.since ELSE excluded.since END,
             last_at = greatest(excluded.last_at, least(w.last_at, now())), way = excluded.way",
        &column!((mailbox, _) => *mailbox),
        &column!((_, one) => one.customer),
        &column!((_, one) => one.since),
        &column!((_, one) => one.last),
        &column!((_, one) => one.count),
        &column!((_, one) => one.way.as_str().to_owned()),
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}
