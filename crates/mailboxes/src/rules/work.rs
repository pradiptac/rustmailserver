//! Brings the rules of each company to every mail server that has one of its domains.
//!
//! The tables are what should be (migration 0064). Triggers note each change in
//! `mail.rules_due`, so nothing that touches a domain or a mailbox has to think of it here. The
//! whole state of a company is written each time: a worker that died half way, or two changes at
//! once, leave nothing behind.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
    time::Duration,
};

use resellermail_mail_engine::{
    DomainRules, MailEngine, MailError, NameAction, RULES, RuleEntries, SpamFilter, Supervised,
};
use resellermail_nodes::Failure;
use resellermail_rbac::Db;
use sqlx::PgConnection;
use uuid::Uuid;

/// For all servers together. Shorter than the lease, so an old state never comes after a new one.
const STEP_TIMEOUT: Duration = Duration::from_secs(90);

/// What the domains of a company have, by mail server and domain.
type Wanted = BTreeMap<String, BTreeMap<String, DomainRules>>;

#[derive(Debug, thiserror::Error)]
enum StepError {
    #[error(transparent)]
    Mail(#[from] MailError),
    #[error("no result in time")]
    Timeout,
    /// Such as after an upgrade that is not finished.
    #[error("a mail server does not have the rules for this yet")]
    OldServer,
    #[error("there are no settings for a mail server")]
    NoKey,
    #[error("unexpected value in the database: {0}")]
    Data(&'static str),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

impl StepError {
    fn kind(&self) -> &'static str {
        match self {
            Self::Mail(error) => Failure::from(error).as_str(),
            Self::Timeout => "timeout",
            Self::OldServer => "old_server",
            Self::NoKey => "no_key",
            Self::Data(_) => "data",
            Self::Database(_) => "database",
        }
    }
}

/// One for all mail servers: the same rule has to be on each of them.
#[derive(Clone)]
pub struct RuleWorker {
    db: Db,
    engines: Arc<BTreeMap<String, Arc<dyn MailEngine>>>,
}

impl RuleWorker {
    pub fn new(db: Db, engines: BTreeMap<String, Arc<dyn MailEngine>>) -> Self {
        Self {
            db,
            engines: Arc::new(engines),
        }
    }

    pub fn nodes(&self) -> Vec<String> {
        self.engines.keys().cloned().collect()
    }

    /// Writes the rules of one company. `true` if there was one.
    pub async fn run_once(&self) -> Result<bool, sqlx::Error> {
        let mut tx = self.db.begin_system().await?;
        let claimed = sqlx::query!(
            "UPDATE mail.rules SET next_run_at = now() + interval '2 minutes'
             WHERE customer_id = (
                 SELECT customer_id FROM mail.rules r
                 WHERE next_run_at <= now()
                   AND EXISTS (SELECT 1 FROM mail.rules_due d WHERE d.customer_id = r.customer_id)
                 ORDER BY next_run_at LIMIT 1 FOR UPDATE SKIP LOCKED)
             RETURNING customer_id, failures"
        )
        .fetch_optional(tx.conn())
        .await?;
        let Some(claimed) = claimed else {
            return Ok(false);
        };
        let customer = claimed.customer_id;
        // Only these are done afterwards, not one that comes meanwhile. And read before the
        // rules, so that those are at least as new.
        let due = sqlx::query_scalar!(
            "SELECT id FROM mail.rules_due WHERE customer_id = $1",
            customer
        )
        .fetch_all(tx.conn())
        .await?;
        tx.commit().await?;

        let result = match tokio::time::timeout(STEP_TIMEOUT, self.write(customer)).await {
            Ok(result) => result,
            Err(_) => Err(StepError::Timeout),
        };
        let mut tx = self.db.begin_system().await?;
        match result {
            Ok(()) => {
                sqlx::query!("DELETE FROM mail.rules_due WHERE id = ANY ($1)", &due)
                    .execute(tx.conn())
                    .await?;
                sqlx::query!(
                    "UPDATE mail.rules SET next_run_at = now(), failures = 0, last_error = NULL
                     WHERE customer_id = $1",
                    customer
                )
                .execute(tx.conn())
                .await?;
            }
            Err(error) => {
                tracing::warn!(%customer, %error, "cannot write the mail rules of a company");
                // 5 seconds, 10, and so on up to ten minutes.
                let pause = 5 * 2_i32.pow(claimed.failures.clamp(0, 7).unsigned_abs().into());
                sqlx::query!(
                    "UPDATE mail.rules SET next_run_at = now() + least($2, 600) * interval '1 second',
                         failures = least(failures + 1, 1000), last_error = $3
                     WHERE customer_id = $1",
                    customer,
                    pause,
                    error.kind()
                )
                .execute(tx.conn())
                .await?;
            }
        }
        tx.commit().await?;
        Ok(true)
    }

    async fn write(&self, customer: Uuid) -> Result<(), StepError> {
        let mut tx = self.db.begin_system().await?;
        let wanted = wanted(tx.conn(), customer).await?;
        let needs_rules = wanted
            .values()
            .flat_map(BTreeMap::values)
            .any(|rules| !rules.company.is_empty());
        // All of them: a server with a smaller number would let pass what another one refuses.
        let old = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM infrastructure.mail_nodes
                              WHERE removed_at IS NULL AND rules_version < $1) AS "old!""#,
            i32::try_from(RULES).unwrap_or(i32::MAX)
        )
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        if needs_rules && old {
            return Err(StepError::OldServer);
        }
        for (node, domains) in &wanted {
            let engine = self.engines.get(node).ok_or(StepError::NoKey)?;
            engine.set_company_rules(domains).await?;
        }
        Ok(())
    }

