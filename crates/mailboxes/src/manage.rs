use std::collections::{BTreeSet, HashMap};

use resellermail_audit::{Action, Event, iso, record};
use resellermail_core::{
    Client, CsvFile, CustomerId, LINES_AT_ONCE, MailboxId, Page, PageRequest, megabytes,
};
use resellermail_rbac::{Access, Identity, Permission, ScopedTx, Tenant};
use resellermail_tenants::{
    SuspensionReason, refuse_while_moving, resolve_customer, resolve_reseller,
};
use secrecy::SecretString;
use serde_json::json;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::{
    ChangeUses, Entry, HandedOver, KEEP_DAYS, MAX_QUOTA, MIN_QUOTA, Mailbox, MailboxAccess,
    MailboxError, MailboxKind, MailboxStatus, MailboxUses, Mailboxes, Recovery, SendingBlock,
    TwoStepState,
    absence::{add_absences, states},
    address::{Address, Owner, Place, lock_customer, parse_aliases, place, reserve},
    holder::{add_holders, taken, taken_for},
    import::generate_password,
    invalid,
    limits::{Limits, wrong_aliases, wrong_quota},
    links::{self, Invitation, Invited, SendTo, check_budget, end_links, note_invitation},
    names::{
        WaitingMail, aliases_go, lock_domain, not_blocked_for_abuse, refuse_portal_address,
        refuse_portal_names, release_address, take_address_back,
    },
    password_told,
    recovery::{Stays, drop_address, tell_removed},
    rules::inside,
    shared::{add_members, people},
    told::Post,
};

pub struct NewMailbox {
    pub address: String,
    pub display_name: Option<String>,
    pub kind: MailboxKind,
    /// Of a person, and only there.
    pub password: Option<SecretString>,
    /// Instead of a password: the owner chooses it.
    pub invite: Option<SendTo>,
    /// 1 GiB if absent, or less if the subscription allows only that.
    pub quota_bytes: Option<i64>,
    pub aliases: Vec<String>,
    pub allowed: ChangeUses,
    /// Who can open the shared mailbox.
    pub members: Vec<Uuid>,
}

/// Fields to change; `None` leaves one as it is and an empty name removes it.
#[derive(Clone, Debug, Default)]
pub struct Changes {
    pub display_name: Option<String>,
    pub quota_bytes: Option<i64>,
    pub allowed: ChangeUses,
    /// Of its company's rules for signing in. Only for the mailbox of a person.
    pub two_step_exempt: Option<bool>,
    pub networks_exempt: Option<bool>,
    /// See `crate::rules::inside`.
    pub inside_only: Option<bool>,
}

#[derive(Clone, Debug, Default)]
pub struct MailboxFilter {
    pub kind: Option<MailboxKind>,
    pub status: Option<MailboxStatus>,
    pub customer: Option<Uuid>,
    /// Its customers and those of all resellers below it.
    pub reseller: Option<Uuid>,
    pub domain: Option<Uuid>,
    pub import: Option<Uuid>,
    /// Part of the address.
    pub search: Option<String>,
    /// 80 percent of the storage is used, or more: from there on people are warned.
    pub nearly_full: bool,
    /// Active, of a person, there before this day in India, and nobody signed in since.
    pub unused_since: Option<Date>,
    /// With an automatic reply that has not ended.
    pub absence: bool,
    /// The owner has not chosen a password yet.
    pub awaiting_password: bool,
    pub two_step: Option<TwoStepFilter>,
    /// Only for the inside of the company, or not.
    pub inside_only: Option<bool>,
}

/// Mailboxes of people, by their two-step sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TwoStepFilter {
    On,
    /// Neither set up, nor locked, nor exempt.
    Missing,
    /// The time for it is over.
    Locked,
    Exempt,
}

impl TwoStepFilter {
    const fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Missing => "missing",
            Self::Locked => "locked",
            Self::Exempt => "exempt",
        }
    }
}

struct Row {
    id: Uuid,
    customer_id: Uuid,
    customer_name: String,
    domain_id: Uuid,
    address: String,
    display_name: Option<String>,
    state: String,
    suspension_reason: Option<String>,
    purge_at: Option<OffsetDateTime>,
    quota_bytes: i64,
    used_bytes: Option<i64>,
    checked_at: Option<OffsetDateTime>,
    missing_since: Option<OffsetDateTime>,
    import_id: Option<Uuid>,
    created_at: OffsetDateTime,
    server_work: bool,
    last_error: Option<String>,
    domain_suspended: bool,
    moving: bool,
    access: String,
    aliases: Vec<String>,
    allow_imap: bool,
    allow_pop3: bool,
    allow_manage_sieve: bool,
    allow_dav: bool,
    allow_active_sync: bool,
    allow_sending: bool,
    two_step: Option<bool>,
    two_step_due_at: Option<OffsetDateTime>,
    two_step_exempt: bool,
    two_step_locked: bool,
    networks_exempt: bool,
    sending_blocked_at: Option<OffsetDateTime>,
    block_password_changed: bool,
    password_lost_at: Option<OffsetDateTime>,
    customer_sending_blocked_at: Option<OffsetDateTime>,
    kind: String,
    members: Option<i64>,
    address_released: bool,
    address_releasing: bool,
    handed_over: Option<sqlx::types::Json<HandedOver>>,
}

impl Row {
    fn into_mailbox(self, platform: bool) -> Result<Mailbox, MailboxError> {
        let kind = MailboxKind::parse(&self.kind)?;
        Ok(Mailbox {
            id: self.id,
            kind,
            members: self.members,
            customer: self.customer_id,
            customer_name: self.customer_name,
            domain: self.domain_id,
            address: self.address,
            address_released: self.address_released,
            address_releasing: self.address_releasing,
            handed_over: self.handed_over.map(|handed_over| handed_over.0),
            address_with: None,
            address_taken: false,
            came_from: None,
            display_name: self.display_name,
            aliases: self.aliases,
            status: MailboxStatus::parse(&self.state)?,
            access: MailboxAccess::parse(&self.access)?,
            allowed: MailboxUses {
                imap: self.allow_imap,
                pop3: self.allow_pop3,
                manage_sieve: self.allow_manage_sieve,
                dav: self.allow_dav,
                active_sync: self.allow_active_sync && kind == MailboxKind::Person,
                sending: self.allow_sending,
            },
            sending_block: self
                .sending_blocked_at
                .map(|since| SendingBlock::new(since, self.block_password_changed, kind)),
            password_lost_at: self.password_lost_at,
            customer_sending_blocked_at: self.customer_sending_blocked_at,
            two_step: (kind == MailboxKind::Person).then(|| TwoStepState::of(self.two_step)),
            two_step_due_at: self.two_step_due_at,
            two_step_exempt: self.two_step_exempt,
            two_step_locked: self.two_step_locked,
            networks_exempt: self.networks_exempt,
            inside_only: false,
            domain_suspended: self.domain_suspended,
            moving: self.moving,
            pending: self.server_work,
            suspension_reason: self
                .suspension_reason
                .as_deref()
                .map(SuspensionReason::parse)
                .transpose()?,
            quota_bytes: self.quota_bytes,
            used_bytes: self.used_bytes,
            checked_at: self.checked_at,
            created_at: self.created_at,
            purge_at: self.purge_at,
            import: self.import_id,
            missing_since: self.missing_since.filter(|_| platform),
            last_error: self.last_error.filter(|_| platform),
            last_sign_in_at: None,
            absence: None,
            awaiting_password: false,
            invitation: None,
            recovery: None,
        })
    }
}

/// For the list as a file.
fn two_step_word(row: &Row) -> &'static str {
    match row.two_step {
        _ if row.kind != MailboxKind::Person.as_str() => "",
        _ if row.two_step_locked => "locked",
        Some(true) => "on",
        _ if row.two_step_exempt => "exempt",
        seen => TwoStepState::of(seen).as_str(),
    }
}

