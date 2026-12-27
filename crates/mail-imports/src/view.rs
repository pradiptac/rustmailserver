use resellermail_core::{Page, PageRequest};
use resellermail_rbac::{Identity, Permission, ScopedTx};
use resellermail_tenants::{resolve_customer, resolve_reseller};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::{DAYS_AFTER_SWITCH, DAYS_OF_PASSWORD, ImportError, Imports, SILENCE_SECONDS};

/// Words that are in the database and in the API.
macro_rules! words {
    ($(#[$about:meta])* $name:ident as $schema:ident { $($(#[$note:meta])* $variant:ident = $word:literal,)+ }) => {
        $(#[$about])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
        #[serde(rename_all = "snake_case")]
        #[schema(as = $schema)]
        pub enum $name { $($(#[$note])* $variant,)+ }

        impl $name {
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $word,)+ }
            }
            pub(crate) fn parse(word: &str) -> Result<Self, ImportError> {
                match word {
                    $($word => Ok(Self::$variant),)+
                    _ => Err(ImportError::Data(stringify!($name))),
                }
            }
        }
    };
}

words!(
    ImportState as MailImportState {
        /// Nothing is copied before the start.
        Checking = "checking",
        Running = "running",
        /// Everything old is here. Now the MX record has to be changed.
        WaitingForMx = "waiting_for_mx",
        /// The last round.
        Finishing = "finishing",
        Ended = "ended",
        /// By a person. What was imported stays.
        Stopped = "stopped",
    }
);

words!(
    MailboxState as MailImportMailboxState {
        Checking = "checking",
        /// The sign-in works; waits for the start. One that failed stays `checking` with a `problem`.
        Ready = "ready",
        Running = "running",
        Ended = "ended",
        Stopped = "stopped",
    }
);

words!(
    FailureKind as MailImportFailureKind {
        TooBig = "too_big",
        /// Our mail server does not accept it, or the old one never sent it.
        Refused = "refused",
        /// The old one refuses to hand it out. Tried again in each round.
        Unreadable = "unreadable",
    }
);

/// Of all mailboxes of an import together.
#[derive(Clone, Copy, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailImportCounts)]
pub struct ImportCounts {
    pub mailboxes: i64,
    pub checking: i64,
    pub ready: i64,
    pub running: i64,
    pub ended: i64,
    pub stopped: i64,
    /// Those with a `problem`. If they have ended, they are not complete.
    pub problems: i64,
    pub found_messages: i64,
    pub found_bytes: i64,
    pub copied_messages: i64,
    pub copied_bytes: i64,
    pub known_messages: i64,
    pub held_messages: i64,
    pub failed_messages: i64,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailImport)]
pub struct Import {
    pub id: Uuid,
    pub customer: Uuid,
    pub customer_name: String,
    pub domain: Uuid,
    pub domain_name: String,
    /// As in `GET /import-providers`.
    pub provider: String,
    /// `imap` or `pop3`.
    pub protocol: String,
    pub host: String,
    pub port: i32,
    /// ID of the company at Microsoft in `GET /microsoft-tenants`.
    pub microsoft_tenant: Option<Uuid>,
    /// Mail of the last days waits for the MX record (`after_switch`) or comes at once (`now`).
    pub recent_mail: super::Chosen,
    pub include_junk: bool,
    pub include_trash: bool,
    /// Mail that comes by POP3 counts as read.
    pub pop3_read: bool,
    pub state: ImportState,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub started_at: Option<OffsetDateTime>,
    /// When our MX record was seen.
    #[serde(with = "time::serde::rfc3339::option")]
    pub switched_at: Option<OffsetDateTime>,
    /// It ends then by itself. Known once the MX record was seen. Absent when that time is over
    /// and the first round of a large mailbox still goes on.
    #[serde(with = "time::serde::rfc3339::option")]
    pub ends_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub ended_at: Option<OffsetDateTime>,
    /// The platform paused all imports. They go on by themselves.
    pub platform_stopped: bool,
    pub counts: ImportCounts,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailImportMailbox)]