    /// Compares what a server has with what should be there, for example after one of the two
    /// databases came back from a backup. `false` if the server does not answer.
    pub async fn compare(&self, node: &str) -> Result<bool, sqlx::Error> {
        let Some(engine) = self.engines.get(node) else {
            return Ok(false);
        };
        // First the server: what changes meanwhile is due anyway.
        let mut there = match tokio::time::timeout(STEP_TIMEOUT, engine.company_rules()).await {
            Ok(Ok(there)) => there,
            Ok(Err(error)) => {
                tracing::warn!(node, %error, "cannot compare the mail rules of companies");
                return Ok(false);
            }
            Err(_) => return Ok(false),
        };
        let mut tx = self.db.begin_system().await?;
        let customers = sqlx::query_scalar!("SELECT customer_id FROM mail.rules ORDER BY 1")
            .fetch_all(tx.conn())
            .await?;
        tx.commit().await?;
        let mut differ = Vec::new();
        for customer in customers {
            let mut tx = self.db.begin_system().await?;
            let wanted = match wanted(tx.conn(), customer).await {
                Ok(mut wanted) => wanted.remove(node).unwrap_or_default(),
                Err(StepError::Database(error)) => return Err(error),
                Err(error) => {
                    tracing::error!(%customer, %error, "cannot read the mail rules of a company");
                    continue;
                }
            };
            tx.commit().await?;
            let mut same = true;
            for (domain, rules) in &wanted {
                let found = there.remove(domain).unwrap_or_default();
                same &= rules
                    .entries(domain)
                    .is_ok_and(|entries: RuleEntries| entries == found);
            }
            if !same {
                differ.push(customer);
            }
        }
        if !differ.is_empty() {
            tracing::warn!(
                node,
                companies = differ.len(),
                "the mail server has other rules for the mail of companies; they are written again"
            );
            let mut tx = self.db.begin_system().await?;
            sqlx::query!(
                "INSERT INTO mail.rules_due (customer_id) SELECT unnest($1::uuid[])",
                &differ
            )
            .execute(tx.conn())
            .await?;
            sqlx::query!(
                "UPDATE mail.rules SET next_run_at = now() WHERE customer_id = ANY ($1)",
                &differ
            )
            .execute(tx.conn())
            .await?;
            tx.commit().await?;
        }
        // Domains that are not here any more, or that belong to somebody without rules. One that
        // came here a moment ago is due, and is written after this.
        if !there.is_empty() {
            let names: Vec<String> = there.keys().cloned().collect();
            tracing::warn!(
                node,
                domains = names.len(),
                "mail rules for unknown domains are removed"
            );
            let gone = there
                .into_keys()
                .map(|domain| (domain, DomainRules::default()))
                .collect();
            if let Err(error) = engine.set_company_rules(&gone).await {
                tracing::warn!(node, %error, "cannot remove mail rules of unknown domains");
                return Ok(false);
            }
            let mut tx = self.db.begin_system().await?;
            sqlx::query!(
                "INSERT INTO mail.rules_due (customer_id)
                 SELECT DISTINCT r.customer_id FROM mail.rules r
                 JOIN mail.domains d ON d.customer_id = r.customer_id
                 WHERE d.name = ANY ($1) AND d.status <> 'deleted'",
                &names
            )
            .execute(tx.conn())
            .await?;
            tx.commit().await?;
        }
        Ok(true)
    }
}

