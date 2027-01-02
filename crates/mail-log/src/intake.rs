//! Takes the reports of a mail server into the database.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    net::IpAddr,
    sync::{Arc, LazyLock},
};

use ipnetwork::IpNetwork;
use resellermail_countries::Countries;
use resellermail_crypto::sha256;
use resellermail_mail_engine::{HiddenName, id_text};
use resellermail_metrics::Counters;
use resellermail_rbac::{Db, SystemTx};
use time::{Date, Duration, OffsetDateTime};
use uuid::Uuid;

use crate::{
    event::{self, Event},
    fate::{Fate, Reason, State, Why},
    make_days,
    people::{self, Count, Key, MOST_ADDRESSES, SignInResult, Unknown},
    refused, seen,
    story::{
        Direction, Directory, Holder, List, Named, Place, Row, STEPS, Story, queue_id_of, time_of,
    },
};

/// Each mail server reports its own figures every five minutes, however quiet it is. So this
/// long without anything means that reports were lost.
const QUIET: Duration = Duration::minutes(11);
/// The signature of a report has no time, and we remember one for a day. Sign-ins of an older
/// one are not added, as somebody could have recorded it.
const OLDEST: Duration = Duration::hours(23);
/// Of a mailbox and day with the right password: a telephone gets a new one all the time.
const MOST_GOOD_ADDRESSES: usize = 200;
/// Of a day and a domain.
const MOST_UNKNOWN: usize = 200;

static EVENTS: LazyLock<Counters> = LazyLock::new(|| {
    Counters::new(
        "resellermail_mail_log_events_total",
        "Events of the mail servers for the mail log: taken in, or repeated",
        &["result"],
    )
});

#[derive(Debug, thiserror::Error)]
pub enum IngestError {
    #[error("not a batch of events")]
    Format,
    #[error("the mail server is not registered yet")]
    UnknownNode,
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
}

/// What became of a batch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Taken {
    pub events: usize,
    /// Rows about mail that are new or changed.
    pub rows: usize,
    pub sign_ins: usize,
    /// The whole batch was here before.
    pub repeated: bool,
}

