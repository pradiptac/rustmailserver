//! From which countries a mailbox is used. Kept longer than the log and without addresses, so
//! that people can be warned about a new one. Who is warned decides `resellermail-mailboxes`.

use std::{collections::BTreeMap, net::IpAddr};

use resellermail_countries::Countries;
use resellermail_rbac::{Db, SystemTx};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::people::{Count, Key, SignInResult};

/// After the last sign-in from there. In SQL: one year.
pub const YEARS_KEPT: u8 = 1;
/// Companies that one run learns about.
const AT_ONCE: usize = 50;
/// So many rows that one statement deletes.
const MOST_OLD: i64 = 5000;

pub struct Seen {
    customer: Uuid,
    way: String,
    first: OffsetDateTime,
    last: OffsetDateTime,
}

/// By mailbox and country, which is also the order in which everybody writes them.
type All = BTreeMap<(Uuid, String), Seen>;

fn add(all: &mut All, countries: &Countries, mailbox: Uuid, address: IpAddr, seen: Seen) {
    let Some(country) = countries.of(address) else {
        return;
    };
    all.entry((mailbox, country.to_owned()))
        .and_modify(|one| {
            if seen.first < one.first {
                one.first = seen.first;
                one.way.clone_from(&seen.way);
            }
            one.last = one.last.max(seen.last);
        })
        .or_insert(seen);
}

pub fn of(countries: &Countries, counts: &BTreeMap<Key, Count>) -> All {
    let mut all = All::new();
    for (key, count) in counts {
        if key.result == SignInResult::Ok
            && let Some(address) = key.address
        {
            let seen = Seen {
                customer: count.customer,
                way: key.way.as_str().to_owned(),
                first: count.first,
                last: count.last,
            };
            add(&mut all, countries, key.mailbox, address, seen);
        }
    }
    all
}

/// A country is new for a mailbox the first time, and again after half a year without it. Not
/// with every sign-in: a program that asks for mail each minute writes once an hour.
pub async fn note(tx: &mut SystemTx, all: All) -> Result<(), sqlx::Error> {
    store(tx, all, false).await
}

/// `judged`: known from the log, so nobody is warned.
async fn store(tx: &mut SystemTx, all: All, judged: bool) -> Result<(), sqlx::Error> {
    if all.is_empty() {
        return Ok(());
    }
    macro_rules! column {
        ($pattern:pat => $value:expr) => {
            all.iter().map(|$pattern| $value).collect::<Vec<_>>()
        };
    }
    sqlx::query!(
        "INSERT INTO trace.sign_in_countries AS c
             (mailbox_id, customer_id, country, first_at, last_at, new_at, way, judged)
         SELECT mailbox, customer, country, first_at, last_at, first_at, way, $7
         FROM unnest($1::uuid[], $2::uuid[], $3::text[], $4::timestamptz[], $5::timestamptz[],
                     $6::text[]) AS t (mailbox, customer, country, first_at, last_at, way)
         ON CONFLICT (mailbox_id, country) DO UPDATE SET
             customer_id = excluded.customer_id,
             first_at = least(c.first_at, excluded.first_at),
             last_at = greatest(least(c.last_at, now()), excluded.last_at),
             -- With a wrong clock everything looks long ago.
             (new_at, way, judged) = (SELECT
                 CASE WHEN again THEN excluded.new_at ELSE c.new_at END,
                 CASE WHEN again THEN excluded.way ELSE c.way END,
                 (c.judged AND NOT again) OR excluded.judged
                 FROM (SELECT c.last_at < excluded.first_at - interval '180 days'
                              AND infrastructure.time_is_sure()) x (again))
         WHERE c.last_at < excluded.last_at - interval '1 hour' OR c.first_at > excluded.first_at
            OR c.last_at > now() OR excluded.judged",
        &column!(((mailbox, _), _) => *mailbox),
        &column!((_, seen) => seen.customer),
        &column!(((_, country), _) => country.clone()),
        &column!((_, seen) => seen.first),
        &column!((_, seen) => seen.last),
        &column!((_, seen) => seen.way.clone()),
        judged,
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// What the log of a company knows already, once: otherwise the first weeks after an upgrade
/// would be without warnings, or full of wrong ones. Nobody is warned before.
pub async fn learn(db: &Db, countries: &Countries) -> Result<bool, sqlx::Error> {
    if !countries.known() {
        return Ok(false);
    }
    for _ in 0..AT_ONCE {
        let mut tx = db.begin_system().await?;
        let customer = sqlx::query_scalar!(
            "UPDATE customer.customers SET countries_since = now()
             WHERE id = (SELECT id FROM customer.customers
                         WHERE countries_since IS NULL AND status <> 'deleted'
                         ORDER BY id LIMIT 1 FOR NO KEY UPDATE SKIP LOCKED)
             RETURNING id"
        )
        .fetch_optional(tx.conn())
        .await?;
        let Some(customer) = customer else {
            return Ok(false);
        };
        let rows = sqlx::query!(
            r#"SELECT s.mailbox_id, s.address AS "address!", s.way, min(s.first_at) AS "first!",
                      max(s.last_at) AS "last!"
               FROM trace.sign_ins s JOIN mail.mailboxes m ON m.id = s.mailbox_id
               WHERE s.customer_id = $1 AND s.result = 'ok' AND s.address IS NOT NULL
                 AND m.status <> 'deleted' AND s.last_at <= now()
               GROUP BY 1, 2, 3"#,
            customer
        )
        .fetch_all(tx.conn())
        .await?;
        let mut all = All::new();
        for row in rows {
            let seen = Seen {
                customer,
                way: row.way,
                first: row.first,
                last: row.last,
            };
            add(&mut all, countries, row.mailbox_id, row.address.ip(), seen);
        }
        store(&mut tx, all, true).await?;
        tx.commit().await?;
    }
    Ok(true)
}

pub async fn forget(db: &Db) -> Result<(), sqlx::Error> {
    let mut tx = db.begin_system().await?;
    sqlx::query!(
        "DELETE FROM trace.sign_in_countries WHERE (mailbox_id, country) IN (
             SELECT mailbox_id, country FROM trace.sign_in_countries
             WHERE last_at < now() - interval '1 year' AND (SELECT infrastructure.time_is_sure())
             LIMIT $1)",
        MOST_OLD
    )
    .execute(tx.conn())
    .await?;
    tx.commit().await
}
