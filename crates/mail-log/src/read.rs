//! What people see of the log. Every search leaves an entry in the audit log of the customer,
//! which says whose mailbox and which days, but not which other address was looked for: that
//! log is kept for years.

use resellermail_audit::{Action, Event, record};
use resellermail_core::{Client, CustomerId, PageRequest};
use resellermail_countries::{Countries, CountrySource};
use resellermail_rbac::{Access, Db, Identity, Permission, RbacError, ScopedTx, Tenant};
use resellermail_tenants::TenantError;
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::{Date, Duration, OffsetDateTime, UtcOffset};
use uuid::Uuid;

use crate::{
    fate::{Reason, State},
    people::{SignInResult, Way},
    story::{self, queue_id_at, queue_id_of, time_of},
};

/// Without a mailbox: what a customer with 1,000 of them gets in time.
const DAYS_OF_EVERYBODY: u16 = 7;
const TOO_SLOW: &str = "This takes too long. Choose one address or fewer days.";
const MOST_SIGN_INS: i64 = 500;
const MOST_UNKNOWN: i64 = 200;

#[derive(Debug, thiserror::Error)]
pub enum LogError {
    #[error("{message}")]
    Invalid {
        field: &'static str,
        message: String,
    },
    #[error(transparent)]
    Tenant(#[from] TenantError),
    #[error(transparent)]
    Rbac(#[from] RbacError),
    #[error("database error: {0}")]
    Database(sqlx::Error),
}

impl From<sqlx::Error> for LogError {
    fn from(error: sqlx::Error) -> Self {
        // The statement was cancelled because of its time limit.
        let slow = matches!(&error, sqlx::Error::Database(error) if error.code().as_deref() == Some("57014"));
        if slow {
            invalid("from", TOO_SLOW)
        } else {
            Self::Database(error)
        }
    }
}

fn invalid(field: &'static str, message: impl Into<String>) -> LogError {
    LogError::Invalid {
        field,
        message: message.into(),
    }
}

const fn not_found() -> LogError {
    LogError::Tenant(TenantError::NotFound)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Period {
    pub from: Option<OffsetDateTime>,
    /// Not included.
    pub to: Option<OffsetDateTime>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = MailDirection)]
pub enum Direction {
    Sent,
    Received,
    /// By a list or forwarding address of yours.
    PassedOn,
}

impl From<Direction> for story::Direction {
    fn from(direction: Direction) -> Self {
        match direction {
            Direction::Sent => Self::Sent,
            Direction::Received => Self::Received,
            Direction::PassedOn => Self::PassedOn,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Search {
    /// One complete address of the caller.
    pub address: Option<String>,
    pub period: Period,
    /// A part of the address of the other side.
    pub other: Option<String>,
    pub direction: Option<Direction>,
    /// Only what was delayed, refused, given up or cancelled, and what nobody knows about.
    pub problems: bool,
}

/// What a foreign server said.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[schema(as = MailAnswer)]
pub struct Answer {
    pub code: Option<i16>,
    /// Written by strangers. At most 200 characters; show it only as text.
    pub text: Option<String>,
}

/// One message for one recipient.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailLogMessage)]
pub struct Message {
    pub id: Uuid,
    /// When the mail server took it.
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub direction: Direction,
    /// Absent for `passed_on`.
    pub mailbox: Option<Uuid>,
    /// Absent for automatic notices, for example that mail could not be delivered.
    pub from: Option<String>,
    /// As it was written, also an alias, a list or a forwarding address.
    pub to: String,
    /// Only for `passed_on`: your list or forwarding address.
    pub list: Option<String>,
    /// Sent by a forwarding rule of the mailbox.
    pub automatic: bool,
    #[schema(inline)]
    pub state: State,
    #[schema(inline)]
    pub reason: Option<Reason>,
    /// Only for what your side sent or passed on.
    pub answer: Option<Answer>,
    /// Whether it went to a server of somebody else. Absent before that is known.
    pub other_server: Option<bool>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub next_try: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub changed_at: OffsetDateTime,
    pub size: Option<i64>,
}

/// A time without reports of the mail server. Mail was delivered, but may be missing here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[schema(as = MailLogGap)]
pub struct Gap {
    #[serde(with = "time::serde::rfc3339")]
    pub from: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub to: OffsetDateTime,
}

/// What the log can and cannot say.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailLogLimits)]
pub struct Known {
    /// For how many days the log is kept.
    pub kept_days: u16,
    /// Nothing is known before. Absent if nothing was ever reported.
    #[serde(with = "time::serde::rfc3339::option")]
    pub since: Option<OffsetDateTime>,
    /// Always show them.
    pub gaps: Vec<Gap>,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailLogMessages)]
pub struct Messages {
    pub entries: Vec<Message>,
    #[serde(flatten)]
    pub known: Known,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailboxLastSignIn)]
pub struct LastSignIn {
    #[schema(inline)]
    pub way: Way,
    /// Exact to about five minutes, and to about an hour for the webmail.
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailboxSignIn)]
pub struct SignIn {
    pub day: Date,
    #[schema(inline)]
    pub way: Way,
    #[schema(inline)]
    pub result: SignInResult,
    /// Absent if it is not known, and for further ones after the first of a day.
    pub address: Option<String>,
    /// Two letters. Absent if it is not known.
    pub country: Option<String>,
    /// The ID of the app password that was used.
    pub app_password: Option<String>,
    pub count: i32,
    #[serde(with = "time::serde::rfc3339")]
    pub first_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub last_at: OffsetDateTime,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct SeenCountry {
    /// Two letters.
    pub country: String,
    #[serde(with = "time::serde::rfc3339")]
    pub first_at: OffsetDateTime,
    /// Up to an hour late.
    #[serde(with = "time::serde::rfc3339")]
    pub last_at: OffsetDateTime,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailboxSignIns)]
pub struct SignIns {
    /// One for each way. Kept longer than the log.
    pub last: Vec<LastSignIn>,
    /// Newest first, at most 500.
    pub sign_ins: Vec<SignIn>,
    /// From which countries somebody has signed in, the last one first. Kept for a year after
    /// that, longer than the log.
    pub countries: Vec<SeenCountry>,
    /// To be shown wherever a country is. Absent: this platform has no list of countries.
    pub country_source: Option<CountrySource>,
    #[serde(flatten)]
    pub known: Known,
}

/// Mail to a name that nobody has.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct UnknownAddress {
    pub address: String,
    pub tries: i64,
    /// From how many servers.
    pub servers: i64,
    #[serde(with = "time::serde::rfc3339")]
    pub last_at: OffsetDateTime,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct UnknownAddresses {
    /// Most tries first, at most 200.
    pub addresses: Vec<UnknownAddress>,
    #[serde(flatten)]
    pub known: Known,
}

#[derive(Debug)]
pub struct MessagePage {
    pub data: Messages,
    pub next: Option<Uuid>,
}

#[derive(Clone)]
pub struct MailLog {
    db: Db,
    kept_days: u16,
    countries: Countries,
}

struct Span {
    from: OffsetDateTime,
    to: OffsetDateTime,
}

fn whole_days(days: u16) -> Duration {
    // One hour more, for calendars with summer time.
    Duration::days(days.into()) + Duration::HOUR
}

fn text(time: OffsetDateTime) -> String {
    let format = time::format_description::well_known::Rfc3339;
    time.replace_nanosecond(0)
        .unwrap_or(time)
        .to_offset(UtcOffset::UTC)
        .format(&format)
        .unwrap_or_default()
}

/// `everybody`: not only one mailbox.
fn span(period: Period, kept_days: u16, everybody: bool) -> Result<Span, LogError> {
    let now = OffsetDateTime::now_utc();
    let to = period.to.unwrap_or(now);
    let from = period
        .from
        .unwrap_or_else(|| to.saturating_sub(Duration::days(DAYS_OF_EVERYBODY.into())));
    if to <= from {
        return Err(invalid("to", "The end must be after the beginning."));
    }
    if everybody && to - from > whole_days(DAYS_OF_EVERYBODY) {
        return Err(invalid(
            "from",
            "Choose at most 7 days, or enter one address to look further back.",
        ));
    }
    if to - from > whole_days(kept_days) {
        return Err(invalid(
            "from",
            format!("The log is kept for {kept_days} days. Choose fewer days."),
        ));
    }
    Ok(Span { from, to })
}

struct Whose {
    customer: Uuid,
    /// The mailbox or list.
    holder: Option<Uuid>,
    is_mailbox: bool,
}

impl MailLog {
    /// `kept_days` as for the worker that deletes them.
    pub const fn new(db: Db, kept_days: u16, countries: Countries) -> Self {
        Self {
            db,
            kept_days,
            countries,
        }
    }

    pub const fn kept_days(&self) -> u16 {
        self.kept_days
    }

    /// Writes who looks at what, in the transaction that reads. Support staff cannot write in
    /// theirs, so for them it is written before.
    async fn note(
        &self,
        tx: &mut ScopedTx,
        actor: &Identity,
        event: Event<'_>,
    ) -> Result<(), LogError> {
        if actor.access == Access::Opened {
            let mut own = self.db.begin_system().await?;
            record(own.conn(), event).await?;
            own.commit().await?;
        } else {
            record(tx.conn(), event).await?;
        }
        Ok(())
    }

    pub async fn search(
        &self,
        actor: &Identity,
        search: &Search,
        page: PageRequest,
        client: &Client,
    ) -> Result<MessagePage, LogError> {
        actor.require(Permission::MailLogRead)?;
        let days = span(search.period, self.kept_days, search.address.is_none())?;
        let other = search
            .other
            .as_deref()
            .map(|text| text.trim().to_lowercase());
        if other
            .as_ref()
            .is_some_and(|text| !(3..=254).contains(&text.chars().count()))
        {
            return Err(invalid("other", "Enter 3 to 254 characters."));
        }
        let mut tx = self.db.begin(actor.scope()).await?;
        let whose = whose(&mut tx, actor, search.address.as_deref()).await?;
        let resource = match whose.holder {
            Some(id) if whose.is_mailbox => ("mailbox", id),
            Some(id) => ("forwarder", id),
            None => ("customer", whose.customer),
        };
        let detail = json!({"from": text(days.from), "to": text(days.to),
            "with_other_address": other.is_some()});
        let event = Event {
            action: Action::MailLogSearched,
            actor: Some(actor.user_id),
            resource,
            tenant: Tenant::Customer(CustomerId::from_uuid(whose.customer)),
            client: Some(client),
            detail,
        };
        self.note(&mut tx, actor, event).await?;
        limit_time(&mut tx).await?;
        // A text that hardly occurs is looked for in all messages of the company. In the order of
        // the index that is one page of the disk after the other, each at another place: 7 s for
        // 350,000 messages that are not in memory. In the order of the disk it is 1 s.
        let whole_company = other.is_some() && whose.holder.is_none();
        if whole_company {
            sqlx::query!("SET LOCAL enable_indexscan = off")
                .execute(tx.conn())
                .await?;
        }
        // The IDs are in the order of the messages.
        let end = Uuid::from_u64_pair(queue_id_at(days.to), 0);
        let before = page.before.map_or(end, |before| before.min(end));
        let direction = search
            .direction
            .map(|direction| story::Direction::from(direction).as_str());
        let rows = sqlx::query!(
            r#"WITH found AS (
             SELECT mail_node_id, id, holder_id, direction, sender, recipient, list, automatic,
                    CASE WHEN state IN ('waiting', 'delayed')
                         THEN trace.state_now(mail_node_id, id, day, state, next_try)
                         ELSE state END AS state,
                    changed_at, next_try, size, other_server, reason, code, answer
             FROM trace.deliveries
             WHERE customer_id = $1 AND ($2::uuid IS NULL OR holder_id = $2)
               AND day BETWEEN $3 AND $4 AND id >= $5 AND id < $6
               -- Passed on to the new mail server of the domain, which has an entry of its own.
               AND NOT (direction = 'received' AND other_server IS TRUE)
               AND ($7::text IS NULL OR direction = $7)
               AND (NOT $8 OR state IN ('delayed', 'refused', 'expired') OR state = 'waiting'
                    AND trace.state_now(mail_node_id, id, day, state, next_try) <> 'waiting')
               AND ($9::text IS NULL OR CASE direction
                    WHEN 'sent' THEN strpos(recipient, $9) > 0
                    WHEN 'received' THEN strpos(sender, $9) > 0
                    ELSE strpos(sender, $9) > 0 OR strpos(recipient, $9) > 0 END)
             ORDER BY id DESC LIMIT $10)
             SELECT f.id, f.holder_id, f.direction, f.sender, f.recipient, f.list, f.automatic,
                    f.state AS "state!", f.changed_at, f.next_try, f.size, f.other_server, f.reason,
                    f.code, f.answer, c.at AS "cancelled_at?",
                    c.mailbox_id = f.holder_id AND f.direction = 'sent' AS stopped
             FROM found f LEFT JOIN trace.cancelled c ON f.state = 'cancelled'
                  AND c.mail_node_id = f.mail_node_id AND c.message = trace.message_of(f.id)
             ORDER BY f.id DESC"#,
            whose.customer,
            whose.holder,
            days.from.to_utc().date(),
            days.to.to_utc().date(),
            Uuid::from_u64_pair(queue_id_at(days.from), 0),
            before,
            direction,
            search.problems,
            other,
            page.limit + 1
        )
        .fetch_all(tx.conn())
        .await?;
        if whole_company {
            sqlx::query!("SET LOCAL enable_indexscan = on")
                .execute(tx.conn())
                .await?;
        }
        let known = self.known(&mut tx, whose.customer, &days, None).await?;
        tx.commit().await?;
        let limit = usize::try_from(page.limit).unwrap_or(0);
        let next = (rows.len() > limit)
            .then(|| rows.get(limit.saturating_sub(1)).map(|row| row.id))
            .flatten();
        let messages = rows.into_iter().take(limit).filter_map(|row| {
            let direction = match story::Direction::parse(&row.direction)? {
                story::Direction::Sent => Direction::Sent,
                story::Direction::Received => Direction::Received,
                story::Direction::PassedOn => Direction::PassedOn,
            };
            let state = State::parse(&row.state)?;
            let mut message = Message {
                id: row.id,
                at: time_of(queue_id_of(row.id))?,
                direction,
                mailbox: (direction != Direction::PassedOn).then_some(row.holder_id),
                from: row.sender,
                to: row.recipient,
                list: row.list,
                automatic: row.automatic,
                state,
                reason: row.reason.as_deref().and_then(Reason::parse),
                answer: (row.code.is_some() || row.answer.is_some()).then_some(Answer {
                    code: row.code,
                    text: row.answer,
                }),
                other_server: row.other_server,
                next_try: row.next_try,
                changed_at: row.changed_at,
                size: row.size,
            };
            if matches!(state, State::Cancelled | State::Unknown) {
                message.next_try = None;
            }
            if state == State::Cancelled {
                message.changed_at = row.cancelled_at.unwrap_or(row.changed_at);
                // Whether a mailbox was stopped is nobody's business but that of its owner.
                message.reason = (row.stopped == Some(true)).then_some(Reason::SendingStopped);
                message.answer = None;
                message.other_server = None;
            }
            Some(message)
        });
        Ok(MessagePage {
            data: Messages {
                entries: messages.collect(),
                known,
            },
            next,
        })
    }

    pub async fn sign_ins(
        &self,
        actor: &Identity,
        mailbox: Uuid,
        period: Period,
        client: &Client,
    ) -> Result<SignIns, LogError> {
        actor.require(Permission::MailLogRead)?;
        let days = span(period, self.kept_days, false)?;
        let mut tx = self.db.begin(actor.scope()).await?;
        let scope = tx.scope().filter();
        let owner = sqlx::query!(
            "SELECT customer_id, created_at FROM mail.mailboxes
             WHERE id = $1 AND status <> 'deleted' AND ($2 OR customer_id = $4
                 OR customer_id IN (SELECT id FROM customer.customers WHERE reseller_id IN
                     (SELECT descendant_id FROM reseller.reseller_hierarchy WHERE ancestor_id = $3)))",
            mailbox,
            scope.all,
            scope.reseller,
            scope.customer
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or_else(not_found)?;
        let customer = owner.customer_id;
        let detail = json!({"from": text(days.from), "to": text(days.to)});
        let resource = ("mailbox", mailbox);
        let event = Event {
            action: Action::SignInsViewed,
            actor: Some(actor.user_id),
            resource,
            tenant: Tenant::Customer(CustomerId::from_uuid(customer)),
            client: Some(client),
            detail,
        };
        self.note(&mut tx, actor, event).await?;
        limit_time(&mut tx).await?;
        let rows = sqlx::query!(
            r#"SELECT day, way, result, host(address) AS address, app_password, count, first_at, last_at
               FROM trace.sign_ins
               WHERE mailbox_id = $1 AND customer_id = $2 AND day BETWEEN $3 AND $4
                 AND last_at >= $5 AND first_at < $6
               ORDER BY last_at DESC LIMIT $7"#,
            mailbox,
            customer,
            days.from.to_utc().date(),
            days.to.to_utc().date(),
            days.from,
            days.to,
            MOST_SIGN_INS
        )
        .fetch_all(tx.conn())
        .await?;
        let last = sqlx::query!(
            "SELECT way, at FROM trace.last_sign_ins WHERE mailbox_id = $1 AND customer_id = $2
             ORDER BY at DESC",
            mailbox,
            customer
        )
        .fetch_all(tx.conn())
        .await?;
        let countries = sqlx::query_as!(
            SeenCountry,
            "SELECT country, first_at, last_at FROM trace.sign_in_countries
             WHERE mailbox_id = $1 AND customer_id = $2 ORDER BY last_at DESC, country",
            mailbox,
            customer
        )
        .fetch_all(tx.conn())
        .await?;
        // Before it was made nobody can have signed in, so nothing is missing.
        let born = Some(owner.created_at);
        let known = self.known(&mut tx, customer, &days, born).await?;
        tx.commit().await?;
        let country = |address: &str| self.countries.of(address.parse().ok()?).map(str::to_owned);
        let sign_ins = rows.into_iter().filter_map(|row| {
            Some(SignIn {
                day: row.day,
                way: Way::parse(&row.way)?,
                result: SignInResult::parse(&row.result)?,
                country: row.address.as_deref().and_then(country),
                address: row.address,
                app_password: row.app_password,
                count: row.count,
                first_at: row.first_at,
                last_at: row.last_at,
            })
        });
        let last = last.into_iter().filter_map(|row| {
            Some(LastSignIn {
                way: Way::parse(&row.way)?,
                at: row.at,
            })
        });
        Ok(SignIns {
            last: last.collect(),
            sign_ins: sign_ins.collect(),
            countries,
            country_source: self.countries.source(),
            known,
        })
    }

    pub async fn unknown_recipients(
        &self,
        actor: &Identity,
        domain: Uuid,
        period: Period,
        client: &Client,
    ) -> Result<UnknownAddresses, LogError> {
        actor.require(Permission::MailLogRead)?;
        let days = span(period, self.kept_days, false)?;
        let mut tx = self.db.begin(actor.scope()).await?;
        let scope = tx.scope().filter();
        let customer = sqlx::query_scalar!(
            "SELECT customer_id FROM mail.domains
             WHERE id = $1 AND status <> 'deleted' AND ($2 OR customer_id = $4
                 OR customer_id IN (SELECT id FROM customer.customers WHERE reseller_id IN
                     (SELECT descendant_id FROM reseller.reseller_hierarchy WHERE ancestor_id = $3)))",
            domain,
            scope.all,
            scope.reseller,
            scope.customer
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or_else(not_found)?;
        let detail = json!({"from": text(days.from), "to": text(days.to)});
        let resource = ("domain", domain);
        let event = Event {
            action: Action::UnknownAddressesViewed,
            actor: Some(actor.user_id),
            resource,
            tenant: Tenant::Customer(CustomerId::from_uuid(customer)),
            client: Some(client),
            detail,
        };
        self.note(&mut tx, actor, event).await?;
        limit_time(&mut tx).await?;
        let addresses = sqlx::query_as!(
            UnknownAddress,
            r#"SELECT address, sum(count)::bigint AS "tries!", count(DISTINCT server) AS "servers!",
                      max(last_at) AS "last_at!"
               FROM trace.unknown_recipients
               WHERE domain_id = $1 AND customer_id = $2 AND day BETWEEN $3 AND $4 AND last_at >= $5
               GROUP BY address ORDER BY 2 DESC, 4 DESC LIMIT $6"#,
            domain,
            customer,
            days.from.to_utc().date(),
            days.to.to_utc().date(),
            days.from,
            MOST_UNKNOWN
        )
        .fetch_all(tx.conn())
        .await?;
        let known = self.known(&mut tx, customer, &days, None).await?;
        tx.commit().await?;
        Ok(UnknownAddresses { addresses, known })
    }

    /// Of the mail servers where the customer's domains are, and of those where they were, each
    /// for its time. Which servers these are, a customer may not read, so the platform does,
    /// for the domains that the customer sees. Gaps from before `born` are left out.
    async fn known(
        &self,
        tx: &mut ScopedTx,
        customer: Uuid,
        days: &Span,
        born: Option<OffsetDateTime>,
    ) -> Result<Known, LogError> {
        let oldest = OffsetDateTime::now_utc().date().midnight().assume_utc()
            - Duration::days(self.kept_days.into());
        let domains = sqlx::query_scalar!(
            "SELECT id FROM mail.domains WHERE customer_id = $1",
            customer
        )
        .fetch_all(tx.conn())
        .await?;
        let mut own = self.db.begin_system().await?;
        let mut stays = sqlx::query!(
            r#"WITH moves AS (
                   SELECT domain_id, source_node_id, target_node_id, opened_at,
                          lag(opened_at, 1, '-infinity') OVER (PARTITION BY domain_id
                                                               ORDER BY opened_at) AS before
                   FROM infrastructure.mail_moves
                   WHERE domain_id = ANY($1) AND opened_at IS NOT NULL),
               stays AS (
                   SELECT source_node_id AS node, before AS begins, opened_at AS ends FROM moves
                   UNION
                   SELECT d.mail_node_id, coalesce((SELECT max(opened_at) FROM moves m
                                                    WHERE m.domain_id = d.id), '-infinity'), 'infinity'
                   FROM mail.domains d WHERE d.id = ANY($1) AND d.mail_node_id IS NOT NULL)
               SELECT t.node AS "node!", greatest(s.since, t.begins) AS "begins!",
                      least(now(), t.ends) AS "ends!"
               FROM stays t JOIN trace.servers s ON s.mail_node_id = t.node
               WHERE greatest(s.since, t.begins) < t.ends"#,
            &domains
        )
        .fetch_all(own.conn())
        .await?;
        let since = stays
            .iter()
            .map(|stay| stay.begins)
            .min()
            .map(|since| since.max(oldest));
        if let Some(born) = born {
            for stay in &mut stays {
                stay.begins = stay.begins.max(born);
            }
            stays.retain(|stay| stay.begins < stay.ends);
        }
        // A server that says nothing at this moment has a gap that is still open.
        let gaps = sqlx::query_as!(
            Gap,
            r#"WITH stays AS (SELECT * FROM unnest($1::uuid[], $2::timestamptz[], $3::timestamptz[])
                                       AS t (node, begins, ends)),
                    all_gaps AS (
                        SELECT mail_node_id, from_at, to_at FROM trace.gaps
                        UNION ALL
                        SELECT mail_node_id, last_at, now() FROM trace.servers
                        WHERE last_at < now() - interval '11 minutes')
               -- Those of two servers at the same time are one: the customer knows no servers.
               SELECT lower(gap) AS "from!", upper(gap) AS "to!"
               FROM (SELECT unnest(range_agg(tstzrange(greatest(g.from_at, t.begins),
                                                       least(g.to_at, t.ends)))) AS gap
                     FROM all_gaps g JOIN stays t ON t.node = g.mail_node_id
                     WHERE g.to_at > t.begins AND g.from_at < t.ends AND g.to_at > $4 AND g.from_at < $5) one
               ORDER BY 1 DESC LIMIT 100"#,
            &stays.iter().map(|stay| stay.node).collect::<Vec<_>>(),
            &stays.iter().map(|stay| stay.begins).collect::<Vec<_>>(),
            &stays.iter().map(|stay| stay.ends).collect::<Vec<_>>(),
            days.from,
            days.to
        )
        .fetch_all(own.conn())
        .await?;
        own.commit().await?;
        Ok(Known {
            kept_days: self.kept_days,
            since,
            gaps,
        })
    }
}

/// Longer than the pages of the portal wait. The plan is made for these values: one for all
/// would read the days of everybody.
async fn limit_time(tx: &mut ScopedTx) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "SELECT set_config('statement_timeout', '5s', true) AS time,
                set_config('plan_cache_mode', 'force_custom_plan', true) AS plan"
    )
    .fetch_one(tx.conn())
    .await?;
    Ok(())
}