pub(crate) async fn find(tx: &mut ScopedTx, id: Uuid) -> Result<Mailbox, MailboxError> {
    let scope = tx.scope().filter();
    let mut mailbox = sqlx::query_as!(
        Row,
        r#"SELECT id AS "id!", customer_id AS "customer_id!", domain_id AS "domain_id!",
               address AS "address!", display_name, state AS "state!", suspension_reason, purge_at,
               quota_bytes AS "quota_bytes!", used_bytes, checked_at, missing_since, import_id,
               created_at AS "created_at!", server_work AS "server_work!", last_error,
               domain_suspended AS "domain_suspended!", access AS "access!", aliases AS "aliases!",
               allow_imap AS "allow_imap!", allow_pop3 AS "allow_pop3!",
               allow_manage_sieve AS "allow_manage_sieve!", allow_dav AS "allow_dav!",
               allow_active_sync AS "allow_active_sync!", allow_sending AS "allow_sending!",
               two_step, two_step_due_at, two_step_exempt AS "two_step_exempt!",
               two_step_locked AS "two_step_locked!", networks_exempt AS "networks_exempt!",
               sending_blocked_at, password_lost_at, customer_sending_blocked_at,
               block_password_changed AS "block_password_changed!", kind AS "kind!", members,
               address_released AS "address_released!", address_releasing AS "address_releasing!",
               mail.handed_over(id) AS "handed_over: sqlx::types::Json<HandedOver>",
               (SELECT d.moving_since IS NOT NULL FROM mail.domains d
                WHERE d.id = domain_id) AS "moving!",
               (SELECT c.name FROM customer.customers c
                WHERE c.id = customer_id) AS "customer_name!"
           FROM mail.mailbox_details
           WHERE id = $4 AND ($1 OR customer_id = $3 OR customer_id IN (
               SELECT c.id FROM customer.customers c
               JOIN reseller.reseller_hierarchy h ON h.descendant_id = c.reseller_id
               WHERE h.ancestor_id = $2))"#,
        scope.all,
        scope.reseller,
        scope.customer,
        id
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(MailboxError::NotFound)?
    .into_mailbox(scope.all)?;
    add_absences(tx, std::slice::from_mut(&mut mailbox)).await?;
    add_links(tx, std::slice::from_mut(&mut mailbox)).await?;
    add_holders(tx, std::slice::from_mut(&mut mailbox)).await?;
    Ok(mailbox)
}

/// Fills in what concerns the choice of a password, and what the view does not have. The mailboxes come from the scope.
async fn add_links(tx: &mut ScopedTx, mailboxes: &mut [Mailbox]) -> Result<(), sqlx::Error> {
    let ids: Vec<Uuid> = mailboxes.iter().map(|mailbox| mailbox.id).collect();
    let rows = sqlx::query!(
        r#"SELECT m.id AS "id!", m.awaiting_password AS "awaiting_password!", m.invited_to,
                  m.invitation_expires_at,
                  m.invitation_expires_at <= now() AS "expired?", m.inside_only AS "inside_only!",
                  r.email AS "email?", r.usable_from AS "usable_from?"
           FROM mail.mailboxes m LEFT JOIN mail.mailbox_recovery r ON r.mailbox_id = m.id
           WHERE m.id = ANY ($1)
             AND (m.awaiting_password OR m.invitation_expires_at IS NOT NULL OR r.email IS NOT NULL
                  OR m.inside_only)"#,
        &ids
    )
    .fetch_all(tx.conn())
    .await?;
    let mut rows: HashMap<Uuid, _> = rows.into_iter().map(|row| (row.id, row)).collect();
    for mailbox in mailboxes {
        let Some(row) = rows.remove(&mailbox.id) else {
            continue;
        };
        mailbox.awaiting_password = row.awaiting_password;
        mailbox.inside_only = row.inside_only;
        mailbox.invitation = row.invitation_expires_at.map(|expires_at| Invitation {
            sent_to: row.invited_to,
            expires_at,
            expired: row.expired.unwrap_or_default(),
        });
        mailbox.recovery = row
            .email
            .zip(row.usable_from)
            .map(|(email, usable_from)| Recovery {
                email_hint: links::hint(&email),
                usable_from,
            });
    }
    Ok(())
}

/// `ids` come from the scope.
async fn last_sign_ins(
    tx: &mut ScopedTx,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, OffsetDateTime>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT mailbox_id, max(at) AS "at!" FROM trace.last_sign_ins
           WHERE mailbox_id = ANY($1) GROUP BY mailbox_id"#,
        ids
    )
    .fetch_all(tx.conn())
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.mailbox_id, row.at))
        .collect())
}

async fn check(tx: &mut ScopedTx, filter: &MailboxFilter) -> Result<(), MailboxError> {
    if let Some(customer) = filter.customer {
        resolve_customer(tx, customer).await?;
    }
    if let Some(reseller) = filter.reseller {
        resolve_reseller(tx, reseller).await?;
    }
    if let Some(day) = filter.unused_since {
        // Before that nobody wrote sign-ins down, so all mailboxes would look unused.
        let first = sqlx::query_scalar!(
            "SELECT ((min(since) AT TIME ZONE 'Asia/Kolkata') - interval '1 microsecond')::date + 1
             FROM trace.servers"
        )
        .fetch_one(tx.conn())
        .await?;
        if first.is_none_or(|first| day < first) {
            return Err(MailboxError::SignInsNotKnown(first));
        }
    }
    Ok(())
}

