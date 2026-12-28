//! Shared mailboxes, lists and catch-all after a restore: who can open them, who gets the mail
//! and who may write.

use std::collections::BTreeSet;

use resellermail_mail_engine::{
    AccountAccess, AccountKind, AccountRef, DomainRef, EngineAccount, EngineForwarder,
    ForwarderRequest, HiddenName, ListWriters, Lookups, MailEngine, MailError, closed_name,
};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    RecoveryError,
    after::{Run, Step},
    mail::{Found, local_part},
    pairing::stands_for,
};

/// What a server knows of its lists. A server whose key is from before there were lists does
/// not say (`None`).
pub(crate) async fn lists_of(engine: &dyn MailEngine) -> Result<Option<Lookups>, MailError> {
    match engine.lookups().await {
        Ok(lookups) => Ok(Some(lookups)),
        Err(MailError::Forbidden(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The platform went back further, so the members on the server are those of the last change.
/// Whoever is closed there is in none of them, so for these a person has to look. Comes
/// after the mailboxes themselves were taken over.
pub(crate) async fn take_over_members(
    step: &mut Step,
    domain: Uuid,
    node: &str,
    on_server: &[EngineAccount],
) -> Result<(), RecoveryError> {
    let shared = on_server
        .iter()
        .filter(|one| one.kind == AccountKind::Shared && one.owner_ref.is_none());
    // Of these the server says in which they are.
    let open: Vec<String> = on_server
        .iter()
        .filter(|one| one.owner_ref.is_none() && one.settings.access == AccountAccess::Full)
        .map(|one| one.account.id.clone())
        .collect();
    for group in shared {
        // A closed one has no members on the server, whoever they are.
        let closed = group.settings.access != AccountAccess::Full;
        let there: Vec<String> = on_server
            .iter()
            // Somebody who has left, and whose old mail was copied to here, is no member.
            .filter(|one| one.member_of.contains(&group.account.id) && !one.copying)
            .map(|one| one.account.id.clone())
            .collect();
        let Some(id) = sqlx::query_scalar!(
            "SELECT id FROM mail.mailboxes WHERE domain_id = $1 AND engine_id = $2
                 AND kind = 'shared' AND status IN ('provisioning', 'active')",
            domain,
            group.account.id
        )
        .fetch_optional(step.conn())
        .await?
        else {
            continue;
        };
        let address = &group.account.address;
        let unsure = sqlx::query_scalar!(
            "SELECT m.local_part FROM mail.mailbox_members s
             JOIN mail.mailboxes m ON m.id = s.member_id
             WHERE s.mailbox_id = $1 AND ($3 OR NOT coalesce(m.engine_id = ANY($2), false))
             ORDER BY 1",
            id,
            &open,
            closed
        )
        .fetch_all(step.conn())
        .await?;
        if !unsure.is_empty() {
            step.check(format!(
                "{address}: whether these were still its members after the platform's last backup \
                 is not known, because the shared mailbox or they are closed on {node}: {}. Look at \
                 its members before you open them.",
                unsure.join(", ")
            ));
        }
        if closed {
            continue;
        }
        let gone = sqlx::query_scalar!(
            r#"DELETE FROM mail.mailbox_members s USING mail.mailboxes m
               WHERE s.mailbox_id = $1 AND m.id = s.member_id AND m.engine_id = ANY($3)
                 AND NOT m.engine_id = ANY($2)
               RETURNING m.local_part"#,
            id,
            &there,
            &open
        )
        .fetch_all(step.conn())
        .await?;
        let new = sqlx::query_scalar!(
            r#"WITH new AS (
                   INSERT INTO mail.mailbox_members (mailbox_id, member_id, domain_id,
                       customer_id)
                   SELECT $1, m.id, m.domain_id, m.customer_id FROM mail.mailboxes m
                   WHERE m.domain_id = $2 AND m.kind = 'person'
                     AND m.status IN ('provisioning', 'active')
                     AND m.engine_id = ANY($3)
                   ON CONFLICT DO NOTHING RETURNING member_id)
               SELECT m.local_part FROM new JOIN mail.mailboxes m ON m.id = new.member_id"#,
            id,
            domain,
            &there
        )
        .fetch_all(step.conn())
        .await?;
        if gone.is_empty() && new.is_empty() {
            continue;
        }
        let mut changes = Vec::new();
        for (what, mut names) in [("can open it now", new), ("no longer can", gone)] {
            names.sort();
            if !names.is_empty() {
                changes.push(format!("{} {what}", names.join(", ")));
            }
        }
        let text = format!(
            "{address}: who can open this shared mailbox was changed after the platform's last \
             backup. Taken over from {node}: {}.",
            changes.join("; ")
        );
        step.changed("members_taken_over", ("mailbox", id), address, text)
            .await?;
    }
    Ok(())
}

/// The server went back further, or has an old copy. Whoever was taken away since could open
/// a shared mailbox again, get mail or write to a list for own people, and a name could reach
/// somebody else. That does not wait for the workers; what was added since does.
pub(crate) struct Older<'a> {
    pub engine: &'a dyn MailEngine,
    pub found: Found<'a>,
    /// Of the platform.
    pub domain: Uuid,
    /// To which moment it went back, if it did.
    pub until: Option<OffsetDateTime>,
}

impl Older<'_> {
    fn failed(&self, error: MailError) -> RecoveryError {
        Run::unreachable(self.found.node, error)
    }

    /// Whether the account of that name on the server is the mailbox of today.
    fn same(&self, engine_id: Option<&String>, id: &str, created_at: OffsetDateTime) -> bool {
        engine_id.is_some_and(|own| own == id) || self.until.is_none_or(|until| created_at <= until)
    }

    /// Further names, also those in second domains. Comes first, because the other changes
    /// repeat the settings.
    pub async fn names(
        &self,
        step: &mut Step,
        on_server: &mut [EngineAccount],
    ) -> Result<(), RecoveryError> {
        let wanted = sqlx::query!(
            r#"SELECT m.id, CASE WHEN m.release_requested_at IS NULL THEN m.local_part END AS owner,
                      a.local_part AS "name?", a.domain_id AS "domain?"
               FROM mail.mailboxes m
               LEFT JOIN mail.addresses a ON a.mailbox_id = m.id
               WHERE m.domain_id = $1 AND m.status <> 'deleted'"#,
            self.domain
        )
        .fetch_all(step.conn())
        .await?;
        for account in on_server.iter_mut().filter(|a| a.owner_ref.is_none()) {
            let own = wanted.iter();
            let own: Vec<_> = own
                .filter(|row| stands_for(account, row.id, row.owner.as_deref()))
                .collect();
            if own.is_empty() {
                // For a person: the platform does not know it.
                continue;
            }
            let has = |name: &str, domain: Uuid| {
                own.iter()
                    .any(|row| row.name.as_deref() == Some(name) && row.domain == Some(domain))
            };
            // Its address belongs to somebody else by now, or to nobody. Until the worker gives it
            // the one of today it has none, so that it is in nobody's way.
            let given_away = account
                .account
                .mailbox
                .filter(|_| !has(local_part(&account.account.address), self.domain));
            let settings = &mut account.settings;
            let before = settings.aliases.len() + settings.mirrored.len();
            settings.aliases.retain(|name| has(name, self.domain));
            settings
                .mirrored
                .retain(|name| has(&name.local_part, name.domain.owner_ref));
            let fewer = settings.aliases.len() + settings.mirrored.len() < before;
            if !step.apply || (!fewer && given_away.is_none()) {
                continue;
            }
            let before = account.account.address.clone();
            if let Some(id) = given_away {
                let domain = before.rsplit_once('@').map_or("", |(_, domain)| domain);
                account.account.address = format!("{}@{domain}", closed_name(id));
                account.account.former.push(before);
            }
            let set = self.engine.configure_account(&account.account, settings);
            set.await.map_err(|error| self.failed(error))?;
        }
        Ok(())
    }

    pub async fn members(
        &self,
        step: &mut Step,
        on_server: &[EngineAccount],
    ) -> Result<(), RecoveryError> {
        let wanted = sqlx::query!(
            r#"SELECT m.id AS "group!", m.local_part AS "group_name!", m.engine_id AS group_id,
                      m.created_at AS "group_since!", p.id AS "member!",
                      p.local_part AS "member_name!",
                      p.engine_id AS member_id, p.created_at AS "member_since!"
               FROM mail.mailboxes m
               JOIN mail.mailbox_details v ON v.id = m.id AND v.access IN ('full', 'no_sending')
               JOIN mail.mailbox_members s ON s.mailbox_id = m.id
               JOIN mail.mailboxes p ON p.id = s.member_id AND p.state = 'active'
                   AND p.release_requested_at IS NULL
               WHERE m.domain_id = $1"#,
            self.domain
        )
        .fetch_all(step.conn())
        .await?;
        let shared = on_server
            .iter()
            .filter(|one| one.kind == AccountKind::Shared);
        for group in shared {
            let there: Vec<&EngineAccount> = on_server
                .iter()
                .filter(|one| one.member_of.contains(&group.account.id))
                .collect();
            let stays = |member: &EngineAccount| {
                wanted.iter().any(|row| {
                    stands_for(group, row.group, Some(&row.group_name))
                        && stands_for(member, row.member, Some(&row.member_name))
                        && self.same(row.group_id.as_ref(), &group.account.id, row.group_since)
                        && self.same(row.member_id.as_ref(), &member.account.id, row.member_since)
                })
            };
            let keep: Vec<AccountRef> = there
                .iter()
                .filter(|one| stays(one))
                .map(|one| one.account.clone())
                .collect();
            if step.apply && keep.len() < there.len() {
                let set = self.engine.set_members(&group.account, &keep).await;
                set.map_err(|error| self.failed(error))?;
            }
        }
        Ok(())
    }

    /// Lists and forwarding addresses: where their mail goes, their names in second domains,
    /// and who may write to a list.
    pub async fn lists(
        &self,
        step: &mut Step,
        on_server: &[EngineForwarder],
        lists: Option<&Lookups>,
    ) -> Result<(), RecoveryError> {
        for found in on_server {
            let Some(owner_ref) = found.owner_ref else {
                continue;
            };
            let wanted = sqlx::query!(
                r#"SELECT f.local_part, f.kind = 'list' AS "is_list!", f.hidden_name,
                       mail.recipients(f.id) AS "destinations!",
                       f.status = 'active' AND mail.customer_forwards(c.status,
                           c.suspension_reason, c.sending_blocked_at, f.automatic) AS "wanted!",
                       CASE WHEN f.internal_only THEN ARRAY(
                           SELECT o.name FROM mail.domains o
                           WHERE o.customer_id = f.customer_id AND o.status = 'active') END
                           AS writers
                   FROM mail.mail_forwarders f JOIN customer.customers c ON c.id = f.customer_id
                   WHERE f.id = $1 AND f.domain_id = $2"#,
                owner_ref,
                self.domain
            )
            .fetch_optional(step.conn())
            .await?;
            let Some(wanted) = wanted.filter(|_| step.apply) else {
                continue;
            };
            // Names that lead to this list on the server.
            let doors: BTreeSet<String> = lists
                .iter()
                .flat_map(|all| &all.doors)
                .filter(|(_, list)| Some(**list) == found.hidden_name)
                .map(|(name, _)| name.clone())
                .collect();
            let now: BTreeSet<&String> = wanted.destinations.iter().collect();
            if !wanted.wanted || now.is_empty() {
                let gone = self.engine.delete_forwarder(&found.id, owner_ref).await;
                gone.map_err(|error| self.failed(error))?;
                self.names_end(step, owner_ref, &doors).await?;
                continue;
            }
            let second = sqlx::query!(
                r#"SELECT a.local_part, a.domain_id, d.name
                   FROM mail.addresses a JOIN mail.domains d ON d.id = a.domain_id
                   WHERE a.forwarder_id = $1 AND a.mirrored AND d.status = 'active'"#,
                owner_ref
            )
            .fetch_all(step.conn())
            .await?;
            let mut mirrored = found.mirrored.clone();
            mirrored.retain(|name| {
                second.iter().any(|row| {
                    row.local_part == name.local_part && row.domain_id == name.domain.owner_ref
                })
            });
            let mut names = BTreeSet::from([found.address.clone()]);
            names.extend(second.iter().filter_map(|row| {
                let has = mirrored.iter().any(|name| {
                    row.local_part == name.local_part && row.domain_id == name.domain.owner_ref
                });
                has.then(|| format!("{}@{}", row.local_part, row.name))
            }));
            let hidden_name = wanted.is_list.then(|| HiddenName::new(wanted.hidden_name));
            // A backup from before the random names has got others when it was brought up to date.
            let doors_differ = wanted.is_list
                && (found.hidden_name != hidden_name || lists.is_some() && doors != names);
            if wanted.is_list {
                let writers = match wanted.writers {
                    Some(domains) => ListWriters::Only(domains.into_iter().collect()),
                    None => ListWriters::Everybody,
                };
                let others = second
                    .iter()
                    .map(|row| format!("{}@{}", row.local_part, row.name));
                for address in others.chain([found.address.clone()]) {
                    if lists.is_none_or(|all| all.lists.get(&address) != Some(&writers)) {
                        let set = self.engine.set_list(&address, Some(&writers)).await;
                        set.map_err(|error| self.failed(error))?;
                    }
                }
            }
            if now != found.destinations.iter().collect()
                || mirrored.len() < found.mirrored.len()
                || doors_differ
            {
                let request = ForwarderRequest {
                    domain: self.own(),
                    local_part: wanted.local_part,
                    owner_ref,
                    list: hidden_name,
                    destinations: wanted.destinations,
                    mirrored,
                };
                let provided = self.engine.provide_forwarder(request).await;
                provided.map_err(|error| self.failed(error))?;
            }
            let closed = doors.difference(&names).cloned().collect();
            self.names_end(step, owner_ref, &closed).await?;
        }
        Ok(())
    }

    /// Takes away who may write to these names of a list. If another list has one by now, the
    /// server tells senders to come back until the worker opens it.
    async fn names_end(
        &self,
        step: &mut Step,
        list: Uuid,
        names: &BTreeSet<String>,
    ) -> Result<(), RecoveryError> {
        for name in names {
            let taken = sqlx::query_scalar!(
                r#"SELECT EXISTS (SELECT 1 FROM mail.addresses a
                       JOIN mail.domains d ON d.id = a.domain_id
                       JOIN mail.mail_forwarders f ON f.id = a.forwarder_id
                       WHERE f.kind = 'list' AND f.status = 'active' AND f.id <> $1
                         AND a.local_part || '@' || d.name = $2) AS "taken!""#,
                list,
                name
            )
            .fetch_one(step.conn())
            .await?;
            if !taken {
                let set = self.engine.set_list(name, None).await;
                set.map_err(|error| self.failed(error))?;
            }
        }
        Ok(())
    }

    /// Who gets the mail to names that nobody has could also send with them.
    pub async fn catch_all(
        &self,
        step: &mut Step,
        on_server: &[EngineAccount],
    ) -> Result<(), RecoveryError> {
        let wanted = sqlx::query_scalar!("SELECT mail.catch_all_address($1)", self.domain)
            .fetch_one(step.conn())
            .await?;
        let there = &self.found.domain.catch_all;
        // One that was chosen since, or is not there yet, waits for the worker.
        if step.apply && there.is_some() && *there != wanted {
            let wanted = wanted.filter(|address| {
                let mut all = on_server.iter();
                all.any(|one| one.account.address == *address)
            });
            let own = self.own();
            let set = self.engine.set_catch_all(&own, wanted.as_deref());
            set.await.map_err(|error| self.failed(error))?;
        }
        Ok(())
    }

    fn own(&self) -> DomainRef {
        self.found.own(self.domain)
    }
}

