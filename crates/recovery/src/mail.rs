//! Domains, mailboxes and forwarding addresses: compares every mail server with the
//! platform, and lets the one that went back further follow the other. What is
//! suspended or deleted on either side stays closed, and nothing is destroyed.

use std::collections::{BTreeMap, BTreeSet};

use resellermail_mail_engine::{
    AccountAccess, AccountKind, AccountRef, DomainRef, EngineAccount, EngineDomain,
    EngineForwarder, Lookups, MailEngine, TwoStep, closed_name,
};
use resellermail_mailboxes::{CancelError, cancel_mail_of};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    RecoveryError,
    after::{NoteKind, Run, Server, Situation, Step, unhurried},
    gone::erase_again,
    groups::{self, ListSettings, Older},
    handovers,
    pairing::{pair, split, stands_for, take_over_names},
    pass_on::Held,
};

/// What was to be destroyed stays for so long at least, so that a person can look.
pub(crate) const KEEP_DAYS: i32 = 7;
/// Nobody below an administrator of the platform lifts what is taken over from a server.
pub(crate) const RANK: i16 = 100;

pub(crate) struct Domain {
    pub id: Uuid,
    pub customer: Uuid,
    pub name: String,
    pub status: String,
    pub node: Option<String>,
    engine_id: Option<String>,
    engine_enabled: Option<bool>,
    suspended: bool,
    /// It or its customer is suspended, so it must not get mail.
    refuses: bool,
    /// Another row has this name for good.
    name_in_use: bool,
    /// The data of its customer is erased or has to be, so the names here can be gone.
    erasing: bool,
    /// When it last moved to its server.
    arrived_at: Option<OffsetDateTime>,
    /// An earlier run left it to a person where it belongs, and nobody has said it yet.
    undecided: bool,
    /// It has a move that is held, or will be by this run.
    move_held: bool,
    /// Servers that pass its mail on to its server, as far as the platform knows.
    moved_from: Vec<String>,
}

/// A domain on a mail server.
#[derive(Clone, Copy)]
pub(crate) struct Found<'a> {
    pub node: &'a str,
    pub domain: &'a EngineDomain,
}

impl Found<'_> {
    pub fn own(&self, owner_ref: Uuid) -> DomainRef {
        DomainRef {
            id: self.domain.id.clone(),
            owner_ref,
        }
    }
}

struct Mailbox {
    id: Uuid,
    shared: bool,
    local_part: String,
    display_name: Option<String>,
    quota: i64,
    aliases: Vec<String>,
    engine_id: Option<String>,
    status: String,
    purge_at: Option<OffsetDateTime>,
    created_at: OffsetDateTime,
    missing_since: Option<OffsetDateTime>,
    /// The server may not have the last change, or not confirmed it.
    pending: bool,
    new_password: bool,
    /// Somebody still has to set one after an earlier restore.
    password_lost_at: Option<OffsetDateTime>,
    imap: bool,
    pop3: bool,
    manage_sieve: bool,
    dav: bool,
    sending: bool,
    sending_blocked: bool,
    /// Its address was given away.
    released: bool,
}

struct Forwarder {
    id: Uuid,
    is_list: bool,
    local_part: String,
    destinations: Vec<String>,
    status: String,
    on_server: Option<bool>,
}

const fn closedness(access: AccountAccess) -> u8 {
    match access {
        AccountAccess::Full | AccountAccess::NoSending => 0,
        AccountAccess::Blocked => 1,
        AccountAccess::Refused => 2,
    }
}

pub(crate) fn local_part(address: &str) -> &str {
    address.rsplit_once('@').map_or(address, |(name, _)| name)
}

/// Looks like every hash, but no password fits.
fn nobodys_password() -> String {
    use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
    let random = |count| -> Vec<u8> {
        let parts = (0..count).flat_map(|_| Uuid::new_v4().into_bytes());
        parts.collect()
    };
    let (salt, hash) = (random(1), random(2));
    let (salt, hash) = (STANDARD_NO_PAD.encode(salt), STANDARD_NO_PAD.encode(hash));
    format!("$argon2id$v=19$m=19456,t=2,p=1${salt}${hash}")
}

/// The mail server writes a single address without its length.
fn same(ours: &[String], there: &[String]) -> bool {
    let plain = |all: &[String]| -> BTreeSet<String> {
        let one = |network: &String| {
            let single = if network.contains(':') { "/128" } else { "/32" };
            network.strip_suffix(single).unwrap_or(network).to_owned()
        };
        all.iter().map(one).collect()
    };
    plain(ours) == plain(there)
}

/// Makes sure that nobody signs in with what an older server has: neither with the
/// password nor with an app password.
pub(crate) async fn shut_out(
    engine: &dyn MailEngine,
    node: &str,
    account: &AccountRef,
) -> Result<(), RecoveryError> {
    let password = nobodys_password().into();
    let set = engine.set_password(account, &password, TwoStep::Keep).await;
    set.map_err(|error| Run::unreachable(node, error))
}

/// Everything that is on the mail servers besides the accounts.
pub(crate) struct Servers {
    domains: BTreeMap<String, Vec<EngineDomain>>,
    /// By server and domain.
    forwarders: BTreeMap<String, BTreeMap<String, Vec<EngineForwarder>>>,
    /// By server, who may write to its lists.
    lists: BTreeMap<String, Lookups>,
}

impl Servers {
    fn find(&self, owner: Uuid) -> Vec<Found<'_>> {
        let all = self.domains.iter().flat_map(|(node, domains)| {
            domains.iter().map(move |domain| Found {
                node: node.as_str(),
                domain,
            })
        });
        all.filter(|found| found.domain.owner_ref == Some(owner))
            .collect()
    }
    pub(crate) fn on(&self, node: &str) -> impl Iterator<Item = Found<'_>> {
        let on = self.domains.get_key_value(node).into_iter();
        on.flat_map(|(node, domains)| domains.iter().map(move |domain| Found { node, domain }))
    }
    pub(crate) fn forwarders(&self, found: &Found<'_>) -> &[EngineForwarder] {
        let node = self.forwarders.get(found.node);
        let of_domain = node.and_then(|all| all.get(&found.domain.name));
        of_domain.map_or(&[], Vec::as_slice)
    }
}

impl Run<'_> {
    pub(crate) fn unreachable(
        node: &str,
        error: resellermail_mail_engine::MailError,
    ) -> RecoveryError {
        RecoveryError::Mail {
            node: node.to_owned(),
            error,
        }
    }

    async fn servers(&self) -> Result<Servers, RecoveryError> {
        let mut servers = Servers {
            domains: BTreeMap::new(),
            forwarders: BTreeMap::new(),
            lists: BTreeMap::new(),
        };
        for node in &self.situation.nodes {
            let engine = self.all.engine(node)?;
            let failed = |error| Self::unreachable(node, error);
            let domains = engine.list_domains().await.map_err(failed)?;
            let mut forwarders: BTreeMap<String, Vec<EngineForwarder>> = BTreeMap::new();
            for forwarder in engine.list_forwarders().await.map_err(failed)? {
                let domain = forwarder.address.rsplit_once('@');
                let domain = domain.map_or_else(String::new, |(_, domain)| domain.to_owned());
                forwarders.entry(domain).or_default().push(forwarder);
            }
            let lists = groups::lists_of(engine).await.map_err(failed)?;
            servers
                .lists
                .extend(lists.map(|lists| (node.clone(), lists)));
            servers.domains.insert(node.clone(), domains);
            servers.forwarders.insert(node.clone(), forwarders);
        }
        Ok(servers)
    }

    /// Returns what could not be done. The other domains get their turn nevertheless,
    /// because some of them have to be closed.
    pub async fn mail(&mut self) -> Result<Vec<String>, RecoveryError> {
        let servers = self.servers().await?;
        let redirected = self.options.redirected.clone();
        let situation = self.situation;
        self.step("moves", async |step| {
            hold_moves(step, situation).await?;
            stray_redirections(step, redirected.as_ref()).await
        })
        .await?;
        self.second_domains(&servers).await?;
        let mut failed = Vec::new();
        for domain in self.domains(&servers).await? {
            let name = format!("domain:{}", domain.id);
            let run = Work {
                all: self.all,
                situation: self.situation,
                redirected: self.options.redirected.as_ref(),
                servers: &servers,
            };
            let gone = self.options.gone.as_ref();
            let gone = gone.and_then(|gone| gone.erased.get(&domain.customer).copied());
            match self
                .step(&name, async |step| {
                    // Without `apply`, nothing is left of the step that did it.
                    if let Some(at) = gone.filter(|_| domain.status != "pending")
                        && erase_again(step, domain.customer, at).await?
                        && let Some(domain) = one_domain(step.conn(), domain.id).await?
                    {
                        return run.domain(step, &domain).await;
                    }
                    run.domain(step, &domain).await
                })
                .await
            {
                Err(RecoveryError::Mail { node, error }) => {
                    failed.push(format!("{} on {node}: {error}", domain.name));
                }
                result => result?,
            }
        }
        let owned = self.known(&servers).await?;
        for (node, domains) in &servers.domains {
            if self.situation.compare(node).is_none() {
                continue;
            }
            let unknown: Vec<&EngineDomain> = domains
                .iter()
                .filter(|domain| domain.owner_ref.is_none_or(|owner| !owned.contains(&owner)))
                .collect();
            let back_to = self.situation.until(node);
            // What was set in a portal is known up to here, by one side or the other.
            let forgotten = back_to.zip(self.situation.platform());
            let forgotten = forgotten.map(|(server, platform)| server.max(platform));
            self.step(&format!("unknown:{node}"), async |step| {
                // They do that on the mail server itself, so the platform cannot say who.
                if let Some(until) = back_to {
                    let portal = forgotten.map_or_else(String::new, |at| {
                        format!(", or got a new one in a portal after {at},")
                    });
                    // One that was restored earlier says when it was opened again, and has
                    // everything since then.
                    let who = if self.situation.compare(node) == Some(Server::Newer) {
                        format!(
                            "If {node} went back now, and not only in an earlier restore: whoever"
                        )
                    } else {
                        "Whoever".to_owned()
                    };
                    step.check(format!(
                        "{who} changed the own password in the webmail of {node} after \
                         {until}{portal} has the old one again, also if it was stolen. App passwords \
                         that people deleted there work again, and two-step sign-in that they \
                         switched on is off. Tell the customers of this server."
                    ));
                }
                for domain in &unknown {
                    let name = &domain.name;
                    if domain.owner_ref.is_some() {
                        step.note(
                            NoteKind::Decide,
                            format!(
                                "{name} on {node}: the platform does not know this domain. It was \
                                 added after the platform's last backup, or its record was lost. Its \
                                 mail goes on. To give it back to its customer: \
                                 scripts/after-restore.sh adopt {name} --on {node} --customer ID"
                            ),
                        );
                    } else {
                        step.check(format!(
                            "{name} on {node}: not from the platform. For the domain of the mail \
                             server itself that is right."
                        ));
                    }
                }
                Ok(())
            })
            .await?;
        }
        Ok(failed)
    }

    async fn known(&self, servers: &Servers) -> Result<BTreeSet<Uuid>, RecoveryError> {
        let marks = marks(servers);
        let mut tx = unhurried(&self.all.db).await?;
        let known = sqlx::query_scalar!("SELECT id FROM mail.domains WHERE id = ANY($1)", &marks)
            .fetch_all(tx.conn())
            .await?;
        Ok(known.into_iter().collect())
    }

    /// Those that the platform knows and that a restored server has or should have.
    async fn domains(&self, servers: &Servers) -> Result<Vec<Domain>, RecoveryError> {
        let mut tx = unhurried(&self.all.db).await?;
        let all = domains(tx.conn(), &marks(servers)).await?;
        let concerned = |node: &str| self.situation.compare(node).is_some();
        Ok(all
            .into_iter()
            .filter(|domain| {
                domain.node.as_deref().is_some_and(concerned)
                    || servers.find(domain.id).iter().any(|f| concerned(f.node))
            })
            .collect())
    }
}

