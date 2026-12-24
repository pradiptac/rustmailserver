//! The permanent names: `<code>.<zone>` leads to the mail server of a domain, and
//! `_spf.<zone>` lists all mail servers. Customers publish these, so a domain can
//! move while only our own entries change.
//!
//! A name leads to the server in `mail.domains.mail_node_id`, and to nothing else.

use std::time::Duration;

use resellermail_core::{DomainId, Page, PageRequest};
use resellermail_dns::{
    Cloudflare, CloudflareError, Finding, OwnEntry, OwnType, Placed, RecordState, Resolver,
};
use resellermail_rbac::{Db, Identity, Permission, SystemTx};
use secrecy::SecretString;
use serde::Serialize;
use time::OffsetDateTime;
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::{DomainError, Domains, cloudflare::kind, work};

/// `~all`, not the `-all` of the mail server: other services may send for the
/// domain as well, and their mail should not be lost.
pub(crate) const SPF: &str = "v=spf1 mx ~all";

pub(crate) fn spf_of(zone: &str) -> String {
    format!("v=spf1 include:_spf.{zone} ~all")
}

pub(crate) fn mx_of(host: &str) -> String {
    format!("10 {host}")
}

/// Another worker takes over after this time.
const LEASE_SECONDS: f64 = 120.0;
const PASS_TIMEOUT: Duration = Duration::from_secs(100);
/// How often the whole zone is compared, for what people changed there.
const COMPARE_SECONDS: f64 = 3600.0;
/// How long the name of a deleted domain stays. Its MX records may still be there.
const KEEP_DAYS: i32 = 30;
/// Changes at Cloudflare in one pass, unless the whole zone is compared.
const CHANGES: i64 = 1000;
/// Cloudflare forgets a limit after five minutes.
const LONGEST_PAUSE: u64 = 300;
/// Lookups at the same time.
const LOOKUPS: i64 = 20;
/// Domains whose records change in one step. Each is then looked up.
const FOLLOWERS: i64 = 50;

/// Keeps our own entries, and what customers have to publish, as the settings and
/// the servers of the domains ask for. Several can run; they share the work.
#[derive(Clone)]
pub struct Names {
    db: Db,
    resolver: Resolver,
    zone: Option<String>,
    /// Absent: a person makes the entries.
    cloudflare: Option<(Cloudflare, SecretString)>,
}

struct Pass {
    /// Everything has to be compared.
    complete: bool,
    /// Not in a pause after a failure.
    may_call: bool,
    failures: i16,
}

struct Due {
    id: Uuid,
    entry: OwnEntry,
}

fn entry(name: String, kind: &str, value: Option<String>) -> Result<OwnEntry, sqlx::Error> {
    // The table allows no other type.
    let kind = OwnType::parse(kind)
        .ok_or_else(|| sqlx::Error::Decode("unexpected type of a mail name".into()))?;
    Ok(OwnEntry { name, kind, value })
}

impl Names {
    /// `zone` as the settings have it: a domain in lower case.
    pub const fn new(
        db: Db,
        resolver: Resolver,
        zone: Option<String>,
        cloudflare: Option<(Cloudflare, SecretString)>,
    ) -> Self {
        Self {
            db,
            resolver,
            zone,
            cloudflare,
        }
    }

    /// Works out which entries must exist and writes the changes at Cloudflare.
    /// `true` if there may be more. `Err` means that the database failed.
    pub async fn publish_once(&self) -> Result<bool, sqlx::Error> {
        let Some(pass) = self.begin().await? else {
            return Ok(false);
        };
        let work = self.zone.as_ref().zip(self.cloudflare.as_ref());
        let result = match work {
            Some((zone, (cloudflare, token))) if pass.may_call => {
                let work = self.write(cloudflare, token, zone, pass.complete);
                tokio::time::timeout(PASS_TIMEOUT, work)
                    .await
                    .unwrap_or(Ok(Err(CloudflareError::Unavailable("no answer in time"))))?
            }
            _ => Ok(None),
        };
        let more = matches!(result, Ok(Some(changes)) if changes >= CHANGES);
        self.end(&pass, result).await?;
        Ok(more)
    }