pub struct ImportMailbox {
    pub id: Uuid,
    pub mailbox: Uuid,
    pub address: String,
    /// The name at the old provider.
    pub source_user: String,
    pub state: MailboxState,
    /// What is in the way, in one word.
    pub problem: Option<String>,
    /// Of `certificate`: the names that the old server showed instead.
    pub certificate_names: Vec<String>,
    /// We still have the password. Never true for Microsoft 365, which needs none.
    pub has_password: bool,
    /// Then we delete it. One that is entered in the last 7 days before begins a new time.
    #[serde(with = "time::serde::rfc3339::option")]
    pub password_until: Option<OffsetDateTime>,
    /// Folders that the last round could not read, as paths. Their mail is missing here.
    pub unread_folders: Vec<Vec<String>>,
    /// When the sign-in worked first. Absent: never yet.
    #[serde(with = "time::serde::rfc3339::option")]
    pub checked_at: Option<OffsetDateTime>,
    pub found_messages: Option<i64>,
    pub found_bytes: Option<i64>,
    /// What was found has room in the mailbox. Absent before the check.
    pub fits: Option<bool>,
    pub copied_messages: i64,
    pub copied_bytes: i64,
    /// Were here already.
    pub known_messages: i64,
    /// Too young: wait for the MX record.
    pub held_messages: i64,
    pub failed_messages: i64,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_round_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub ended_at: Option<OffsetDateTime>,
}

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailImportDetail)]
pub struct ImportDetail {
    #[serde(flatten)]
    pub import: Import,
    /// By address.
    pub mailboxes: Vec<ImportMailbox>,
}

/// A message that did not come along. Without its subject: only its owner should read that.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailImportFailure)]
pub struct Failure {
    pub id: Uuid,
    /// ID of the mailbox.
    pub mailbox: Uuid,
    pub address: String,
    /// Where it is in the old mailbox.
    pub folder: Vec<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub date: Option<OffsetDateTime>,
    pub bytes: i64,
    pub kind: FailureKind,
}

/// The switch of the platform for all imports.
#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = MailImportSwitch)]
pub struct ImportSwitch {
    pub stopped: bool,
    #[serde(with = "time::serde::rfc3339::option")]
    pub stopped_at: Option<OffsetDateTime>,
    pub reason: Option<String>,
    /// The last sign of life of the import worker. Without a recent one nothing is imported.
    #[serde(with = "time::serde::rfc3339::option")]
    pub worker_seen_at: Option<OffsetDateTime>,
    pub worker_runs: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ImportFilter {
    pub state: Option<ImportState>,
    pub customer: Option<Uuid>,
    pub reseller: Option<Uuid>,
    pub domain: Option<Uuid>,
    /// Open imports into domains of this mail server.
    pub open_on_node: Option<Uuid>,
}

struct Row {
    id: Uuid,
    customer_id: Uuid,
    customer_name: String,
    domain_id: Uuid,
    domain_name: String,
    provider: String,
    protocol: String,
    host: String,
    port: i32,
    microsoft_tenant: Option<Uuid>,
    hold_days: i16,
    include_junk: bool,
    include_trash: bool,
    pop3_seen: bool,
    state: String,
    created_at: OffsetDateTime,
    started_at: Option<OffsetDateTime>,
    switched_at: Option<OffsetDateTime>,
    ended_at: Option<OffsetDateTime>,
    platform_stopped: bool,
    mailboxes: i64,
    checking: i64,
    ready: i64,
    running: i64,
    ended: i64,
    stopped: i64,
    problems: i64,
    found_messages: i64,
    found_bytes: i64,
    copied_messages: i64,
    copied_bytes: i64,
    known_messages: i64,
    held_messages: i64,
    failed_messages: i64,
}

impl TryFrom<Row> for Import {
    type Error = ImportError;