fn marks(servers: &Servers) -> Vec<Uuid> {
    let all = servers.domains.values().flatten();
    all.filter_map(|domain| domain.owner_ref).collect()
}

/// Whether a domain has this name for good.
async fn name_in_use(step: &mut Step, name: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM mail.domains WHERE name = $1
               AND status IN ('verified', 'active', 'deleting')) AS "used!""#,
        name
    )
    .fetch_one(step.conn())
    .await
}

/// Everything that is not deleted, and `also`.
async fn domains(conn: &mut sqlx::PgConnection, also: &[Uuid]) -> Result<Vec<Domain>, sqlx::Error> {
    sqlx::query_as!(
        Domain,
        r#"SELECT d.id, d.customer_id AS customer, d.name, d.status, n.name AS "node?", d.engine_id,
               d.engine_enabled, d.suspension_reason IS NOT NULL AS "suspended!",
               coalesce(mail.domain_refuses_mail(d.id), false) AS "refuses!",
               EXISTS (SELECT 1 FROM mail.domains o WHERE o.name = d.name AND o.id <> d.id
                       AND (o.status IN ('verified', 'active', 'deleting')
                            OR (o.customer_id = d.customer_id AND o.status <> 'deleted')))
                   AS "name_in_use!",
               EXISTS (SELECT 1 FROM customer.customers c WHERE c.id = d.customer_id
                       AND c.erase_requested_at IS NOT NULL) AS "erasing!",
               (SELECT max(m.opened_at) FROM infrastructure.mail_moves m
                WHERE m.domain_id = d.id AND m.target_node_id = d.mail_node_id) AS arrived_at,
               -- As `settle` sees it.
               coalesce(d.next_run_at > now() + interval '1 year', false)
                   OR (d.moving_since IS NOT NULL AND NOT EXISTS (
                       SELECT 1 FROM infrastructure.mail_moves m WHERE m.domain_id = d.id
                       AND m.status IN ('closing', 'redirecting'))) AS "undecided!",
               EXISTS (SELECT 1 FROM infrastructure.mail_moves m
                       WHERE m.domain_id = d.id AND m.status <> 'finished'
                         AND (m.status <> 'cancelled' OR m.clean_at IS NOT NULL
                              OR m.held_since IS NOT NULL)) AS "move_held!",
               -- As `pass_on` sees it.
               ARRAY(SELECT s.name FROM infrastructure.mail_moves m
                     JOIN infrastructure.mail_nodes s ON s.id = m.source_node_id
                     WHERE m.domain_id = d.id AND s.id <> d.mail_node_id
                       AND (m.status = 'opened' AND m.target_node_id = d.mail_node_id
                            OR m.status = 'finished' AND m.opened_at > now() - interval '7 days'))
                   AS "moved_from!"
           FROM mail.domains d LEFT JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
           WHERE d.status <> 'deleted' OR d.id = ANY($1) ORDER BY d.name, d.id"#,
        also
    )
    .fetch_all(conn)
    .await
}

/// After a restore nobody knows how far a move was. No worker touches it, or the copy at
/// the target, until a person has decided.
async fn hold_moves(step: &mut Step, situation: &Situation) -> Result<(), RecoveryError> {
    let held = sqlx::query!(
        r#"UPDATE infrastructure.mail_moves m SET held_since = now(), leased_until = NULL,
               -- Whoever still works on it has lost it.
               lease_id = CASE WHEN m.lease_id IS NOT NULL THEN gen_random_uuid() END
           FROM mail.domains d, infrastructure.mail_nodes s, infrastructure.mail_nodes t
           WHERE d.id = m.domain_id AND s.id = m.source_node_id AND t.id = m.target_node_id
             AND m.held_since IS NULL AND m.status <> 'finished'
             AND (m.status <> 'cancelled' OR m.clean_at IS NOT NULL)
           RETURNING m.id, m.status, d.name, s.name AS source, t.name AS target,
               m.redirected_at, m.opened_at"#
    )
    .fetch_all(step.conn())
    .await?;
    for row in held {
        let held = Held {
            name: row.name,
            source: row.source,
            target: row.target,
            status: row.status,
            redirected_at: row.redirected_at,
            opened_at: row.opened_at,
        };
        step.note(NoteKind::Decide, held.note(situation));
        step.audit("move_held", ("mail_move", row.id), &held.name)
            .await?;
    }
    Ok(())
}

async fn stray_redirections(
    step: &mut Step,
    redirected: Option<&crate::Redirected>,
) -> Result<(), RecoveryError> {
    let Some(redirected) = redirected else {
        step.check(
            "Nobody has looked which domains the mail servers pass on to each other. A domain \
             that is passed on by mistake gets no mail.",
        );
        return Ok(());
    };
    let expected = sqlx::query!(
        "SELECT n.name AS node, d.name FROM infrastructure.mail_moves m
         JOIN infrastructure.mail_nodes n ON n.id = m.source_node_id
         JOIN mail.domains d ON d.id = m.domain_id
         WHERE m.status IN ('redirecting', 'opened')"
    )
    .fetch_all(step.conn())
    .await?;
    for (node, domains) in redirected {
        for domain in domains {
            if !expected
                .iter()
                .any(|e| e.node == *node && e.name == *domain)
            {
                step.check(format!(
                    "{node} passes on mail for {domain}, but no open move says so. If the domain \
                     belongs to {node}, take the entry away there: lookup key `moved` of {domain}. \
                     If the domain is held, `settle` does it."
                ));
            }
        }
    }
    Ok(())
}

pub(crate) struct Work<'a> {
    all: &'a crate::AfterRestore,
    situation: &'a crate::after::Situation,
    redirected: Option<&'a crate::Redirected>,
    servers: &'a Servers,
}

impl<'a> Work<'a> {
    async fn domain(&self, step: &mut Step, domain: &Domain) -> Result<(), RecoveryError> {
        sqlx::query!(
            "SELECT id FROM mail.domains WHERE id = $1 FOR UPDATE",
            domain.id
        )
        .fetch_one(step.conn())
        .await?;
        let found = self.servers.find(domain.id);
        match domain.status.as_str() {
            "deleted" => self.deleted(step, domain, &found).await,
            "pending" => self.pending(step, domain, &found).await,
            _ => self.live(step, domain, &found).await,
        }
    }

    async fn accounts(
        &self,
        domain: Uuid,
        found: &Found<'_>,
    ) -> Result<Vec<EngineAccount>, RecoveryError> {
        let engine = self.all.engine(found.node)?;
        let accounts = engine.describe_accounts(&found.own(domain)).await;
        accounts.map_err(|error| Run::unreachable(found.node, error))
    }

    async fn switch_off(
        &self,
        step: &Step,
        domain: Uuid,
        found: &Found<'_>,
    ) -> Result<(), RecoveryError> {
        if !step.apply || !found.domain.enabled {
            return Ok(());
        }
        let engine = self.all.engine(found.node)?;
        let off = engine.set_domain_enabled(&found.own(domain), false).await;
        off.map_err(|error| Run::unreachable(found.node, error))
    }