/// Newest first. Two queries for the same reason as for domains.
async fn select(
    tx: &mut ScopedTx,
    filter: &MailboxFilter,
    page: PageRequest,
) -> Result<Vec<Row>, sqlx::Error> {
    let scope = tx.scope().filter();
    let status = filter.status.map(MailboxStatus::as_str);
    let kind = filter.kind.map(MailboxKind::as_str);
    if scope.all && filter.customer.is_none() && filter.reseller.is_none() {
        return sqlx::query_as!(
            Row,
            r#"SELECT id AS "id!", customer_id AS "customer_id!", domain_id AS "domain_id!",
               address AS "address!", display_name, state AS "state!", suspension_reason, purge_at,
               quota_bytes AS "quota_bytes!", used_bytes, checked_at, missing_since, import_id,
               created_at AS "created_at!", server_work AS "server_work!", last_error,
               domain_suspended AS "domain_suspended!", access AS "access!", aliases AS "aliases!",
               allow_imap AS "allow_imap!", allow_pop3 AS "allow_pop3!",
               allow_manage_sieve AS "allow_manage_sieve!", allow_dav AS "allow_dav!",
               allow_active_sync AS "allow_active_sync!", allow_sending AS "allow_sending!",
               two_step, two_step_due_at, two_step_exempt AS "two_step_exempt!",
               two_step_locked AS "two_step_locked!", networks_exempt AS "networks_exempt!",
               sending_blocked_at, password_lost_at, customer_sending_blocked_at,
               block_password_changed AS "block_password_changed!", kind AS "kind!", members,
               address_released AS "address_released!", address_releasing AS "address_releasing!",
               mail.handed_over(id) AS "handed_over: sqlx::types::Json<HandedOver>",
               (SELECT d.moving_since IS NOT NULL FROM mail.domains d
                WHERE d.id = domain_id) AS "moving!",
               (SELECT c.name FROM customer.customers c
                WHERE c.id = customer_id) AS "customer_name!"
               FROM mail.mailbox_details
               WHERE ($1::text IS NULL OR state = $1)
                 AND ($2::uuid IS NULL OR domain_id = $2)
                 AND ($3::uuid IS NULL OR import_id = $3)
                 AND ($4::text IS NULL OR strpos(address, lower($4)) > 0)
                 AND ($5::uuid IS NULL OR id < $5)
                 AND ($7::text IS NULL OR kind = $7)
                 AND (NOT $8 OR used_bytes::numeric * 10 >= quota_bytes::numeric * 8)
                 AND ($9::date IS NULL OR state = 'active' AND kind = 'person'
                      AND created_at < $9::timestamp AT TIME ZONE 'Asia/Kolkata'
                      AND NOT EXISTS (SELECT 1 FROM trace.last_sign_ins l
                                      WHERE l.mailbox_id = mailbox_details.id
                                        AND l.at >= $9::timestamp AT TIME ZONE 'Asia/Kolkata'))
                 AND (NOT $10 OR id IN (SELECT mailbox_id FROM mail.mailbox_absences WHERE enabled))
                 AND (NOT $11 OR EXISTS (SELECT 1 FROM mail.mailboxes w
                                        WHERE w.id = mailbox_details.id AND w.awaiting_password))
                 AND ($12::text IS NULL OR kind = 'person' AND CASE $12
                          WHEN 'on' THEN coalesce(two_step, false) WHEN 'locked' THEN two_step_locked
                          WHEN 'exempt' THEN two_step_exempt
                          ELSE two_step IS NOT TRUE AND NOT two_step_locked AND NOT two_step_exempt END)
                 AND ($13::boolean IS NULL OR EXISTS (SELECT 1 FROM mail.mailboxes w
                          WHERE w.id = mailbox_details.id AND w.inside_only = $13))
               ORDER BY id DESC LIMIT $6"#,
            status,
            filter.domain,
            filter.import,
            filter.search.as_deref(),
            page.before,
            page.limit + 1,
            kind,
            filter.nearly_full,
            filter.unused_since,
            filter.absence,
            filter.awaiting_password,
            filter.two_step.map(TwoStepFilter::as_str),
            filter.inside_only,
        )
        .fetch_all(tx.conn())
        .await;
    }
    sqlx::query_as!(
        Row,
        r#"
        WITH customers AS MATERIALIZED (
            SELECT c.id FROM customer.customers c
            WHERE ($1 OR c.id = $3
                   OR c.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                        WHERE ancestor_id = $2))
              AND ($4::uuid IS NULL OR c.id = $4)
              AND ($11::uuid IS NULL OR c.reseller_id IN (
                       SELECT descendant_id FROM reseller.reseller_hierarchy WHERE ancestor_id = $11))
        )
        SELECT id AS "id!", customer_id AS "customer_id!", domain_id AS "domain_id!",
               address AS "address!", display_name, state AS "state!", suspension_reason, purge_at,
               quota_bytes AS "quota_bytes!", used_bytes, checked_at, missing_since, import_id,
               created_at AS "created_at!", server_work AS "server_work!", last_error,
               domain_suspended AS "domain_suspended!", access AS "access!", aliases AS "aliases!",
               allow_imap AS "allow_imap!", allow_pop3 AS "allow_pop3!",
               allow_manage_sieve AS "allow_manage_sieve!", allow_dav AS "allow_dav!",
               allow_active_sync AS "allow_active_sync!", allow_sending AS "allow_sending!",
               two_step, two_step_due_at, two_step_exempt AS "two_step_exempt!",
               two_step_locked AS "two_step_locked!", networks_exempt AS "networks_exempt!",
               sending_blocked_at, password_lost_at, customer_sending_blocked_at,
               block_password_changed AS "block_password_changed!", kind AS "kind!", members,
               address_released AS "address_released!", address_releasing AS "address_releasing!",
               mail.handed_over(id) AS "handed_over: sqlx::types::Json<HandedOver>",
               (SELECT d.moving_since IS NOT NULL FROM mail.domains d
                WHERE d.id = domain_id) AS "moving!",
               (SELECT c.name FROM customer.customers c
                WHERE c.id = customer_id) AS "customer_name!"
        FROM (SELECT m.* FROM customers t CROSS JOIN LATERAL (
                  SELECT * FROM mail.mailbox_details
                  WHERE customer_id = t.id
                    AND ($5::text IS NULL OR state = $5)
                    AND ($6::uuid IS NULL OR domain_id = $6)
                    AND ($7::uuid IS NULL OR import_id = $7)
                    AND ($8::text IS NULL OR strpos(address, lower($8)) > 0)
                    AND ($9::uuid IS NULL OR id < $9)
                    AND ($12::text IS NULL OR kind = $12)
                    AND (NOT $13 OR used_bytes::numeric * 10 >= quota_bytes::numeric * 8)
                    AND ($14::date IS NULL OR state = 'active' AND kind = 'person'
                         AND created_at < $14::timestamp AT TIME ZONE 'Asia/Kolkata'
                         AND NOT EXISTS (SELECT 1 FROM trace.last_sign_ins l
                                         WHERE l.mailbox_id = mailbox_details.id
                                           AND l.at >= $14::timestamp AT TIME ZONE 'Asia/Kolkata'))
                    AND (NOT $15 OR id IN (SELECT mailbox_id FROM mail.mailbox_absences
                                           WHERE enabled AND customer_id = t.id))
                 AND (NOT $16 OR EXISTS (SELECT 1 FROM mail.mailboxes w
                                        WHERE w.id = mailbox_details.id AND w.awaiting_password))
                 AND ($17::text IS NULL OR kind = 'person' AND CASE $17
                          WHEN 'on' THEN coalesce(two_step, false) WHEN 'locked' THEN two_step_locked
                          WHEN 'exempt' THEN two_step_exempt
                          ELSE two_step IS NOT TRUE AND NOT two_step_locked AND NOT two_step_exempt END)
                 AND ($18::boolean IS NULL OR EXISTS (SELECT 1 FROM mail.mailboxes w
                          WHERE w.id = mailbox_details.id AND w.inside_only = $18))
                  ORDER BY id DESC LIMIT $10) m) found
        ORDER BY id DESC LIMIT $10
        "#,
        scope.all,
        scope.reseller,
        scope.customer,
        filter.customer,
        status,
        filter.domain,
        filter.import,
        filter.search.as_deref(),
        page.before,
        page.limit + 1,
        filter.reseller,
        kind,
        filter.nearly_full,
        filter.unused_since,
        filter.absence,
        filter.awaiting_password,
        filter.two_step.map(TwoStepFilter::as_str),
        filter.inside_only,
    )
    .fetch_all(tx.conn())
    .await
}