    /// Takes the lease and brings the table up to date.
    async fn begin(&self) -> Result<Option<Pass>, sqlx::Error> {
        let zone = self.zone.as_deref();
        let automatic = zone.is_some() && self.cloudflare.is_some();
        let mut tx = self.db.begin_system().await?;
        // `old` is the row from before, which says whether a person did it so far.
        let pass = sqlx::query_as!(
            Pass,
            r#"WITH old AS (SELECT * FROM infrastructure.mail_zone
                            WHERE leased_until IS NULL OR leased_until <= now() FOR UPDATE)
               UPDATE infrastructure.mail_zone z
               SET leased_until = now() + make_interval(secs => $1), last_run_at = now(),
                   zone = $2, automatic = $3
               FROM old
               RETURNING old.next_run_at <= now() AS "may_call!", z.failures,
                   (NOT old.automatic OR old.zone IS DISTINCT FROM $2 OR old.compared_at IS NULL
                    OR old.compared_at < now() - make_interval(secs => $4)) AS "complete!""#,
            LEASE_SECONDS,
            zone,
            automatic,
            COMPARE_SECONDS
        )
        .fetch_optional(tx.conn())
        .await?;
        if pass.is_some() {
            Self::derive(&mut tx, zone, automatic).await?;
        }
        tx.commit().await?;
        Ok(pass)
    }

    async fn derive(
        tx: &mut SystemTx,
        zone: Option<&str>,
        automatic: bool,
    ) -> Result<(), sqlx::Error> {
        // Entries of another zone stay in the DNS: customers may still use them.
        sqlx::query!(
            "DELETE FROM infrastructure.mail_names
             WHERE $1::text IS NULL OR substr(name, strpos(name, '.') + 1) <> $1
                OR (value IS NULL AND NOT $2)",
            zone,
            automatic
        )
        .execute(tx.conn())
        .await?;
        let Some(zone) = zone else {
            return Ok(());
        };
        sqlx::query!(
            "INSERT INTO infrastructure.mail_names AS m (name, type, value, domain_id)
             SELECT w.* FROM (
                 SELECT d.mail_code || '.' || $1 AS name, a.type, a.value, d.id AS domain_id
                 FROM mail.domains d JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
                 CROSS JOIN LATERAL (VALUES ('A', host(n.ipv4)), ('AAAA', host(n.ipv6))) a (type, value)
                 WHERE a.value IS NOT NULL
                   AND (d.status <> 'deleted' OR (n.status <> 'removed'
                        AND d.deleted_at > now() - make_interval(days => $2)))
                 UNION ALL
                 SELECT '_spf.' || $1, 'TXT', 'v=spf1 ' || string_agg(
                     concat_ws(' ', 'ip4:' || host(n.ipv4), 'ip6:' || host(n.ipv6)), ' ' ORDER BY n.name)
                     || ' -all', NULL
                 FROM infrastructure.mail_nodes n
                 WHERE n.status <> 'removed' AND coalesce(n.ipv4, n.ipv6) IS NOT NULL
                 HAVING count(*) > 0) w
             WHERE NOT EXISTS (SELECT 1 FROM infrastructure.mail_names m
                               WHERE m.name = w.name AND m.type = w.type AND m.value = w.value)
             ON CONFLICT (name, type) DO UPDATE
             SET value = excluded.value, changed_at = now(), publish_at = now(), publish_error = NULL,
                 state = NULL, found = '{}', checked_at = NULL, failing_since = NULL,
                 next_check_at = now()",
            zone,
            KEEP_DAYS
        )
        .execute(tx.conn())
        .await?;
        // An entry stays while its server has no address at all: that is a mistake
        // in our data, and mail would be lost.
        sqlx::query!(
            "UPDATE infrastructure.mail_names m
             SET value = NULL, changed_at = now(), publish_at = now(), publish_error = NULL
             WHERE m.value IS NOT NULL AND m.domain_id IS NOT NULL AND NOT EXISTS (
                 SELECT 1 FROM mail.domains d JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
                 WHERE d.id = m.domain_id
                   AND (d.status <> 'deleted' OR (n.status <> 'removed'
                        AND d.deleted_at > now() - make_interval(days => $1)))
                   AND (CASE m.type WHEN 'A' THEN n.ipv4 ELSE n.ipv6 END IS NOT NULL
                        OR coalesce(n.ipv4, n.ipv6) IS NULL))",
            KEEP_DAYS
        )
        .execute(tx.conn())
        .await?;
        Ok(())
    }

    /// Returns how many entries were looked at, or None if nothing was to do.
    async fn write(
        &self,
        cloudflare: &Cloudflare,
        token: &SecretString,
        zone: &str,
        complete: bool,
    ) -> Result<Result<Option<i64>, CloudflareError>, sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        let due = sqlx::query!(
            "SELECT id, name, type, value FROM infrastructure.mail_names
             WHERE $1 OR (value IS DISTINCT FROM published_value OR value IS NULL)
                         AND publish_at <= now()
             ORDER BY publish_at, id LIMIT CASE WHEN NOT $1 THEN $2::bigint END",
            complete,
            CHANGES
        )
        .fetch_all(tx.conn())
        .await?
        .into_iter()
        .map(|row| {
            Ok(Due {
                id: row.id,
                entry: entry(row.name, &row.r#type, row.value)?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
        // Until Cloudflare has answered, nobody knows which value is there. An
        // entry that goes back to its last value must be written as well.
        let ids: Vec<Uuid> = due.iter().map(|due| due.id).collect();
        sqlx::query!(
            "UPDATE infrastructure.mail_names SET published_value = NULL
             WHERE id = ANY($1) AND published_value IS DISTINCT FROM value",
            &ids
        )
        .execute(tx.conn())
        .await?;
        tx.commit().await?;
        if due.is_empty() && !complete {
            return Ok(Ok(None));
        }
        let entries: Vec<OwnEntry> = due.iter().map(|due| due.entry.clone()).collect();
        let placement = match cloudflare.place(token, zone, &entries, complete).await {
            Ok(placement) => placement,
            Err(error) => return Ok(Err(error)),
        };
        let values: Vec<Option<String>> = entries.into_iter().map(|entry| entry.value).collect();
        let errors: Vec<Option<String>> = placement
            .results
            .iter()
            .map(|placed| match placed {
                Placed::Done => None,
                Placed::InTheWay => Some("in_the_way".to_owned()),
                Placed::Refused => Some("refused".to_owned()),
            })
            .collect();
        let mut tx = self.db.begin_system().await?;
        // Should the lease have run out, what changed meanwhile stays due. A lookup right after the change could
        // make a resolver remember that there is nothing.
        sqlx::query!(
            "UPDATE infrastructure.mail_names m
             SET publish_error = r.error,
                 publish_at = CASE WHEN r.error IS NULL THEN m.publish_at
                                   ELSE now() + interval '10 minutes' END,
                 published_value = CASE WHEN r.error IS NULL THEN r.value ELSE m.published_value END,
                 works_since = CASE WHEN r.error IS NULL AND m.type <> 'TXT'
                                    THEN coalesce(m.works_since, now()) ELSE m.works_since END,
                 next_check_at = CASE WHEN r.error IS NULL
                                           AND m.published_value IS DISTINCT FROM r.value
                                      THEN now() + interval '5 seconds' ELSE m.next_check_at END
             FROM unnest($1::uuid[], $2::text[], $3::text[]) r (id, value, error)
             WHERE m.id = r.id AND m.value = r.value
               AND (m.published_value IS DISTINCT FROM r.value
                    OR m.publish_error IS DISTINCT FROM r.error OR r.error IS NOT NULL)",
            &ids,
            &values as &[Option<String>],
            &errors as &[Option<String>]
        )
        .execute(tx.conn())
        .await?;
        sqlx::query!(
            "DELETE FROM infrastructure.mail_names m
             USING unnest($1::uuid[], $2::text[], $3::text[]) r (id, value, error)
             WHERE m.id = r.id AND m.value IS NULL AND r.value IS NULL AND r.error IS NULL",
            &ids,
            &values as &[Option<String>],
            &errors as &[Option<String>]
        )
        .execute(tx.conn())
        .await?;
        if complete {
            sqlx::query!(
                "UPDATE infrastructure.mail_zone SET compared_at = now(), unknown_entries = $1",
                i32::try_from(placement.unknown).unwrap_or(i32::MAX)
            )
            .execute(tx.conn())
            .await?;
        }
        tx.commit().await?;
        Ok(Ok(Some(i64::try_from(ids.len()).unwrap_or(i64::MAX))))
    }

    async fn end(
        &self,
        pass: &Pass,
        result: Result<Option<i64>, CloudflareError>,
    ) -> Result<(), sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        match &result {
            Ok(done) => {
                sqlx::query!(
                    "UPDATE infrastructure.mail_zone
                     SET leased_until = NULL,
                         last_success_at = CASE WHEN $1 THEN now() ELSE last_success_at END,
                         last_error = CASE WHEN $1 OR NOT automatic THEN NULL ELSE last_error END,
                         failures = CASE WHEN $1 THEN 0 ELSE failures END",
                    done.is_some()
                )
                .execute(tx.conn())
                .await?;
            }
            Err(error) => {
                // 10 s, 20 s, 40 s, then every minute.
                let exponent = u32::try_from(pass.failures.clamp(0, 3)).unwrap_or(0);
                let pause = match error {
                    CloudflareError::RateLimited { retry_after } => {
                        retry_after.unwrap_or(60).clamp(10, LONGEST_PAUSE)
                    }
                    _ => (10 << exponent).min(60),
                };
                tracing::warn!(%error, failures = pass.failures + 1, "cannot write our DNS entries");
                sqlx::query!(
                    "UPDATE infrastructure.mail_zone
                     SET leased_until = NULL, last_error = $1, failures = least(failures + 1, 1000),
                         next_run_at = now() + make_interval(secs => $2)",
                    kind(error),
                    Duration::from_secs(pause).as_secs_f64()
                )
                .execute(tx.conn())
                .await?;
            }
        }
        tx.commit().await
    }

    /// Looks up some of our entries that are due. `true` if there were any.
    pub async fn look_once(&self) -> Result<bool, sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        // Not before Cloudflare has an entry: resolvers would remember for half an
        // hour that there is none.
        let due = sqlx::query!(
            r#"UPDATE infrastructure.mail_names SET next_check_at = now() + interval '2 minutes'
               WHERE id IN (
                   SELECT id FROM infrastructure.mail_names
                   WHERE value IS NOT NULL AND next_check_at <= now()
                     AND (value = published_value
                          OR NOT (SELECT automatic FROM infrastructure.mail_zone))
                   ORDER BY next_check_at LIMIT $1 FOR UPDATE SKIP LOCKED)
               RETURNING id, name, type, value,
                         extract(epoch FROM now() - changed_at)::float8 AS "seconds!""#,
            LOOKUPS
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        if due.is_empty() {
            return Ok(false);
        }
        let mut lookups = JoinSet::new();
        for row in due {
            let entry = entry(row.name, &row.r#type, row.value)?;
            let resolver = self.resolver.clone();
            lookups.spawn(async move {
                let finding = resolver.check_own(&entry).await;
                (row.id, entry, row.seconds, finding)
            });
        }
        let mut tx = self.db.begin_system().await?;
        for (id, entry, seconds, finding) in lookups.join_all().await {
            store(&mut tx, id, &entry, seconds, &finding).await?;
        }
        tx.commit().await?;
        Ok(true)
    }

    /// Changes what some customers have to publish, as soon as they can rely on
    /// the new value. `true` if there were any. Until they have changed their DNS,
    /// mail goes the old way.
    pub async fn follow_once(&self) -> Result<bool, sqlx::Error> {
        let zone = self.zone.as_deref();
        let spf = zone.map_or_else(|| SPF.to_owned(), spf_of);
        let mut tx = self.db.begin_system().await?;
        // A worker holds the domain while it stores what it found.
        let changed = sqlx::query!(
            "WITH due AS (
                 SELECT d.id, CASE WHEN $1::text IS NULL THEN '10 ' || n.hostname
                                   ELSE '10 ' || d.mail_code || '.' || $1 END AS mx
                 FROM mail.domains d
                 JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
                 JOIN mail.domain_dns_records r ON r.domain_id = d.id AND r.purpose = 'mx'
                 WHERE d.status = 'active' AND d.moving_since IS NULL
                   AND (d.leased_until IS NULL OR d.leased_until <= now())
                   AND CASE WHEN $1 IS NULL THEN r.value LIKE '10 ' || d.mail_code || '.%'
                       ELSE r.value <> '10 ' || d.mail_code || '.' || $1
                            AND EXISTS (SELECT 1 FROM infrastructure.mail_names m
                                        WHERE m.domain_id = d.id AND m.works_since IS NOT NULL
                                          AND m.value IS NOT NULL)
                            AND EXISTS (SELECT 1 FROM infrastructure.mail_names m
                                        WHERE m.name = '_spf.' || $1 AND m.works_since IS NOT NULL)
                       END
                 LIMIT $3 FOR UPDATE OF d SKIP LOCKED
             ), changed AS (
                 UPDATE mail.domain_dns_records r
                 SET former_value = r.value,
                     value = CASE r.purpose WHEN 'mx' THEN due.mx ELSE $2 END,
                     state = NULL, found = '{}', suggestion = NULL, checked_at = NULL,
                     failing_since = NULL
                 FROM due WHERE r.domain_id = due.id AND r.purpose IN ('mx', 'spf')
             )
             UPDATE mail.domains d SET next_run_at = now() FROM due WHERE d.id = due.id",
            zone,
            spf,
            FOLLOWERS
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
        tx.commit().await?;
        if changed > 0 {
            tracing::info!(domains = changed, "customers have to publish other records");
        }
        Ok(changed > 0)
    }
}

/// A failed lookup says nothing about the entry, so the last result stays.
async fn store(
    tx: &mut SystemTx,
    id: Uuid,
    entry: &OwnEntry,
    seconds: f64,
    finding: &Finding,
) -> Result<(), sqlx::Error> {
    let next = work::next_check(&[finding.state], seconds);
    sqlx::query!(
        "UPDATE infrastructure.mail_names
         SET state = CASE WHEN $6 THEN coalesce(state, $3) ELSE $3 END,
             found = CASE WHEN $6 THEN found ELSE $4 END,
             checked_at = CASE WHEN $6 THEN checked_at ELSE now() END,
             failing_since = CASE WHEN $6 THEN coalesce(failing_since, now()) END,
             works_since = CASE WHEN $3 = 'verified' THEN coalesce(works_since, now())
                                ELSE works_since END,
             next_check_at = now() + make_interval(secs => $5)
         WHERE id = $1 AND value = $2",
        id,
        entry.value,
        finding.state.as_str(),
        &finding.found,
        next.as_secs_f64(),
        finding.state == RecordState::ProviderFailure
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// What a domain that is being set up can expect.
pub(crate) enum Permanent {
    /// Customers can publish it: the name, and the zone for SPF.
    Works { name: String, zone: String },
    /// Probably within seconds.
    Soon,
    /// There is no zone, or our entries do not work.
    No,
}

pub(crate) async fn permanent(db: &Db, domain: Uuid) -> Result<Permanent, sqlx::Error> {
    let mut tx = db.begin_system().await?;
    let row = sqlx::query!(
        r#"SELECT z.zone AS "zone!", d.mail_code,
                  EXISTS (SELECT 1 FROM infrastructure.mail_names m
                          WHERE m.domain_id = d.id AND m.works_since IS NOT NULL
                            AND m.value IS NOT NULL) AS "works!"
           FROM mail.domains d
           JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
           JOIN infrastructure.mail_zone z ON z.zone IS NOT NULL
           JOIN infrastructure.mail_names s ON s.name = '_spf.' || z.zone
           WHERE d.id = $1 AND s.works_since IS NOT NULL AND coalesce(n.ipv4, n.ipv6) IS NOT NULL"#,
        domain
    )
    .fetch_optional(tx.conn())
    .await?;
    tx.commit().await?;
    Ok(match row {
        None => Permanent::No,
        Some(row) if row.works => Permanent::Works {
            name: format!("{}.{}", row.mail_code, row.zone),
            zone: row.zone,
        },
        Some(_) => Permanent::Soon,
    })
}

/// The entries in the DNS zone of the platform.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct MailNames {
    /// Below it every domain has a permanent name. Absent: customers publish the
    /// name of the mail server, and domains cannot move.
    pub zone: Option<String>,
    /// The platform writes the entries at Cloudflare. If not, a person has to make
    /// exactly those in the list, and change them when a domain moves.
    pub automatic: bool,
    /// When the worker last worked out what must exist. It does so every few
    /// seconds.
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_run_at: Option<OffsetDateTime>,
    /// When Cloudflare last did what we asked for.
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_success_at: Option<OffsetDateTime>,
    /// Why the last request to Cloudflare failed. It is repeated, and mail is not
    /// affected.
    pub last_error: Option<String>,
    /// When the whole zone was last compared.
    #[serde(with = "time::serde::rfc3339::option")]
    pub compared_at: Option<OffsetDateTime>,
    /// Entries with our comment at Cloudflare that the platform does not know. It
    /// leaves them alone.
    pub unknown_entries: i32,
    /// How many entries there are.
    pub total: i64,
    /// How many of them are not right, or not looked up yet.
    pub problems: i64,
    /// Mail servers in use without a public address. Their domains get no
    /// permanent name.
    pub nodes_without_address: Vec<String>,
    pub entries: Vec<MailName>,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct MailName {
    pub id: Uuid,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: OwnType,
    /// Absent: the entry is being removed.
    pub value: Option<String>,
    /// Absent for the list of all mail servers.
    pub domain: Option<Uuid>,
    pub domain_name: Option<String>,
    pub mail_node: Option<Uuid>,
    /// `in_the_way`: another entry at this name has to go first. `refused`: by
    /// Cloudflare.
    pub error: Option<String>,
    /// What public DNS shows. Absent until the first check of this value.
    pub state: Option<RecordState>,
    /// What is there instead.
    pub found: Vec<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub changed_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub checked_at: Option<OffsetDateTime>,
    /// Since when DNS cannot be asked; `state` is older than that.
    #[serde(with = "time::serde::rfc3339::option")]
    pub failing_since: Option<OffsetDateTime>,
}

#[derive(Clone, Debug, Default)]
pub struct MailNameFilter {
    pub problems: bool,
    /// Part of the name or of that of the domain.
    pub search: Option<String>,
}

impl Domains {
    /// How many entries `problems` finds in the list below.
    pub async fn mail_name_problems(&self, actor: &Identity) -> Result<i64, DomainError> {
        let mut tx = self.begin(actor, Permission::MailNodesRead).await?;
        let problems = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM infrastructure.mail_names m
               WHERE $1 AND (m.state IS DISTINCT FROM 'verified' OR m.publish_error IS NOT NULL
                             OR m.value IS NULL)"#,
            tx.scope().filter().all
        )
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(problems)
    }

    /// Newest first.
    pub async fn mail_names(
        &self,
        actor: &Identity,
        filter: &MailNameFilter,
        page: PageRequest,
    ) -> Result<(MailNames, Option<Uuid>), DomainError> {
        let mut tx = self.begin(actor, Permission::MailNodesRead).await?;
        let all = tx.scope().filter().all;
        let zone = sqlx::query!(
            r#"SELECT z.zone, z.automatic, z.last_run_at, z.last_success_at, z.last_error,
                      z.compared_at, z.unknown_entries,
                      (SELECT count(*) FROM infrastructure.mail_names) AS "total!",
                      (SELECT count(*) FROM infrastructure.mail_names m
                       WHERE m.state IS DISTINCT FROM 'verified' OR m.publish_error IS NOT NULL
                          OR m.value IS NULL) AS "problems!",
                      ARRAY(SELECT n.name FROM infrastructure.mail_nodes n
                            WHERE n.status <> 'removed' AND coalesce(n.ipv4, n.ipv6) IS NULL
                            ORDER BY n.name) AS "without_address!"
               FROM infrastructure.mail_zone z WHERE $1"#,
            all
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or(DomainError::NotFound)?;
        let rows = sqlx::query!(
            r#"SELECT m.id, m.name, m.type, m.value, m.domain_id, d.name AS "domain_name?",
                      d.mail_node_id AS "mail_node_id?", m.publish_error, m.state, m.found,
                      m.changed_at, m.checked_at, m.failing_since
               FROM infrastructure.mail_names m LEFT JOIN mail.domains d ON d.id = m.domain_id
               WHERE $1 AND ($2::uuid IS NULL OR m.id < $2)
                 AND (NOT $3 OR m.state IS DISTINCT FROM 'verified' OR m.publish_error IS NOT NULL
                      OR m.value IS NULL)
                 AND ($4::text IS NULL OR strpos(m.name, lower($4)) > 0
                      OR strpos(d.name, lower($4)) > 0)
               ORDER BY m.id DESC LIMIT $5"#,
            all,
            page.before,
            filter.problems,
            filter.search,
            page.limit + 1
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;
        let page = Page::from_rows(rows, page.limit, |row| row.id);
        let entries = page
            .items
            .into_iter()
            .map(|row| {
                let state = row
                    .state
                    .map(|text| RecordState::parse(&text).ok_or(DomainError::Data("record state")));
                Ok(MailName {
                    id: row.id,
                    name: row.name,
                    kind: OwnType::parse(&row.r#type).ok_or(DomainError::Data("record type"))?,
                    value: row.value,
                    domain: row.domain_id,
                    domain_name: row.domain_name,
                    mail_node: row.mail_node_id,
                    error: row.publish_error,
                    state: state.transpose()?,
                    found: row.found,
                    changed_at: row.changed_at,
                    checked_at: row.checked_at,
                    failing_since: row.failing_since,
                })
            })
            .collect::<Result<_, DomainError>>()?;
        let names = MailNames {
            zone: zone.zone,
            automatic: zone.automatic,
            last_run_at: zone.last_run_at,
            last_success_at: zone.last_success_at,
            last_error: zone.last_error,
            compared_at: zone.compared_at,
            unknown_entries: zone.unknown_entries,
            total: zone.total,
            problems: zone.problems,
            nodes_without_address: zone.without_address,
            entries,
        };
        Ok((names, page.next))
    }

    /// The host for mail programs: the permanent name as soon as it works, else
    /// that of the mail server. Customers cannot read mail servers, so the caller
    /// must have checked that this domain is within its scope.
    pub async fn mail_host(&self, domain: DomainId) -> Result<Option<String>, DomainError> {
        let mut tx = self.db.begin_system().await?;
        let host = sqlx::query_scalar!(
            r#"SELECT coalesce(
                   (SELECT m.name FROM infrastructure.mail_names m
                    WHERE m.domain_id = d.id AND m.works_since IS NOT NULL AND m.value IS NOT NULL
                    LIMIT 1), n.hostname) AS "host!"
               FROM mail.domains d JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
               WHERE d.id = $1"#,
            domain.as_uuid()
        )
        .fetch_optional(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(host)
    }

    /// Whether the name is that of one of our mail servers, or below it.
    pub(crate) async fn is_mail_server(&self, name: &str) -> Result<bool, sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        let found = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM infrastructure.mail_nodes n
                              WHERE n.status <> 'removed'
                                AND right('.' || $1::text, length(n.hostname) + 1)
                                    = '.' || lower(n.hostname)) AS "found!""#,
            name
        )
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(found)
    }
}