    /// It came back with an older state of its server.
    async fn deleted(
        &self,
        step: &mut Step,
        domain: &Domain,
        found: &[Found<'_>],
    ) -> Result<(), RecoveryError> {
        for one in found {
            let node = one.node;
            // Of an erased customer only the server still knows it.
            let name = &one.domain.name;
            let Some(Server::Older(_)) = self.situation.compare(node) else {
                step.check(format!(
                    "{name} on {node}: deleted on the platform, but still there."
                ));
                continue;
            };
            self.switch_off(step, domain.id, one).await?;
            self.older(domain, one)?.catch_all(step, &[]).await?;
            let name_in_use = if *name == domain.name {
                domain.name_in_use
            } else {
                name_in_use(step, name).await?
            };
            if name_in_use || found.len() > 1 {
                step.note(
                    NoteKind::Decide,
                    format!(
                        "{name} on {node}: this deleted domain came back and is switched off. The \
                         name is in use again, so the new domain cannot be created there. Look whose \
                         mail it has, and delete the old one in the administration of the server."
                    ),
                );
                continue;
            }
            sqlx::query!(
                "UPDATE mail.domains SET status = 'deleting', deleted_at = NULL, name = $6,
                     verified_at = coalesce(verified_at, created_at),
                     mail_node_id = (SELECT id FROM infrastructure.mail_nodes WHERE name = $2),
                     sent_elsewhere = NULL, applied_settings = 0,
                     engine_id = $3, engine_enabled = false, moving_since = NULL,
                     suspension_reason = coalesce(suspension_reason, 'admin'),
                     suspension_rank = coalesce(suspension_rank, $4),
                     next_run_at = now() + make_interval(days => $5, hours => 1),
                     leased_until = NULL, failures = 0, last_error = NULL
                 WHERE id = $1",
                domain.id,
                node,
                one.domain.id.0,
                RANK,
                KEEP_DAYS,
                name
            )
            .execute(step.conn())
            .await?;
            step.changed(
                "domain_deleted_again",
                ("domain", domain.id),
                name,
                format!(
                    "{name} on {node}: this deleted domain came back. It is switched off and \
                     deleted again in {KEEP_DAYS} days."
                ),
            )
            .await?;
            if domain.erasing {
                // The workers need the names to delete it, so they are erased once more after that.
                sqlx::query!(
                    "UPDATE customer.customers SET erased_at = NULL, erased_until = NULL
                     WHERE id = $1",
                    domain.customer
                )
                .execute(step.conn())
                .await?;
            }
            for account in self.accounts(domain.id, one).await? {
                revive(step, domain, node, &account).await?;
            }
            forwarders(step, domain, node, None, self.servers.forwarders(one), None).await?;
        }
        Ok(())
    }

    /// Proven and created after the last backup of the platform.
    async fn pending(
        &self,
        step: &mut Step,
        domain: &Domain,
        found: &[Found<'a>],
    ) -> Result<(), RecoveryError> {
        let [one] = found else {
            if !found.is_empty() {
                step.note(NoteKind::Decide, self.several(domain, found));
            }
            return Ok(());
        };
        let node = one.node;
        if domain.name_in_use {
            step.check(format!(
                "{} on {node}: another customer has this name on the platform.",
                domain.name
            ));
            return Ok(());
        }
        let suspend = !one.domain.enabled;
        // `verified`, so that its worker finds it again and learns its records.
        sqlx::query!(
            "UPDATE mail.domains SET status = 'verified', verified_at = now(), name_taken = false,
                 mail_node_id = (SELECT id FROM infrastructure.mail_nodes WHERE name = $2),
                 sent_elsewhere = NULL, applied_settings = 0,
                 engine_id = $3, engine_enabled = $4,
                 suspension_reason = CASE WHEN $4 THEN suspension_reason ELSE 'admin' END,
                 suspension_rank = CASE WHEN $4 THEN suspension_rank ELSE $5 END,
                 next_run_at = now(), leased_until = NULL, failures = 0, last_error = NULL
             WHERE id = $1",
            domain.id,
            node,
            one.domain.id.0,
            one.domain.enabled,
            RANK
        )
        .execute(step.conn())
        .await?;
        step.changed(
            "domain_verified",
            ("domain", domain.id),
            &domain.name,
            format!(
                "{} is on {node}, so it was proven after the platform's last backup. Taken over{}.",
                domain.name,
                if suspend { ", suspended as there" } else { "" }
            ),
        )
        .await?;
        self.content(step, domain, one, Server::Newer).await
    }

    fn several(&self, domain: &Domain, found: &[Found<'_>]) -> String {
        let nodes: Vec<&str> = found.iter().map(|f| f.node).collect();
        format!(
            "{} is on {}, and the platform {}. {} Nobody can change it, and no worker touches it, \
             until you say where it belongs: scripts/after-restore.sh settle {} --on SERVER",
            domain.name,
            nodes.join(" and "),
            domain.node.as_ref().map_or_else(
                || "does not know where it belongs".to_owned(),
                |node| format!("knew it on {node}")
            ),
            self.newer_mail(domain, found),
            domain.name
        )
    }

    /// Whether this copy is open only because its server went back to before the move. If the
    /// platform went back too, its server must not have passed the domain on since.
    fn open_from_before(&self, domain: &Domain, other: &Found<'_>) -> bool {
        let until = self.situation.until(other.node);
        let before = until.zip(domain.arrived_at).is_some_and(|(u, at)| u < at);
        let home = domain.node.as_deref().unwrap_or_default();
        before
            && domain.moved_from.iter().any(|node| node == other.node)
            && (self.situation.platform().is_none()
                || self.redirected.is_some_and(|all| {
                    all.get(home)
                        .is_some_and(|domains| !domains.contains(&domain.name))
                }))
    }

    /// Which server has the newer mail.
    fn newer_mail(&self, domain: &Domain, found: &[Found<'_>]) -> String {
        let passes_on = |node: &str| {
            let all = self.redirected.and_then(|all| all.get(node));
            all.is_some_and(|domains| domains.contains(&domain.name))
        };
        let restored: Vec<String> = found
            .iter()
            .filter_map(|f| {
                let until = self.situation.until(f.node)?;
                Some(format!(
                    " {} was restored and has no mail from after {until}.",
                    f.node
                ))
            })
            .collect();
        let leaders: Vec<&str> = found
            .iter()
            .filter(|f| !passes_on(f.node))
            .map(|f| f.node)
            .collect();
        let on: Vec<&str> = found
            .iter()
            .filter(|f| f.domain.enabled)
            .map(|f| f.node)
            .collect();
        let arrived = domain.arrived_at.zip(domain.node.as_deref());
        let leader = match (found, leaders.as_slice(), on.as_slice()) {
            ([one], ..) => format!("Only {} has its mail.", one.node),
            (_, [one], _) => format!("{one} has the newer mail: the other server passes it on."),
            (_, _, [one]) => {
                format!("{one} has the newer mail: the domain is switched off on the other server.")
            }
            _ => "It is not clear which server has the newer mail: look at both.".to_owned(),
        };
        let arrived = arrived.map_or_else(String::new, |(at, node)| {
            format!(" It moved to {node} at {at}; what is elsewhere is from before.")
        });
        format!("{leader}{arrived}{}", restored.concat())
    }

    async fn live(
        &self,
        step: &mut Step,
        domain: &Domain,
        found: &[Found<'a>],
    ) -> Result<(), RecoveryError> {
        let node = domain.node.as_deref().unwrap_or_default();
        let home = found.iter().find(|f| f.node == node);
        let elsewhere: Vec<Found<'a>> = found.iter().filter(|f| f.node != node).copied().collect();
        let server = self.situation.compare(node);
        // The old copy after a move: switched off as it should be, or again as it was before,
        // because its server went back to a moment before the move.
        let closed = domain.refuses && self.situation.platform().is_none();
        let left_over = domain.arrived_at.is_some()
            && home.is_some_and(|home| home.domain.enabled || closed)
            && elsewhere
                .iter()
                .all(|other| !other.domain.enabled || self.open_from_before(domain, other));
        // Its own server does not know that the domain has moved there, or not all of its mail.
        let lost_here = matches!(server, Some(Server::Older(until))
            if domain.arrived_at.is_some_and(|at| at > until));
        let doubtful = if domain.undecided {
            !found.is_empty()
        } else if self.situation.platform().is_some() || domain.move_held {
            !elsewhere.is_empty() && (!left_over || lost_here)
        } else if let Some(Server::Older(_)) = server {
            !elsewhere.is_empty() && (home.is_none() || lost_here)
        } else {
            false
        };
        if doubtful {
            return self.freeze(step, domain, found).await;
        }
        // The platform is sure where it belongs, so this is a copy from before a move.
        for one in elsewhere.iter().filter(|_| left_over) {
            if one.domain.enabled {
                self.switch_off(step, domain.id, one).await?;
                let text = format!(
                    "{} belongs to {node}, and {} has its copy from before the move again. The \
                     copy is switched off, and {} passes its mail on again.",
                    domain.name, one.node, one.node
                );
                let subject = ("domain", domain.id);
                step.changed("old_copy_closed", subject, &domain.name, text)
                    .await?;
            }
        }
        for one in &elsewhere {
            if self.situation.compare(one.node).is_some() && !left_over {
                self.switch_off(step, domain.id, one).await?;
                step.check(format!(
                    "{} belongs to {node}, but {} has a copy of it again. It is switched off. If \
                     nobody needs it, delete it in the administration of that server.",
                    domain.name, one.node
                ));
            }
        }
        match (server, home) {
            (None, _) => Ok(()),
            (Some(server), Some(home)) => self.found(step, domain, home, server).await,
            (Some(Server::Older(_)), None) if domain.status != "deleting" => {
                self.create_again(step, domain, node).await
            }
            (Some(Server::Newer), None) if domain.status == "active" => {
                step.check(format!(
                    "{} is no longer on {node}. Only the platform deletes there, so somebody \
                     deleted it after the platform's last backup. If that is right, delete it once \
                     more.",
                    domain.name
                ));
                let _ = accounts(step, domain, node, Server::Newer, &mut []).await?;
                forwarders(step, domain, node, Some(Server::Newer), &[], None).await
            }
            // Nothing is left to delete there.
            (Some(server), None) if domain.status == "deleting" => {
                sqlx::query!(
                    "UPDATE mail.domains SET next_run_at = now(), leased_until = NULL WHERE id = $1",
                    domain.id
                )
                .execute(step.conn())
                .await?;
                let _ = accounts(step, domain, node, server, &mut []).await?;
                forwarders(step, domain, node, Some(server), &[], None).await
            }
            _ => Ok(()),
        }
    }

    /// On two servers, or on another one than expected. Whatever is suspended is closed
    /// on both; the rest works on as it is.
    async fn freeze(
        &self,
        step: &mut Step,
        domain: &Domain,
        found: &[Found<'a>],
    ) -> Result<(), RecoveryError> {
        sqlx::query!(
            "UPDATE mail.domains
             SET moving_since = CASE WHEN status IN ('active', 'deleting')
                                     THEN coalesce(moving_since, now()) END,
                 -- No worker creates it anew where it is not.
                 next_run_at = CASE WHEN status = 'verified' THEN now() + interval '100 years'
                                    ELSE next_run_at END
             WHERE id = $1",
            domain.id
        )
        .execute(step.conn())
        .await?;
        step.audit("domain_held", ("domain", domain.id), &domain.name)
            .await?;
        step.note(NoteKind::Decide, self.several(domain, found));
        for one in found {
            if domain.suspended {
                self.switch_off(step, domain.id, one).await?;
            }
            let mut accounts = self.accounts(domain.id, one).await?;
            let newer = self.situation.compare(one.node) == Some(Server::Newer);
            let older = self.older(domain, one)?;
            if !newer {
                older.names(step, &mut accounts).await?;
            }
            self.close(step, domain, one, &accounts).await?;
            if newer {
                closed_there(step, domain, one.node, &accounts).await?;
            } else {
                let forwarders = self.servers.forwarders(one);
                older.members(step, &accounts).await?;
                older
                    .lists(step, forwarders, self.servers.lists.get(one.node))
                    .await?;
                older.catch_all(step, &accounts).await?;
            }
        }
        Ok(())
    }

    /// Whatever the server has kept open although the platform wants it closed. Nothing
    /// waits for a worker.
    async fn close(
        &self,
        step: &mut Step,
        domain: &Domain,
        found: &Found<'_>,
        accounts: &[EngineAccount],
    ) -> Result<(), RecoveryError> {
        let wanted = sqlx::query!(
            r#"SELECT m.id, CASE WHEN m.release_requested_at IS NULL THEN m.local_part END AS name,
                   v.access AS "access!", v.state AS "state!",
                   (m.sending_blocked_at IS NOT NULL OR v.customer_sending_blocked_at IS NOT NULL)
                       AS "no_sending!",
                   m.two_step_locked AS "locked!",
                   coalesce(m.two_step AND m.two_step_due_at <= now(), false) AS "set_up_in_time!",
                   CASE WHEN m.kind = 'person'
                        THEN mail.networks_of(m.customer_id, m.networks_exempt)::text[]
                        ELSE '{}' END AS "networks!",
                   m.revoke_requested_at IS NOT NULL AS "revoke!",
                   m.cancel_mail_requested_at IS NOT NULL AS "cancel!",
                   ARRAY(SELECT a.local_part || '@' || d.name FROM mail.addresses a
                         JOIN mail.domains d ON d.id = a.domain_id
                         WHERE a.mailbox_id = m.id AND (a.alias OR a.mirrored)) AS "aliases!"
               FROM mail.mailboxes m JOIN mail.mailbox_details v ON v.id = m.id
               WHERE m.domain_id = $1"#,
            domain.id
        )
        .fetch_all(step.conn())
        .await?;
        let engine = self.all.engine(found.node)?;
        for account in accounts {
            let address = &account.account.address;
            if step.apply && account.copying {
                // Whatever the platform knows of the hand-over. A copy opens it again.
                let closed = engine.close_old_mail(&account.account).await;
                closed.map_err(|error| Run::unreachable(found.node, error))?;
            }
            let mut wanted = wanted.iter();
            let Some(wanted) = wanted.find(|m| stands_for(account, m.id, m.name.as_deref())) else {
                continue;
            };
            if step.apply && wanted.revoke {
                let ended = engine.revoke_app_passwords(&account.account).await;
                ended.map_err(|error| Run::unreachable(found.node, error))?;
            }
            let access = match wanted.access.as_str() {
                "blocked" => AccountAccess::Blocked,
                "refused" => AccountAccess::Refused,
                _ if wanted.no_sending => AccountAccess::NoSending,
                _ => AccountAccess::Full,
            };
            let sends = wanted.no_sending && account.settings.allowed.sending;
            // Its owner has not set up two-step sign-in, or signs in from the office only. An older
            // server does not know, or has lost what the owner had set up in time. One that is
            // locked stays so: only its worker opens it. Whoever has two-step sign-in there never
            // is.
            let locks = (wanted.locked || wanted.set_up_in_time)
                && !account.settings.locked
                && !account.two_step;
            let limits =
                !wanted.networks.is_empty() && !same(&wanted.networks, &account.settings.networks);
            let suspends = closedness(account.settings.access) < closedness(access);
            let closes = sends || locks || limits || suspends;
            if step.apply && closes {
                let mut settings = account.settings.clone();
                if sends || closedness(settings.access) < closedness(access) {
                    settings.access = access;
                }
                settings.locked |= locks;
                if !wanted.networks.is_empty() {
                    settings.networks.clone_from(&wanted.networks);
                }
                let closed = engine.configure_account(&account.account, &settings).await;
                closed.map_err(|error| Run::unreachable(found.node, error))?;
                if account.kind == AccountKind::Shared && closedness(access) > 0 {
                    // Its members sign in as themselves, so only this keeps them out.
                    let left = engine.set_members(&account.account, &[]).await;
                    left.map_err(|error| Run::unreachable(found.node, error))?;
                }
            }
            if step.apply && wanted.cancel {
                // The queue of the server is sent as soon as it reaches the internet.
                let end = address.rsplit_once('@').map_or("", |(_, domain)| domain);
                let others = account.settings.aliases.iter();
                let others = others.map(|name| format!("{name}@{end}"));
                let mut from: Vec<String> = others.chain([address.clone()]).collect();
                from.extend(wanted.aliases.iter().cloned());
                from.extend(account.account.former.iter().cloned());
                let at = (engine, found.node);
                cancel_mail_of(&self.all.db, at, wanted.id, &from)
                    .await
                    .map_err(|error| match error {
                        CancelError::Database(error) => error.into(),
                        CancelError::Mail(error) => Run::unreachable(found.node, error),
                    })?;
            }
            if !closes {
                continue;
            }
            let text = if wanted.state == "deleting" {
                format!(
                    "{address}: closed on {} again, because it is to be deleted.",
                    found.node
                )
            } else if (locks || limits) && !suspends && !sends {
                // What is missing here belongs to a rule of the company, not to a suspension.
                let why = match (locks, limits) {
                    (true, false) => "waits for two-step sign-in, as its company asks, so locked",
                    (false, _) => "limited to the networks of its company",
                    (true, true) => {
                        "waits for two-step sign-in and is limited to the networks of its company, \
                         so locked"
                    }
                };
                format!("{address}: {why} on {} again.", found.node)
            } else if access == AccountAccess::NoSending {
                let mut text = format!(
                    "{address}: stopped from sending again on {}, as on the platform.",
                    found.node
                );
                if self.situation.compare(found.node) == Some(Server::Newer) {
                    text.push_str(
                        " If that was ended after the platform's last backup, set a new password \
                         and end it once more.",
                    );
                }
                text
            } else if self.situation.compare(found.node) == Some(Server::Newer) {
                format!(
                    "{address}: suspended on the platform but open on {}, so closed again. If the \
                     suspension was lifted after the platform's last backup, lift it once more.",
                    found.node
                )
            } else {
                format!("{address}: suspended, so closed on {} again.", found.node)
            };
            step.changed("mailbox_closed", ("mailbox", wanted.id), address, text)
                .await?;
        }
        Ok(())
    }

    async fn found(
        &self,
        step: &mut Step,
        domain: &Domain,
        home: &Found<'a>,
        server: Server,
    ) -> Result<(), RecoveryError> {
        let node = home.node;
        let subject = ("domain", domain.id);
        let enabled = home.domain.enabled;
        if domain.suspended && enabled {
            self.switch_off(step, domain.id, home).await?;
            let text = format!(
                "{}: suspended, so switched off on {node} again.",
                domain.name
            );
            step.changed("domain_closed", subject, &domain.name, text)
                .await?;
        }
        let suspend = !enabled
            && !domain.suspended
            && server == Server::Newer
            && domain.status == "active"
            && domain.engine_enabled == Some(true);
        if suspend {
            let text = format!(
                "{}: switched off on {node}, so it was suspended after the platform's last backup. \
                 It stays suspended until you lift that.",
                domain.name
            );
            step.changed("domain_suspended", subject, &domain.name, text)
                .await?;
        }
        if domain.status == "deleting" {
            let text = format!(
                "{}: to be deleted from {node}, but not before {KEEP_DAYS} days.",
                domain.name
            );
            step.changed("deletion_postponed", subject, &domain.name, text)
                .await?;
        }
        if domain.engine_id.as_ref() != Some(&home.domain.id.0) && domain.status == "active" {
            step.audit("domain_id_taken_over", subject, &domain.name)
                .await?;
        }
        sqlx::query!(
            "UPDATE mail.domains SET engine_id = $2, engine_enabled = $3,
                 sent_elsewhere = NULL, applied_settings = 0,
                 suspension_reason = CASE WHEN $4 THEN 'admin' ELSE suspension_reason END,
                 suspension_rank = CASE WHEN $4 THEN $5 ELSE suspension_rank END,
                 next_run_at = CASE WHEN status = 'deleting'
                     THEN greatest(next_run_at, now() + make_interval(days => $6)) ELSE now() END,
                 leased_until = NULL, failures = 0, last_error = NULL, mailboxes_compared_at = NULL
             WHERE id = $1",
            domain.id,
            home.domain.id.0,
            enabled && !domain.suspended,
            suspend,
            RANK,
            KEEP_DAYS
        )
        .execute(step.conn())
        .await?;
        self.content(step, domain, home, server).await
    }

    async fn content(
        &self,
        step: &mut Step,
        domain: &Domain,
        home: &Found<'a>,
        server: Server,
    ) -> Result<(), RecoveryError> {
        let mut on_server = self.accounts(domain.id, home).await?;
        let replaced = accounts(step, domain, home.node, server, &mut on_server).await?;
        let older = self.older(domain, home)?;
        let is_older = matches!(server, Server::Older(_));
        if is_older {
            older.names(step, &mut on_server).await?;
        }
        self.close(step, domain, home, &on_server).await?;
        if step.apply {
            let engine = self.all.engine(home.node)?;
            let old = on_server
                .iter()
                .filter(|one| one.account.mailbox.is_some_and(|id| replaced.contains(&id)));
            for account in old {
                shut_out(engine, home.node, &account.account).await?;
            }
        }
        if is_older {
            older.members(step, &on_server).await?;
        }
        let on_lists = self.servers.forwarders(home);
        let lists = self.servers.lists.get(home.node);
        forwarders(step, domain, home.node, Some(server), on_lists, lists).await?;
        if is_older {
            older.lists(step, on_lists, lists).await?;
            return older.catch_all(step, &on_server).await;
        }
        groups::take_over_catch_all(step, domain.id, &domain.name, home).await
    }

    /// Every copy that is not the newer one, before anybody can reach it.
    fn older(&self, domain: &Domain, found: &Found<'a>) -> Result<Older<'a>, RecoveryError> {
        Ok(Older {
            engine: self.all.engine(found.node)?,
            found: *found,
            domain: domain.id,
            until: self.situation.until(found.node),
        })
    }

    async fn create_again(
        &self,
        step: &mut Step,
        domain: &Domain,
        node: &str,
    ) -> Result<(), RecoveryError> {
        if domain.status == "active" {
            let came = if domain.arrived_at.is_some() {
                "moved to"
            } else {
                "was created on"
            };
            step.changed(
                "domain_created_again",
                ("domain", domain.id),
                &domain.name,
                format!(
                    "{} {came} {node} after that server's last backup. It is created again, \
                     with new keys for signing: its customer has to change the DKIM records.",
                    domain.name
                ),
            )
            .await?;
        }
        sqlx::query!(
            "UPDATE mail.domains SET status = 'verified', engine_id = NULL, engine_enabled = true,
                 moving_since = NULL, next_run_at = now(), leased_until = NULL, failures = 0,
                 last_error = NULL
             WHERE id = $1",
            domain.id
        )
        .execute(step.conn())
        .await?;
        let server = self
            .situation
            .compare(node)
            .ok_or(RecoveryError::Data("mail server of a domain"))?;
        let _ = accounts(step, domain, node, server, &mut []).await?;
        forwarders(step, domain, node, Some(server), &[], None).await
    }
}

/// A move closes mailboxes as well, so this is for a person.
async fn closed_there(
    step: &mut Step,
    domain: &Domain,
    node: &str,
    on_server: &[EngineAccount],
) -> Result<(), RecoveryError> {
    let closed = on_server.iter().filter(|one| {
        one.owner_ref.is_none() && closedness(one.settings.access) > closedness(AccountAccess::Full)
    });
    let (ids, names) = split(closed);
    let found = sqlx::query_scalar!(
        r#"SELECT v.address AS "address!" FROM mail.mailbox_details v
           JOIN mail.mailboxes m ON m.id = v.id
           WHERE m.domain_id = $1 AND (m.id = ANY($2) OR m.local_part = ANY($3))
             AND v.access IN ('full', 'no_sending') ORDER BY 1"#,
        domain.id,
        &ids,
        &names
    )
    .fetch_all(step.conn())
    .await?;
    if !found.is_empty() {
        step.check(format!(
            "Closed on {node}, because of a move, or because somebody suspended them after the \
             platform's last backup: {}. They open once you say where {} belongs, so suspend \
             before that whoever has to stay closed.",
            found.join(", "),
            domain.name
        ));
    }
    Ok(())
}

async fn mailboxes(step: &mut Step, domain: Uuid) -> Result<Vec<Mailbox>, sqlx::Error> {
    sqlx::query_as!(
        Mailbox,
        r#"SELECT m.id, m.kind = 'shared' AS "shared!", m.local_part, m.display_name, m.quota_bytes AS quota,
               ARRAY(SELECT a.local_part FROM mail.addresses a
                     WHERE a.mailbox_id = m.id AND a.alias ORDER BY 1) AS "aliases!",
               m.engine_id, m.status, m.purge_at, m.created_at, m.missing_since,
               (m.applied_revision IS DISTINCT FROM m.revision OR m.unconfirmed) AS "pending!",
               m.password_hash IS NOT NULL AS "new_password!",
               CASE WHEN m.password_changed_at > m.password_lost_at THEN NULL
                    ELSE m.password_lost_at END AS password_lost_at, m.allow_imap AS imap,
               m.allow_pop3 AS pop3, m.allow_manage_sieve AS manage_sieve, m.allow_dav AS dav,
               m.allow_sending AS sending, m.sending_blocked_at IS NOT NULL AS "sending_blocked!",
               m.release_requested_at IS NOT NULL AS "released!"
           FROM mail.mailboxes m JOIN mail.domains d ON d.id = m.domain_id
           WHERE m.domain_id = $1 AND m.status <> 'deleted' ORDER BY m.id FOR UPDATE OF m"#,
        domain
    )
    .fetch_all(step.conn())
    .await
}

/// Lets the one that went back further follow the other. Closing comes after this. Returns
/// those whose password on the server is one that was replaced.
pub(crate) async fn accounts(
    step: &mut Step,
    domain: &Domain,
    node: &str,
    server: Server,
    on_server: &mut [EngineAccount],
) -> Result<BTreeSet<Uuid>, RecoveryError> {
    let certain = pair(step.conn(), domain.id, on_server).await?;
    if server == Server::Newer {
        take_over_names(step, domain, node, on_server, None).await?;
    }
    let mut replaced = BTreeSet::new();
    let mut left = mailboxes(step, domain.id).await?;
    // What an earlier comparison said does not count for this server.
    sqlx::query!(
        "UPDATE mail.mailboxes SET gone_from_server = false
         WHERE domain_id = $1 AND gone_from_server",
        domain.id
    )
    .execute(step.conn())
    .await?;
    // Those that the platform knows come first: a new mailbox can have the address of one that
    // is gone.
    let mut unknown = Vec::new();
    for account in on_server.iter_mut() {
        let known = account.account.mailbox;
        let known = known.and_then(|id| left.iter().position(|m| m.id == id));
        let Some(known) = known.map(|index| left.swap_remove(index)) else {
            unknown.push(account);
            continue;
        };
        let shared = account.kind == AccountKind::Shared;
        let certain = certain.contains(&account.account.id);
        match (Some(known), server) {
            // The same number: a mailbox that was taken over after an earlier restore, so
            // its row is younger than it is.
            (Some(mailbox), Server::Older(until))
                if !certain
                    && (mailbox.created_at > until || mailbox.shared != shared)
                    && mailbox.engine_id.as_ref() != Some(&account.account.id) =>
            {
                in_the_way(step, &mailbox, node, account).await?;
                // From here on nothing gives it the mark of the mailbox of today.
                account.account.mailbox = None;
            }
            // The old one was destroyed on time, and somebody made a new one.
            (Some(mailbox), Server::Newer)
                if !certain
                    && (mailbox.purge_at.is_some() || mailbox.shared != shared)
                    && mailbox.engine_id.as_ref() != Some(&account.account.id) =>
            {
                forget(step, domain, &mailbox).await?;
                account.account.mailbox = None;
                account.account.mailbox = adopt(step, domain, node, account).await?;
            }
            (Some(mailbox), _) => {
                if matched(step, &mailbox, node, server, account).await? {
                    replaced.insert(mailbox.id);
                }
            }
            (None, _) => {}
        }
    }
    for account in unknown {
        let name = local_part(&account.account.address);
        let place = left
            .iter()
            .position(|m| m.local_part == name && !m.released);
        let Server::Older(_) = server else {
            // The one that the platform knows is gone from the server that knows more, or another
            // mailbox could not have its address.
            if let Some(index) = place {
                forget(step, domain, &left.swap_remove(index)).await?;
            }
            account.account.mailbox = adopt(step, domain, node, account).await?;
            continue;
        };
        account.account.mailbox = revive(step, domain, node, account).await?;
        if let Some(index) = place.filter(|_| account.account.mailbox.is_none()) {
            in_the_way(step, &left.swap_remove(index), node, account).await?;
        }
    }
    if server == Server::Newer {
        groups::take_over_members(step, domain.id, node, on_server).await?;
        keep_blocks_of_sending(step, domain.id, node, on_server).await?;
    }
    for mailbox in left {
        not_there(step, domain, &mailbox, node, server).await?;
    }
    // The worker of the server looks at everything once more.
    sqlx::query!(
        "UPDATE mail.mailboxes SET revision = revision + 1, urgent = true, next_run_at = now(),
             leased_until = NULL, failures = 0, last_error = NULL
         WHERE domain_id = $1 AND status IN ('provisioning', 'active')",
        domain.id
    )
    .execute(step.conn())
    .await?;
    handovers::follow(step, domain.id, &domain.name, server).await?;
    Ok(replaced)
}

/// Mailboxes that are open on the server but closed for sending, which the platform would
/// let send. Mostly they are stolen, so none of them sends again by itself. The server
/// does not say why.
pub(crate) async fn keep_blocks_of_sending(
    step: &mut Step,
    domain: Uuid,
    node: &str,
    on_server: &[EngineAccount],
) -> Result<(), RecoveryError> {
    let closed = on_server.iter().filter(|one| {
        let settings = &one.settings;
        one.owner_ref.is_none()
            && settings.access == AccountAccess::Full
            && !settings.allowed.sending
    });
    let (ids, names) = split(closed);
    let found = sqlx::query!(
        r#"SELECT m.id, m.customer_id, m.local_part || '@' || d.name AS "address!",
               m.kind = 'shared' AS "shared!",
               d.sending_since IS NOT NULL AS "ready!"
           FROM mail.mailboxes m JOIN mail.domains d ON d.id = m.domain_id
           JOIN customer.customers c ON c.id = m.customer_id AND c.sending_blocked_at IS NULL
           WHERE m.domain_id = $1 AND m.status <> 'deleted' AND m.release_requested_at IS NULL
             AND (m.id = ANY($2) OR m.local_part = ANY($3)) AND m.allow_sending AND m.sending_blocked_at IS NULL
           ORDER BY m.id"#,
        domain,
        &ids,
        &names
    )
    .fetch_all(step.conn())
    .await?;
    let some_send = on_server.iter().any(|one| one.settings.allowed.sending);
    let mut in_doubt = Vec::new();
    for mailbox in found {
        let address = mailbox.address;
        if !mailbox.ready && !some_send {
            // As in every new domain.
            in_doubt.push(address);
            continue;
        }
        let (id, customer) = (mailbox.id, mailbox.customer_id);
        resellermail_abuse::block_again(step.conn(), id, customer, &address).await?;
        let text = format!(
            "{address}: cannot send on {node}, so it was stopped from sending after the platform's \
             last backup, or its owner switched that off. It stays stopped, with a case, until \
             {} and you allow it again.",
            if mailbox.shared {
                "its members have new passwords"
            } else {
                "it has a new password"
            }
        );
        step.changed("sending_blocked", ("mailbox", id), &address, text)
            .await?;
    }
    if !in_doubt.is_empty() {
        step.check(format!(
            "Nobody in this domain can send on {node} yet, so the platform cannot tell whether one \
             of these was stopped from sending after its last backup. If you know of one, stop it \
             again before the domain is ready: {}.",
            in_doubt.join(", ")
        ));
    }
    Ok(())
}

/// Both have it. `true`: with a password that was replaced since.
async fn matched(
    step: &mut Step,
    mailbox: &Mailbox,
    node: &str,
    server: Server,
    account: &EngineAccount,
) -> Result<bool, RecoveryError> {
    let address = &account.account.address;
    let subject = ("mailbox", mailbox.id);
    let closed = account.settings.access != AccountAccess::Full;
    // Until its first settings it is closed, whatever was wanted.
    let configured = account.owner_ref.is_none();
    if mailbox.engine_id.as_ref() != Some(&account.account.id) {
        sqlx::query!(
            "UPDATE mail.mailboxes SET engine_id = $2, missing_since = NULL WHERE id = $1",
            mailbox.id,
            account.account.id
        )
        .execute(step.conn())
        .await?;
        step.audit("mailbox_id_taken_over", subject, address)
            .await?;
        if mailbox.engine_id.is_some() {
            step.check(format!(
                "{address} was made again on {node}: it has another number there."
            ));
        }
    }
    if mailbox.purge_at.is_some() {
        let taken_back = server == Server::Newer
            && mailbox.status != "purging"
            && !mailbox.pending
            && account.settings.access != AccountAccess::Refused;
        if taken_back {
            sqlx::query!(
                "UPDATE mail.mailboxes SET purge_at = NULL, destroy_at_once = false WHERE id = $1",
                mailbox.id
            )
            .execute(step.conn())
            .await?;
            let text = format!(
                "{address}: open on {node}, so its deletion was taken back after the platform's \
                 last backup. It stays."
            );
            step.changed("deletion_taken_back", subject, address, text)
                .await?;
        } else {
            postpone(step, mailbox, address).await?;
        }
    }
    match server {
        Server::Newer => {
            if mailbox.new_password {
                sqlx::query!(
                    "UPDATE mail.mailboxes SET password_hash = NULL, remove_two_step = false
                     WHERE id = $1",
                    mailbox.id
                )
                .execute(step.conn())
                .await?;
                let text = format!(
                    "{address}: a new password was waiting for {node}. The server has that one or a \
                     newer one, so it is not sent."
                );
                step.changed("password_not_sent", subject, address, text)
                    .await?;
            }
            if configured {
                take_over(step, mailbox, node, account).await?;
            }
            let wanted = sqlx::query_scalar!(
                r#"SELECT access AS "access!" FROM mail.mailbox_details WHERE id = $1"#,
                mailbox.id
            )
            .fetch_one(step.conn())
            .await?;
            if configured && closed && matches!(wanted.as_str(), "full" | "no_sending") {
                suspend(step, mailbox.id).await?;
                let text = format!(
                    "{address}: closed on {node}, so it or its customer was suspended, or it was to \
                     be deleted, after the platform's last backup. It stays suspended until you \
                     lift that. If it was also stopped from sending, do that again before."
                );
                step.changed("mailbox_suspended", subject, address, text)
                    .await?;
            }
        }
        Server::Older(until) => return older_secrets(step, mailbox, account, until).await,
    }
    Ok(false)
}

async fn suspend(step: &mut Step, mailbox: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE mail.mailboxes SET suspension_reason = 'admin', suspension_rank = $2 WHERE id = $1",
        mailbox,
        RANK
    )
    .execute(step.conn())
    .await?;
    Ok(())
}

/// Nothing is destroyed right after a restore.
async fn postpone(step: &mut Step, mailbox: &Mailbox, address: &str) -> Result<(), RecoveryError> {
    let postponed = sqlx::query!(
        "UPDATE mail.mailboxes SET purge_at = greatest(purge_at, now() + make_interval(days => $2)),
             destroy_at_once = false,
             status = CASE WHEN status = 'purging' THEN 'active' ELSE status END
         WHERE id = $1
           AND (status = 'purging' OR purge_at < now() + make_interval(days => $2))",
        mailbox.id,
        KEEP_DAYS
    )
    .execute(step.conn())
    .await?
    .rows_affected();
    if postponed > 0 {
        let text = format!("{address}: to be destroyed, but not before {KEEP_DAYS} days.");
        step.changed("deletion_postponed", ("mailbox", mailbox.id), address, text)
            .await?;
    }
    Ok(())
}

/// The server is older, so a password or an app password that was replaced would work again.
/// Whoever replaced it perhaps did so because it was stolen. `true`: the password.
async fn older_secrets(
    step: &mut Step,
    mailbox: &Mailbox,
    account: &EngineAccount,
    until: OffsetDateTime,
) -> Result<bool, RecoveryError> {
    let address = &account.account.address;
    // The worker of the server needs a moment for each of them.
    let from = until - time::Duration::minutes(10);
    let changes = sqlx::query!(
        r#"SELECT coalesce(bool_or(action IN ('mailbox.password_reset', 'mailbox.password_chosen',
                                              'mailbox.password_recovered', 'mailbox.invited')),
                        false) AS "password!",
               coalesce(bool_or(action = 'mailbox.sending_blocked'), false) AS "stolen!",
               count(*) > 0 AS "any!"
           FROM audit.audit_logs WHERE resource_id = $1 AND created_at > $2
             AND (action IN ('mailbox.password_reset', 'mailbox.password_chosen',
                             'mailbox.password_recovered', 'mailbox.app_passwords_revoked',
                             'mailbox.sending_blocked')
                  -- Such an invitation ended the password at once.
                  OR action = 'mailbox.invited' AND detail ->> 'lock' = 'true')"#,
        mailbox.id,
        from
    )
    .fetch_one(step.conn())
    .await?;
    let replaced = changes.password || mailbox.password_lost_at.is_some_and(|at| at > from);
    // One that still waits is sent by the worker.
    if replaced && mailbox.new_password {
        step.note(
            NoteKind::Changed,
            format!(
                "{address}: has an older password there. It gets the one that was set last, and \
                 nobody can sign in until then."
            ),
        );
    } else if replaced {
        password_lost(step, mailbox.id).await?;
        let text = format!(
            "{address}: its password was changed after {from}, and the old one may be stolen. \
             Nobody can sign in until it has a new one. Mail still arrives. Its customer gets an \
             email."
        );
        step.changed("password_lost", ("mailbox", mailbox.id), address, text)
            .await?;
    }
    let stolen = changes.stolen || (mailbox.sending_blocked && account.settings.allowed.sending);
    if stolen || changes.any {
        sqlx::query!(
            "UPDATE mail.mailboxes SET revoke_requested_at = now(),
                 cancel_mail_requested_at = CASE WHEN $2 THEN now()
                                                 ELSE cancel_mail_requested_at END
             WHERE id = $1",
            mailbox.id,
            stolen
        )
        .execute(step.conn())
        .await?;
        let mut text = if mailbox.shared {
            format!("{address}: was stopped from sending.")
        } else {
            format!("{address}: its app passwords were revoked, so they are once more.")
        };
        if stolen {
            text.push_str(" Its mail that waited to be sent is cancelled, because it was stolen.");
        }
        step.changed(
            "app_passwords_revoked",
            ("mailbox", mailbox.id),
            address,
            text,
        )
        .await?;
    }
    Ok(replaced)
}

/// Nobody can sign in until somebody sets a new one. The portal and an email say so.
pub(crate) async fn password_lost(step: &mut Step, mailbox: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE mail.mailboxes SET password_lost_at = clock_timestamp(),
             password_lost_told_at = NULL
         WHERE id = $1",
        mailbox
    )
    .execute(step.conn())
    .await?;
    Ok(())
}

/// Only the platform changes these, so what the server has is what it wanted last.
async fn take_over(
    step: &mut Step,
    mailbox: &Mailbox,
    node: &str,
    account: &EngineAccount,
) -> Result<(), RecoveryError> {
    let settings = &account.settings;
    let address = &account.account.address;
    let mut changes = Vec::new();
    let before: BTreeSet<&String> = mailbox.aliases.iter().collect();
    let now: BTreeSet<&String> = settings.aliases.iter().collect();
    for gone in before.difference(&now) {
        sqlx::query!(
            "DELETE FROM mail.addresses WHERE mailbox_id = $1 AND alias AND local_part = $2",
            mailbox.id,
            gone.as_str()
        )
        .execute(step.conn())
        .await?;
        changes.push(format!("without the further name {gone}"));
    }
    for new in now.difference(&before) {
        if add_alias(step, mailbox.id, new).await? {
            changes.push(format!("further name {new}"));
        } else {
            step.check(format!(
                "{address}: has the further name {new} on {node}, but something else has it on the \
                 platform."
            ));
        }
    }
    let quota = i64::try_from(settings.quota_bytes).unwrap_or(i64::MAX);
    if quota > 0 && quota != mailbox.quota {
        changes.push(format!("{quota} bytes"));
    }
    if settings.display_name != mailbox.display_name {
        changes.push("name".into());
    }
    let allowed = settings.allowed;
    // Off for many reasons, but on for one only.
    let sending = mailbox.sending || allowed.sending;
    let uses = (
        allowed.imap,
        allowed.pop3,
        allowed.manage_sieve,
        allowed.dav,
        sending,
    );
    if uses
        != (
            mailbox.imap,
            mailbox.pop3,
            mailbox.manage_sieve,
            mailbox.dav,
            mailbox.sending,
        )
    {
        changes.push("what it may be used for".into());
    }
    // The platform may not even know the rule any more. It stays locked until its owner sets up
    // two-step sign-in, or an administrator exempts it.
    let locked = settings.locked
        && sqlx::query!(
            "UPDATE mail.mailboxes SET two_step_locked = true,
                 two_step_due_at = least(two_step_due_at, now())
             WHERE id = $1 AND NOT two_step_locked AND NOT two_step_exempt",
            mailbox.id
        )
        .execute(step.conn())
        .await?
        .rows_affected()
            > 0;
    if locked {
        changes.push("it waits for two-step sign-in".into());
    }
    if changes.is_empty() {
        return Ok(());
    }
    sqlx::query!(
        "UPDATE mail.mailboxes SET display_name = $2,
             quota_bytes = CASE WHEN $3::bigint > 0 THEN $3 ELSE quota_bytes END,
             allow_imap = $4, allow_pop3 = $5, allow_manage_sieve = $6, allow_sending = $7,
             allow_dav = $8
         WHERE id = $1",
        mailbox.id,
        settings.display_name,
        quota,
        allowed.imap,
        allowed.pop3,
        allowed.manage_sieve,
        sending,
        allowed.dav
    )
    .execute(step.conn())
    .await?;
    let text = format!(
        "{address}: changed after the platform's last backup. Taken over from {node}: {}.",
        changes.join(", ")
    );
    step.changed(
        "settings_taken_over",
        ("mailbox", mailbox.id),
        address,
        text,
    )
    .await?;
    Ok(())
}

/// A name that a second domain has only from its main one gives way to one of its own.
pub(crate) async fn make_room(
    step: &mut Step,
    domain: Uuid,
    name: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "DELETE FROM mail.addresses WHERE domain_id = $1 AND local_part = $2 AND mirrored",
        domain,
        name
    )
    .execute(step.conn())
    .await?;
    // Nor does an old address rest that the mail server gives to somebody already.
    sqlx::query!(
        "DELETE FROM mail.resting_names WHERE domain_id = $1 AND local_part = $2",
        domain,
        name
    )
    .execute(step.conn())
    .await?;
    Ok(())
}

/// `false`: something else has this address.
pub(crate) async fn add_alias(
    step: &mut Step,
    mailbox: Uuid,
    name: &str,
) -> Result<bool, sqlx::Error> {
    let domain = sqlx::query_scalar!(
        "SELECT domain_id FROM mail.mailboxes WHERE id = $1",
        mailbox
    )
    .fetch_one(step.conn())
    .await?;
    make_room(step, domain, name).await?;
    let added = sqlx::query!(
        "INSERT INTO mail.addresses (domain_id, local_part, customer_id, mailbox_id, alias)
         SELECT domain_id, $2, customer_id, id, true FROM mail.mailboxes WHERE id = $1
         ON CONFLICT DO NOTHING",
        mailbox,
        name
    )
    .execute(step.conn())
    .await?;
    Ok(added.rows_affected() > 0)
}

/// The server has the account of somebody who had this address before.
async fn in_the_way(
    step: &mut Step,
    mailbox: &Mailbox,
    node: &str,
    account: &EngineAccount,
) -> Result<(), RecoveryError> {
    let address = &account.account.address;
    let password = nobodys_password();
    sqlx::query!(
        "UPDATE mail.mailboxes SET engine_id = NULL, status = 'provisioning',
             password_hash = CASE WHEN kind = 'person' THEN coalesce(password_hash, $2) END,
             missing_since = NULL,
             suspension_reason = coalesce(suspension_reason, 'admin'),
             suspension_rank = coalesce(suspension_rank, $3)
         WHERE id = $1",
        mailbox.id,
        password,
        RANK
    )
    .execute(step.conn())
    .await?;
    let lost = !mailbox.shared && !mailbox.new_password;
    if lost {
        password_lost(step, mailbox.id).await?;
    }
    let after = if lost { " and set a new password" } else { "" };
    step.note(
        NoteKind::Decide,
        format!(
            "{address}: {node} has an older mailbox of this name again, with the mail of whoever \
             had it before {}. It is closed. The mailbox of today and its mail are lost. Rename or \
             delete the old one in the administration of the server; then the new one is created. \
             After that lift its suspension{after}.",
            mailbox.created_at
        ),
    );
    step.audit("mailbox_in_the_way", ("mailbox", mailbox.id), address)
        .await?;
    Ok(())
}

/// The platform has it, the server has not.
async fn not_there(
    step: &mut Step,
    domain: &Domain,
    mailbox: &Mailbox,
    node: &str,
    server: Server,
) -> Result<(), RecoveryError> {
    let address = format!("{}@{}", mailbox.local_part, domain.name);
    let subject = ("mailbox", mailbox.id);
    if mailbox.purge_at.is_some() {
        // Nobody knows since when, so its worker lets the address rest before it is free.
        sqlx::query!(
            "UPDATE mail.mailboxes SET status = 'purging', gone_from_server = true, urgent = true,
                 next_run_at = now(), leased_until = NULL, failures = 0, last_error = NULL
             WHERE id = $1",
            mailbox.id
        )
        .execute(step.conn())
        .await?;
        step.audit("mailbox_gone", subject, &address).await?;
        let text = format!(
            "{address}: was to be destroyed and is gone from {node}. Its address is free in about \
             15 minutes."
        );
        step.note(NoteKind::Changed, text);
        return Ok(());
    }
    if mailbox.engine_id.is_none() {
        // Its worker creates it, with the password that waits here.
        return Ok(());
    }
    match server {
        Server::Older(until) if mailbox.missing_since.is_none_or(|since| since > until) => {
            sqlx::query!(
                "UPDATE mail.mailboxes SET engine_id = NULL, status = 'provisioning',
                     password_hash = CASE WHEN kind = 'person'
                         THEN coalesce(password_hash, $2) END, missing_since = NULL,
                     credentials = '[]', two_step = NULL, used_bytes = NULL
                 WHERE id = $1",
                mailbox.id,
                nobodys_password()
            )
            .execute(step.conn())
            .await?;
            if !mailbox.shared && !mailbox.new_password {
                password_lost(step, mailbox.id).await?;
            }
            step.changed(
                "mailbox_created_again",
                subject,
                &address,
                format!(
                    "{address}: {} {}",
                    lost_with(domain, mailbox, node, until),
                    if mailbox.shared {
                        "Its members can open it again."
                    } else if mailbox.new_password {
                        "It gets the password that was set last."
                    } else {
                        "Nobody can sign in until you set a new password."
                    }
                ),
            )
            .await?;
        }
        _ => {
            sqlx::query!(
                "UPDATE mail.mailboxes SET missing_since = coalesce(missing_since, now())
                 WHERE id = $1",
                mailbox.id
            )
            .execute(step.conn())
            .await?;
            step.check(format!(
                "{address}: is not on {node}, although it should be. If it was not deleted after \
                 the last backup, its mail is lost. It is not created again."
            ));
        }
    }
    Ok(())
}

/// What is gone with a mailbox that its server does not have.
fn lost_with(domain: &Domain, mailbox: &Mailbox, node: &str, until: OffsetDateTime) -> String {
    match domain.arrived_at {
        Some(at) if at > until && mailbox.created_at < at => {
            let to = format!(
                "{} {:02}:{:02}:{:02}",
                at.date(),
                at.hour(),
                at.minute(),
                at.second()
            );
            format!(
                "came to {node} after its last backup. It is created again, empty. ITS MAIL SINCE \
                 {to} IS LOST. What it had until then is in the backup of the server from which it \
                 came, for a few days only. When the mailbox works again: \
                 scripts/restore-mailbox.sh {}@{} --to \"{to}\"",
                mailbox.local_part, domain.name
            )
        }
        _ => format!(
            "created after the last backup of {node}. It is created again, empty: ITS MAIL IS LOST."
        ),
    }
}

/// The mailbox is destroyed already; only the platform did not know.
async fn forget(step: &mut Step, domain: &Domain, mailbox: &Mailbox) -> Result<(), RecoveryError> {
    sqlx::query!(
        "UPDATE mail.mailboxes SET status = 'deleted', deleted_at = now(), password_hash = NULL,
             remove_two_step = false, credentials = '[]', urgent = false
         WHERE id = $1",
        mailbox.id
    )
    .execute(step.conn())
    .await?;
    sqlx::query!(
        "DELETE FROM mail.addresses WHERE mailbox_id = $1",
        mailbox.id
    )
    .execute(step.conn())
    .await?;
    sqlx::query!(
        "DELETE FROM mail.mailbox_usage_snapshots WHERE mailbox_id = $1",
        mailbox.id
    )
    .execute(step.conn())
    .await?;
    let address = format!("{}@{}", mailbox.local_part, domain.name);
    step.audit("mailbox_gone", ("mailbox", mailbox.id), &address)
        .await?;
    Ok(())
}

/// Created after the platform's last backup.
pub(crate) async fn adopt(
    step: &mut Step,
    domain: &Domain,
    node: &str,
    account: &EngineAccount,
) -> Result<Option<Uuid>, RecoveryError> {
    let settings = &account.settings;
    let address = &account.account.address;
    let name = local_part(address);
    // The mark has the ID of the mailbox, and later nobody else gets the account with it.
    let mark = account.account.mailbox;
    let given_away = mark.is_some_and(|id| closed_name(id) == name);
    make_room(step, domain.id, name).await?;
    let taken = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM mail.addresses
               WHERE domain_id = $1 AND local_part = $2) AS "taken!""#,
        domain.id,
        name
    )
    .fetch_one(step.conn())
    .await?;
    let quota = i64::try_from(settings.quota_bytes).unwrap_or(i64::MAX);
    if taken || quota == 0 {
        step.note(
            NoteKind::Decide,
            format!(
                "{address}: is on {node}, but the platform {}. It is left as it is.",
                if taken {
                    "has given its address to something else"
                } else {
                    "cannot take over a mailbox without a limit"
                }
            ),
        );
        return Ok(None);
    }
    let id = match mark.or(account.owner_ref) {
        Some(id) => {
            let used = sqlx::query_scalar!(
                r#"SELECT EXISTS (SELECT 1 FROM mail.mailboxes WHERE id = $1) AS "used!""#,
                id
            )
            .fetch_one(step.conn())
            .await?;
            if used && mark.is_some() {
                step.note(
                    NoteKind::Decide,
                    format!(
                        "{address}: is on {node} and belongs to a mailbox that the platform has \
                         deleted or has in another domain. It is left as it is."
                    ),
                );
                return Ok(None);
            }
            if used { Uuid::now_v7() } else { id }
        }
        None => Uuid::now_v7(),
    };
    let suspend =
        account.owner_ref.is_none() && settings.access != AccountAccess::Full && !given_away;
    // Nobody knows whether its owner might use ActiveSync: only the gateway decides that, and it asks
    // this database.
    sqlx::query!(
        "INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, display_name,
             quota_bytes, status, engine_id, suspension_reason, suspension_rank,
             allow_imap, allow_pop3, allow_manage_sieve, kind, release_requested_at,
             address_free_at, purge_at, allow_dav, two_step_locked, two_step_due_at,
             allow_active_sync)
         VALUES ($1, $2, $3, $4, $5, $6, 'active', $7, CASE WHEN $8 THEN 'admin' END,
             CASE WHEN $8 THEN $9::smallint END, $10, $11, $12, $13, CASE WHEN $14 THEN now() END,
             CASE WHEN $14 THEN now() END, CASE WHEN $14 THEN now() + interval '30 days' END, $15,
             $16, CASE WHEN $16 THEN now() END, false)",
        id,
        domain.customer,
        domain.id,
        name,
        settings.display_name,
        quota,
        account.account.id,
        suspend,
        RANK,
        settings.allowed.imap,
        settings.allowed.pop3,
        settings.allowed.manage_sieve,
        if account.kind == AccountKind::Shared {
            "shared"
        } else {
            "person"
        },
        given_away,
        settings.allowed.dav,
        settings.locked
    )
    .execute(step.conn())
    .await?;
    if given_away {
        let text = format!(
            "{address}: a mailbox on {node} that was created and closed after the platform's last \
             backup, and whose address was given away. Which one that was is not known any more. \
             It is destroyed in 30 days, unless somebody restores it with a new address."
        );
        step.changed("mailbox_taken_over", ("mailbox", id), address, text)
            .await?;
        return Ok(Some(id));
    }
    sqlx::query!(
        "INSERT INTO mail.addresses (domain_id, local_part, customer_id, mailbox_id)
         VALUES ($1, $2, $3, $4)",
        domain.id,
        name,
        domain.customer,
        id
    )
    .execute(step.conn())
    .await?;
    for alias in &settings.aliases {
        if !add_alias(step, id, alias).await? {
            step.check(format!(
                "{address}: has the further name {alias} on {node}, but something else has it on \
                 the platform."
            ));
        }
    }
    let text = format!(
        "{address}: created on {node} after the platform's last backup. Taken over{}. Look whether \
         its customer has paid for it.",
        if suspend {
            ", closed as it was there. If it was also stopped from sending, do that again before \
             you open it"
        } else {
            ""
        }
    );
    step.changed("mailbox_taken_over", ("mailbox", id), address, text)
        .await?;
    Ok(Some(id))
}