/// The server has the last choice of the customer. A second domain follows its main one.
pub(crate) async fn take_over_catch_all(
    step: &mut Step,
    domain: Uuid,
    name: &str,
    found: &Found<'_>,
) -> Result<(), RecoveryError> {
    let known = sqlx::query!(
        r#"SELECT d.catch_all_mailbox_id AS mailbox, mail.catch_all_address(d.id) AS address
           FROM mail.domains d WHERE d.id = $1 AND d.main_domain_id IS NULL"#,
        domain
    )
    .fetch_optional(step.conn())
    .await?;
    let Some(known) = known else {
        return Ok(());
    };
    let node = found.node;
    let there = found.domain.catch_all.as_deref();
    let mailbox = match there {
        Some(address) => {
            sqlx::query_scalar!(
                "SELECT id FROM mail.mailboxes WHERE domain_id = $1 AND local_part = $2
                     AND status IN ('provisioning', 'active') AND purge_at IS NULL
                     AND release_requested_at IS NULL",
                domain,
                local_part(address)
            )
            .fetch_optional(step.conn())
            .await?
        }
        None => None,
    };
    if there.is_none() && known.mailbox.is_some() && known.address.is_none() {
        step.check(format!(
            "{name}: mail to names that nobody has goes nowhere, because the mailbox for it is \
             closed. If that was ended after the platform's last backup, end it again before you \
             open the mailbox."
        ));
        return Ok(());
    }
    if mailbox == known.mailbox {
        return Ok(());
    }
    sqlx::query!(
        "UPDATE mail.domains SET catch_all_mailbox_id = $2,
             settings_revision = settings_revision + 1, next_run_at = now() WHERE id = $1",
        domain,
        mailbox
    )
    .execute(step.conn())
    .await?;
    let to = if mailbox.is_some() { there } else { None };
    let text = format!(
        "{name}: who gets the mail to names that nobody has was changed after the platform's last \
         backup. Taken over from {node}: {}.",
        to.unwrap_or("nobody")
    );
    step.changed("catch_all_taken_over", ("domain", domain), name, text)
        .await?;
    Ok(())
}

