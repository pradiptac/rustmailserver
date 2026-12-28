use std::{collections::BTreeMap, sync::Arc};

use resellermail_audit::{Action, Event};
use resellermail_auth::Auth;
use resellermail_core::{Client, CustomerId};
use resellermail_crypto::{CryptoError, Sealer};
use resellermail_mail_source::{
    Protocol, Server, host_name,
    presets::{self, Method, Preset},
};
use resellermail_notifications::QueueError;
use resellermail_rbac::{Identity, Permission, RbacError, ScopedTx, Tenant};
use resellermail_tenants::TenantError;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::{
    DAYS_OF_PASSWORD, DAYS_TO_ASK_AGAIN, Import, ImportDetail, ImportMailbox, ImportState,
    ImportSwitch, MailboxState, Notice, password_context,
    rows::{Problems, Row, Rows, check_password, check_user, read},
    tell, view,
};

const MAX_MAILBOXES: i64 = 500;
/// Until then people read and delete new mail in the old mailbox.
const HOLD_DAYS: i16 = 7;

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    Conflict(&'static str),
    #[error("{message}")]
    Invalid {
        field: &'static str,
        message: &'static str,
    },
    /// By `row.column`.
    #[error("some rows cannot be used")]
    Rows(BTreeMap<String, &'static str>),
    /// The operator has not set it up.
    #[error("{0}")]
    Off(&'static str),
    #[error(transparent)]
    Rbac(#[from] RbacError),
    #[error(transparent)]
    Tenant(TenantError),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Queue(#[from] QueueError),
    #[error(transparent)]
    Crypto(#[from] CryptoError),
    #[error("unexpected value in the database: {0}")]
    Data(&'static str),
}

impl From<TenantError> for ImportError {
    fn from(error: TenantError) -> Self {
        match error {
            TenantError::NotFound => Self::NotFound,
            other => Self::Tenant(other),
        }
    }
}

/// What happens with mail that arrived in the last days.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = MailImportRecentMail)]
pub enum Chosen {
    /// It waits until the MX record leads to us. Until then people still read and delete it
    /// in the old mailbox.
    #[default]
    AfterSwitch,
    Now,
}

/// Which mailboxes a start is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = MailImportStartWith)]
pub enum Start {
    /// Those with a problem join once it is solved.
    #[default]
    Ready,
    /// Refused if one has a problem.
    All,
}

#[derive(Clone, Debug)]
pub struct NewImport {
    pub domain: Uuid,
    pub provider: String,
    /// Absent: the first of the provider.
    pub server: Option<Server>,
    /// Of [`crate::Tenant`]. Absent: the only one there is.
    pub microsoft_tenant: Option<Uuid>,
    pub recent_mail: Chosen,
    pub include_junk: bool,
    pub include_trash: bool,
    pub pop3_read: bool,
    pub rows: Rows,
}

/// Of one old mailbox. What is absent stays.
#[derive(Clone, Debug)]
pub struct Change {
    pub source_user: Option<String>,
    pub password: Option<SecretString>,
}

/// What the operator has set up.
pub struct Setup {
    pub sealer: Sealer,
    /// Number of the app at Microsoft, and the address of the sign-in there.
    pub microsoft: Option<(String, String)>,
}

/// Imports, as customers and those who look after them see and change them. Never contacts
/// an old mail server: that is the work of the import worker.
#[derive(Clone)]
pub struct Imports {
    pub(crate) auth: Arc<Auth>,
    setup: Option<Arc<Setup>>,
}

pub(crate) const fn invalid(field: &'static str, message: &'static str) -> ImportError {
    ImportError::Invalid { field, message }
}

fn choose_server(preset: &Preset, given: Option<Server>) -> Result<Server, ImportError> {
    let Some(protocol) = preset.entered else {
        let known = |server: &Server| {
            preset.servers.iter().any(|one| {
                one.host == server.host
                    && one.port == server.port
                    && one.protocol == server.protocol
            })
        };
        return match given {
            Some(server) if known(&server) => Ok(server),
            Some(_) => Err(invalid(
                "server.host",
                "Choose one of the servers of this provider.",
            )),
            None => {
                let first = preset.servers.first();
                let first = first.ok_or(ImportError::Data("servers of a provider"))?;
                Ok(Server {
                    protocol: first.protocol,
                    host: first.host.to_owned(),
                    port: first.port,
                })
            }
        };
    };
    let given = given.ok_or(invalid(
        "server.host",
        "Enter the name of the old mail server.",
    ))?;
    let given = only_the_name(given);
    // cPanel has both.
    if given.protocol != protocol && preset.id != "cpanel" {
        return Err(invalid(
            "server.protocol",
            "This does not fit the chosen provider.",
        ));
    }
    let ports = given.protocol.ports();
    if !ports.iter().any(|(port, _)| *port == given.port) {
        return Err(invalid(
            "server.port",
            "Use 993 or 143 for IMAP, 995 or 110 for POP3.",
        ));
    }
    let host = host_name(&given.host).ok_or(invalid(
        "server.host",
        "Enter the name of the server, such as mail.example.com. Addresses in numbers do not work.",
    ))?;
    Ok(Server { host, ..given })
}

/// People copy `https://mail.example.com/` or `mail.example.com:143` from other pages.
fn only_the_name(given: Server) -> Server {
    let text = given.host.trim();
    let text = text.split_once("://").map_or(text, |(_, rest)| rest);
    let text = text.split(['/', '?', '#']).next().unwrap_or_default();
    let (host, port) = match text.rsplit_once(':') {
        Some((host, port)) => (host, port.parse::<u16>().ok()),
        None => (text, None),
    };
    // One that is not for mail came with the address of a page.
    let ports = given.protocol.ports();
    let port = port.filter(|port| ports.iter().any(|(known, _)| known == port));
    Server {
        host: host.to_owned(),
        port: port.unwrap_or(given.port),
        protocol: given.protocol,
    }
}

/// "Other provider" is there twice, once for each protocol. For people that is one choice.
fn of_protocol(provider: &'static Preset, protocol: Protocol) -> &'static Preset {
    match provider.id {
        "imap" | "pop3" => presets::find(protocol_name(protocol)).unwrap_or(provider),
        _ => provider,
    }
}

const fn protocol_name(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::Imap => "imap",
        Protocol::Pop3 => "pop3",
    }
}

/// Where imported mail goes. Its customer is locked, and then the domain against deletion
/// and moves.
struct Target {
    customer: Uuid,
    name: String,
}

async fn target(tx: &mut ScopedTx, domain: Uuid) -> Result<Target, ImportError> {
    let scope = tx.scope().filter();
    let found = sqlx::query!(
        "SELECT d.name, d.customer_id
         FROM mail.domains d JOIN customer.customers c ON c.id = d.customer_id
         WHERE d.id = $4 AND d.status <> 'deleted' AND ($1 OR c.id = $3
             OR c.reseller_id IN (SELECT descendant_id FROM reseller.reseller_hierarchy
                                  WHERE ancestor_id = $2))",
        scope.all,
        scope.reseller,
        scope.customer,
        domain
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(ImportError::NotFound)?;
    sqlx::query!(
        "SELECT id FROM customer.customers WHERE id = $1 FOR NO KEY UPDATE",
        found.customer_id
    )
    .fetch_optional(tx.conn())
    .await?;
    let now = sqlx::query!(
        r#"SELECT state AS "state!", moving_since IS NOT NULL AS "moving!",
               identity.tenant_active(NULL, customer_id) AS "active!"
           FROM mail.domains WHERE id = $1 FOR SHARE"#,
        domain
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(ImportError::NotFound)?;
    if !now.active {
        return Err(ImportError::Conflict(
            "This customer is suspended or closed.",
        ));
    }
    match now.state.as_str() {
        "active" => {}
        "pending" | "verified" => {
            return Err(ImportError::Conflict(
                "This domain is not ready yet. Finish the proof of ownership first.",
            ));
        }
        _ => return Err(ImportError::Conflict("This domain is not in use.")),
    }
    if now.moving {
        return Err(ImportError::Conflict(
            "This domain is moving to another mail server. Try again in an hour.",
        ));
    }
    Ok(Target {
        customer: found.customer_id,
        name: found.name,
    })
}

/// The lock keeps others from changing the import. The worker locks its mailboxes only.
struct Job {
    customer: Uuid,
    domain_name: String,
    provider: &'static Preset,
    state: ImportState,
    switched: bool,
}

async fn lock(tx: &mut ScopedTx, id: Uuid) -> Result<Job, ImportError> {
    // In the scope of the caller, or it does not exist.
    view::find(tx, id).await?;
    let row = sqlx::query!(
        r#"SELECT j.customer_id, j.provider, j.state, j.switched_at IS NOT NULL AS "switched!",
               d.name
           FROM imports.jobs j JOIN mail.domains d ON d.id = j.domain_id
           WHERE j.id = $1 FOR UPDATE OF j"#,
        id
    )
    .fetch_optional(tx.conn())
    .await?
    .ok_or(ImportError::NotFound)?;
    Ok(Job {
        customer: row.customer_id,
        domain_name: row.name,
        provider: presets::find(&row.provider).ok_or(ImportError::Data("provider"))?,
        state: ImportState::parse(&row.state)?,
        switched: row.switched,
    })
}

impl Job {
    const fn is_open(&self) -> Result<(), ImportError> {
        match self.state {
            ImportState::Ended | ImportState::Stopped => Err(ImportError::Conflict(
                "This import has ended. Start a new one; nothing comes twice.",
            )),
            _ => Ok(()),
        }
    }

    /// Something is to be done again for some mailboxes.
    async fn goes_on(&self, tx: &mut ScopedTx, id: Uuid) -> Result<(), sqlx::Error> {
        if self.state == ImportState::WaitingForMx && !self.switched {
            sqlx::query!(
                "UPDATE imports.jobs SET state = 'running' WHERE id = $1",
                id
            )
            .execute(tx.conn())
            .await?;
        }
        Ok(())
    }
}

struct Entry<'a> {
    actor: &'a Identity,
    client: &'a Client,
    /// Of the import.
    id: Uuid,
    customer: Uuid,
}

impl Entry<'_> {
    async fn record(
        &self,
        tx: &mut ScopedTx,
        action: Action,
        detail: serde_json::Value,
    ) -> Result<(), sqlx::Error> {
        let event = Event {
            action,
            actor: Some(self.actor.user_id),
            resource: ("mail_import", self.id),
            tenant: Tenant::Customer(CustomerId::from_uuid(self.customer)),
            client: Some(self.client),
            detail,
        };
        resellermail_audit::record(tx.conn(), event).await
    }
}

/// Microsoft gives the app of the platform the mailboxes of a whole company, and the number
/// of that company comes from the browser. So such an import reads only addresses in domains
/// that this customer has proven here.
async fn own_domains(tx: &mut ScopedTx, customer: Uuid) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar!(
        "SELECT name FROM mail.domains WHERE customer_id = $1 AND state = 'active'",
        customer
    )
    .fetch_all(tx.conn())
    .await
}

fn is_own(user: &str, domains: &[String]) -> bool {
    let of = user.rsplit_once('@').map(|(_, domain)| domain);
    // Two of these signs: whoever reads it might take the other part for the domain.
    user.matches('@').count() == 1
        && of.is_some_and(|of| domains.iter().any(|domain| of.eq_ignore_ascii_case(domain)))
}

const NOT_OWN: &str = "Use an address in one of your domains that are proven here. If it differs \
                       from the address in the new mailbox, add its domain first.";

impl Imports {
    /// Without `setup` everything can be read, but nothing imported.
    pub fn new(auth: Arc<Auth>, setup: Option<Setup>) -> Self {
        Self {
            auth,
            setup: setup.map(Arc::new),
        }
    }

    pub(crate) async fn begin(
        &self,
        actor: &Identity,
        needs: Permission,
    ) -> Result<ScopedTx, ImportError> {
        actor.require(needs)?;
        Ok(self.auth.db().begin(actor.scope()).await?)
    }

    pub(crate) fn setup(&self) -> Result<&Setup, ImportError> {
        self.setup.as_deref().ok_or(ImportError::Off(
            "The import of old mail is not set up on this platform.",
        ))
    }

    /// Whether customers of Microsoft 365 can bring their mail.
    pub fn has_microsoft(&self) -> bool {
        self.setup
            .as_ref()
            .is_some_and(|setup| setup.microsoft.is_some())
    }

    /// Stores what is to be imported. The worker checks it at once and copies nothing before
    /// somebody starts it.
    pub async fn create(
        &self,
        actor: &Identity,
        new: NewImport,
        key: Option<&str>,
        client: &Client,
    ) -> Result<ImportDetail, ImportError> {
        if key.is_some_and(|key| key.is_empty() || key.len() > 100) {
            return Err(invalid(
                "Idempotency-Key",
                "Use between 1 and 100 characters.",
            ));
        }
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        self.setup()?;
        let preset = presets::find(&new.provider)
            .ok_or(invalid("provider", "Choose one of the providers."))?;
        let server = choose_server(preset, new.server)?;
        let target = target(&mut tx, new.domain).await?;
        // The customer is locked: the same request does not run twice at once.
        let earlier = sqlx::query_scalar!(
            "SELECT id FROM imports.jobs WHERE customer_id = $1 AND request_key = $2",
            target.customer,
            key
        )
        .fetch_optional(tx.conn())
        .await?;
        if let Some(id) = earlier {
            return finish(tx, id).await;
        }
        let company = self
            .company(&mut tx, preset, target.customer, new.microsoft_tenant)
            .await?;
        let (rows, problems) = read(new.rows, &target.name, preset)?;
        let id = Uuid::now_v7();
        let hold_days = match new.recent_mail {
            Chosen::AfterSwitch => HOLD_DAYS,
            Chosen::Now => 0,
        };
        sqlx::query!(
            "INSERT INTO imports.jobs (id, customer_id, domain_id, provider, protocol, host, port,
                 microsoft_tenant, hold_days, include_junk, include_trash, pop3_seen, created_by,
                 request_key)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
            id,
            target.customer,
            new.domain,
            preset.id,
            protocol_name(server.protocol),
            server.host,
            i32::from(server.port),
            company,
            hold_days,
            new.include_junk,
            new.include_trash,
            new.pop3_read,
            actor.user_id.as_uuid(),
            key
        )
        .execute(tx.conn())
        .await?;
        let entry = Entry {
            actor,
            client,
            id,
            customer: target.customer,
        };
        let domain = (new.domain, target.name.as_str());
        let addresses = self
            .add_rows(&mut tx, &entry, domain, preset, rows, problems)
            .await?;
        let detail = json!({"provider": preset.id, "host": server.host, "addresses": addresses});
        entry
            .record(&mut tx, Action::MailImportCreated, detail)
            .await?;
        finish(tx, id).await
    }

    /// More mailboxes for an import.
    pub async fn add(
        &self,
        actor: &Identity,
        id: Uuid,
        rows: Rows,
        client: &Client,
    ) -> Result<ImportDetail, ImportError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        self.setup()?;
        let domain = view::find(&mut tx, id).await?.domain;
        let target = target(&mut tx, domain).await?;
        let job = lock(&mut tx, id).await?;
        job.is_open()?;
        if job.state == ImportState::Finishing {
            return Err(ImportError::Conflict(
                "This import is in its last round. Start another one for more mailboxes.",
            ));
        }
        let (rows, problems) = read(rows, &target.name, job.provider)?;
        let entry = Entry {
            actor,
            client,
            id,
            customer: job.customer,
        };
        let domain = (domain, target.name.as_str());
        let addresses = self
            .add_rows(&mut tx, &entry, domain, job.provider, rows, problems)
            .await?;
        job.goes_on(&mut tx, id).await?;
        let detail = json!({"addresses": addresses});
        entry
            .record(&mut tx, Action::MailImportMailboxesAdded, detail)
            .await?;
        finish(tx, id).await
    }

    async fn add_rows(
        &self,
        tx: &mut ScopedTx,
        entry: &Entry<'_>,
        (domain, domain_name): (Uuid, &str),
        preset: &Preset,
        rows: Vec<Row>,
        mut problems: Problems,
    ) -> Result<Vec<String>, ImportError> {
        let names: Vec<String> = rows.iter().map(|row| row.local_part.clone()).collect();
        // Nobody else adds these meanwhile: the customer is locked.
        let known: BTreeMap<String, (Uuid, bool, bool)> = sqlx::query!(
            r#"SELECT m.id, m.local_part,
                   EXISTS (SELECT 1 FROM imports.mailboxes i
                           WHERE i.mailbox_id = m.id AND i.ended_at IS NULL) AS "open!",
                   EXISTS (SELECT 1 FROM imports.mailboxes i WHERE i.mailbox_id = m.id) AS "again!"
               FROM mail.mailboxes m
               WHERE m.domain_id = $1 AND m.customer_id = $2 AND m.local_part = ANY($3)
                 AND m.status <> 'deleted' AND m.purge_at IS NULL
                 AND m.release_requested_at IS NULL"#,
            domain,
            entry.customer,
            &names
        )
        .fetch_all(tx.conn())
        .await?
        .into_iter()
        .map(|row| (row.local_part, (row.id, row.open, row.again)))
        .collect();
        let own = match preset.sign_in {
            Method::Microsoft => Some(own_domains(tx, entry.customer).await?),
            _ => None,
        };
        for row in &rows {
            match known.get(&row.local_part) {
                None => problems.add(
                    row.number,
                    "address",
                    "There is no such mailbox yet. Create it first.",
                ),
                Some((_, true, _)) => problems.add(
                    row.number,
                    "address",
                    "Another import brings old mail into this mailbox already. Open that one to \
                     correct it, or stop it there first.",
                ),
                Some(_) => {}
            }
            if own
                .as_ref()
                .is_some_and(|own| !is_own(&row.source_user, own))
            {
                problems.add(row.number, "source_user", NOT_OWN);
            }
        }
        problems.check()?;
        let there = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM imports.mailboxes WHERE job_id = $1"#,
            entry.id
        )
        .fetch_one(tx.conn())
        .await?;
        if there + i64::try_from(rows.len()).unwrap_or(i64::MAX) > MAX_MAILBOXES {
            return Err(ImportError::Conflict(
                "An import can have at most 500 mailboxes. Start another one for the rest.",
            ));
        }
        let sealer = &self.setup()?.sealer;
        for row in &rows {
            let &(mailbox, _, again) = known
                .get(&row.local_part)
                .ok_or(ImportError::Data("mailbox of an import"))?;
            let id = Uuid::now_v7();
            let password = seal(sealer, id, row.password.as_ref())?;
            sqlx::query!(
                "INSERT INTO imports.mailboxes (id, job_id, customer_id, mailbox_id, source_user,
                     password_sealed, password_at, careful, password_by)
                 VALUES ($1, $2, $3, $4, $5, $6, CASE WHEN $6::bytea IS NOT NULL THEN now() END, $7, $8)",
                id,
                entry.id,
                entry.customer,
                mailbox,
                row.source_user,
                password,
                again,
                entry.actor.user_id.as_uuid()
            )
            .execute(tx.conn())
            .await?;
        }
        Ok(names
            .into_iter()
            .map(|name| format!("{name}@{domain_name}"))
            .collect())
    }

    /// Another old mail server, as long as no sign-in worked at the present one. All mailboxes are
    /// checked again.
    pub async fn change_server(
        &self,
        actor: &Identity,
        id: Uuid,
        server: Server,
        client: &Client,
    ) -> Result<ImportDetail, ImportError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        self.setup()?;
        let job = lock(&mut tx, id).await?;
        job.is_open()?;
        // The app at Microsoft works at one server only.
        if job.provider.sign_in == Method::Microsoft {
            return Err(ImportError::Conflict(
                "Microsoft 365 has only this one server.",
            ));
        }
        let provider = of_protocol(job.provider, server.protocol);
        let server = choose_server(provider, Some(server))?;
        let before = view::find(&mut tx, id).await?;
        let protocol = protocol_name(server.protocol);
        if (&*before.host, before.port, &*before.protocol)
            == (&*server.host, i32::from(server.port), protocol)
        {
            return finish(tx, id).await;
        }
        // Then it is the right one, and what we noted is about the mail there.
        let right = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM imports.mailboxes
                              WHERE job_id = $1 AND (checked_at IS NOT NULL OR rounds > 0))
                   AS "right!""#,
            id
        )
        .fetch_one(tx.conn())
        .await?;
        if right {
            return Err(ImportError::Conflict(
                "A sign-in worked with this server already. For mail from another server, start \
                 another import.",
            ));
        }
        sqlx::query!(
            "UPDATE imports.jobs SET provider = $2, protocol = $3, host = $4, port = $5 WHERE id = $1",
            id,
            provider.id,
            protocol,
            server.host,
            i32::from(server.port)
        )
        .execute(tx.conn())
        .await?;
        // Nobody can have a password of somebody else sent to a server of their choice. Whoever
        // entered it knows it anyway.
        let moved = before.host != server.host;
        sqlx::query!(
            "UPDATE imports.mailboxes SET server_changes = server_changes + 1,
                 password_sealed = CASE WHEN $2 AND password_by IS DISTINCT FROM $3 THEN NULL
                                        ELSE password_sealed END
             WHERE job_id = $1 AND ended_at IS NULL",
            id,
            moved,
            actor.user_id.as_uuid()
        )
        .execute(tx.conn())
        .await?;
        let deleted = sqlx::query!(
            "UPDATE imports.mailboxes SET state = 'checking',
                 problem = CASE WHEN password_sealed IS NULL THEN 'password_other_server' END,
                 problem_names = NULL, refused_at = NULL, told_at = NULL, failures = 0,
                 last_error = NULL, next_run_at = now()
             WHERE job_id = $1 AND ended_at IS NULL
             RETURNING password_sealed IS NULL AS gone",
            id
        )
        .fetch_all(tx.conn())
        .await?;
        let deleted = deleted.iter().filter(|row| row.gone == Some(true)).count();
        let entry = Entry {
            actor,
            client,
            id,
            customer: job.customer,
        };
        let detail = json!({
            "before": format!("{} {}:{}", before.protocol, before.host, before.port),
            "after": format!("{protocol} {}:{}", server.host, server.port),
            "passwords_to_enter": deleted,
        });
        entry
            .record(&mut tx, Action::MailImportServerChanged, detail)
            .await?;
        finish(tx, id).await
    }

    /// A corrected user name or password. The worker tries it at once.
    pub async fn change(
        &self,
        actor: &Identity,
        id: Uuid,
        one: Uuid,
        change: Change,
        client: &Client,
    ) -> Result<ImportMailbox, ImportError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let sealer = &self.setup()?.sealer;
        let job = lock(&mut tx, id).await?;
        let before = the_one(&mut tx, id, one).await?;
        job.is_open()?;
        still_open(&before)?;
        let user = change.source_user.as_deref().map(check_user).transpose();
        let user = user.map_err(|message| invalid("source_user", message))?;
        let microsoft = job.provider.sign_in == Method::Microsoft;
        let password = match change.password {
            None => None,
            given => check_password(given, job.provider)
                .map_err(|message| invalid("password", message))?,
        };
        if user.is_none() && password.is_none() {
            return Err(invalid(
                if microsoft { "source_user" } else { "password" },
                "Enter what is to be changed.",
            ));
        }
        let user = user.filter(|user| *user != before.source_user);
        if let Some(user) = &user {
            if microsoft && !is_own(user, &own_domains(&mut tx, job.customer).await?) {
                return Err(invalid("source_user", NOT_OWN));
            }
            // What we noted about messages is about those of the other mailbox.
            let begun = sqlx::query_scalar!(
                r#"SELECT EXISTS (SELECT 1 FROM imports.folders WHERE import_mailbox_id = $1)
                       AS "begun!""#,
                one
            )
            .fetch_one(tx.conn())
            .await?;
            if begun {
                return Err(ImportError::Conflict(
                    "Mail from this old mailbox came already. For another old mailbox, take this \
                     one out and add it again.",
                ));
            }
        }
        let password = seal(sealer, one, password.as_ref())?;
        sqlx::query!(
            "UPDATE imports.mailboxes SET source_user = coalesce($2, source_user),
                 password_sealed = coalesce($3, password_sealed),
                 -- Only one that we asked for begins a new time: otherwise a password that is
                 -- changed again and again would be kept for ever.
                 password_at = CASE WHEN $3::bytea IS NOT NULL
                         AND coalesce(password_at < now() - make_interval(days => $4), true)
                     THEN now() ELSE password_at END,
                 password_told_at = CASE WHEN $3::bytea IS NULL THEN password_told_at END,
                 password_by = CASE WHEN $3::bytea IS NULL THEN password_by ELSE $5 END
             WHERE id = $1",
            one,
            user,
            password,
            DAYS_OF_PASSWORD - DAYS_TO_ASK_AGAIN,
            actor.user_id.as_uuid()
        )
        .execute(tx.conn())
        .await?;
        again(&mut tx, id, Some(one)).await?;
        job.goes_on(&mut tx, id).await?;
        let entry = Entry {
            actor,
            client,
            id,
            customer: job.customer,
        };
        let detail = json!({
            "address": before.address,
            "user_changed": user.is_some(),
            "password_changed": password.is_some(),
        });
        entry
            .record(&mut tx, Action::MailImportMailboxChanged, detail)
            .await?;
        let changed = the_one(&mut tx, id, one).await?;
        tx.commit().await?;
        Ok(changed)
    }

    /// Ends the import of one mailbox. What came already stays.
    pub async fn remove(
        &self,
        actor: &Identity,
        id: Uuid,
        one: Uuid,
        client: &Client,
    ) -> Result<ImportMailbox, ImportError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let job = lock(&mut tx, id).await?;
        let before = the_one(&mut tx, id, one).await?;
        if before.ended_at.is_some() {
            return Ok(before);
        }
        stop_mailboxes(&mut tx, id, Some(one)).await?;
        let entry = Entry {
            actor,
            client,
            id,
            customer: job.customer,
        };
        let detail = json!({"address": before.address});
        entry
            .record(&mut tx, Action::MailImportMailboxRemoved, detail)
            .await?;
        // It would wait for nobody.
        let alone = sqlx::query!(
            "UPDATE imports.jobs j SET state = 'stopped', ended_at = now()
             WHERE id = $1 AND ended_at IS NULL AND NOT EXISTS (
                 SELECT 1 FROM imports.mailboxes m WHERE m.job_id = j.id AND m.ended_at IS NULL)",
            id
        )
        .execute(tx.conn())
        .await?;
        if alone.rows_affected() > 0 {
            entry
                .record(&mut tx, Action::MailImportStopped, json!({}))
                .await?;
        }
        let removed = the_one(&mut tx, id, one).await?;
        tx.commit().await?;
        Ok(removed)
    }

    /// Tries everything again that has a problem.
    pub async fn check(&self, actor: &Identity, id: Uuid) -> Result<Import, ImportError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        self.setup()?;
        let job = lock(&mut tx, id).await?;
        job.is_open()?;
        if again(&mut tx, id, None).await? > 0 {
            job.goes_on(&mut tx, id).await?;
        }
        let import = view::find(&mut tx, id).await?;
        tx.commit().await?;
        Ok(import)
    }

    pub async fn start(
        &self,
        actor: &Identity,
        id: Uuid,
        with: Start,
        client: &Client,
    ) -> Result<Import, ImportError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        self.setup()?;
        let job = lock(&mut tx, id).await?;
        job.is_open()?;
        if job.state != ImportState::Checking {
            // Pressed twice.
            return view::find(&mut tx, id).await;
        }
        let now = sqlx::query!(
            r#"SELECT count(*) FILTER (WHERE state = 'ready' AND problem IS NULL) AS "ready!",
                   count(*) FILTER (WHERE state = 'checking' AND problem IS NULL) AS "checking!",
                   count(*) FILTER (WHERE problem IS NOT NULL) AS "problems!"
               FROM imports.mailboxes WHERE job_id = $1 AND ended_at IS NULL"#,
            id
        )
        .fetch_one(tx.conn())
        .await?;
        if now.checking > 0 {
            return Err(ImportError::Conflict(
                "The old mailboxes are still being checked. Try again in a moment.",
            ));
        }
        if now.ready == 0 {
            return Err(ImportError::Conflict(
                "None of the old mailboxes can be read yet. Look at what each of them needs.",
            ));
        }
        if with == Start::All && now.problems > 0 {
            return Err(ImportError::Conflict(
                "Some of the old mailboxes cannot be read yet. Look at what they need, or start \
                 with the others.",
            ));
        }
        sqlx::query!(
            "UPDATE imports.jobs SET state = 'running', started_at = now() WHERE id = $1",
            id
        )
        .execute(tx.conn())
        .await?;
        sqlx::query!(
            "UPDATE imports.mailboxes SET state = 'running', next_run_at = now()
             WHERE job_id = $1 AND state = 'ready' AND problem IS NULL",
            id
        )
        .execute(tx.conn())
        .await?;
        let entry = Entry {
            actor,
            client,
            id,
            customer: job.customer,
        };
        let detail = json!({"mailboxes": now.ready});
        entry
            .record(&mut tx, Action::MailImportStarted, detail)
            .await?;
        if actor.tenant != Tenant::Customer(CustomerId::from_uuid(job.customer)) {
            let notice = Notice::StartedForYou {
                mailboxes: now.ready,
            };
            tell(
                tx.conn(),
                self.auth.email_sealer(),
                self.auth.portals(),
                job.customer,
                (id, &job.domain_name),
                &notice,
            )
            .await?;
        }
        let import = view::find(&mut tx, id).await?;
        tx.commit().await?;
        Ok(import)
    }

    /// One last round now, also for mail that would still wait, and then the end.
    pub async fn finish(
        &self,
        actor: &Identity,
        id: Uuid,
        client: &Client,
    ) -> Result<Import, ImportError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let job = lock(&mut tx, id).await?;
        job.is_open()?;
        match job.state {
            ImportState::Finishing => return view::find(&mut tx, id).await,
            ImportState::Checking => {
                return Err(ImportError::Conflict(
                    "Nothing was copied yet. Start the import, or stop it.",
                ));
            }
            _ => {}
        }
        sqlx::query!(
            "UPDATE imports.jobs SET state = 'finishing', finish_requested_at = now() WHERE id = $1",
            id
        )
        .execute(tx.conn())
        .await?;
        sqlx::query!(
            "UPDATE imports.mailboxes SET next_run_at = now() WHERE job_id = $1 AND ended_at IS NULL",
            id
        )
        .execute(tx.conn())
        .await?;
        let entry = Entry {
            actor,
            client,
            id,
            customer: job.customer,
        };
        entry
            .record(&mut tx, Action::MailImportFinishRequested, json!({}))
            .await?;
        let import = view::find(&mut tx, id).await?;
        tx.commit().await?;
        Ok(import)
    }

    /// Ends it at once and deletes the passwords. What came already stays.
    pub async fn stop(
        &self,
        actor: &Identity,
        id: Uuid,
        client: &Client,
    ) -> Result<Import, ImportError> {
        let mut tx = self.begin(actor, Permission::MailboxesManage).await?;
        let job = lock(&mut tx, id).await?;
        if job.is_open().is_ok() {
            sqlx::query!(
                "UPDATE imports.jobs SET state = 'stopped', ended_at = now() WHERE id = $1",
                id
            )
            .execute(tx.conn())
            .await?;
            stop_mailboxes(&mut tx, id, None).await?;
            let entry = Entry {
                actor,
                client,
                id,
                customer: job.customer,
            };
            entry
                .record(&mut tx, Action::MailImportStopped, json!({}))
                .await?;
        }
        let import = view::find(&mut tx, id).await?;
        tx.commit().await?;
        Ok(import)
    }

    /// Pauses all imports of the platform, or lets them go on.
    pub async fn set_switch(
        &self,
        actor: &Identity,
        stopped: bool,
        reason: Option<&str>,
        client: &Client,
    ) -> Result<ImportSwitch, ImportError> {
        let reason = reason.map(str::trim).filter(|reason| !reason.is_empty());
        let mut tx = self.begin(actor, Permission::MailNodesManage).await?;
        if !tx.scope().filter().all {
            return Err(ImportError::NotFound);
        }
        if stopped && reason.is_none_or(|reason| reason.chars().count() > 500) {
            return Err(invalid(
                "reason",
                "Say why, in at most 500 characters. Your colleagues will read it.",
            ));
        }
        let changed = sqlx::query!(
            "UPDATE imports.switch SET stopped_at = CASE WHEN $1 THEN now() END,
                 stopped_by = CASE WHEN $1 THEN $2::uuid END, reason = CASE WHEN $1 THEN $3 END
             WHERE (stopped_at IS NOT NULL) <> $1",
            stopped,
            actor.user_id.as_uuid(),
            reason
        )
        .execute(tx.conn())
        .await?
        .rows_affected();
        if changed > 0 {
            let event = Event {
                action: if stopped {
                    Action::MailImportsHalted
                } else {
                    Action::MailImportsResumed
                },
                actor: Some(actor.user_id),
                resource: ("platform", Uuid::nil()),
                tenant: Tenant::Platform,
                client: Some(client),
                detail: json!({"reason": reason.filter(|_| stopped)}),
            };
            resellermail_audit::record(tx.conn(), event).await?;
        }
        let switch = view::read_switch(&mut tx).await?;
        tx.commit().await?;
        Ok(switch)
    }
}