/// Destroyed after the last backup of the server, and back with the restore. It has to go
/// again, but a person gets the time to look.
async fn revive(
    step: &mut Step,
    domain: &Domain,
    node: &str,
    account: &EngineAccount,
) -> Result<Option<Uuid>, RecoveryError> {
    let address = &account.account.address;
    let name = local_part(address);
    // By its mark, whatever it is called. One from before there were marks by its name; an
    // erased one has its ID as its name.
    let row = sqlx::query!(
        r#"SELECT m.id, EXISTS (SELECT 1 FROM mail.addresses a
                   WHERE a.domain_id = $1 AND a.local_part = $2 AND NOT a.mirrored) AS "taken!"
           FROM mail.mailboxes m
           WHERE m.domain_id = $1 AND m.status = 'deleted' AND (m.kind = 'shared') = $4
             AND CASE WHEN $5::uuid IS NOT NULL THEN m.id = $5 ELSE
                 (m.local_part = $2 OR m.local_part = m.id::text AND m.engine_id = $3)
                 AND NOT EXISTS (SELECT 1 FROM mail.addresses a
                                 WHERE a.domain_id = $1 AND a.local_part = $2 AND NOT a.mirrored)
                 END
           ORDER BY m.local_part = $2 DESC, m.deleted_at DESC LIMIT 1 FOR UPDATE"#,
        domain.id,
        name,
        account.account.id,
        account.kind == AccountKind::Shared,
        account.account.mailbox
    )
    .fetch_optional(step.conn())
    .await?;
    let Some(row) = row else {
        step.note(
            NoteKind::Decide,
            format!("{address}: is on {node}, but not on the platform. It is left as it is."),
        );
        return Ok(None);
    };
    let id = row.id;
    // Then it gets no address back: the worker gives it its closed name, before the new holder
    // of the address gets his mailbox.
    let without = row.taken || closed_name(id) == name;
    sqlx::query!(
        "UPDATE mail.mailboxes SET status = 'active', deleted_at = NULL, engine_id = $2,
             local_part = $4, purge_at = now() + make_interval(days => $3), destroy_at_once = false,
             missing_since = NULL,
             revoke_requested_at = CASE WHEN sending_blocked_at IS NOT NULL THEN now() END,
             cancel_mail_requested_at = CASE WHEN sending_blocked_at IS NOT NULL THEN now() END,
             revision = revision + 1, urgent = true, next_run_at = now(), leased_until = NULL,
             failures = 0, last_error = NULL,
             release_requested_at = CASE WHEN $5 THEN now() END,
             address_free_at = CASE WHEN $5 THEN now() END, release_waits_for_mail = false
         WHERE id = $1",
        id,
        account.account.id,
        KEEP_DAYS,
        name,
        without
    )
    .execute(step.conn())
    .await?;
    if !without {
        make_room(step, domain.id, name).await?;
        sqlx::query!(
            "INSERT INTO mail.addresses (domain_id, local_part, customer_id, mailbox_id)
             SELECT domain_id, local_part, customer_id, id FROM mail.mailboxes WHERE id = $1",
            id
        )
        .execute(step.conn())
        .await?;
    }
    let text = format!(
        "{address}: this destroyed mailbox came back with the restore of {node}. It is closed and \
         destroyed again in {KEEP_DAYS} days."
    );
    step.changed("mailbox_deleted_again", ("mailbox", id), address, text)
        .await?;
    Ok(Some(id))
}