/// Takes one batch in one transaction, and the batches of one mail server one after another.
pub async fn take(
    db: &Db,
    countries: &Countries,
    node: &str,
    body: &[u8],
) -> Result<Taken, IngestError> {
    let events = event::read(body).ok_or(IngestError::Format)?;
    let days = days(&events);
    let now = OffsetDateTime::now_utc();
    let mut tx = db.begin_system().await?;
    let mut writable = writable(&mut tx, &days).await?;
    if days.iter().any(|day| !writable.contains(day)) {
        // The worker that makes the tables has been away. A day that is too old stays closed.
        drop(tx);
        make_days(db).await?;
        tx = db.begin_system().await?;
        writable = self::writable(&mut tx, &days).await?;
    }
    let node = sqlx::query_scalar!(
        "SELECT id FROM infrastructure.mail_nodes WHERE name = $1",
        node
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(IngestError::UnknownNode)?;
    note_gap(&mut tx, node, &events, now).await?;
    let digest = sha256(body);
    let new = sqlx::query!(
        "INSERT INTO trace.batches (mail_node_id, digest) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        node,
        &digest
    )
    .execute(tx.conn())
    .await?;
    let count = u32::try_from(events.len()).unwrap_or(u32::MAX);
    if new.rows_affected() == 0 {
        tx.commit().await?;
        EVENTS.add_many(&["repeated"], count);
        return Ok(Taken {
            events: events.len(),
            repeated: true,
            ..Taken::default()
        });
    }
    // Everything is found by its key. A guess that reads a whole day instead would be slow.
    sqlx::query!(
        "SELECT set_config(name, 'off', true)
         FROM unnest(ARRAY['enable_seqscan', 'enable_hashjoin', 'enable_mergejoin']) name"
    )
    .fetch_all(tx.conn())
    .await?;
    let known = look_up(&mut tx, node, &events).await?;
    let rows = tell(&mut tx, node, &events, &known, &writable).await?;
    let recent: Vec<Event> = events
        .iter()
        .filter(|event| event.at > now - OLDEST)
        .cloned()
        .collect();
    let people::SignIns {
        counts: mut sign_ins,
        taken_back,
        wrong_networks,
        refused_addresses,
    } = people::sign_ins(&recent, &known, now);
    sign_ins.retain(|key, _| writable.contains(&key.day));
    let added = sign_ins.len();
    refused::take_back(&mut tx, countries, taken_back).await?;
    refused::count(&mut tx, wrong_networks).await?;
    refused::count_addresses(&mut tx, refused_addresses).await?;
    seen::note(&mut tx, seen::of(countries, &sign_ins)).await?;
    store_sign_ins(&mut tx, sign_ins).await?;
    let mut unknown = people::unknown(&recent, &known, now);
    unknown.retain(|key, _| writable.contains(&key.day));
    store_unknown(&mut tx, unknown).await?;
    tx.commit().await?;
    EVENTS.add_many(&["taken"], count);
    Ok(Taken {
        events: events.len(),
        rows,
        sign_ins: added,
        repeated: false,
    })
}

fn queue_ids(events: &[Event]) -> BTreeSet<u64> {
    events
        .iter()
        .filter_map(|event| event.data.queue_id())
        .collect()
}

fn days(events: &[Event]) -> Vec<Date> {
    let messages = queue_ids(events).into_iter().filter_map(time_of);
    let days: BTreeSet<Date> = messages
        .chain(events.iter().map(|event| event.at))
        .map(|time| time.to_utc().date())
        .collect();
    days.into_iter().collect()
}

async fn writable(tx: &mut SystemTx, days: &[Date]) -> Result<HashSet<Date>, sqlx::Error> {
    let days = sqlx::query_scalar!(r#"SELECT day AS "day!" FROM trace.has_days($1) day"#, days)
        .fetch_all(tx.conn())
        .await?;
    Ok(days.into_iter().collect())
}

/// Also lets the batches of one mail server wait for each other.
async fn note_gap(
    tx: &mut SystemTx,
    node: Uuid,
    events: &[Event],
    now: OffsetDateTime,
) -> Result<(), sqlx::Error> {
    let times = || events.iter().map(|event| event.at.min(now));
    let (Some(first), Some(last)) = (times().min(), times().max()) else {
        return Ok(());
    };
    let known = sqlx::query!(
        "INSERT INTO trace.servers AS s (mail_node_id, since, last_at) VALUES ($1, $2, $2)
         ON CONFLICT (mail_node_id) DO UPDATE SET last_at = least(s.last_at, now())
         RETURNING last_at",
        node,
        first
    )
    .fetch_one(tx.conn())
    .await?
    .last_at;
    // A server that starts has lost what it had not reported yet. It says so itself, also if it
    // was away for a moment only. Rather a gap too many: usually nothing was lost.
    let started = events
        .iter()
        .filter(|event| event.kind == "server.startup")
        .map(|event| event.at.min(now))
        .max();
    let lost = events
        .iter()
        .filter(|event| {
            event.kind == "telemetry.webhook-error"
                && event.data.details.as_deref().is_some_and(|details| {
                    ["discarded", "Discarded"]
                        .iter()
                        .any(|word| details.contains(word))
                })
        })
        .map(|event| event.at.min(now))
        .max();
    let quiet = Some(first).filter(|first| *first - known > QUIET);
    let gap = quiet.max(started.max(lost).filter(|at| *at > known));
    if let Some(end) = gap {
        sqlx::query!(
            "INSERT INTO trace.gaps AS g (mail_node_id, from_at, to_at) VALUES ($1, $2, $3)
             ON CONFLICT (mail_node_id, from_at) DO UPDATE SET to_at = greatest(g.to_at, excluded.to_at)",
            node,
            known,
            end
        )
        .execute(tx.conn())
        .await?;
        tracing::warn!(%node, from = %known, to = %end, "the mail log has a gap");
    }
    sqlx::query!(
        "UPDATE trace.servers SET last_at = greatest(last_at, $2) WHERE mail_node_id = $1",
        node,
        last
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// `name+tag@domain` is delivered to `name@domain`.
fn split(address: &str) -> Option<(&str, &str)> {
    let (local, domain) = address.rsplit_once('@')?;
    Some((
        local.split_once('+').map_or(local, |(name, _)| name),
        domain,
    ))
}

async fn look_up(
    tx: &mut SystemTx,
    node: Uuid,
    events: &[Event],
) -> Result<Directory, sqlx::Error> {
    let numbers: BTreeSet<u64> = events
        .iter()
        .filter_map(|event| event.data.account_id)
        .collect();
    let by_text: HashMap<String, u64> = numbers.iter().map(|n| (id_text(*n), *n)).collect();
    let texts: Vec<String> = by_text.keys().cloned().collect();
    let accounts = sqlx::query!(
        r#"SELECT m.engine_id AS "engine_id!", m.id, m.customer_id, m.domain_id,
                  m.release_requested_at IS NOT NULL AS "closed!" FROM mail.mailboxes m
           JOIN mail.domains d ON d.id = m.domain_id
           WHERE d.mail_node_id = $1 AND m.engine_id = ANY($2) AND m.status <> 'deleted'"#,
        node,
        &texts
    )
    .fetch_all(tx.conn())
    .await?;
    let closed = accounts.iter().filter(|row| row.closed);
    let closed = closed.filter_map(|row| by_text.get(&row.engine_id).copied());
    let closed = closed.collect();
    let missing: Vec<String> = texts
        .iter()
        .filter(|text| !accounts.iter().any(|row| row.engine_id == **text))
        .cloned()
        .collect();
    let moving = if missing.is_empty() {
        Vec::new()
    } else {
        // A domain changes its server in our tables a moment after its mail does. And reports of
        // the old server can come late; an hour later its numbers may belong to others.
        sqlx::query!(
            r#"SELECT CASE WHEN v.target_node_id = $1 THEN i.target_engine_id
                           ELSE i.source_engine_id END AS "engine_id!",
                      m.id, m.customer_id, m.domain_id
               FROM infrastructure.mail_moves v
               JOIN infrastructure.mail_move_items i ON i.move_id = v.id AND i.kind = 'mailbox'
               JOIN mail.mailboxes m ON m.id = i.item_id AND m.status <> 'deleted'
               WHERE v.target_node_id = $1 AND v.status = 'redirecting'
                     AND i.target_engine_id = ANY($2)
                  OR v.source_node_id = $1 AND v.status = 'opened'
                     AND v.opened_at > now() - interval '1 hour' AND i.source_engine_id = ANY($2)"#,
            node,
            &missing
        )
        .fetch_all(tx.conn())
        .await?
    };
    let moving = moving
        .into_iter()
        .map(|row| (row.engine_id, row.id, row.customer_id, row.domain_id));
    let accounts = accounts
        .into_iter()
        .map(|row| (row.engine_id, row.id, row.customer_id, row.domain_id))
        .chain(moving)
        .filter_map(|(engine_id, id, customer, domain)| {
            let holder = Holder {
                id,
                customer,
                domain,
            };
            Some((*by_text.get(&engine_id)?, holder))
        })
        .collect();

    let addresses: BTreeSet<String> = events
        .iter()
        .flat_map(|event| {
            let data = &event.data;
            let asked_for = data.recipients().filter_map(|to| people::asked_for(&to));
            data.recipients().chain(data.sender()).chain(asked_for)
        })
        .collect();
    let names: BTreeSet<&str> = addresses
        .iter()
        .filter_map(|address| split(address).map(|(_, domain)| domain))
        .collect();
    let names: Vec<String> = names.into_iter().map(str::to_owned).collect();
    let domains = sqlx::query!(
        // Also those that arrive at this moment, and those that have left and whose mail is passed on.
        r#"SELECT d.id, d.name, d.customer_id,
                  d.mail_node_id IS DISTINCT FROM $1 AND v.target_node_id IS DISTINCT FROM $1 AS "left!"
           FROM mail.domains d
           LEFT JOIN infrastructure.mail_moves v ON v.domain_id = d.id
               AND (v.target_node_id = $1 AND v.status = 'redirecting'
                    OR v.source_node_id = $1 AND v.status = 'opened')
           WHERE d.name = ANY($2) AND d.status <> 'deleted'
             AND (d.mail_node_id = $1 OR v.id IS NOT NULL)"#,
        node,
        &names
    )
    .fetch_all(tx.conn())
    .await?;
    let ours: HashMap<&str, _> = domains.iter().map(|row| (row.name.as_str(), row)).collect();
    let mut asked = (Vec::new(), Vec::new(), Vec::new());
    for address in &addresses {
        if let Some((local, domain)) = split(address)
            && let Some(domain) = ours.get(domain)
        {
            asked.0.push(address.clone());
            asked.1.push(local.to_owned());
            asked.2.push(domain.id);
        }
    }
    let first = events.iter().map(|event| event.at).min();
    // Every row of an address counts: aliases, and names in a second domain. That one follows
    // its main domain also for names that nobody has.
    let found = sqlx::query!(
        // Each name by itself first. In the condition of the last join, the function would be
        // called for every pair of a name and a mailbox, and no index could help.
        r#"WITH names AS MATERIALIZED (
               SELECT t.name, t.before, a.forwarder_id,
                      coalesce(t.before, a.mailbox_id, d.catch_all_mailbox_id,
                               main.catch_all_mailbox_id) AS holder
               -- A report can come late. Then somebody else can have the address by now.
               FROM (SELECT name, local, domain, mail.holder_before(domain, local, $4) AS before
                     FROM unnest($1::text[], $2::text[], $3::uuid[]) AS u (name, local, domain)
                     OFFSET 0) t
               LEFT JOIN mail.addresses a ON a.domain_id = t.domain AND a.local_part = t.local
               LEFT JOIN mail.domains d ON d.id = t.domain AND a.domain_id IS NULL
               LEFT JOIN mail.domains main ON main.id = d.main_domain_id)
           SELECT n.name AS "name!", CASE WHEN n.before IS NULL THEN n.forwarder_id END AS forwarder_id,
                  m.id AS "mailbox?", m.customer_id AS "customer?", m.domain_id AS "domain?"
           FROM names n LEFT JOIN mail.mailboxes m ON m.id = n.holder"#,
        &asked.0,
        &asked.1,
        &asked.2,
        first
    )
    .fetch_all(tx.conn())
    .await?;
    // Lists come under a hidden name, which nobody else may see.
    let by_hidden: BTreeMap<Uuid, &String> = addresses
        .iter()
        .filter_map(|address| Some((HiddenName::of(address)?.value(), address)))
        .collect();
    let hidden_names: Vec<Uuid> = by_hidden.keys().copied().collect();
    let by_hidden: BTreeMap<Uuid, &String> = sqlx::query!(
        "SELECT id, hidden_name FROM mail.mail_forwarders WHERE kind = 'list' AND hidden_name = ANY($1)",
        &hidden_names
    )
    .fetch_all(tx.conn())
    .await?
    .into_iter()
    .filter_map(|row| Some((row.id, *by_hidden.get(&row.hidden_name)?)))
    .collect();
    let mut forwarders: BTreeSet<Uuid> = found.iter().filter_map(|row| row.forwarder_id).collect();
    forwarders.extend(by_hidden.keys());
    let lists = lists(tx, node, &forwarders.into_iter().collect::<Vec<_>>()).await?;
    let mut hidden = HashMap::new();
    let mut places = HashMap::new();
    for (id, address) in by_hidden {
        if let Some((name, list)) = lists.get(&id) {
            hidden.insert(address.clone(), name.clone());
            places.insert(name.clone(), Place::List(Arc::clone(list)));
        }
    }
    let has_left = |address: &str| {
        split(address)
            .and_then(|(_, domain)| ours.get(domain))
            .is_some_and(|domain| domain.left)
    };
    let mut left = HashMap::new();
    let found = found.into_iter().filter_map(|row| {
        let place = match (row.forwarder_id, row.mailbox) {
            (Some(id), _) => Place::List(Arc::clone(&lists.get(&id)?.1)),
            (None, Some(id)) => Place::Mailbox(Holder {
                id,
                customer: row.customer?,
                domain: row.domain?,
            }),
            (None, None) => return None,
        };
        if has_left(&row.name) {
            if let Place::Mailbox(holder) = place {
                left.insert(row.name, holder);
            }
            return None;
        }
        Some((row.name, place))
    });
    places.extend(found);
    follow(tx, node, &mut places).await?;
    let domains = domains
        .into_iter()
        .filter(|row| !row.left)
        .map(|row| (row.name, (row.id, row.customer_id)))
        .collect();
    Ok(Directory {
        accounts,
        closed,
        places,
        left,
        domains,
        hidden,
    })
}

/// Adds the forwarding addresses and lists to which those in `places` lead. The mail server
/// goes through all of them at once, and only names who is behind the last.
async fn follow(
    tx: &mut SystemTx,
    node: Uuid,
    places: &mut HashMap<String, Place>,
) -> Result<(), sqlx::Error> {
    for _ in 0..STEPS {
        let next: BTreeSet<&String> = places
            .values()
            .filter_map(|place| match place {
                Place::List(list) => Some(&list.destinations),
                Place::Mailbox(_) => None,
            })
            .flatten()
            .filter(|to| !places.contains_key(*to))
            .collect();
        let (mut to, mut local, mut domain) = (Vec::new(), Vec::new(), Vec::new());
        for address in next {
            if let Some((name, at)) = split(address) {
                to.push(address.clone());
                local.push(name.to_owned());
                domain.push(at.to_owned());
            }
        }
        if to.is_empty() {
            break;
        }
        let found = sqlx::query!(
            r#"SELECT t.address AS "address!", a.forwarder_id AS "forwarder!"
               FROM unnest($1::text[], $2::text[], $3::text[]) AS t (address, local, domain)
               JOIN mail.domains d ON d.name = t.domain AND d.status <> 'deleted'
                   AND (d.mail_node_id = $4 OR EXISTS (
                 SELECT 1 FROM infrastructure.mail_moves v WHERE v.domain_id = d.id
                   AND v.target_node_id = $4 AND v.status = 'redirecting'))
               JOIN mail.addresses a ON a.domain_id = d.id AND a.local_part = t.local
               WHERE a.forwarder_id IS NOT NULL"#,
            &to,
            &local,
            &domain,
            node
        )
        .fetch_all(tx.conn())
        .await?;
        if found.is_empty() {
            break;
        }
        let ids: Vec<Uuid> = found.iter().map(|row| row.forwarder).collect();
        let lists = lists(tx, node, &ids).await?;
        for row in found {
            if let Some((_, list)) = lists.get(&row.forwarder) {
                places.insert(row.address, Place::List(Arc::clone(list)));
            }
        }
    }
    Ok(())
}

/// By ID, with the address.
async fn lists(
    tx: &mut SystemTx,
    node: Uuid,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, (String, Arc<List>)>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT f.id, f.customer_id, f.domain_id, f.everyone, f.destinations,
                  f.local_part || '@' || d.name AS "address!",
                  ARRAY(SELECT l.mailbox_id FROM mail.list_members l
                        JOIN mail.mailboxes m ON m.id = l.mailbox_id AND m.status = 'active'
                        WHERE l.forwarder_id = f.id) AS "members!"
           FROM mail.mail_forwarders f JOIN mail.domains d ON d.id = f.domain_id
           WHERE f.id = ANY($1) AND f.status <> 'deleted'
             -- Also of a domain that arrives here at this moment.
             AND (d.mail_node_id = $2 OR EXISTS (
                 SELECT 1 FROM infrastructure.mail_moves v WHERE v.domain_id = d.id
                   AND v.target_node_id = $2 AND v.status = 'redirecting'))"#,
        ids,
        node
    )
    .fetch_all(tx.conn())
    .await?;
    let lists = rows.into_iter().map(|row| {
        let list = List {
            id: row.id,
            customer: row.customer_id,
            members: row.members.into_iter().collect(),
            destinations: row
                .destinations
                .iter()
                .map(|to| to.to_lowercase())
                .collect(),
            everyone: row.everyone.then_some(row.domain_id),
        };
        (row.id, (row.address, Arc::new(list)))
    });
    Ok(lists.collect())
}

const fn signed(id: u64) -> i64 {
    i64::from_ne_bytes(id.to_ne_bytes())
}

const fn unsigned(id: i64) -> u64 {
    u64::from_ne_bytes(id.to_ne_bytes())
}

/// Reads what is known about the messages, adds what the reports say, and writes what changed.
async fn tell(
    tx: &mut SystemTx,
    node: Uuid,
    events: &[Event],
    known: &Directory,
    writable: &HashSet<Date>,
) -> Result<usize, sqlx::Error> {
    let ids = queue_ids(events);
    let day_of = |queue_id: u64| {
        time_of(queue_id)
            .map(|time| time.date())
            .filter(|day| writable.contains(day))
    };
    let rows = stored_rows(tx, node, &ids, day_of).await?;
    let numbers: Vec<i64> = ids.iter().map(|id| signed(*id)).collect();
    let unproven = sqlx::query!(
        "SELECT queue_id, recipient, result FROM trace.unproven
         WHERE mail_node_id = $1 AND queue_id = ANY($2)",
        node,
        &numbers
    )
    .fetch_all(tx.conn())
    .await?;
    let unproven = unproven
        .into_iter()
        .filter_map(|row| {
            let fate: Fate = serde_json::from_value(row.result).ok()?;
            Some(((unsigned(row.queue_id), row.recipient), fate))
        })
        .collect();
    let mut story = Story::new(
        node,
        known,
        rows,
        unproven,
        stored_lists(tx, node, events).await?,
    );
    story.tell(events);
    store_rows(tx, node, &story, day_of).await?;
    store_helpers(tx, node, &story).await?;
    Ok(story.changed.len())
}

async fn stored_rows(
    tx: &mut SystemTx,
    node: Uuid,
    ids: &BTreeSet<u64>,
    day_of: impl Fn(u64) -> Option<Date>,
) -> Result<BTreeMap<Uuid, Row>, sqlx::Error> {
    let (mut days, mut first, mut last) = (Vec::new(), Vec::new(), Vec::new());
    for id in ids {
        if let Some(day) = day_of(*id) {
            days.push(day);
            first.push(Uuid::from_u64_pair(*id, 0));
            last.push(Uuid::from_u64_pair(*id, u64::MAX));
        }
    }
    let rows = sqlx::query!(
        "SELECT d.id, d.customer_id, d.holder_id, d.direction, d.sender, d.recipient, d.list,
                d.automatic, d.state, d.changed_at, d.next_try, d.size, d.other_server, d.reason,
                d.code, d.answer
         FROM unnest($1::date[], $2::uuid[], $3::uuid[]) AS q (day, first, last)
         -- OFFSET 0: looks for one message after the other. As a plain join PostgreSQL reads all
         -- days instead, for every batch.
         CROSS JOIN LATERAL (SELECT * FROM trace.deliveries a
                             WHERE a.day = q.day AND a.id BETWEEN q.first AND q.last OFFSET 0) d
         WHERE d.mail_node_id = $4",
        &days,
        &first,
        &last,
        node
    )
    .fetch_all(tx.conn())
    .await?;
    let rows = rows.into_iter().filter_map(|row| {
        let fate = Fate {
            at: row.changed_at,
            state: State::parse(&row.state)?,
            next_try: row.next_try,
            other_server: row.other_server,
            why: row
                .reason
                .as_deref()
                .and_then(Reason::parse)
                .map(|reason| Why {
                    at: row.changed_at,
                    reason,
                    code: row.code,
                    answer: row.answer,
                }),
        };
        let story = Row {
            customer: row.customer_id,
            holder: row.holder_id,
            direction: Direction::parse(&row.direction)?,
            sender: row.sender,
            recipient: row.recipient,
            list: row.list,
            automatic: row.automatic,
            size: row.size,
            fate,
        };
        Some((row.id, story))
    });
    Ok(rows.collect())
}

async fn stored_lists(
    tx: &mut SystemTx,
    node: Uuid,
    events: &[Event],
) -> Result<HashMap<i64, Vec<Named>>, sqlx::Error> {
    let queued = events
        .iter()
        .filter(|event| event.kind.starts_with("queue."));
    let spans: BTreeSet<i64> = queued.filter_map(|event| event.data.span()).collect();
    let spans: Vec<i64> = spans.into_iter().collect();
    let rows = sqlx::query!(
        "SELECT span_id, address, at FROM trace.lists_written_to
         WHERE mail_node_id = $1 AND span_id = ANY($2)
           AND (span_id <> 0 OR at > now() - interval '1 hour') ORDER BY at",
        node,
        &spans
    )
    .fetch_all(tx.conn())
    .await?;
    let mut lists: HashMap<i64, Vec<Named>> = HashMap::new();
    for row in rows {
        lists
            .entry(row.span_id)
            .or_default()
            .push((row.at, row.address));
    }
    Ok(lists)
}

async fn store_rows(
    tx: &mut SystemTx,
    node: Uuid,
    story: &Story<'_>,
    day_of: impl Fn(u64) -> Option<Date>,
) -> Result<(), sqlx::Error> {
    // In the order of the keys, as everybody who writes several rows.
    let rows: Vec<(Uuid, Date, &Row)> = story
        .changed
        .iter()
        .filter_map(|id| Some((*id, day_of(queue_id_of(*id))?, story.rows.get(id)?)))
        .collect();
    macro_rules! column {
        ($pattern:pat => $value:expr) => {
            rows.iter().map(|$pattern| $value).collect::<Vec<_>>()
        };
    }
    let why = |row: &Row| row.fate.why.clone();
    sqlx::query!(
        "INSERT INTO trace.deliveries (day, id, mail_node_id, customer_id, holder_id, direction,
             sender, recipient, list, automatic, state, changed_at, next_try, size, other_server,
             reason, code, answer)
         SELECT day, id, $1, customer_id, holder_id, direction, sender, recipient, list, automatic,
                state, changed_at, next_try, size, other_server, reason, code, answer
         FROM unnest($2::date[], $3::uuid[], $4::uuid[], $5::uuid[], $6::text[], $7::text[],
                     $8::text[], $9::text[], $10::boolean[], $11::text[], $12::timestamptz[],
                     $13::timestamptz[], $14::bigint[], $15::boolean[], $16::text[],
                     $17::smallint[], $18::text[])
              AS t (day, id, customer_id, holder_id, direction, sender, recipient, list, automatic,
                    state, changed_at, next_try, size, other_server, reason, code, answer)
         ON CONFLICT (day, id) DO UPDATE SET sender = excluded.sender,
             recipient = excluded.recipient, automatic = excluded.automatic, state = excluded.state,
             changed_at = excluded.changed_at, next_try = excluded.next_try, size = excluded.size,
             other_server = excluded.other_server, reason = excluded.reason, code = excluded.code,
             answer = excluded.answer",
        node,
        &column!((_, day, _) => *day),
        &column!((id, ..) => *id),
        &column!((.., row) => row.customer),
        &column!((.., row) => row.holder),
        &column!((.., row) => row.direction.as_str().to_owned()),
        &column!((.., row) => row.sender.clone()) as &[Option<String>],
        &column!((.., row) => row.recipient.clone()),
        &column!((.., row) => row.list.clone()) as &[Option<String>],
        &column!((.., row) => row.automatic),
        &column!((.., row) => row.fate.state.as_str().to_owned()),
        &column!((.., row) => row.fate.at),
        &column!((.., row) => row.fate.next_try) as &[Option<OffsetDateTime>],
        &column!((.., row) => row.size) as &[Option<i64>],
        &column!((.., row) => row.fate.other_server) as &[Option<bool>],
        &column!((.., row) => why(row).map(|why| why.reason.as_str().to_owned()))
            as &[Option<String>],
        &column!((.., row) => why(row).and_then(|why| why.code)) as &[Option<i16>],
        &column!((.., row) => why(row).and_then(|why| why.answer)) as &[Option<String>],
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

async fn store_helpers(
    tx: &mut SystemTx,
    node: Uuid,
    story: &Story<'_>,
) -> Result<(), sqlx::Error> {
    let (mut spans, mut addresses, mut times) = (Vec::new(), Vec::new(), Vec::new());
    for (span, at, address) in story.lists() {
        spans.push(span);
        addresses.push(address.to_owned());
        times.push(*at);
    }
    sqlx::query!(
        "INSERT INTO trace.lists_written_to (mail_node_id, span_id, address, at)
         SELECT $1, span, address, at FROM unnest($2::bigint[], $3::text[], $4::timestamptz[])
              AS t (span, address, at) ON CONFLICT DO NOTHING",
        node,
        &spans,
        &addresses,
        &times
    )
    .execute(tx.conn())
    .await?;
    let (mut ids, mut to, mut times, mut results) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (key, fate) in &story.unproven {
        if !story.proven.contains(key)
            && let Ok(result) = serde_json::to_value(fate)
        {
            ids.push(signed(key.0));
            to.push(key.1.clone());
            times.push(fate.at);
            results.push(result);
        }
    }
    sqlx::query!(
        "INSERT INTO trace.unproven (mail_node_id, queue_id, recipient, at, result)
         SELECT $1, id, recipient, at, result
         FROM unnest($2::bigint[], $3::text[], $4::timestamptz[], $5::jsonb[])
              AS t (id, recipient, at, result)
         ON CONFLICT (mail_node_id, queue_id, recipient) DO UPDATE SET at = excluded.at, result = excluded.result",
        node,
        &ids,
        &to,
        &times,
        &results
    )
    .execute(tx.conn())
    .await?;
    let (ids, to): (Vec<i64>, Vec<String>) = story
        .proven
        .iter()
        .map(|(id, to)| (signed(*id), to.clone()))
        .unzip();
    sqlx::query!(
        "DELETE FROM trace.unproven u USING unnest($2::bigint[], $3::text[]) AS t (id, recipient)
         WHERE u.mail_node_id = $1 AND u.queue_id = t.id AND u.recipient = t.recipient",
        node,
        &ids,
        &to
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

async fn store_sign_ins(
    tx: &mut SystemTx,
    counts: BTreeMap<Key, Count>,
) -> Result<(), sqlx::Error> {
    if counts.is_empty() {
        return Ok(());
    }
    let mailboxes: BTreeSet<Uuid> = counts.keys().map(|key| key.mailbox).collect();
    let days: BTreeSet<Date> = counts.keys().map(|key| key.day).collect();
    let stored = sqlx::query!(
        r#"SELECT DISTINCT mailbox_id, day, result = 'ok' AS "good!", address AS "address!"
           FROM trace.sign_ins
           WHERE mailbox_id = ANY($1) AND day = ANY($2) AND address IS NOT NULL"#,
        &mailboxes.into_iter().collect::<Vec<_>>(),
        &days.into_iter().collect::<Vec<_>>()
    )
    .fetch_all(tx.conn())
    .await?;
    let mut seen: HashMap<(Uuid, Date, bool), HashSet<IpAddr>> = HashMap::new();
    for row in stored {
        let of = (row.mailbox_id, row.day, row.good);
        seen.entry(of).or_default().insert(row.address.ip());
    }
    let mut kept: BTreeMap<Key, Count> = BTreeMap::new();
    for (mut key, count) in counts {
        if let Some(address) = key.address {
            let good = key.result == SignInResult::Ok;
            let most = if good {
                MOST_GOOD_ADDRESSES
            } else {
                MOST_ADDRESSES
            };
            let seen = seen.entry((key.mailbox, key.day, good)).or_default();
            if seen.len() < most {
                seen.insert(address);
            } else if !seen.contains(&address) {
                key.address = None;
            }
        }
        kept.entry(key)
            .and_modify(|sum| {
                sum.count += count.count;
                sum.first = sum.first.min(count.first);
                sum.last = sum.last.max(count.last);
            })
            .or_insert(count);
    }
    let counts: Vec<(Key, Count)> = kept.into_iter().collect();
    macro_rules! column {
        ($pattern:pat => $value:expr) => {
            counts.iter().map(|$pattern| $value).collect::<Vec<_>>()
        };
    }
    sqlx::query!(
        "INSERT INTO trace.sign_ins AS s (day, mailbox_id, customer_id, way, result, address,
             app_password, count, first_at, last_at)
         SELECT * FROM unnest($1::date[], $2::uuid[], $3::uuid[], $4::text[], $5::text[], $6::inet[],
                              $7::text[], $8::integer[], $9::timestamptz[], $10::timestamptz[])
         ON CONFLICT (day, mailbox_id, way, result, address, app_password) DO UPDATE SET
             count = s.count + excluded.count, first_at = least(s.first_at, excluded.first_at),
             last_at = greatest(s.last_at, excluded.last_at)",
        &column!((key, _) => key.day),
        &column!((key, _) => key.mailbox),
        &column!((_, count) => count.customer),
        &column!((key, _) => key.way.as_str().to_owned()),
        &column!((key, _) => key.result.as_str().to_owned()),
        &column!((key, _) => key.address.map(IpNetwork::from)) as &[Option<IpNetwork>],
        &column!((key, _) => key.app_password.clone()) as &[Option<String>],
        &column!((_, count) => count.count),
        &column!((_, count) => count.first),
        &column!((_, count) => count.last),
    )
    .execute(tx.conn())
    .await?;
    let good = || {
        counts
            .iter()
            .filter(|(key, _)| key.result == SignInResult::Ok)
    };
    // Not with every sign-in of a program that asks for mail each minute.
    sqlx::query!(
        "INSERT INTO trace.last_sign_ins AS l (mailbox_id, way, customer_id, at)
         SELECT mailbox, way, customer, max(at)
         FROM unnest($1::uuid[], $2::text[], $3::uuid[], $4::timestamptz[]) AS t (mailbox, way, customer, at)
         GROUP BY 1, 2, 3 ORDER BY 1, 2
         ON CONFLICT (mailbox_id, way) DO UPDATE SET at = excluded.at, customer_id = excluded.customer_id,
             before_at = CASE WHEN l.at > now() THEN l.before_at ELSE l.at END
             WHERE l.at < excluded.at - interval '5 minutes' OR l.at > now()",
        &good().map(|(key, _)| key.mailbox).collect::<Vec<_>>(),
        &good().map(|(key, _)| key.way.as_str().to_owned()).collect::<Vec<_>>(),
        &good().map(|(_, count)| count.customer).collect::<Vec<_>>(),
        &good().map(|(_, count)| count.last).collect::<Vec<_>>()
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

async fn store_unknown(
    tx: &mut SystemTx,
    counts: BTreeMap<Unknown, Count>,
) -> Result<(), sqlx::Error> {
    if counts.is_empty() {
        return Ok(());
    }
    let domains: BTreeSet<Uuid> = counts.keys().map(|key| key.domain).collect();
    let days: BTreeSet<Date> = counts.keys().map(|key| key.day).collect();
    let stored = sqlx::query!(
        "SELECT domain_id, day, address, server FROM trace.unknown_recipients
         WHERE domain_id = ANY($1) AND day = ANY($2)",
        &domains.into_iter().collect::<Vec<_>>(),
        &days.into_iter().collect::<Vec<_>>()
    )
    .fetch_all(tx.conn())
    .await?;
    let mut seen: HashMap<(Uuid, Date), HashSet<Unknown>> = HashMap::new();
    for row in stored {
        let of = Unknown {
            domain: row.domain_id,
            day: row.day,
            address: row.address,
            server: row.server.map(|server| server.ip()),
        };
        seen.entry((of.domain, of.day)).or_default().insert(of);
    }
    // Whoever guesses names must not fill the table.
    let counts: Vec<(Unknown, Count)> = counts
        .into_iter()
        .filter(|(key, _)| {
            let seen = seen.entry((key.domain, key.day)).or_default();
            seen.contains(key) || seen.len() < MOST_UNKNOWN && seen.insert(key.clone())
        })
        .collect();
    macro_rules! column {
        ($pattern:pat => $value:expr) => {
            counts.iter().map(|$pattern| $value).collect::<Vec<_>>()
        };
    }
    sqlx::query!(
        "INSERT INTO trace.unknown_recipients AS u (day, domain_id, customer_id, address, server, count, last_at)
         SELECT * FROM unnest($1::date[], $2::uuid[], $3::uuid[], $4::text[], $5::inet[], $6::integer[],
                              $7::timestamptz[])
         ON CONFLICT (day, domain_id, address, server) DO UPDATE SET count = u.count + excluded.count,
             last_at = greatest(u.last_at, excluded.last_at)",
        &column!((key, _) => key.day),
        &column!((key, _) => key.domain),
        &column!((_, count) => count.customer),
        &column!((key, _) => key.address.clone()),
        &column!((key, _) => key.server.map(IpNetwork::from)) as &[Option<IpNetwork>],
        &column!((_, count) => count.count),
        &column!((_, count) => count.last),
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}