/// Splits what the server passes a list on to into mailboxes of the domain and others.
pub(crate) struct Recipients {
    pub members: Vec<Uuid>,
    pub outside: Vec<String>,
}

pub(crate) async fn recipients(
    step: &mut Step,
    domain: Uuid,
    name: &str,
    found: &EngineForwarder,
) -> Result<Recipients, RecoveryError> {
    let end = format!("@{name}");
    let names = found.destinations.iter();
    let names: Vec<String> = names
        .filter_map(|address| address.strip_suffix(&end).map(ToOwned::to_owned))
        .collect();
    let members = sqlx::query!(
        "SELECT id, local_part FROM mail.mailboxes
         WHERE domain_id = $1 AND local_part = ANY($2) AND status IN ('provisioning', 'active')
           AND release_requested_at IS NULL",
        domain,
        &names
    )
    .fetch_all(step.conn())
    .await?;
    let known: BTreeSet<&str> = members.iter().map(|m| m.local_part.as_str()).collect();
    let outside = found.destinations.iter().filter(|address| {
        address
            .strip_suffix(&end)
            .is_none_or(|name| !known.contains(name))
    });
    Ok(Recipients {
        outside: outside.cloned().collect(),
        members: members.iter().map(|member| member.id).collect(),
    })
}

/// What the entries of a list on the server say.
#[derive(Clone, Copy)]
pub(crate) struct ListSettings {
    pub everyone: bool,
    pub internal_only: bool,
}