    fn try_from(row: Row) -> Result<Self, ImportError> {
        let state = ImportState::parse(&row.state)?;
        let open = row.ended_at.is_none();
        let ends_at = row
            .switched_at
            .map(|seen| seen + Duration::days(DAYS_AFTER_SWITCH.into()));
        Ok(Self {
            id: row.id,
            customer: row.customer_id,
            customer_name: row.customer_name,
            domain: row.domain_id,
            domain_name: row.domain_name,
            provider: row.provider,
            protocol: row.protocol,
            host: row.host,
            port: row.port,
            microsoft_tenant: row.microsoft_tenant,
            recent_mail: if row.hold_days == 0 {
                super::Chosen::Now
            } else {
                super::Chosen::AfterSwitch
            },
            include_junk: row.include_junk,
            include_trash: row.include_trash,
            pop3_read: row.pop3_seen,
            state,
            created_at: row.created_at,
            started_at: row.started_at,
            switched_at: row.switched_at,
            ends_at: ends_at.filter(|at| open && *at > OffsetDateTime::now_utc()),
            ended_at: row.ended_at,
            platform_stopped: open && row.platform_stopped,
            counts: ImportCounts {
                mailboxes: row.mailboxes,
                checking: row.checking,
                ready: row.ready,
                running: row.running,
                ended: row.ended,
                stopped: row.stopped,
                problems: row.problems,
                found_messages: row.found_messages,
                found_bytes: row.found_bytes,
                copied_messages: row.copied_messages,
                copied_bytes: row.copied_bytes,
                known_messages: row.known_messages,
                held_messages: row.held_messages,
                failed_messages: row.failed_messages,
            },
        })
    }
}

/// One import, or a page of them, in the scope of the caller.
async fn select(
    tx: &mut ScopedTx,
    id: Option<Uuid>,
    filter: &ImportFilter,
    page: PageRequest,
) -> Result<Vec<Import>, ImportError> {
    let scope = tx.scope().filter();
    let rows = sqlx::query_as!(
        Row,
        r#"SELECT j.id, j.customer_id, c.name AS customer_name, j.domain_id, d.name AS domain_name,
               j.provider, j.protocol, j.host, j.port, t.id AS "microsoft_tenant?", j.hold_days,
               j.include_junk, j.include_trash, j.pop3_seen, j.state, j.created_at, j.started_at, j.switched_at, j.ended_at,
               coalesce(imports.stopped(), false) AS "platform_stopped!",
               n.mailboxes AS "mailboxes!", n.checking AS "checking!", n.ready AS "ready!",
               n.running AS "running!", n.ended AS "ended!", n.stopped AS "stopped!",
               n.problems AS "problems!", n.found_messages AS "found_messages!",
               n.found_bytes AS "found_bytes!", n.copied_messages AS "copied_messages!",
               n.copied_bytes AS "copied_bytes!", n.known_messages AS "known_messages!",
               n.held_messages AS "held_messages!", n.failed_messages AS "failed_messages!"
           FROM imports.jobs j
           JOIN mail.domains d ON d.id = j.domain_id
           JOIN customer.customers c ON c.id = j.customer_id
           LEFT JOIN imports.microsoft_tenants t
               ON t.customer_id = j.customer_id AND t.tenant = j.microsoft_tenant
           CROSS JOIN LATERAL (
               SELECT count(*) AS mailboxes,
                   count(*) FILTER (WHERE m.state = 'checking') AS checking,
                   count(*) FILTER (WHERE m.state = 'ready' AND m.problem IS NULL) AS ready,
                   count(*) FILTER (WHERE m.state = 'running') AS running,
                   count(*) FILTER (WHERE m.state = 'ended') AS ended,
                   count(*) FILTER (WHERE m.state = 'stopped') AS stopped,
                   count(*) FILTER (WHERE m.problem IS NOT NULL AND m.state <> 'stopped') AS problems,
                   coalesce(sum(m.found_messages), 0)::bigint AS found_messages,
                   coalesce(sum(m.found_bytes), 0)::bigint AS found_bytes,
                   coalesce(sum(m.copied_messages), 0)::bigint AS copied_messages,
                   coalesce(sum(m.copied_bytes), 0)::bigint AS copied_bytes,
                   coalesce(sum(m.known_messages), 0)::bigint AS known_messages,
                   coalesce(sum(m.held_messages), 0)::bigint AS held_messages,
                   coalesce(sum(m.failed_messages), 0)::bigint AS failed_messages
               FROM imports.mailboxes m WHERE m.job_id = j.id) n
           WHERE ($1 OR j.customer_id = $3 OR c.reseller_id IN (
                   SELECT descendant_id FROM reseller.reseller_hierarchy WHERE ancestor_id = $2))
             AND ($4::uuid IS NULL OR j.id = $4)
             AND ($5::text IS NULL OR j.state = $5)
             AND ($6::uuid IS NULL OR j.customer_id = $6)
             AND ($7::uuid IS NULL OR c.reseller_id IN (
                   SELECT descendant_id FROM reseller.reseller_hierarchy WHERE ancestor_id = $7))
             AND ($8::uuid IS NULL OR j.domain_id = $8)
             AND ($9::uuid IS NULL OR (d.mail_node_id = $9 AND j.ended_at IS NULL))
             AND ($10::uuid IS NULL OR j.id < $10)
           ORDER BY j.id DESC LIMIT $11"#,
        scope.all,
        scope.reseller,
        scope.customer,
        id,
        filter.state.map(ImportState::as_str),
        filter.customer,
        filter.reseller,
        filter.domain,
        filter.open_on_node,
        page.before,
        page.limit + 1
    )
    .fetch_all(tx.conn())
    .await?;
    rows.into_iter().map(Import::try_from).collect()
}

/// Whoever may not see it gets the same answer as for one that does not exist.
pub(crate) async fn find(tx: &mut ScopedTx, id: Uuid) -> Result<Import, ImportError> {
    let page = PageRequest {
        limit: 1,
        before: None,
    };
    let mut found = select(tx, Some(id), &ImportFilter::default(), page).await?;
    found.pop().ok_or(ImportError::NotFound)
}

/// The import must have been found in the scope before.
pub(crate) async fn mailboxes(
    tx: &mut ScopedTx,
    import: Uuid,
    one: Option<Uuid>,
) -> Result<Vec<ImportMailbox>, ImportError> {
    sqlx::query!(
        r#"SELECT i.id, i.mailbox_id, m.local_part || '@' || d.name AS "address!", i.source_user,
               i.state, i.problem, i.problem_names, i.password_sealed IS NOT NULL AS "has_password!",
               CASE WHEN i.password_sealed IS NOT NULL
                    THEN i.password_at + make_interval(days => $3) END AS password_until,
               (SELECT coalesce(jsonb_agg(to_jsonb(f.path) ORDER BY f.path), '[]') FROM imports.folders f
                WHERE f.import_mailbox_id = i.id AND f.problem IS NOT NULL)
                   AS "unread_folders!: Json<Vec<Vec<String>>>",
               i.checked_at, i.found_messages, i.found_bytes, i.copied_messages, i.copied_bytes,
               i.known_messages, i.held_messages, i.failed_messages, i.round_done_at, i.ended_at,
               i.found_bytes - i.copied_bytes <= m.quota_bytes - coalesce(m.used_bytes, 0) AS fits
           FROM imports.mailboxes i
           JOIN mail.mailboxes m ON m.id = i.mailbox_id
           JOIN mail.domains d ON d.id = m.domain_id
           WHERE i.job_id = $1 AND ($2::uuid IS NULL OR i.id = $2)
           ORDER BY 3, i.id"#,
        import,
        one,
        DAYS_OF_PASSWORD
    )
    .fetch_all(tx.conn())
    .await?
    .into_iter()
    .map(|row| {
        Ok(ImportMailbox {
            id: row.id,
            mailbox: row.mailbox_id,
            address: row.address,
            source_user: row.source_user,
            state: MailboxState::parse(&row.state)?,
            problem: row.problem,
            certificate_names: row.problem_names.unwrap_or_default(),
            has_password: row.has_password,
            password_until: row.password_until,
            unread_folders: row.unread_folders.0,
            checked_at: row.checked_at,
            found_messages: row.found_messages,
            found_bytes: row.found_bytes,
            fits: row.fits,
            copied_messages: row.copied_messages,
            copied_bytes: row.copied_bytes,
            known_messages: row.known_messages,
            held_messages: row.held_messages,
            failed_messages: row.failed_messages,
            last_round_at: row.round_done_at,
            ended_at: row.ended_at,
        })
    })
    .collect()
}

impl Imports {
    /// Newest first.
    pub async fn list(
        &self,
        actor: &Identity,
        filter: &ImportFilter,
        page: PageRequest,
    ) -> Result<Page<Import>, ImportError> {
        let needs = if filter.open_on_node.is_some() {
            Permission::MailNodesRead
        } else {
            Permission::MailboxesRead
        };
        let mut tx = self.begin(actor, needs).await?;
        if let Some(node) = filter.open_on_node {
            let known = sqlx::query_scalar!(
                r#"SELECT EXISTS (SELECT 1 FROM infrastructure.mail_nodes WHERE id = $1) AS "known!""#,
                node
            )
            .fetch_one(tx.conn())
            .await?;
            if !tx.scope().filter().all || !known {
                return Err(ImportError::NotFound);
            }
        }
        if let Some(customer) = filter.customer {
            resolve_customer(&mut tx, customer).await?;
        }
        if let Some(reseller) = filter.reseller {
            resolve_reseller(&mut tx, reseller).await?;
        }
        let limit = page.limit;
        let rows = select(&mut tx, None, filter, page).await?;
        tx.commit().await?;
        Ok(Page::from_rows(rows, limit, |found| found.id))
    }