/// Finds and locks a mailbox. The second value is the authority of whoever
/// suspended it.
pub(crate) async fn target(
    tx: &mut ScopedTx,
    id: MailboxId,
) -> Result<(Mailbox, Option<i16>), MailboxError> {
    // Lock first: what is read afterwards is then current. Row-level security
    // already limits this statement to the scope.
    let rank = sqlx::query_scalar!(
        "SELECT suspension_rank FROM mail.mailboxes WHERE id = $1 FOR UPDATE",
        id.as_uuid()
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(MailboxError::NotFound)?;
    Ok((find(tx, id.as_uuid()).await?, rank))
}

fn may_lift(actor: &Identity, rank: Option<i16>) -> Result<(), MailboxError> {
    if rank.is_some_and(|rank| rank > actor.authority()) {
        return Err(MailboxError::Forbidden(
            "This mailbox was suspended by someone above you. Ask them to change it.",
        ));
    }
    Ok(())
}

/// Nobody opens it, and the copy of the old mail replaces the password.
fn not_handed_over(mailbox: &Mailbox) -> Result<(), MailboxError> {
    if mailbox.handed_over.is_some() {
        return Err(MailboxError::Conflict(
            "This mailbox was handed over to colleagues. Take that back first.",
        ));
    }
    Ok(())
}

pub(crate) fn not_deleted(mailbox: &Mailbox) -> Result<(), MailboxError> {
    match mailbox.status {
        MailboxStatus::Deleting => Err(MailboxError::Conflict(
            "This mailbox is deleted. Restore it first.",
        )),
        MailboxStatus::Purging => Err(MailboxError::Conflict("This mailbox is being destroyed.")),
        _ if mailbox.address_released || mailbox.address_releasing => Err(MailboxError::Conflict(
            "This mailbox is closed, because its address was given away.",
        )),
        _ => Ok(()),
    }
}

/// What a shared mailbox does not have.
pub(crate) fn of_a_person(mailbox: &Mailbox) -> Result<(), MailboxError> {
    if mailbox.kind == MailboxKind::Shared {
        return Err(MailboxError::Conflict(
            "A shared mailbox has no password and no sign-in of its own. Its members open it \
             with theirs.",
        ));
    }
    Ok(())
}

const ONLY_SENDING: MailboxError = invalid(
    "allowed",
    "Members use their own mail programs. For a shared mailbox, only sending can be changed.",
);

pub(crate) fn has_alias(mailbox: &Mailbox, name: &str) -> bool {
    let known = |alias: &String| {
        alias
            .rsplit_once('@')
            .is_some_and(|(local, _)| local == name)
    };
    mailbox.aliases.iter().any(known)
}

/// An empty name is none.
pub(crate) fn valid_name(name: &str) -> Result<Option<String>, MailboxError> {
    let name = name.trim();
    if name.chars().count() > 200 || name.chars().any(char::is_control) {
        return Err(invalid(
            "display_name",
            "Enter a name of up to 200 characters.",
        ));
    }
    Ok((!name.is_empty()).then(|| name.to_owned()))
}

pub(crate) fn valid_quota(bytes: i64) -> Result<i64, MailboxError> {
    if (MIN_QUOTA..=MAX_QUOTA).contains(&bytes) {
        return Ok(bytes);
    }
    Err(invalid(
        "quota_bytes",
        "A mailbox can have between 10 MB (0.01 GB) and 1 TB (1024 GB).",
    ))
}

/// A mailbox that passed all checks which need no database.
pub(crate) struct Spec {
    pub kind: MailboxKind,
    pub address: Address,
    pub display_name: Option<String>,
    /// `None`: as [`Limits::sizes`] says.
    pub quota_bytes: Option<i64>,
    pub aliases: Vec<String>,
    pub allowed: MailboxUses,
}

impl Spec {
    pub fn new(
        address: &str,
        display_name: Option<&str>,
        quota_bytes: Option<i64>,
        aliases: &[String],
    ) -> Result<Self, MailboxError> {
        let address = Address::parse(address)?;
        Ok(Self {
            kind: MailboxKind::Person,
            display_name: valid_name(display_name.unwrap_or_default())?,
            quota_bytes: quota_bytes.map(valid_quota).transpose()?,
            aliases: parse_aliases(aliases, &address)?,
            allowed: MailboxUses::NEW,
            address,
        })
    }

    /// Words that make its password guessable.
    pub fn context(&self) -> Vec<String> {
        let mut words = vec![self.address.to_string()];
        words.extend(self.display_name.clone());
        words
    }

    /// Whether mail to this address arrives in the mailbox.
    pub fn has(&self, email: &str) -> bool {
        email.rsplit_once('@').is_some_and(|(name, domain)| {
            domain == self.address.domain
                && (name == self.address.local_part || self.aliases.iter().any(|a| a == name))
        })
    }
}

pub(crate) struct Source<'a> {
    pub import: Option<Uuid>,
    pub request_key: Option<&'a str>,
    /// Position in an import. Later ones start later, so that a large import
    /// does not hold up single mailboxes of others.
    pub position: usize,
}

/// A mailbox without an address yet. The caller sees to that.
pub(crate) async fn insert_nameless(
    tx: &mut ScopedTx,
    place: Place,
    spec: &Spec,
    quota_bytes: i64,
    password_hash: Option<&str>,
    source: &Source<'_>,
) -> Result<MailboxId, MailboxError> {
    let id = MailboxId::new();
    sqlx::query!(
        "INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, display_name,
             quota_bytes, password_hash, import_id, request_key, next_run_at,
             allow_imap, allow_pop3, allow_manage_sieve, allow_sending, kind, allow_dav,
             allow_active_sync)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, now() + make_interval(secs => $10),
             $11, $12, $13, $14, $15, $16, $17)",
        id.as_uuid(),
        place.customer,
        place.domain,
        spec.address.local_part,
        spec.display_name,
        quota_bytes,
        password_hash,
        source.import,
        source.request_key,
        f64::from(u32::try_from(source.position).unwrap_or(u32::MAX)) * 0.2,
        spec.allowed.imap,
        spec.allowed.pop3,
        spec.allowed.manage_sieve,
        spec.allowed.sending,
        spec.kind.as_str(),
        spec.allowed.dav,
        spec.allowed.active_sync
    )
    .execute(tx.conn())
    .await?;
    Ok(id)
}

/// `Err` if the address or an alias is taken; the transaction must then not be
/// committed.
pub(crate) async fn insert(
    tx: &mut ScopedTx,
    place: Place,
    spec: &Spec,
    quota_bytes: i64,
    password_hash: Option<&str>,
    source: &Source<'_>,
) -> Result<Result<MailboxId, MailboxId>, MailboxError> {
    let id = insert_nameless(tx, place, spec, quota_bytes, password_hash, source).await?;
    let name = std::slice::from_ref(&spec.address.local_part);
    let free = reserve(tx, place, Owner::Mailbox(id.as_uuid()), name).await?
        && reserve(tx, place, Owner::Alias(id.as_uuid()), &spec.aliases).await?;
    Ok(if free { Ok(id) } else { Err(id) })
}

pub(crate) const KEY_USED: MailboxError =
    MailboxError::Conflict("This Idempotency-Key was already used for another request.");

pub(crate) fn valid_key(key: Option<&str>) -> Result<(), MailboxError> {
    if key.is_some_and(|key| key.is_empty() || key.len() > 100) {
        return Err(invalid(
            "Idempotency-Key",
            "Use between 1 and 100 characters.",
        ));
    }
    Ok(())
}