/// A domain on one of our servers. While it moves, it is on two.
struct Spot {
    node: String,
    name: String,
    /// The one whose mailboxes it has: its own, or those of its main domain.
    main: Uuid,
    /// The other server makes the copies already.
    passes_on: bool,
}

/// The rules as the database has them, for each domain of the company on each server.
async fn wanted(conn: &mut PgConnection, customer: Uuid) -> Result<Wanted, StepError> {
    let spots = sqlx::query_as!(
        Spot,
        r#"SELECT n.name AS "node!", d.name AS "name!", coalesce(d.main_domain_id, d.id) AS "main!",
                  EXISTS (SELECT 1 FROM infrastructure.mail_moves m WHERE m.domain_id = d.id
                          AND m.status = 'redirecting' AND m.redirected_at IS NOT NULL) AS "passes_on!"
           FROM mail.domains d JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
           WHERE d.customer_id = $1 AND d.engine_id IS NOT NULL AND d.status IN ('active', 'deleting')
           UNION ALL
           SELECT n.name, d.name, coalesce(d.main_domain_id, d.id), false
           FROM infrastructure.mail_moves m JOIN mail.domains d ON d.id = m.domain_id
           JOIN infrastructure.mail_nodes n ON n.id = m.target_node_id
           WHERE m.customer_id = $1 AND m.target_engine_id IS NOT NULL
             AND m.status IN ('copying', 'closing', 'redirecting')
           UNION ALL
           -- It still passes on what arrives.
           SELECT n.name, d.name, coalesce(d.main_domain_id, d.id), true
           FROM infrastructure.mail_moves m JOIN mail.domains d ON d.id = m.domain_id
           JOIN infrastructure.mail_nodes n ON n.id = m.source_node_id
           WHERE m.customer_id = $1 AND m.status = 'opened'
           ORDER BY 1, 2"#,
        customer
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut all = Wanted::new();
    for spot in &spots {
        let domains = all.entry(spot.node.clone()).or_default();
        domains.insert(spot.name.clone(), DomainRules::default());
    }
    let rules = sqlx::query!(
        r#"SELECT footer, footer_everywhere, blocked_files, names_action, spam,
                  mail.rules_apply(customer_id) AS "apply!"
           FROM mail.rules WHERE customer_id = $1"#,
        customer
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(rules) = rules.filter(|rules| rules.apply) else {
        return Ok(all);
    };
    let company: BTreeSet<String> = spots.iter().map(|spot| spot.name.clone()).collect();
    let mut general = DomainRules {
        company,
        footer: rules.footer,
        footer_everywhere: rules.footer_everywhere,
        blocked_files: rules.blocked_files,
        names_action: match rules.names_action.as_deref() {
            None => None,
            Some("warn") => Some(NameAction::Warn),
            Some("junk") => Some(NameAction::Junk),
            Some(_) => return Err(StepError::Data("action for false names")),
        },
        spam: match rules.spam.as_str() {
            "gentle" => SpamFilter::Gentle,
            "normal" => SpamFilter::Normal,
            "strict" => SpamFilter::Strict,
            _ => return Err(StepError::Data("spam filter")),
        },
        ..DomainRules::default()
    };
    let senders = sqlx::query!(
        "SELECT sender, kind FROM mail.rule_senders WHERE customer_id = $1 ORDER BY sender",
        customer
    )
    .fetch_all(&mut *conn)
    .await?;
    for sender in senders {
        if sender.kind == "allowed" {
            general.allowed.push(sender.sender);
        } else {
            general.blocked.push(sender.sender);
        }
    }
    general.names = sqlx::query!(
        "SELECT name, allowed FROM mail.rule_names WHERE customer_id = $1 ORDER BY position",
        customer
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|row| (row.name, row.allowed))
    .collect();

    let mailboxes = mailboxes(conn, customer).await?;
    let accounts = accounts(conn, customer).await?;
    for spot in spots {
        let mut rules = general.clone();
        for mailbox in mailboxes.iter().filter(|one| one.domain == spot.main) {
            // At the new server it may not exist yet. Once it does, this is done again.
            let Some(account) = accounts.get(&(spot.node.clone(), mailbox.id)) else {
                continue;
            };
            if mailbox.inside_only {
                let at = |name: &String| format!("{name}@{}", spot.name);
                let addresses = mailbox.names.iter().map(at).collect();
                rules.inside.insert(account.clone(), addresses);
            }
            if !spot.passes_on && mailbox.copies != Supervised::default() {
                rules.copies.insert(account.clone(), mailbox.copies.clone());
            }
        }
        all.entry(spot.node).or_default().insert(spot.name, rules);
    }
    Ok(all)
}

/// One that the rules name.
struct Named {
    id: Uuid,
    domain: Uuid,
    inside_only: bool,
    names: Vec<String>,
    copies: Supervised,
}

async fn mailboxes(conn: &mut PgConnection, customer: Uuid) -> Result<Vec<Named>, sqlx::Error> {
    // Also closed ones: nobody can forget to close them for the outside when they open again.
    // Copies only to those who can get mail. The names are those that they have now: one that was
    // given away belongs to somebody else.
    let rows = sqlx::query!(
        r#"SELECT m.id, m.domain_id, m.inside_only,
                  ARRAY(SELECT DISTINCT a.local_part FROM mail.addresses a
                        WHERE a.mailbox_id = m.id ORDER BY 1) AS "names!",
                  c.incoming AS "incoming?", c.outgoing AS "outgoing?",
                  (SELECT a.local_part || '@' || d.name FROM mail.addresses a
                   WHERE a.mailbox_id = t.id AND a.domain_id = t.domain_id AND NOT a.alias
                     AND t.state = 'active') AS copies_to
           FROM mail.mailboxes m
           LEFT JOIN mail.rule_copies c ON c.mailbox_id = m.id
           LEFT JOIN mail.mailboxes t ON t.id = c.to_mailbox_id
           LEFT JOIN mail.domains d ON d.id = t.domain_id
           WHERE m.customer_id = $1 AND m.status <> 'deleted'
             AND (m.inside_only OR c.mailbox_id IS NOT NULL)
           ORDER BY m.id, 7"#,
        customer
    )
    .fetch_all(conn)
    .await?;
    let mut all: Vec<Named> = Vec::new();
    for row in rows {
        if all.last().is_none_or(|last| last.id != row.id) {
            all.push(Named {
                id: row.id,
                domain: row.domain_id,
                inside_only: row.inside_only,
                names: row.names,
                copies: Supervised::default(),
            });
        }
        let (Some(to), Some(last)) = (row.copies_to, all.last_mut()) else {
            continue;
        };
        if row.incoming == Some(true) {
            last.copies.incoming.push(to.clone());
        }
        if row.outgoing == Some(true) {
            last.copies.outgoing.push(to);
        }
    }
    Ok(all)
}

/// The accounts of the mailboxes that the rules name, by server and mailbox.
async fn accounts(
    conn: &mut PgConnection,
    customer: Uuid,
) -> Result<HashMap<(String, Uuid), String>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"WITH named AS (
               SELECT m.id, m.engine_id, m.domain_id FROM mail.mailboxes m
               WHERE m.customer_id = $1 AND m.status <> 'deleted'
                 AND (m.inside_only OR EXISTS (SELECT 1 FROM mail.rule_copies c WHERE c.mailbox_id = m.id)))
           SELECT n.name AS "node!", m.id AS "mailbox!", m.engine_id AS "account!"
           FROM named m JOIN mail.domains d ON d.id = m.domain_id
           JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id WHERE m.engine_id IS NOT NULL
           UNION ALL
           SELECT n.name, m.id, i.target_engine_id
           FROM named m JOIN infrastructure.mail_move_items i ON i.item_id = m.id AND i.kind = 'mailbox'
           JOIN infrastructure.mail_moves v ON v.id = i.move_id AND v.status IN ('copying', 'closing', 'redirecting')
           JOIN infrastructure.mail_nodes n ON n.id = v.target_node_id WHERE i.target_engine_id IS NOT NULL
           UNION ALL
           SELECT n.name, m.id, i.source_engine_id
           FROM named m JOIN infrastructure.mail_move_items i ON i.item_id = m.id AND i.kind = 'mailbox'
           JOIN infrastructure.mail_moves v ON v.id = i.move_id AND v.status = 'opened'
           JOIN infrastructure.mail_nodes n ON n.id = v.source_node_id"#,
        customer
    )
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| ((row.node, row.mailbox), row.account))
        .collect())
}