impl ListSettings {
    /// `None`: it has none.
    pub fn of(address: &str, lists: Option<&Lookups>) -> Option<Self> {
        let lists = lists?;
        let writers = lists.lists.get(address)?;
        Some(Self {
            everyone: lists.everyone.contains(address),
            internal_only: matches!(writers, ListWriters::Only(_)),
        })
    }
}

/// A list was changed after the platform's last backup. `false`: it was not.
pub(crate) async fn take_over_recipients(
    step: &mut Step,
    list: Uuid,
    now: &Recipients,
    // Nothing: unknown.
    settings: Option<ListSettings>,
) -> Result<bool, RecoveryError> {
    // First: with everybody in it, the people follow the mailboxes.
    let everyone = sqlx::query!(
        "UPDATE mail.mail_forwarders SET everyone = $2, internal_only = $3
         WHERE id = $1 AND (everyone, internal_only) IS DISTINCT FROM ($2, $3)",
        list,
        settings.map(|s| s.everyone).unwrap_or_default(),
        settings.map(|s| s.internal_only).unwrap_or_default()
    );
    let mut changed = match settings {
        Some(_) => everyone.execute(step.conn()).await?.rows_affected() > 0,
        None => false,
    };
    let gone = sqlx::query!(
        "DELETE FROM mail.list_members l USING mail.mailboxes m, mail.mail_forwarders f
         WHERE l.forwarder_id = $1 AND m.id = l.mailbox_id AND m.state = 'active'
           AND NOT m.id = ANY($2) AND f.id = $1 AND NOT f.everyone",
        list,
        &now.members
    )
    .execute(step.conn())
    .await?;
    let new = sqlx::query!(
        "INSERT INTO mail.list_members (forwarder_id, mailbox_id, domain_id, customer_id)
         SELECT f.id, m.id, m.domain_id, m.customer_id FROM mail.mail_forwarders f, mail.mailboxes m
         WHERE f.id = $1 AND NOT f.everyone AND m.id = ANY($2)
         ON CONFLICT DO NOTHING",
        list,
        &now.members
    )
    .execute(step.conn())
    .await?;
    let outside = sqlx::query!(
        "UPDATE mail.mail_forwarders SET destinations = $2
         WHERE id = $1 AND cardinality($2::text[]) <= 5
           AND NOT (destinations @> $2 AND destinations <@ $2)",
        list,
        &now.outside
    )
    .execute(step.conn())
    .await?;
    let changes = [gone, new, outside];
    changed |= changes.iter().any(|change| change.rows_affected() > 0);
    Ok(changed)
}