/// Addresses that pass mail on. They hold no mail. `None`: their domain is deleted.
pub(crate) async fn forwarders(
    step: &mut Step,
    domain: &Domain,
    node: &str,
    server: Option<Server>,
    on_server: &[EngineForwarder],
    lists: Option<&Lookups>,
) -> Result<(), RecoveryError> {
    let marks: Vec<Uuid> = on_server.iter().filter_map(|f| f.owner_ref).collect();
    let mut left = sqlx::query_as!(
        Forwarder,
        r#"SELECT id, kind = 'list' AS "is_list!", local_part, destinations, status, on_server
         FROM mail.mail_forwarders
         WHERE domain_id = $1 AND (status <> 'deleted' OR id = ANY($2)) ORDER BY id FOR UPDATE"#,
        domain.id,
        &marks
    )
    .fetch_all(step.conn())
    .await?;
    for found in on_server {
        let address = &found.address;
        let known = left.iter().position(|f| found.owner_ref == Some(f.id));
        let Some(known) = known.map(|index| left.swap_remove(index)) else {
            if server != Some(Server::Newer)
                || !adopt_forwarder(step, domain, node, found, lists).await?
            {
                step.note(
                    NoteKind::Decide,
                    format!(
                        "{address}: {node} passes its mail on, but the platform does not know it. \
                         It is left as it is."
                    ),
                );
            }
            continue;
        };
        let subject = ("forwarder", known.id);
        if known.status == "deleted" {
            // Mail must not go on to somebody who was taken away.
            sqlx::query!(
                "UPDATE mail.mail_forwarders SET status = 'deleting', deleted_at = NULL
                 WHERE id = $1",
                known.id
            )
            .execute(step.conn())
            .await?;
            let text =
                format!("{address}: this deleted address passes mail on again. Deleted again.");
            step.changed("forwarder_deleted_again", subject, address, text)
                .await?;
        }
        if known.is_list && server == Some(Server::Newer) {
            let now = groups::recipients(step, domain.id, &domain.name, found).await?;
            let settings = ListSettings::of(address, lists);
            if groups::take_over_recipients(step, known.id, &now, settings).await? {
                let text = format!(
                    "{address}: this list was changed after the platform's last backup: who gets \
                     its mail or who may write to it. Taken over from {node}."
                );
                step.changed("list_taken_over", ("forwarder", known.id), address, text)
                    .await?;
            }
        }
        let differs = !known.is_list && {
            let wanted: BTreeSet<&String> = known.destinations.iter().collect();
            wanted != found.destinations.iter().collect()
        };
        let take_over =
            differs && server == Some(Server::Newer) && (1..=5).contains(&found.destinations.len());
        if take_over {
            let text = format!(
                "{address}: its destinations were changed after the platform's last backup. Taken \
                 over: {}.",
                found.destinations.join(", ")
            );
            step.changed("forwarder_taken_over", subject, address, text)
                .await?;
        }
        sqlx::query!(
            "UPDATE mail.mail_forwarders SET engine_id = $2, on_server = NULL,
                 destinations = CASE WHEN $3 THEN $4 ELSE destinations END,
                 automatic = automatic AND NOT $3
             WHERE id = $1",
            known.id,
            found.id.0,
            take_over,
            &found.destinations
        )
        .execute(step.conn())
        .await?;
    }
    for gone in left {
        let address = format!("{}@{}", gone.local_part, domain.name);
        // Deleted at once when somebody asks for it, so it was asked for.
        let gone_there = gone.on_server == Some(true) && server == Some(Server::Newer);
        if gone.status == "active" && gone_there {
            sqlx::query!(
                "UPDATE mail.mail_forwarders SET status = 'deleted', deleted_at = now(),
                     engine_id = NULL, on_server = false WHERE id = $1",
                gone.id
            )
            .execute(step.conn())
            .await?;
            sqlx::query!(
                "DELETE FROM mail.addresses WHERE forwarder_id = $1",
                gone.id
            )
            .execute(step.conn())
            .await?;
            let text = format!(
                "{address}: no longer on {node}, so it was deleted after the platform's last \
                 backup.{}",
                if gone.is_list {
                    " It was a list.".to_owned()
                } else {
                    format!(" It passed mail on to {}.", gone.destinations.join(", "))
                }
            );
            step.changed("forwarder_gone", ("forwarder", gone.id), &address, text)
                .await?;
            continue;
        }
        sqlx::query!(
            "UPDATE mail.mail_forwarders SET engine_id = NULL, on_server = false WHERE id = $1",
            gone.id
        )
        .execute(step.conn())
        .await?;
    }
    sqlx::query!(
        "UPDATE mail.mail_forwarders SET revision = revision + 1, next_run_at = now(),
             leased_until = NULL, failures = 0, last_error = NULL
         WHERE domain_id = $1 AND status <> 'deleted'",
        domain.id
    )
    .execute(step.conn())
    .await?;
    Ok(())
}