async fn finish(mut tx: ScopedTx, id: Uuid) -> Result<ImportDetail, ImportError> {
    let detail = ImportDetail {
        import: view::find(&mut tx, id).await?,
        mailboxes: view::mailboxes(&mut tx, id, None).await?,
    };
    tx.commit().await?;
    Ok(detail)
}

fn seal(
    sealer: &Sealer,
    id: Uuid,
    password: Option<&SecretString>,
) -> Result<Option<Vec<u8>>, CryptoError> {
    password
        .map(|text| sealer.seal(&password_context(id), text.expose_secret().as_bytes()))
        .transpose()
}

async fn the_one(tx: &mut ScopedTx, id: Uuid, one: Uuid) -> Result<ImportMailbox, ImportError> {
    let mut found = view::mailboxes(tx, id, Some(one)).await?;
    found.pop().ok_or(ImportError::NotFound)
}

const fn still_open(one: &ImportMailbox) -> Result<(), ImportError> {
    if matches!(one.state, MailboxState::Ended | MailboxState::Stopped) {
        return Err(ImportError::Conflict(
            "The import of this mailbox has ended. Add it to a new import; nothing comes twice.",
        ));
    }
    Ok(())
}

/// The worker tries again now: one, or all with a problem.
async fn again(tx: &mut ScopedTx, id: Uuid, one: Option<Uuid>) -> Result<u64, sqlx::Error> {
    let done = sqlx::query!(
        "UPDATE imports.mailboxes m
         -- One that was never checked is looked at first, also after the start.
         SET state = CASE WHEN j.started_at IS NULL OR m.checked_at IS NULL THEN 'checking'
                          ELSE 'running' END,
             problem = NULL, problem_names = NULL, refused_at = NULL, told_at = NULL,
             failures = 0, last_error = NULL, next_run_at = now()
         FROM imports.jobs j
         WHERE j.id = $1 AND m.job_id = j.id AND m.ended_at IS NULL
           AND (m.id = $2 OR ($2::uuid IS NULL AND m.problem IS NOT NULL
                -- Only a person can bring a password back.
                AND (m.password_sealed IS NOT NULL OR j.microsoft_tenant IS NOT NULL)))",
        id,
        one
    )
    .execute(tx.conn())
    .await?;
    Ok(done.rows_affected())
}