/// People of the customer may search everything of theirs, and everybody else one address.
async fn whose(
    tx: &mut ScopedTx,
    actor: &Identity,
    address: Option<&str>,
) -> Result<Whose, LogError> {
    let Some(address) = address else {
        return match actor.tenant {
            Tenant::Customer(id) if actor.access == Access::Full => Ok(Whose {
                customer: id.as_uuid(),
                holder: None,
                is_mailbox: false,
            }),
            _ => Err(invalid(
                "address",
                "Enter the complete address of one mailbox, list or forwarding address.",
            )),
        };
    };
    const UNKNOWN: &str =
        "No mailbox, list or forwarding address has this address. Enter it completely.";
    let address = address.trim().to_lowercase();
    let (local, domain) = address
        .rsplit_once('@')
        .ok_or_else(|| invalid("address", UNKNOWN))?;
    let scope = tx.scope().filter();
    let found = sqlx::query!(
        r#"SELECT a.customer_id, a.mailbox_id, coalesce(a.mailbox_id, a.forwarder_id) AS "holder!"
           FROM mail.addresses a JOIN mail.domains d ON d.id = a.domain_id
           WHERE a.local_part = $1 AND d.name = $2 AND d.status <> 'deleted'
             AND ($3 OR a.customer_id = $5
                 OR a.customer_id IN (SELECT id FROM customer.customers WHERE reseller_id IN
                     (SELECT descendant_id FROM reseller.reseller_hierarchy WHERE ancestor_id = $4)))"#,
        local,
        domain,
        scope.all,
        scope.reseller,
        scope.customer
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or_else(|| invalid("address", UNKNOWN))?;
    Ok(Whose {
        customer: found.customer_id,
        holder: Some(found.holder),
        is_mailbox: found.mailbox_id.is_some(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_has_an_end() {
        let to = OffsetDateTime::now_utc();
        let period = |days: i64| Period {
            from: Some(to - Duration::days(days)),
            to: Some(to),
        };
        assert!(span(period(7), 30, true).is_ok());
        assert!(span(period(8), 30, true).is_err());
        assert!(span(period(30), 30, false).is_ok());
        assert!(span(period(31), 30, false).is_err());
        assert!(span(period(0), 30, false).is_err());
        let week = span(Period::default(), 30, true).unwrap();
        assert_eq!(week.to - week.from, Duration::days(7));
        let far = Period {
            from: Some(time::PrimitiveDateTime::MIN.assume_utc()),
            to: Some(time::PrimitiveDateTime::MAX.assume_utc()),
        };
        assert!(span(far, 180, false).is_err());
        let early = Period {
            from: None,
            to: Some(time::PrimitiveDateTime::MIN.assume_utc()),
        };
        assert!(span(early, 180, false).is_err());
    }
}