async fn adopt_forwarder(
    step: &mut Step,
    domain: &Domain,
    node: &str,
    found: &EngineForwarder,
    lists: Option<&Lookups>,
) -> Result<bool, RecoveryError> {
    let Some(id) = found.owner_ref else {
        return Ok(false);
    };
    // Only lists have such an entry.
    if let Some(settings) = ListSettings::of(&found.address, lists) {
        return adopt_list(step, domain, node, found, id, settings).await;
    }
    if !(1..=5).contains(&found.destinations.len()) {
        return Ok(false);
    }
    let name = local_part(&found.address);
    make_room(step, domain.id, name).await?;
    let added = sqlx::query!(
        "INSERT INTO mail.mail_forwarders (id, customer_id, domain_id, local_part, destinations,
             engine_id, on_server)
         SELECT $1, $2, $3, $4, $5, $6, true
         WHERE NOT EXISTS (SELECT 1 FROM mail.addresses WHERE domain_id = $3 AND local_part = $4)
         ON CONFLICT DO NOTHING",
        id,
        domain.customer,
        domain.id,
        name,
        &found.destinations,
        found.id.0
    )
    .execute(step.conn())
    .await?
    .rows_affected();
    if added == 0 {
        return Ok(false);
    }
    sqlx::query!(
        "INSERT INTO mail.addresses (domain_id, local_part, customer_id, forwarder_id)
         VALUES ($1, $2, $3, $4)",
        domain.id,
        name,
        domain.customer,
        id
    )
    .execute(step.conn())
    .await?;
    let text = format!(
        "{}: created on {node} after the platform's last backup. Taken over. It passes mail on to {}.",
        found.address,
        found.destinations.join(", ")
    );
    step.changed(
        "forwarder_taken_over",
        ("forwarder", id),
        &found.address,
        text,
    )
    .await?;
    Ok(true)
}