/// The lease stays: a worker may still have a batch on its way.
async fn stop_mailboxes(tx: &mut ScopedTx, id: Uuid, one: Option<Uuid>) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE imports.mailboxes SET state = 'stopped', ended_at = now(), password_sealed = NULL
         WHERE job_id = $1 AND ended_at IS NULL AND ($2::uuid IS NULL OR id = $2)",
        id,
        one
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(protocol: Protocol, host: &str, port: u16) -> Server {
        Server {
            protocol,
            host: host.into(),
            port,
        }
    }

    #[test]
    fn servers_of_providers_and_others() {
        let choose = |id: &str, given| choose_server(presets::find(id).unwrap(), given);
        assert_eq!(choose("google", None).unwrap().host, "imap.gmail.com");
        let zoho = server(Protocol::Imap, "imap.zoho.com", 993);
        assert_eq!(choose("zoho", Some(zoho.clone())).unwrap(), zoho);
        // Whoever chooses Google does not send passwords elsewhere.
        assert!(choose("google", Some(zoho)).is_err());
        let plain = server(Protocol::Imap, "imap.gmail.com", 143);
        assert!(choose("google", Some(plain)).is_err());

        assert!(choose("imap", None).is_err());
        let own = server(Protocol::Imap, "Mail.Old.Example.", 143);
        assert_eq!(choose("imap", Some(own)).unwrap().host, "mail.old.example");
        let pop3 = server(Protocol::Pop3, "mail.old.example", 995);
        assert!(choose("imap", Some(pop3.clone())).is_err());
        assert!(choose("pop3", Some(pop3.clone())).is_ok());
        assert!(choose("cpanel", Some(pop3)).is_ok());
        let other = |id, protocol| of_protocol(presets::find(id).unwrap(), protocol).id;
        assert_eq!(other("imap", Protocol::Pop3), "pop3");
        assert_eq!(other("pop3", Protocol::Imap), "imap");
        assert_eq!(other("cpanel", Protocol::Pop3), "cpanel");
        assert_eq!(other("google", Protocol::Pop3), "google");
        for (host, port) in [
            ("https://mail.old.example/webmail?a=b", 993),
            ("imaps://mail.old.example", 993),
            (" mail.old.example:143 ", 143),
            ("mail.old.example:8443", 993),
        ] {
            let given = server(Protocol::Imap, host, 993);
            let chosen = choose("imap", Some(given)).unwrap();
            assert_eq!(
                (&*chosen.host, chosen.port),
                ("mail.old.example", port),
                "{host}"
            );
        }
        for (host, port) in [
            ("::1", 993),
            ("[::1]:993", 993),
            ("user@mail.old.example", 993),
            ("https://", 993),
            ("mail.old.example", 25),
            ("mail.old.example", 995),
            ("10.0.0.1", 993),
            ("0x7f.1", 993),
            ("localhost", 993),
            ("a b", 993),
        ] {
            let given = server(Protocol::Imap, host, port);
            assert!(choose("imap", Some(given)).is_err(), "{host}:{port}");
        }
    }

    #[test]
    fn only_addresses_in_own_domains() {
        let own = ["acme.example".to_owned()];
        assert!(is_own("anna@ACME.example", &own));
        for user in [
            "anna",
            "anna@other.example",
            "anna@other.example@acme.example",
            "a@x.acme.example",
        ] {
            assert!(!is_own(user, &own), "{user}");
        }
    }
}
