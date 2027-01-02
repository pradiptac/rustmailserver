//! Counts what the mail servers report about sent mail and sign-ins.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    net::IpAddr,
    sync::LazyLock,
};

use ipnetwork::IpNetwork;
use resellermail_mail_engine::id_text;
use resellermail_metrics::Counters;
use resellermail_rbac::{Db, SystemTx};
use serde::Deserialize;
use time::{Date, Duration, OffsetDateTime, UtcOffset};
use uuid::Uuid;

/// A mail server repeats a batch for an hour at most (`discardAfter`).
const REMEMBER: Duration = Duration::DAY;
/// Older events are left out: the signature has no time, so a recorded batch could be
/// counted again when it is forgotten. One hour less, for the clocks.
const OLDEST: Duration = Duration::hours(23);
/// How long a connection of a mail program is known.
const CONNECTION: Duration = Duration::DAY;
/// A message can be delayed by a month, and is tried for three more days.
const QUEUED_AT_MOST: Duration = Duration::days(40);

static EVENTS: LazyLock<Counters> = LazyLock::new(|| {
    Counters::new(
        "resellermail_abuse_events_total",
        "Events of the mail servers: counted, repeated, or of nobody that the platform knows",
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

#[derive(Deserialize)]
struct Batch {
    events: Vec<Event>,
}

#[derive(Deserialize)]
struct Event {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "createdAt", with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[serde(default)]
    data: Data,
}

/// Only what is counted. Fields of other events can have the same name and another
/// type, so none of them can make the batch invalid.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Data {
    #[serde(deserialize_with = "lenient")]
    account_id: Option<u64>,
    #[serde(deserialize_with = "lenient")]
    span_id: Option<u64>,
    #[serde(deserialize_with = "lenient")]
    queue_id: Option<u64>,
    #[serde(deserialize_with = "lenient")]
    listener_id: Option<String>,
    #[serde(deserialize_with = "lenient")]
    remote_ip: Option<IpAddr>,
    #[serde(deserialize_with = "lenient")]
    from: Option<String>,
    #[serde(deserialize_with = "lenient")]
    to: Option<Recipients>,
    #[serde(deserialize_with = "lenient")]
    expires: Option<Moment>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Recipients {
    One(String),
    Many(Vec<String>),
}

#[derive(Clone, Copy, Deserialize)]
#[serde(transparent)]
struct Moment(#[serde(with = "time::serde::rfc3339")] OffsetDateTime);

fn lenient<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

impl Data {
    fn recipients(&self) -> &[String] {
        match &self.to {
            Some(Recipients::One(one)) => std::slice::from_ref(one),
            Some(Recipients::Many(many)) => many,
            None => &[],
        }
    }

    /// Where a person is. On port 8080, `http`, the address is that of our own processes. The
    /// gateway of the webmail says at the listener `webmail` where a visitor is, and gives its
    /// own private address for what the webmail asks for itself.
    fn network(&self) -> Option<IpNetwork> {
        let listener = self.listener_id.as_deref()?;
        if listener.starts_with("http") {
            return None;
        }
        let address = self.remote_ip?.to_canonical();
        let own = match address {
            IpAddr::V4(address) => address.is_private(),
            IpAddr::V6(address) => address.is_unique_local(),
        };
        network(address).filter(|_| !(own && listener == "webmail"))
    }

    fn is_internal(&self) -> bool {
        self.listener_id
            .as_deref()
            .is_some_and(|name| name.starts_with("http"))
    }

    fn sends(&self) -> bool {
        self.listener_id
            .as_deref()
            .is_some_and(|name| name.starts_with("submission") || name.starts_with("smtp"))
    }
}

/// Networks instead of addresses: enough to see many places, and less about people.
fn network(address: IpAddr) -> Option<IpNetwork> {
    let address = address.to_canonical();
    let prefix = if address.is_ipv4() { 24 } else { 48 };
    let network = IpNetwork::new(address, prefix).ok()?;
    IpNetwork::new(network.network(), prefix).ok()
}

/// `Name+tag@Domain` is delivered as, and sent by, `name@domain`.
pub(crate) fn split(address: &str) -> Option<(String, String)> {
    // PostgreSQL refuses a NUL, and with it the whole batch, which would come again and again.
    if address.contains(char::is_control) {
        return None;
    }
    let (local, domain) = address.trim_matches(['<', '>']).rsplit_once('@')?;
    let local = local.split_once('+').map_or(local, |(name, _)| name);
    Some((local.to_lowercase(), domain.to_lowercase()))
}

fn domain_of(address: &str) -> Option<String> {
    split(address).map(|(_, domain)| domain)
}

fn hour_of(time: OffsetDateTime) -> OffsetDateTime {
    let seconds = time.unix_timestamp();
    OffsetDateTime::from_unix_timestamp(seconds - seconds.rem_euclid(3600)).unwrap_or(time)
}

#[derive(Clone, Copy)]
struct Owner {
    mailbox: Uuid,
    customer: Uuid,
}

#[derive(Default)]
struct Counts {
    messages: i32,
    recipients: i32,
    outside: i32,
    refused: i32,
    unknown: i32,
    limited: i32,
    sign_ins: i32,
    failed_sign_ins: i32,
}

/// What became of a batch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Taken {
    pub counted: u32,
    /// Counted before, or too old to know.
    pub repeated: u32,
    /// Of an account or sender that the platform does not know.
    pub unknown: u32,
}

struct Found {
    /// By the ID of the account on this server.
    accounts: HashMap<String, Owner>,
    /// Of these, the ones whose address was given away.
    closed: HashSet<String>,
    /// By the sender as in the event.
    senders: HashMap<String, Owner>,
    /// Domains of the platform among the recipients.
    ours: HashSet<String>,
}

/// Takes the figures of one batch in one transaction. A repeated event counts nothing.
pub async fn take(db: &Db, node: &str, body: &[u8]) -> Result<Taken, IngestError> {
    let batch: Batch = serde_json::from_slice(body).map_err(|_| IngestError::Format)?;
    let now = OffsetDateTime::now_utc();
    let mut tx = db.begin_system().await?;
    let node = sqlx::query_scalar!(
        "SELECT id FROM infrastructure.mail_nodes WHERE name = $1",
        node
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(IngestError::UnknownNode)?;
    let all = u32::try_from(batch.events.len()).unwrap_or(u32::MAX);
    let recent = batch.events.into_iter();
    let recent = recent.filter(|event| event.created_at > now - OLDEST);
    let events = unseen(&mut tx, node, recent.collect(), now).await?;
    if events.is_empty() {
        EVENTS.add_many(&["repeated"], all);
        return Ok(Taken {
            repeated: all,
            ..Taken::default()
        });
    }
    let mut taken = Taken {
        repeated: all.saturating_sub(u32::try_from(events.len()).unwrap_or(u32::MAX)),
        ..Taken::default()
    };
    let found = find(&mut tx, node, &events).await?;
    remember_connections(&mut tx, node, &events, &found, now).await?;
    let connections = known_connections(&mut tx, node, &events).await?;
    // Whoever writes as a shared mailbox signs in as himself. So he is counted, and not all
    // who use that mailbox. The webmail names no connection: there it is the sender.
    let sent_by = |data: &Data| {
        let connection = data.span_id.and_then(|id| connections.get(&number(id)));
        let sender = || found.senders.get(data.from.as_ref()?);
        connection.or_else(sender).copied()
    };
    remember_messages(&mut tx, node, &events, sent_by, now).await?;
    let messages = known_messages(&mut tx, node, &events).await?;

    let mut counts: BTreeMap<(Uuid, OffsetDateTime), (Uuid, Counts)> = BTreeMap::new();
    let mut networks: BTreeMap<(Uuid, Date, IpNetwork), (Uuid, i32, OffsetDateTime)> =
        BTreeMap::new();
    let mut senders = BTreeSet::new();
    for event in &events {
        let data = &event.data;
        // Nobody can sign in to a mailbox whose address was given away. That was the platform,
        // which copies its mail for whoever takes over.
        let closed = |id| found.closed.contains(&id_text(id));
        if event.kind == "auth.success" && data.is_internal() && data.account_id.is_some_and(closed)
        {
            continue;
        }
        // The clock of the server can be ahead.
        let at = event.created_at.to_offset(UtcOffset::UTC).min(now);
        let account = || {
            let id = data.account_id.map(id_text)?;
            found.accounts.get(&id).copied()
        };
        let connection = || {
            let id = data.span_id.filter(|id| *id != 0)?;
            connections.get(&number(id)).copied()
        };
        let owner = match event.kind.as_str() {
            "auth.success" | "auth.failed" => account(),
            "queue.authenticated-message-queued" => sent_by(data),
            "smtp.mailbox-does-not-exist" | "smtp.rate-limit-exceeded" => connection(),
            "delivery.dsn-perm-fail" => data
                .queue_id
                .and_then(|id| messages.get(&id_text(id)).copied()),
            _ => continue,
        };
        let Some(owner) = owner else {
            // Mail from outside is refused as well, and unknown names are guessed. That
            // is no fault of ours.
            if matches!(
                event.kind.as_str(),
                "auth.success" | "queue.authenticated-message-queued"
            ) {
                taken.unknown += 1;
            }
            continue;
        };
        taken.counted += 1;
        let (_, sum) = counts
            .entry((owner.mailbox, hour_of(at)))
            .or_insert_with(|| (owner.customer, Counts::default()));
        match event.kind.as_str() {
            "auth.success" => {
                sum.sign_ins += 1;
                if let Some(network) = data.network() {
                    let (_, sign_ins, last) = networks
                        .entry((owner.mailbox, at.date(), network))
                        .or_insert((owner.customer, 0, at));
                    *sign_ins += 1;
                    *last = (*last).max(at);
                }
            }
            "auth.failed" => sum.failed_sign_ins += 1,
            "queue.authenticated-message-queued" => {
                senders.insert(owner.mailbox);
                let recipients = data.recipients();
                let outside = recipients
                    .iter()
                    .filter(|to| domain_of(to).is_none_or(|domain| !found.ours.contains(&domain)))
                    .count();
                sum.messages += 1;
                sum.recipients += i32::try_from(recipients.len()).unwrap_or(i32::MAX);
                sum.outside += i32::try_from(outside).unwrap_or(i32::MAX);
            }
            "smtp.mailbox-does-not-exist" => sum.unknown += 1,
            "smtp.rate-limit-exceeded" => sum.limited += 1,
            _ => sum.refused += 1,
        }
    }
    store_counts(&mut tx, &counts).await?;
    store_networks(&mut tx, &networks).await?;
    let senders: Vec<Uuid> = senders.into_iter().collect();
    cancel_late_mail(&mut tx, &senders).await?;
    sqlx::query!(
        "INSERT INTO abuse.event_sources (mail_node_id, last_at) VALUES ($1, now())
         ON CONFLICT (mail_node_id) DO UPDATE SET last_at = excluded.last_at",
        node
    )
    .execute(tx.conn())
    .await?;
    tx.commit().await?;
    for (result, number) in [
        ("counted", taken.counted),
        ("repeated", taken.repeated),
        ("unknown", taken.unknown),
    ] {
        EVENTS.add_many(&[result], number);
    }
    Ok(taken)
}

/// The same bits. PostgreSQL has no unsigned numbers.
const fn number(id: u64) -> i64 {
    i64::from_ne_bytes(id.to_ne_bytes())
}

async fn unseen(
    tx: &mut SystemTx,
    node: Uuid,
    events: Vec<Event>,
    now: OffsetDateTime,
) -> Result<Vec<Event>, sqlx::Error> {
    // The server makes its IDs from the second, a counter and the number of the kind, so
    // two kinds can share one.
    let key = |event: &Event| format!("{}/{}", event.id, event.kind);
    let keys: Vec<String> = events.iter().map(key).collect();
    let new: Vec<String> = sqlx::query_scalar!(
        "INSERT INTO abuse.seen (mail_node_id, id, forget_at)
         SELECT $1, id, $3 FROM unnest($2::text[]) AS t (id) ORDER BY id
         ON CONFLICT DO NOTHING RETURNING id",
        node,
        &keys,
        now + REMEMBER
    )
    .fetch_all(tx.conn())
    .await?;
    let mut new: HashSet<String> = new.into_iter().collect();
    Ok(events
        .into_iter()
        .filter(|event| new.remove(&key(event)))
        .collect())
}

async fn find(tx: &mut SystemTx, node: Uuid, events: &[Event]) -> Result<Found, sqlx::Error> {
    let ids: BTreeSet<String> = events
        .iter()
        .filter_map(|event| event.data.account_id.map(id_text))
        .collect();
    let ids: Vec<String> = ids.into_iter().collect();
    let accounts = sqlx::query!(
        r#"SELECT m.engine_id AS "engine_id!", m.id, m.customer_id,
                  m.release_requested_at IS NOT NULL AS "closed!" FROM mail.mailboxes m
           JOIN mail.domains d ON d.id = m.domain_id
           WHERE d.mail_node_id = $1 AND m.engine_id = ANY($2) AND m.status <> 'deleted'"#,
        node,
        &ids
    )
    .fetch_all(tx.conn())
    .await?;
    let owner = |mailbox, customer| Owner { mailbox, customer };
    let closed = accounts.iter().filter(|row| row.closed);
    let closed = closed.map(|row| row.engine_id.clone()).collect();
    let accounts = accounts
        .into_iter()
        .map(|row| (row.engine_id, owner(row.id, row.customer_id)))
        .collect();

    let first = events.iter().map(|event| event.created_at).min();
    // In other events a stranger can write what he wants there.
    let sent = || {
        events
            .iter()
            .filter(|event| event.kind == "queue.authenticated-message-queued")
    };
    let mut names = Vec::new();
    let (mut locals, mut domains) = (Vec::new(), Vec::new());
    for from in sent()
        .filter_map(|event| event.data.from.as_ref())
        .collect::<BTreeSet<_>>()
    {
        if let Some((local, domain)) = split(from) {
            names.push(from.clone());
            locals.push(local);
            domains.push(domain);
        }
    }
    let senders = sqlx::query!(
        // Each name by itself first, as in crates/mail-log/src/intake.rs.
        r#"WITH names AS MATERIALIZED (
               SELECT t.name,
                      -- An event can come late. Then somebody else can have the address by now.
                      coalesce(mail.holder_before(d.id, t.local, $5), a.mailbox_id) AS holder
               FROM unnest($2::text[], $3::text[], $4::text[]) AS t (name, local, domain)
               JOIN mail.domains d ON d.name = t.domain AND d.mail_node_id = $1
                                  AND d.status <> 'deleted'
               LEFT JOIN mail.addresses a ON a.domain_id = d.id AND a.local_part = t.local)
           SELECT n.name AS "name!", m.id, m.customer_id
           FROM names n JOIN mail.mailboxes m ON m.id = n.holder"#,
        node,
        &names,
        &locals,
        &domains,
        first
    )
    .fetch_all(tx.conn())
    .await?;
    let senders = senders
        .into_iter()
        .map(|row| (row.name, owner(row.id, row.customer_id)))
        .collect();

    let domains: BTreeSet<String> = sent()
        .flat_map(|event| event.data.recipients())
        .filter_map(|to| domain_of(to))
        .collect();
    let domains: Vec<String> = domains.into_iter().collect();
    let ours = sqlx::query_scalar!(
        // Mail for one whose MX is not ours yet leaves the platform.
        "SELECT name FROM mail.domains
         WHERE name = ANY($1) AND status = 'active' AND sent_elsewhere IS NOT TRUE",
        &domains
    )
    .fetch_all(tx.conn())
    .await?;
    Ok(Found {
        accounts,
        closed,
        senders,
        ours: ours.into_iter().collect(),
    })
}

async fn remember_connections(
    tx: &mut SystemTx,
    node: Uuid,
    events: &[Event],
    found: &Found,
    now: OffsetDateTime,
) -> Result<(), sqlx::Error> {
    let mut connections = BTreeMap::new();
    for event in events {
        let data = &event.data;
        if event.kind != "auth.success" || !data.sends() {
            continue;
        }
        let owner = data
            .account_id
            .and_then(|id| found.accounts.get(&id_text(id)));
        if let (Some(owner), Some(span)) = (owner, data.span_id.filter(|id| *id != 0)) {
            connections.insert(number(span), owner.mailbox);
        }
    }
    let (spans, mailboxes): (Vec<i64>, Vec<Uuid>) = connections.into_iter().unzip();
    sqlx::query!(
        "INSERT INTO abuse.connections (mail_node_id, span_id, mailbox_id, forget_at)
         SELECT $1, span, mailbox, $4 FROM unnest($2::bigint[], $3::uuid[]) AS t (span, mailbox)
         ON CONFLICT (mail_node_id, span_id) DO UPDATE
             SET mailbox_id = excluded.mailbox_id, forget_at = excluded.forget_at",
        node,
        &spans,
        &mailboxes,
        now + CONNECTION
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

async fn remember_messages(
    tx: &mut SystemTx,
    node: Uuid,
    events: &[Event],
    sent_by: impl Fn(&Data) -> Option<Owner>,
    now: OffsetDateTime,
) -> Result<(), sqlx::Error> {
    let mut messages = BTreeMap::new();
    for event in events {
        let data = &event.data;
        if event.kind != "queue.authenticated-message-queued" {
            continue;
        }
        let owner = sent_by(data);
        if let (Some(owner), Some(id)) = (owner, data.queue_id) {
            // The report about a failure comes after the end.
            let expires = data.expires.map_or(now, |expires| expires.0) + Duration::DAY;
            let forget_at = expires.clamp(now + Duration::DAY, now + QUEUED_AT_MOST);
            messages.insert(id_text(id), (owner.mailbox, forget_at));
        }
    }
    let ids: Vec<String> = messages.keys().cloned().collect();
    let (mailboxes, forget): (Vec<Uuid>, Vec<OffsetDateTime>) = messages.into_values().unzip();
    sqlx::query!(
        "INSERT INTO abuse.queued (mail_node_id, queue_id, mailbox_id, forget_at)
         SELECT $1, id, mailbox, forget_at
         FROM unnest($2::text[], $3::uuid[], $4::timestamptz[]) AS t (id, mailbox, forget_at)
         ON CONFLICT (mail_node_id, queue_id) DO UPDATE
             SET mailbox_id = excluded.mailbox_id, forget_at = excluded.forget_at",
        node,
        &ids,
        &mailboxes,
        &forget
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// Whose connections the events are about. Also from earlier batches.
async fn known_connections(
    tx: &mut SystemTx,
    node: Uuid,
    events: &[Event],
) -> Result<HashMap<i64, Owner>, sqlx::Error> {
    let spans: BTreeSet<i64> = events
        .iter()
        .filter(|event| {
            event.kind.starts_with("smtp.") || event.kind == "queue.authenticated-message-queued"
        })
        .filter_map(|event| event.data.span_id.filter(|id| *id != 0).map(number))
        .collect();
    let spans: Vec<i64> = spans.into_iter().collect();
    let connections = sqlx::query!(
        "SELECT c.span_id, m.id, m.customer_id FROM abuse.connections c
         JOIN mail.mailboxes m ON m.id = c.mailbox_id
         WHERE c.mail_node_id = $1 AND c.span_id = ANY($2)",
        node,
        &spans
    )
    .fetch_all(tx.conn())
    .await?;
    Ok(connections
        .into_iter()
        .map(|row| {
            (
                row.span_id,
                Owner {
                    mailbox: row.id,
                    customer: row.customer_id,
                },
            )
        })
        .collect())
}

/// Whose messages the events are about.
async fn known_messages(
    tx: &mut SystemTx,
    node: Uuid,
    events: &[Event],
) -> Result<HashMap<String, Owner>, sqlx::Error> {
    let ids: BTreeSet<String> = events
        .iter()
        .filter(|event| event.kind == "delivery.dsn-perm-fail")
        .filter_map(|event| event.data.queue_id.map(id_text))
        .collect();
    let ids: Vec<String> = ids.into_iter().collect();
    let messages = sqlx::query!(
        "SELECT q.queue_id, m.id, m.customer_id FROM abuse.queued q
         JOIN mail.mailboxes m ON m.id = q.mailbox_id
         WHERE q.mail_node_id = $1 AND q.queue_id = ANY($2)",
        node,
        &ids
    )
    .fetch_all(tx.conn())
    .await?;
    Ok(messages
        .into_iter()
        .map(|row| {
            (
                row.queue_id,
                Owner {
                    mailbox: row.id,
                    customer: row.customer_id,
                },
            )
        })
        .collect())
}

/// In the order of the key, so that batches of two servers do not wait for each other in
/// a circle.
async fn store_counts(
    tx: &mut SystemTx,
    counts: &BTreeMap<(Uuid, OffsetDateTime), (Uuid, Counts)>,
) -> Result<(), sqlx::Error> {
    for ((mailbox, hour), (customer, sum)) in counts {
        sqlx::query!(
            "INSERT INTO abuse.sending_counts AS c (mailbox_id, customer_id, hour, messages,
                 recipients, outside, refused, unknown, limited, sign_ins, failed_sign_ins)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
             ON CONFLICT (mailbox_id, hour) DO UPDATE SET
                 customer_id = excluded.customer_id,
                 messages = c.messages + excluded.messages,
                 recipients = c.recipients + excluded.recipients,
                 outside = c.outside + excluded.outside,
                 refused = c.refused + excluded.refused,
                 unknown = c.unknown + excluded.unknown,
                 limited = c.limited + excluded.limited,
                 sign_ins = c.sign_ins + excluded.sign_ins,
                 failed_sign_ins = c.failed_sign_ins + excluded.failed_sign_ins",
            mailbox,
            customer,
            hour,
            sum.messages,
            sum.recipients,
            sum.outside,
            sum.refused,
            sum.unknown,
            sum.limited,
            sum.sign_ins,
            sum.failed_sign_ins
        )
        .execute(tx.conn())
        .await?;
    }
    Ok(())
}

async fn store_networks(
    tx: &mut SystemTx,
    networks: &BTreeMap<(Uuid, Date, IpNetwork), (Uuid, i32, OffsetDateTime)>,
) -> Result<(), sqlx::Error> {
    for ((mailbox, day, network), (customer, sign_ins, last)) in networks {
        sqlx::query!(
            "INSERT INTO abuse.sign_in_networks AS n
                 (mailbox_id, customer_id, day, network, sign_ins, last_at)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (mailbox_id, day, network) DO UPDATE SET
                 sign_ins = n.sign_ins + excluded.sign_ins,
                 last_at = greatest(n.last_at, excluded.last_at)",
            mailbox,
            customer,
            day,
            network as &IpNetwork,
            sign_ins,
            last
        )
        .execute(tx.conn())
        .await?;
    }
    Ok(())
}

/// Mail that was accepted just before the block, but reported after it.
async fn cancel_late_mail(tx: &mut SystemTx, senders: &[Uuid]) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE mail.mailboxes SET cancel_mail_requested_at = now(), urgent = true,
             revision = revision + 1, next_run_at = now()
         WHERE id IN (SELECT id FROM mail.mailboxes
                      WHERE id = ANY($1) AND sending_blocked_at IS NOT NULL
                        AND status <> 'deleted' ORDER BY id FOR UPDATE)",
        senders
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use proptest::strategy::Strategy as _;

    use super::*;

    #[test]
    fn senders_are_compared_without_tags_and_capitals() {
        let of = |address| split(address).unwrap();
        assert_eq!(
            of("Anna+news@Example.COM"),
            ("anna".into(), "example.com".into())
        );
        assert_eq!(
            of("<bob@example.com>"),
            ("bob".into(), "example.com".into())
        );
        assert!(split("nobody").is_none());
        assert!(split("").is_none());
    }

    #[test]
    fn addresses_are_kept_as_networks() {
        let of = |text: &str| network(text.parse().unwrap()).unwrap().to_string();
        assert_eq!(of("192.0.2.77"), "192.0.2.0/24");
        assert_eq!(of("::ffff:192.0.2.77"), "192.0.2.0/24");
        assert_eq!(of("2001:db8:1:2:3::4"), "2001:db8:1::/48");
    }

    /// Kinds that we did not ask for, and values that we did not expect.
    #[test]
    fn strange_events_do_not_spoil_a_batch() {
        let batch: Batch = serde_json::from_str(
            r#"{"events": [
                {"id": "1", "createdAt": "2026-12-24T15:41:23Z", "type": "new.event",
                 "data": {"accountId": "x", "to": 7, "remoteIp": "nowhere", "from": null}},
                {"id": "2", "createdAt": "2026-12-24T15:41:23Z", "type": "bare"},
                {"id": "3", "createdAt": "2026-12-24T15:41:23Z", "type": "smtp.mailbox-does-not-exist",
                 "data": {"to": "ghost@cust.test", "spanId": 347806205634206208}}]}"#,
        )
        .unwrap();
        assert!(batch.events[0].data.account_id.is_none());
        assert!(batch.events[0].data.recipients().is_empty());
        assert_eq!(batch.events[2].data.span_id, Some(347_806_205_634_206_208));
        assert_eq!(batch.events[2].data.recipients(), ["ghost@cust.test"]);
    }

    #[test]
    fn hours_begin_at_the_full_hour() {
        let time = OffsetDateTime::from_unix_timestamp(1_798_126_883).unwrap();
        assert_eq!(hour_of(time).unix_timestamp(), 1_798_124_400);
    }

    #[test]
    fn a_name_that_the_database_refuses_is_no_sender() {
        assert!(split("a\0b@example.com").is_none());
        assert!(split("a@exam\0ple.com").is_none());
    }

    proptest::proptest! {
        #[test]
        fn strange_fields_never_spoil_a_batch(
            data in proptest::collection::btree_map(
                "accountId|spanId|queueId|listenerId|remoteIp|from|to|expires|other",
                proptest::prop_oneof![
                    proptest::prelude::any::<i64>().prop_map(serde_json::Value::from),
                    "\\PC{0,20}|[\\x00-\\x7f]{0,20}".prop_map(serde_json::Value::from),
                    proptest::collection::vec("[\\x00-\\x7f]{0,20}", 0..4).prop_map(serde_json::Value::from),
                    proptest::prelude::Just(serde_json::json!({"a": [null]})),
                ], 0..9),
        ) {
            let body = serde_json::json!({"events": [{"id": "1", "type": "auth.success", "createdAt": "2026-12-25T00:00:00Z", "data": data}]});
            let batch: Batch = serde_json::from_slice(&serde_json::to_vec(&body).unwrap()).unwrap();
            let data = &batch.events[0].data;
            data.network();
            for address in data.recipients().iter().chain(&data.from) {
                if let Some((local, domain)) = split(address) {
                    assert!(![local, domain].concat().contains('\0'));
                }
            }
        }
    }
}