/// Tells the worker about a change of the settings. Blocking is `urgent`.
pub(crate) async fn touch(
    tx: &mut ScopedTx,
    id: MailboxId,
    urgent: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE mail.mailboxes
         SET revision = revision + 1, urgent = urgent OR $2, next_run_at = now()
         WHERE id = $1",
        id.as_uuid(),
        urgent
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// What removes an address or mail needs the authority to lift every suspension
/// that applies to it: of the mailbox, its domain and its customer.
pub(crate) async fn may_remove(
    tx: &mut ScopedTx,
    actor: &Identity,
    mailbox: &Mailbox,
    rank: Option<i16>,
) -> Result<(), MailboxError> {
    may_lift(actor, rank)?;
    let above = sqlx::query_scalar!(
        "SELECT greatest(c.status_rank, d.suspension_rank)
         FROM mail.domains d JOIN customer.customers c ON c.id = d.customer_id WHERE d.id = $1",
        mailbox.domain
    )
    .fetch_one(tx.conn())
    .await?;
    if above.is_some_and(|rank| rank > actor.authority()) {
        return Err(MailboxError::Forbidden(
            "This customer or domain was suspended by someone above you. Ask them to do it.",
        ));
    }
    Ok(())
}

/// What else happens with a new password from an administrator.
#[derive(Clone, Copy, Debug, Default)]
pub struct PasswordReset {
    /// The way back in after losing the phone. Otherwise the two-step sign-in stays.
    pub remove_two_step: bool,
    /// The owner is still the same person. Otherwise the private address goes.
    pub keep_recovery: bool,
}

impl Mailboxes {
    pub async fn list(
        &self,
        actor: &Identity,
        filter: &MailboxFilter,
        page: PageRequest,
        client: &Client,
    ) -> Result<Page<Mailbox>, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        if filter.unused_since.is_some() {
            actor.require(Permission::MailLogRead)?;
        }
        check(&mut tx, filter).await?;
        let platform = tx.scope().filter().all;
        let rows = select(&mut tx, filter, page).await?;
        let mut signed_in = HashMap::new();
        if let Some(day) = filter.unused_since {
            let mut customers: BTreeSet<Uuid> = rows.iter().map(|row| row.customer_id).collect();
            // Also when no mailbox is unused: that says something as well.
            if let Tenant::Customer(own) = actor.tenant {
                customers.insert(own.as_uuid());
            }
            let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
            signed_in = last_sign_ins(&mut tx, &ids).await?;
            let detail = json!({"unused_since": day.to_string()});
            let action = Action::SignInsViewed;
            self.note_sign_ins(&mut tx, actor, client, action, &customers, &detail)
                .await?;
        }
        let page = Page::from_rows(rows, page.limit, |row| row.id);
        let mut items = page
            .items
            .into_iter()
            .map(|row| {
                let last_sign_in_at = signed_in.get(&row.id).copied();
                Ok(Mailbox {
                    last_sign_in_at,
                    ..row.into_mailbox(platform)?
                })
            })
            .collect::<Result<Vec<_>, MailboxError>>()?;
        add_absences(&mut tx, &mut items).await?;
        add_links(&mut tx, &mut items).await?;
        add_holders(&mut tx, &mut items).await?;
        tx.commit().await?;
        Ok(Page {
            items,
            next: page.next,
        })
    }

    /// Each customer reads who has looked at the sign-ins of its mailboxes.
    pub(crate) async fn note_sign_ins(
        &self,
        tx: &mut ScopedTx,
        actor: &Identity,
        client: &Client,
        action: Action,
        customers: &BTreeSet<Uuid>,
        detail: &serde_json::Value,
    ) -> Result<(), sqlx::Error> {
        let event = |customer: Uuid| Event {
            action,
            actor: Some(actor.user_id),
            resource: ("customer", customer),
            tenant: Tenant::Customer(CustomerId::from_uuid(customer)),
            client: Some(client),
            detail: detail.clone(),
        };
        // Support staff cannot write in the transaction that reads.
        if actor.access == Access::Opened {
            let mut own = self.auth.db().begin_system().await?;
            for customer in customers {
                record(own.conn(), event(*customer)).await?;
            }
            return own.commit().await;
        }
        for customer in customers {
            record(tx.conn(), event(*customer)).await?;
        }
        Ok(())
    }

    /// Everything that [`Self::list`] would show on all its pages, as a CSV file. The last
    /// sign-ins only for those who may see them.
    pub async fn export(
        &self,
        actor: &Identity,
        filter: &MailboxFilter,
        client: &Client,
    ) -> Result<Vec<u8>, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        let sign_ins = actor.has(Permission::MailLogRead);
        if filter.unused_since.is_some() {
            actor.require(Permission::MailLogRead)?;
        }
        check(&mut tx, filter).await?;
        let columns = [
            "Address",
            "Name",
            "Kind",
            "Customer",
            "State",
            "Aliases",
            "Used (MB)",
            "Allowed (MB)",
            "Used (%)",
            "Last sign-in (IST)",
            "Created (IST)",
            "Automatic reply",
            "Two-step sign-in",
            "Two-step sign-in until (IST)",
            "Allowed networks",
        ];
        let shown = |place: usize| sign_ins || columns.get(place) != Some(&"Last sign-in (IST)");
        let head = columns.iter().enumerate();
        let head: Vec<&str> = head
            .filter_map(|(place, name)| shown(place).then_some(*name))
            .collect();
        let mut file = CsvFile::new(&head)?;
        let mut customers = BTreeSet::new();
        let mut page = PageRequest {
            limit: LINES_AT_ONCE,
            before: None,
        };
        loop {
            let rows = select(&mut tx, filter, page).await?;
            let rows = Page::from_rows(rows, page.limit, |row| row.id);
            let ids: Vec<Uuid> = rows.items.iter().map(|row| row.id).collect();
            let signed_in = if sign_ins {
                customers.extend(rows.items.iter().map(|row| row.customer_id));
                last_sign_ins(&mut tx, &ids).await?
            } else {
                HashMap::new()
            };
            let replies = states(&mut tx, &ids).await?;
            for row in &rows.items {
                let percent = row
                    .used_bytes
                    .map(|used| i128::from(used) * 100 / i128::from(row.quota_bytes.max(1)));
                let cells = [
                    row.address.as_str(),
                    row.display_name.as_deref().unwrap_or(""),
                    MailboxKind::parse(&row.kind)?.word(),
                    &row.customer_name,
                    &row.state,
                    &row.aliases.join(" "),
                    &row.used_bytes.map(megabytes).unwrap_or_default(),
                    &megabytes(row.quota_bytes),
                    &percent.map(|n| n.to_string()).unwrap_or_default(),
                    &signed_in.get(&row.id).copied().map(iso).unwrap_or_default(),
                    &iso(row.created_at),
                    replies.get(&row.id).map_or("", String::as_str),
                    two_step_word(row),
                    &row.two_step_due_at.map(iso).unwrap_or_default(),
                    if row.networks_exempt { "exempt" } else { "" },
                ];
                let cells = cells.into_iter().enumerate();
                file.line(cells.filter_map(|(place, cell)| shown(place).then_some(cell)))?;
            }
            page.before = rows.next;
            if page.before.is_none() {
                break;
            }
        }
        let event = Event {
            action: Action::MailboxesExported,
            actor: Some(actor.user_id),
            resource: actor.tenant.as_resource(),
            tenant: actor.tenant,
            client: Some(client),
            detail: json!({"lines": file.lines(), "kind": filter.kind,
                "status": filter.status.map(MailboxStatus::as_str),
                "customer": filter.customer, "reseller": filter.reseller, "domain": filter.domain,
                "import": filter.import, "search": filter.search,
                "nearly_full": filter.nearly_full,
                "last_sign_ins": sign_ins, "absence": filter.absence,
                "awaiting_password": filter.awaiting_password, "inside_only": filter.inside_only,
                "unused_since": filter.unused_since.map(|day| day.to_string())}),
        };
        record(tx.conn(), event).await?;
        if let Tenant::Customer(own) = actor.tenant {
            // The entry above is in its log already.
            customers.remove(&own.as_uuid());
        }
        let detail = json!({"unused_since": filter.unused_since.map(|day| day.to_string())});
        let action = Action::SignInsExported;
        self.note_sign_ins(&mut tx, actor, client, action, &customers, &detail)
            .await?;
        tx.commit().await?;
        Ok(file.finish()?)
    }

    pub async fn get(&self, actor: &Identity, id: MailboxId) -> Result<Mailbox, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        let mailbox = find(&mut tx, id.as_uuid()).await?;
        tx.commit().await?;
        Ok(mailbox)
    }

    /// `key` comes from the client: with the same one, a repeated request
    /// returns the mailbox of the first.
    pub async fn create(
        &self,
        actor: &Identity,
        new: NewMailbox,
        key: Option<&str>,
        client: &Client,
    ) -> Result<Invited, MailboxError> {
        actor.require(Permission::MailboxesManage)?;
        valid_key(key)?;
        let done = |mailbox| Invited {
            mailbox,
            link: None,
        };
        let mut spec = Spec::new(
            &new.address,
            new.display_name.as_deref(),
            new.quota_bytes,
            &new.aliases,
        )?;
        spec.kind = new.kind;
        let invite = new.invite.map(SendTo::parse).transpose()?;
        if invite.is_some() && new.password.is_some() {
            return Err(invalid(
                "password",
                "Choose either a password or an invitation.",
            ));
        }
        if invite.is_some() && new.kind == MailboxKind::Shared {
            return Err(invalid(
                "invite",
                "A shared mailbox has no password. Its members open it with their own.",
            ));
        }
        // Until the owner has chosen, the mailbox has one that nobody ever sees.
        let password = match &invite {
            Some(_) => Some(generate_password()?),
            None => new.password,
        };
        let password = match (new.kind, password) {
            (MailboxKind::Person, None) => {
                return Err(invalid("password", "Enter a password."));
            }
            (MailboxKind::Person, Some(_)) if !new.members.is_empty() => {
                return Err(invalid("members", "Only a shared mailbox has members."));
            }
            (MailboxKind::Shared, Some(_)) => {
                return Err(invalid(
                    "password",
                    "A shared mailbox has no password. Its members open it with their own.",
                ));
            }
            (MailboxKind::Shared, None) if !new.allowed.only_sending() => {
                return Err(ONLY_SENDING);
            }
            (MailboxKind::Shared, None) => {
                spec.allowed = MailboxUses::SHARED;
                None
            }
            (MailboxKind::Person, password) => password,
        };
        spec.allowed = spec.allowed.with(new.allowed);
        // Everything once before the expensive hash, and again afterwards.
        if let Some(mailbox) = self.admit(actor, &spec, key).await?.2 {
            return Ok(done(mailbox));
        }
        let hash = match &password {
            Some(password) => {
                self.auth.check_password(password, spec.context()).await?;
                Some(self.auth.hash_password(password).await?)
            }
            None => None,
        };
        let (mut tx, place, existing) = self.admit(actor, &spec, key).await?;
        if let Some(mailbox) = existing {
            return Ok(done(mailbox));
        }
        let source = Source {
            import: None,
            request_key: key,
            position: 0,
        };
        let limits = Limits::of(&mut tx, place.customer).await?;
        let quota = limits.size(spec.quota_bytes)?;
        let members = people(&mut tx, place, &new.members).await?;
        let id = match insert(&mut tx, place, &spec, quota, hash.as_deref(), &source).await? {
            Ok(id) => id,
            Err(id) => return Err(taken_for(&mut tx, place, &spec, Some(id.as_uuid())).await?),
        };
        add_members(&mut tx, place, id, &new.members).await?;
        let mailbox = find(&mut tx, id.as_uuid()).await?;
        let mut detail = json!({
            "address": mailbox.address,
            "aliases": mailbox.aliases,
            "quota_bytes": mailbox.quota_bytes,
            "allowed": mailbox.allowed,
        });
        if mailbox.kind == MailboxKind::Shared {
            detail["kind"] = json!(mailbox.kind);
            detail["members"] = json!(members);
        }
        let Some(to) = invite else {
            return self
                .finish(tx, actor, &mailbox, client, Action::MailboxCreated, detail)
                .await
                .map(done);
        };
        self.note(
            &mut tx,
            actor,
            &mailbox,
            client,
            Action::MailboxCreated,
            detail,
        )
        .await?;
        note_invitation(&mut tx, mailbox.id, &to, true).await?;
        let mut detail = to.detail();
        detail["address"] = json!(mailbox.address);
        self.note(
            &mut tx,
            actor,
            &mailbox,
            client,
            Action::MailboxInvited,
            detail,
        )
        .await?;
        let mailbox = find(&mut tx, mailbox.id).await?;
        let mut tx = tx.into_system().await?;
        let addresses: Vec<&str> = to.email().into_iter().collect();
        check_budget(&mut tx, place.customer, limits.invitations(), &addresses).await?;
        let post = Post::of(tx.conn(), self.auth.emails(), place.customer).await?;
        let link = links::send_invitation(&mut tx, &post, actor, mailbox.id, &mailbox.address, &to)
            .await?;
        tx.commit().await?;
        Ok(Invited { mailbox, link })
    }

    /// Where the mailbox goes, or the one that this request already created.
    async fn admit(
        &self,
        actor: &Identity,
        spec: &Spec,
        key: Option<&str>,
    ) -> Result<(ScopedTx, Place, Option<Mailbox>), MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let place = place(&mut tx, &spec.address.domain).await?;
        let known = sqlx::query!(
            "SELECT id, domain_id, local_part, status, kind FROM mail.mailboxes
             WHERE customer_id = $1 AND request_key = $2",
            place.customer,
            key
        )
        .fetch_optional(tx.conn())
        .await?;
        if let Some(known) = known {
            let same = known.domain_id == place.domain
                && known.local_part == spec.address.local_part
                && known.kind == spec.kind.as_str()
                && known.status != "deleted";
            if !same {
                return Err(KEY_USED);
            }
            let mailbox = find(&mut tx, known.id).await?;
            return Ok((tx, place, Some(mailbox)));
        }
        let limits = Limits::of(&mut tx, place.customer).await?;
        limits
            .mailboxes(&mut tx, place.customer, spec.kind, 1)
            .await?;
        limits.quota(spec.quota_bytes).map_err(wrong_quota)?;
        limits.size(spec.quota_bytes)?;
        limits.aliases(spec.aliases.len()).map_err(wrong_aliases)?;
        let mut names = spec.aliases.clone();
        names.push(spec.address.local_part.clone());
        let taken = sqlx::query_scalar!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM mail.addresses a
                   LEFT JOIN mail.mail_forwarders f ON f.id = a.forwarder_id
                   WHERE a.domain_id = $1 AND a.local_part = ANY($2)
                     AND f.automatic IS NOT TRUE) AS "taken!""#,
            place.domain,
            &names
        )
        .fetch_one(tx.conn())
        .await?;
        if taken {
            return Err(taken_for(&mut tx, place, spec, None).await?);
        }
        Ok((tx, place, None))
    }

    pub async fn change(
        &self,
        actor: &Identity,
        id: MailboxId,
        changes: Changes,
        client: &Client,
    ) -> Result<Mailbox, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        // The size depends on the subscription.
        let customer = find(&mut tx, id.as_uuid()).await?.customer;
        lock_customer(&mut tx, customer).await?;
        let (before, _) = target(&mut tx, id).await?;
        not_deleted(&before)?;
        refuse_while_moving(tx.conn(), before.domain).await?;
        let name = match &changes.display_name {
            Some(name) => valid_name(name)?,
            None => before.display_name.clone(),
        };
        let quota = match changes.quota_bytes {
            Some(bytes) => valid_quota(bytes)?,
            None => before.quota_bytes,
        };
        if quota > before.quota_bytes {
            let limits = Limits::of(&mut tx, customer).await?;
            limits.may_add()?;
            limits.quota(Some(quota)).map_err(wrong_quota)?;
            limits.room(quota - before.quota_bytes)?;
        }
        if quota < before.quota_bytes && before.used_bytes.is_some_and(|used| used > quota) {
            return Err(invalid(
                "quota_bytes",
                "The mailbox already holds more than that.",
            ));
        }
        if before.kind == MailboxKind::Shared && !changes.allowed.only_sending() {
            return Err(ONLY_SENDING);
        }
        if before.kind == MailboxKind::Shared
            && (changes.two_step_exempt == Some(true) || changes.networks_exempt == Some(true))
        {
            return Err(invalid(
                "kind",
                "Nobody signs in to a shared mailbox. The rules hold for its members.",
            ));
        }
        let two_step_exempt = changes.two_step_exempt.unwrap_or(before.two_step_exempt);
        let networks_exempt = changes.networks_exempt.unwrap_or(before.networks_exempt);
        let allowed = before.allowed.with(changes.allowed);
        let same = name == before.display_name
            && quota == before.quota_bytes
            && two_step_exempt == before.two_step_exempt
            && networks_exempt == before.networks_exempt;
        let inside_only = changes.inside_only.unwrap_or(before.inside_only);
        if same && allowed == before.allowed && inside_only == before.inside_only {
            return Ok(before);
        }
        if inside_only != before.inside_only {
            inside::set(&mut tx, customer, before.id, inside_only).await?;
        }
        sqlx::query!(
            "UPDATE mail.mailboxes SET display_name = $2, quota_bytes = $3, allow_imap = $4,
                 allow_pop3 = $5, allow_manage_sieve = $6, allow_sending = $7,
                 allow_dav = $8, two_step_exempt = $9, networks_exempt = $10,
                 allow_active_sync = $11,
                 -- Whoever is no longer exempt has the whole time that the rule gives.
                 two_step_due_at = CASE WHEN $9 THEN NULL WHEN NOT two_step_exempt THEN two_step_due_at
                     ELSE (SELECT now() + make_interval(days => r.mailbox_two_step_days)
                           FROM customer.sign_in_rules r
                           WHERE r.customer_id = mail.mailboxes.customer_id) END
             WHERE id = $1",
            id.as_uuid(),
            name,
            quota,
            allowed.imap,
            allowed.pop3,
            allowed.manage_sieve,
            allowed.sending,
            allowed.dav,
            two_step_exempt,
            networks_exempt,
            allowed.active_sync
        )
        .execute(tx.conn())
        .await?;
        // Closing a door goes before other work, as blocking does. And somebody waits for a
        // mailbox that is to open.
        let urgent = allowed.forbids_more_than(before.allowed)
            || (networks_exempt != before.networks_exempt)
            || (before.two_step_locked && two_step_exempt);
        self.touch(&mut tx, id, urgent).await?;
        let detail = json!({
            "address": before.address,
            "from": {"display_name": before.display_name, "quota_bytes": before.quota_bytes,
                     "allowed": before.allowed, "two_step_exempt": before.two_step_exempt,
                     "networks_exempt": before.networks_exempt, "inside_only": before.inside_only},
            "to": {"display_name": name, "quota_bytes": quota, "allowed": allowed,
                   "two_step_exempt": two_step_exempt, "networks_exempt": networks_exempt,
                   "inside_only": inside_only},
        });
        self.finish(tx, actor, &before, client, Action::MailboxChanged, detail)
            .await
    }

    /// Whether an alias would go. Then another mailbox can have it, and its mail.
    pub async fn frees_alias(
        &self,
        actor: &Identity,
        id: MailboxId,
        aliases: &[String],
    ) -> Result<bool, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let before = find(&mut tx, id.as_uuid()).await?;
        tx.commit().await?;
        let wanted = parse_aliases(aliases, &Address::parse(&before.address)?)?;
        let stays = |alias: &&String| {
            let name = alias.rsplit_once('@').map(|(name, _)| name);
            wanted.iter().any(|one| Some(one.as_str()) == name)
        };
        Ok(!before.aliases.iter().all(|alias| stays(&alias)))
    }

    /// Replaces all aliases.
    pub async fn set_aliases(
        &self,
        actor: &Identity,
        id: MailboxId,
        aliases: &[String],
        client: &Client,
    ) -> Result<Mailbox, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let mailbox = find(&mut tx, id.as_uuid()).await?;
        lock_customer(&mut tx, mailbox.customer).await?;
        let (before, rank) = target(&mut tx, id).await?;
        not_deleted(&before)?;
        refuse_while_moving(tx.conn(), before.domain).await?;
        let wanted = parse_aliases(aliases, &Address::parse(&before.address)?)?;
        // Taking some away is always possible.
        if wanted.iter().any(|name| !has_alias(&before, name)) {
            let limits = Limits::of(&mut tx, before.customer).await?;
            limits.may_add()?;
            limits.aliases(wanted.len()).map_err(wrong_aliases)?;
        }
        let place = Place {
            customer: before.customer,
            domain: before.domain,
        };
        sqlx::query!(
            "DELETE FROM mail.addresses WHERE mailbox_id = $1 AND alias",
            id.as_uuid()
        )
        .execute(tx.conn())
        .await?;
        if !reserve(&mut tx, place, Owner::Alias(id.as_uuid()), &wanted).await? {
            let own = Some(id.as_uuid());
            return Err(taken(&mut tx, place, "aliases", &wanted, own).await?);
        }
        let after = find(&mut tx, id.as_uuid()).await?;
        if after.aliases == before.aliases {
            return Ok(before);
        }
        let gone: Vec<String> = before
            .aliases
            .iter()
            .filter(|old| !after.aliases.contains(old))
            .cloned()
            .collect();
        if !gone.is_empty() {
            // A new mailbox could take the name, without the suspension.
            may_remove(&mut tx, actor, &before, rank).await?;
        }
        touch(&mut tx, id, false).await?;
        let names: Vec<String> = gone
            .iter()
            .filter_map(|address| Some(address.rsplit_once('@')?.0.to_owned()))
            .collect();
        aliases_go(&mut tx, id.as_uuid(), &names).await?;
        let detail = json!({
            "address": before.address,
            "from": {"aliases": before.aliases},
            "to": {"aliases": after.aliases},
        });
        let action = Action::MailboxChanged;
        if gone.is_empty() {
            return self
                .finish(tx, actor, &before, client, action, detail)
                .await;
        }
        self.note(&mut tx, actor, &before, client, action, detail)
            .await?;
        let mailbox = find(&mut tx, before.id).await?;
        let mut tx = tx.into_system().await?;
        refuse_portal_names(&mut tx, before.id, &names).await?;
        tx.commit().await?;
        Ok(mailbox)
    }

    /// Sets a new password. Links and codes for one end. All mail programs have to sign in
    /// again, and app passwords end.
    pub async fn reset_password(
        &self,
        actor: &Identity,
        id: MailboxId,
        password: &SecretString,
        options: PasswordReset,
        client: &Client,
    ) -> Result<Mailbox, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let mailbox = find(&mut tx, id.as_uuid()).await?;
        of_a_person(&mailbox)?;
        refuse_while_moving(tx.conn(), mailbox.domain).await?;
        tx.commit().await?;
        not_deleted(&mailbox)?;
        not_handed_over(&mailbox)?;
        let mut context = vec![mailbox.address.clone()];
        context.extend(mailbox.display_name);
        self.auth.check_password(password, context).await?;
        let hash = self.auth.hash_password(password).await?;

        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let (before, _) = target(&mut tx, id).await?;
        not_deleted(&before)?;
        not_handed_over(&before)?;
        refuse_while_moving(tx.conn(), before.domain).await?;
        // Nobody had a password since a hand-over was taken back, see `handover.rs`.
        let came_back = sqlx::query_scalar!(
            r#"UPDATE mail.mailboxes SET password_hash = $2, password_changed_at = now(),
                 urgent = true, next_run_at = now(),
                 remove_two_step = remove_two_step OR $3, awaiting_password = false,
                 invited_to = NULL, invitation_expires_at = NULL
             WHERE id = $1
             RETURNING old.awaiting_password AND old.password_changed_at IS NOT NULL
                 AND old.two_step IS FALSE AS "came_back!""#,
            id.as_uuid(),
            hash,
            options.remove_two_step
        )
        .fetch_one(tx.conn())
        .await?;
        let detail = json!({
            "address": before.address,
            "remove_two_step": options.remove_two_step,
        });
        let auth = &self.auth;
        password_told::tell_customer(tx.conn(), auth, actor, &before, options.remove_two_step)
            .await?;
        let action = Action::MailboxPasswordReset;
        self.note(&mut tx, actor, &before, client, action, detail)
            .await?;
        let stays = if options.keep_recovery {
            Stays::Any
        } else {
            Stays::Only(None)
        };
        let removed = drop_address(tx.conn(), before.id, stays).await?;
        if removed.is_some() {
            self.note_removed(&mut tx, actor, &before, client).await?;
        }
        let mailbox = find(&mut tx, before.id).await?;
        let mut tx = tx.into_system().await?;
        end_links(tx.conn(), before.id, &links::ALL).await?;
        let post = Post::of(tx.conn(), self.auth.emails(), before.customer).await?;
        if came_back {
            links::tell_two_step_is_off(tx.conn(), &post, &before.address).await?;
        }
        if let Some(removed) = removed {
            tell_removed(&mut tx, &post, before.id, &before.address, &removed).await?;
        }
        tx.commit().await?;
        Ok(mailbox)
    }

    /// The private address went because of a new password.
    pub(crate) async fn note_removed(
        &self,
        tx: &mut ScopedTx,
        actor: &Identity,
        mailbox: &Mailbox,
        client: &Client,
    ) -> Result<(), sqlx::Error> {
        let detail = json!({"address": mailbox.address, "by_password": true});
        let action = Action::MailboxRecoveryRemoved;
        self.note(tx, actor, mailbox, client, action, detail).await
    }

    /// Suspending again replaces the reason, except abuse, and, if the caller stands higher,
    /// who can lift it.
    pub async fn suspend(
        &self,
        actor: &Identity,
        id: MailboxId,
        reason: SuspensionReason,
        client: &Client,
    ) -> Result<Mailbox, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let (before, rank) = target(&mut tx, id).await?;
        not_deleted(&before)?;
        may_lift(actor, rank)?;
        if before.suspension_reason == Some(reason) && rank == Some(actor.authority()) {
            return Ok(before);
        }
        if let Some(why) = before.suspension_reason.and_then(|old| old.stays(reason)) {
            return Err(MailboxError::Conflict(why));
        }
        sqlx::query!(
            "UPDATE mail.mailboxes SET suspension_reason = $2, suspension_rank = $3 WHERE id = $1",
            id.as_uuid(),
            reason.as_str(),
            actor.authority()
        )
        .execute(tx.conn())
        .await?;
        self.touch(&mut tx, id, true).await?;
        let detail = json!({"address": before.address, "reason": reason});
        self.finish(tx, actor, &before, client, Action::MailboxSuspended, detail)
            .await
    }

    /// Takes a deletion back, or otherwise lifts the suspension. A mailbox that
    /// was suspended when it was deleted is suspended again.
    /// If somebody else has the address of a deleted one by now, it comes back with `address`.
    pub async fn restore(
        &self,
        actor: &Identity,
        id: MailboxId,
        address: Option<&str>,
        client: &Client,
    ) -> Result<Mailbox, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let found = find(&mut tx, id.as_uuid()).await?;
        lock_customer(&mut tx, found.customer).await?;
        lock_domain(&mut tx, found.domain).await?;
        let (before, rank) = target(&mut tx, id).await?;
        if address.is_some() && before.status != MailboxStatus::Deleting {
            return Err(invalid(
                "address",
                "Only a deleted mailbox can come back with another address.",
            ));
        }
        refuse_while_moving(tx.conn(), before.domain).await?;
        let action = match before.status {
            MailboxStatus::Purging => {
                return Err(MailboxError::Conflict("This mailbox is being destroyed."));
            }
            MailboxStatus::Deleting => {
                if before.handed_over.is_some() {
                    // The colleagues keep its address, so it only stays closed.
                    if address.is_some() {
                        return Err(invalid(
                            "address",
                            "This mailbox was handed over. Restore it first, and then take the \
                             hand-over back.",
                        ));
                    }
                } else if before.address_released || before.address_releasing || address.is_some() {
                    self.refuse_before_move(&mut tx, before.domain).await?;
                    take_address_back(&mut tx, &before, address).await?;
                }
                sqlx::query!(
                    "UPDATE mail.mailboxes SET purge_at = NULL, destroy_at_once = false WHERE id = $1",
                    id.as_uuid()
                )
                .execute(tx.conn())
                .await?;
                Action::MailboxDeletionCancelled
            }
            _ => {
                let Some(reason) = before.suspension_reason else {
                    return Ok(before);
                };
                may_lift(actor, rank)?;
                if let Some(why) = reason.needs_a_person(actor) {
                    return Err(MailboxError::Forbidden(why));
                }
                sqlx::query!(
                    "UPDATE mail.mailboxes SET suspension_reason = NULL, suspension_rank = NULL
                     WHERE id = $1",
                    id.as_uuid()
                )
                .execute(tx.conn())
                .await?;
                Action::MailboxRestored
            }
        };
        self.touch(&mut tx, id, false).await?;
        let after = find(&mut tx, id.as_uuid()).await?;
        let mut detail = json!({"address": after.address});
        if after.address != before.address {
            detail["from"] = json!({"address": before.address});
        }
        self.finish(tx, actor, &before, client, action, detail)
            .await
    }

    /// Closes the mailbox at once and destroys it after 30 days, or right away
    /// if `permanent`. The address stays taken until then. As deleting makes
    /// room for a new mailbox without the suspension, and ends evidence of
    /// abuse, it needs the authority to lift every suspension.
    pub async fn delete(
        &self,
        actor: &Identity,
        id: MailboxId,
        permanent: bool,
        client: &Client,
    ) -> Result<Mailbox, MailboxError> {
        self.delete_it(actor, id, permanent, false, client).await
    }

    /// Deletes the mailbox, if that was not done before, and gives its address away: others can
    /// have it as soon as the mail server has confirmed that it is free.
    pub async fn delete_and_release(
        &self,
        actor: &Identity,
        id: MailboxId,
        client: &Client,
    ) -> Result<Mailbox, MailboxError> {
        self.delete_it(actor, id, false, true, client).await
    }

    async fn delete_it(
        &self,
        actor: &Identity,
        id: MailboxId,
        permanent: bool,
        release: bool,
        client: &Client,
    ) -> Result<Mailbox, MailboxError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        if release {
            let found = find(&mut tx, id.as_uuid()).await?;
            lock_customer(&mut tx, found.customer).await?;
            lock_domain(&mut tx, found.domain).await?;
        }
        let (before, rank) = target(&mut tx, id).await?;
        let release = release && !before.address_released && !before.address_releasing;
        let again = before.status == MailboxStatus::Deleting && !permanent;
        if again && !release || before.status == MailboxStatus::Purging {
            return Ok(before);
        }
        if release {
            not_blocked_for_abuse(&before)?;
            self.refuse_before_move(&mut tx, before.domain).await?;
        }
        refuse_while_moving(tx.conn(), before.domain).await?;
        may_remove(&mut tx, actor, &before, rank).await?;
        sqlx::query!(
            "UPDATE mail.mailboxes
             SET purge_at = CASE WHEN $4 THEN purge_at
                                 ELSE now() + make_interval(days => $2) END,
                 destroy_at_once = $3 WHERE id = $1",
            id.as_uuid(),
            if permanent { 0 } else { KEEP_DAYS },
            permanent,
            again
        )
        .execute(tx.conn())
        .await?;
        if release {
            release_address(&mut tx, id, WaitingMail::RunsOut).await?;
        } else {
            self.touch(&mut tx, id, true).await?;
        }
        let mut detail = json!({"address": before.address, "permanent": permanent});
        if release {
            detail["release_address"] = json!(true);
        }
        let action = Action::MailboxDeletionRequested;
        if !release {
            let done = self.finish(tx, actor, &before, client, action, detail);
            return done.await;
        }
        self.note(&mut tx, actor, &before, client, action, detail)
            .await?;
        let mailbox = find(&mut tx, before.id).await?;
        let mut tx = tx.into_system().await?;
        refuse_portal_address(&mut tx, before.id).await?;
        tx.commit().await?;
        Ok(mailbox)
    }

    pub(crate) async fn note(
        &self,
        tx: &mut ScopedTx,
        actor: &Identity,
        mailbox: &Mailbox,
        client: &Client,
        action: Action,
        detail: serde_json::Value,
    ) -> Result<(), sqlx::Error> {
        let entry = Entry {
            actor,
            resource: ("mailbox", mailbox.id),
            customer: mailbox.customer,
            client,
        };
        entry.record(tx, action, detail).await
    }

    pub(crate) async fn finish(
        &self,
        mut tx: ScopedTx,
        actor: &Identity,
        mailbox: &Mailbox,
        client: &Client,
        action: Action,
        detail: serde_json::Value,
    ) -> Result<Mailbox, MailboxError> {
        self.note(&mut tx, actor, mailbox, client, action, detail)
            .await?;
        if let Some(row) = &self.bulk {
            row.tell(&mut tx, &self.auth, actor, mailbox, action)
                .await?;
        }
        let mailbox = find(&mut tx, mailbox.id).await?;
        tx.commit().await?;
        Ok(mailbox)
    }
}