    pub async fn get(&self, actor: &Identity, id: Uuid) -> Result<ImportDetail, ImportError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        let detail = ImportDetail {
            import: find(&mut tx, id).await?,
            mailboxes: mailboxes(&mut tx, id, None).await?,
        };
        tx.commit().await?;
        Ok(detail)
    }

    /// Messages that did not come along, newest entry first. Kept for 30 days after the end.
    pub async fn failures(
        &self,
        actor: &Identity,
        id: Uuid,
        mailbox: Option<Uuid>,
        page: PageRequest,
    ) -> Result<Page<Failure>, ImportError> {
        let mut tx = self.begin(actor, Permission::MailboxesRead).await?;
        find(&mut tx, id).await?;
        let limit = page.limit;
        let rows = sqlx::query!(
            r#"SELECT f.id, i.mailbox_id, m.local_part || '@' || d.name AS "address!", o.path,
                   f.sent_at, f.bytes, f.kind
               FROM imports.failures f
               JOIN imports.mailboxes i ON i.id = f.import_mailbox_id
               JOIN imports.folders o ON o.id = f.folder_id
               JOIN mail.mailboxes m ON m.id = i.mailbox_id
               JOIN mail.domains d ON d.id = m.domain_id
               WHERE i.job_id = $1 AND ($2::uuid IS NULL OR i.mailbox_id = $2)
                 AND ($3::uuid IS NULL OR f.id < $3)
               ORDER BY f.id DESC LIMIT $4"#,
            id,
            mailbox,
            page.before,
            limit + 1
        )
        .fetch_all(tx.conn())
        .await?
        .into_iter()
        .map(|row| {
            Ok(Failure {
                id: row.id,
                mailbox: row.mailbox_id,
                address: row.address,
                folder: row.path,
                date: row.sent_at,
                bytes: row.bytes,
                kind: FailureKind::parse(&row.kind)?,
            })
        })
        .collect::<Result<Vec<_>, ImportError>>()?;
        tx.commit().await?;
        Ok(Page::from_rows(rows, limit, |failure| failure.id))
    }

    pub async fn switch(&self, actor: &Identity) -> Result<ImportSwitch, ImportError> {
        let mut tx = self.begin(actor, Permission::MailNodesRead).await?;
        let switch = read_switch(&mut tx).await?;
        tx.commit().await?;
        Ok(switch)
    }
}

pub(crate) async fn read_switch(tx: &mut ScopedTx) -> Result<ImportSwitch, ImportError> {
    if !tx.scope().filter().all {
        return Err(ImportError::NotFound);
    }
    let row = sqlx::query!(
        r#"SELECT s.stopped_at, s.reason, w.seen_at AS "seen_at?",
               coalesce(w.instance IS NOT NULL AND w.seen_at > now() - make_interval(secs => $1),
                        false) AS "runs!"
           FROM imports.switch s LEFT JOIN imports.worker w ON true"#,
        SILENCE_SECONDS
    )
    .fetch_one(tx.conn())
    .await?;
    Ok(ImportSwitch {
        stopped: row.stopped_at.is_some(),
        stopped_at: row.stopped_at,
        reason: row.reason,
        worker_seen_at: row.seen_at,
        worker_runs: row.runs,
    })
}