async fn adopt_list(
    step: &mut Step,
    domain: &Domain,
    node: &str,
    found: &EngineForwarder,
    id: Uuid,
    settings: ListSettings,
) -> Result<bool, RecoveryError> {
    let now = groups::recipients(step, domain.id, &domain.name, found).await?;
    if now.outside.len() > 5 {
        return Ok(false);
    }
    let name = local_part(&found.address);
    make_room(step, domain.id, name).await?;
    let added = sqlx::query!(
        "WITH list AS (
             INSERT INTO mail.mail_forwarders (id, customer_id, domain_id, local_part,
                 destinations, engine_id, on_server, kind, internal_only)
             SELECT $1, $2, $3, $4, $5, $6, true, 'list', $7
             WHERE NOT EXISTS (SELECT 1 FROM mail.addresses WHERE domain_id = $3 AND local_part = $4)
             ON CONFLICT DO NOTHING RETURNING id)
         INSERT INTO mail.addresses (domain_id, local_part, customer_id, forwarder_id)
         SELECT $3, $4, $2, id FROM list",
        id,
        domain.customer,
        domain.id,
        name,
        &now.outside,
        found.id.0,
        settings.internal_only
    )
    .execute(step.conn())
    .await?
    .rows_affected();
    if added == 0 {
        return Ok(false);
    }
    groups::take_over_recipients(step, id, &now, Some(settings)).await?;
    let address = &found.address;
    let who = if settings.everyone {
        "Every mailbox is a member".to_owned()
    } else {
        format!(
            "{} addresses get its mail",
            now.members.len() + now.outside.len()
        )
    };
    let text = format!(
        "{address}: this list was created on {node} after the platform's last backup. Taken over. \
         {who}."
    );
    step.changed("list_taken_over", ("forwarder", id), address, text)
        .await?;
    Ok(true)
}

/// For whoever decides later about one domain.
pub(crate) async fn one_domain(
    conn: &mut sqlx::PgConnection,
    id: Uuid,
) -> Result<Option<Domain>, sqlx::Error> {
    let all = domains(conn, &[id]).await?;
    Ok(all.into_iter().find(|domain| domain.id == id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_knows_the_password() {
        let one = nobodys_password();
        assert!(one.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
        assert_ne!(one, nobodys_password());
        assert_eq!(one.split('$').count(), 6);
    }
}
