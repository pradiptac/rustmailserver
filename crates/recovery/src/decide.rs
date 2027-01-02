//! What a person decides after a restore, one domain at a time.

use std::collections::BTreeSet;

use resellermail_audit::{Action, Event};
use resellermail_mail_engine::{DomainRef, EngineAccount, EngineDomain};
use resellermail_rbac::{SystemTx, Tenant};
use serde_json::json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    AfterRestore, Note, NoteKind, RecoveryError,
    after::{PLATFORM, Run, Server, Step},
    groups::{self, Older},
    handovers,
    mail::{self, Found},
    pairing::{pair, take_over_names},
    pass_on::Held,
    plans,
};

/// Where a held domain belongs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place<'a> {
    /// On this server. The copy elsewhere stays, switched off.
    On(&'a str),
    /// Where the platform thinks. Its held move goes on.
    GoOn,
}

impl<'a> Place<'a> {
    /// `--on SERVER` or `--go-on`.
    pub fn from_arguments(arguments: &'a [String]) -> Option<Self> {
        match arguments {
            [how] if how == "--go-on" => Some(Self::GoOn),
            [how, server] if how == "--on" => Some(Self::On(server)),
            _ => None,
        }
    }
}

/// What came with a domain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adopted {
    pub mailboxes: usize,
    pub forwarders: usize,
    pub notes: Vec<Note>,
}

fn refused(text: impl Into<String>) -> RecoveryError {
    RecoveryError::Refused(text.into())
}

async fn record(
    tx: &mut SystemTx,
    what: &str,
    domain: Uuid,
    subject: &str,
    node: Option<&str>,
) -> Result<(), sqlx::Error> {
    let event = Event {
        action: Action::RecoveryChanged,
        actor: None,
        resource: ("domain", domain),
        tenant: Tenant::Platform,
        client: None,
        detail: json!({"change": what, "subject": subject, "server": node}),
    };
    resellermail_audit::record(tx.conn(), event).await
}

/// A main domain and its second names have to be on one server, and each is decided alone.
async fn with_it(
    tx: &mut SystemTx,
    domain: Uuid,
    name: &str,
    node: Option<&str>,
) -> Result<Vec<Note>, sqlx::Error> {
    let others = sqlx::query_scalar!(
        "SELECT o.name FROM mail.domains d JOIN mail.domains o ON o.id <> d.id
             AND (o.id = d.main_domain_id OR coalesce(o.main_domain_id, o.id)
                                             = coalesce(d.main_domain_id, d.id))
         LEFT JOIN infrastructure.mail_nodes n ON n.id = o.mail_node_id
         WHERE d.id = $1 AND o.status IN ('verified', 'active')
           AND (n.name <> $2 OR o.next_run_at > now() + interval '1 year'
                OR EXISTS (SELECT 1 FROM infrastructure.mail_moves m
                           WHERE m.domain_id = o.id AND m.held_since IS NOT NULL)
                OR (o.moving_since IS NOT NULL AND NOT EXISTS (
                    SELECT 1 FROM infrastructure.mail_moves m WHERE m.domain_id = o.id
                    AND m.status IN ('closing', 'redirecting'))))
         ORDER BY o.name",
        domain,
        node
    )
    .fetch_all(tx.conn())
    .await?;
    if others.is_empty() {
        return Ok(Vec::new());
    }
    let text = format!(
        "{name} belongs together with {}: one is a second name of the other. That works only on \
         the same server, so say the same for each of them.",
        others.join(", ")
    );
    Ok(vec![Note {
        kind: NoteKind::Decide,
        text,
    }])
}

impl AfterRestore {
    async fn found_on(&self, node: &str, name: &str) -> Result<EngineDomain, RecoveryError> {
        let found = self.engine(node)?.find_domain(name).await;
        found
            .map_err(|error| RecoveryError::Mail {
                node: node.to_owned(),
                error,
            })?
            .ok_or_else(|| refused(format!("{name} is not on {node}")))
    }

    /// Ends the hold of a domain. Its workers go on after that. Possible before and after
    /// the end of `after-restore`. With the keys of the move worker, its mail goes to its
    /// server from then on, wherever it arrives. Returns what else changed.
    pub async fn settle(&self, name: &str, place: Place<'_>) -> Result<Vec<Note>, RecoveryError> {
        let mut tx = self.db.begin_system().await?;
        let row = sqlx::query!(
            r#"SELECT d.id, d.status, d.moving_since IS NOT NULL AS "closed!", n.name AS "node?",
                   d.next_run_at > now() + interval '1 year' AS "held!"
               FROM mail.domains d LEFT JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
               WHERE d.name = $1 AND d.status IN ('verified', 'active', 'deleting')
               FOR UPDATE OF d"#,
            name
        )
        .fetch_optional(tx.conn())
        .await?
        .ok_or_else(|| refused(format!("the platform has no domain {name}")))?;
        let held = sqlx::query!(
            r#"SELECT m.id, m.status, s.name AS source, t.name AS target, m.held_since,
                   m.redirected_at, m.opened_at
               FROM infrastructure.mail_moves m
               JOIN infrastructure.mail_nodes s ON s.id = m.source_node_id
               JOIN infrastructure.mail_nodes t ON t.id = m.target_node_id
               WHERE m.domain_id = $1 AND m.held_since IS NOT NULL ORDER BY m.id FOR UPDATE OF m"#,
            row.id
        )
        .fetch_all(tx.conn())
        .await?;
        let own_hold = row.closed
            && !held
                .iter()
                .any(|m| ["closing", "redirecting"].contains(&m.status.as_str()));
        if held.is_empty() && !own_hold && !row.held {
            return Err(refused(format!("{name} is not held")));
        }
        let node = match place {
            Place::GoOn => {
                let mut moves = Vec::new();
                for one in held {
                    let times = Self::back_since(&mut tx, one.held_since).await?;
                    let times: Vec<_> = times.iter().map(|(n, at)| (n.as_str(), *at)).collect();
                    let one = Held {
                        name: name.to_owned(),
                        source: one.source,
                        target: one.target,
                        status: one.status,
                        redirected_at: one.redirected_at,
                        opened_at: one.opened_at,
                    };
                    let restored = one.restored(&times);
                    if !restored.is_empty() {
                        return Err(refused(one.refusal(&restored)));
                    }
                    moves.push(one);
                }
                if own_hold || row.held {
                    return Err(refused(format!(
                        "{name} was found on another server than expected. Say on which it belongs: \
                         scripts/after-restore.sh settle {name} --on SERVER"
                    )));
                }
                let opened = moves.iter().filter(|one| one.status == "opened");
                for one in opened.filter(|_| row.status == "active") {
                    // Also after an `after-restore` that did not know of this yet.
                    let from = [one.source.clone()].into();
                    self.all_to(tx.conn(), (row.id, name), &one.target, from)
                        .await?;
                }
                sqlx::query!(
                    "UPDATE infrastructure.mail_moves SET held_since = NULL, next_run_at = now()
                     WHERE domain_id = $1 AND held_since IS NOT NULL",
                    row.id
                )
                .execute(tx.conn())
                .await?;
                record(&mut tx, "move_goes_on", row.id, name, None).await?;
                let notes = with_it(&mut tx, row.id, name, None).await?;
                tx.commit().await?;
                return Ok(notes);
            }
            Place::On(node) => node,
        };
        let found = self.found_on(node, name).await?;
        if found.owner_ref != Some(row.id) {
            return Err(refused(format!(
                "{name} on {node} belongs to somebody else"
            )));
        }
        let since = Self::copy_is_from(&mut tx, row.id, node).await?;
        // Whether the copy is newer than what the platform knows.
        let platform = Self::platform_is_from(&mut tx, row.id).await?;
        let newer = platform.is_some_and(|back| since.is_none_or(|since| since > back));
        let (mut accounts, waiting) = self.point_to(&mut tx, row.id, node, &found, newer).await?;
        // Those that passed its mail on, or would have, also if they have no copy now.
        let from: BTreeSet<String> = held
            .iter()
            .filter(|held| held.target == node && held.redirected_at.is_some())
            .map(|held| held.source.clone())
            .collect();
        for held in held {
            // Neither end deletes a copy: that is for a person.
            let there = ["opened", "redirecting"].contains(&held.status.as_str());
            let status = if there && held.target == node {
                "finished"
            } else {
                "cancelled"
            };
            sqlx::query!(
                "UPDATE infrastructure.mail_moves SET status = $2,
                     ended_at = coalesce(ended_at, now()), held_since = NULL,
                     opened_at = CASE WHEN $2 = 'finished' THEN coalesce(opened_at, now())
                                      ELSE opened_at END,
                     clean_at = CASE WHEN $2 = 'finished' THEN coalesce(clean_at, now()) END,
                     cancel_reason = CASE WHEN $2 = 'cancelled'
                                          THEN coalesce(cancel_reason, 'restored') END
                 WHERE id = $1",
                held.id,
                status
            )
            .execute(tx.conn())
            .await?;
        }
        record(&mut tx, "domain_settled", row.id, name, Some(node)).await?;
        let alone = with_it(&mut tx, row.id, name, Some(node)).await?;
        let mut step = Step::of(tx);
        step.notes = alone;
        let copy = Found {
            node,
            domain: &found,
        };
        let engine = self.engine(node)?;
        let lists = groups::lists_of(engine).await;
        let lists = lists.map_err(|error| Run::unreachable(node, error))?;
        let mut forwarders = engine
            .list_forwarders()
            .await
            .map_err(|error| Run::unreachable(node, error))?;
        let end = format!("@{name}");
        forwarders.retain(|forwarder| forwarder.address.ends_with(&end));
        if newer {
            let domain = mail::one_domain(step.conn(), row.id)
                .await?
                .ok_or(RecoveryError::Data("a held domain"))?;
            take_over_names(&mut step, &domain, node, &accounts, Some(&waiting)).await?;
            groups::take_over_members(&mut step, row.id, node, &accounts).await?;
            let server = Some(Server::Newer);
            mail::forwarders(
                &mut step,
                &domain,
                node,
                server,
                &forwarders,
                lists.as_ref(),
            )
            .await?;
            groups::take_over_catch_all(&mut step, row.id, name, &copy).await?;
        } else {
            let older = Older {
                engine,
                found: copy,
                domain: row.id,
                until: since,
            };
            older.names(&mut step, &mut accounts).await?;
            older.members(&mut step, &accounts).await?;
            older.lists(&mut step, &forwarders, lists.as_ref()).await?;
            older.catch_all(&mut step, &accounts).await?;
        }
        let server = if newer {
            Server::Newer
        } else {
            // From an unknown time: then everything is compared.
            Server::Older(since.unwrap_or(OffsetDateTime::UNIX_EPOCH))
        };
        handovers::follow(&mut step, row.id, name, server).await?;
        mail::keep_blocks_of_sending(&mut step, row.id, node, &accounts).await?;
        self.old_passwords(&mut step, row.id, node, since, &accounts)
            .await?;
        // Its copy opens now, so what must not work there was closed before.
        if row.status == "active" {
            self.all_to(step.conn(), (row.id, name), node, from).await?;
        }
        // The others must not take mail or let anybody in.
        for (other, engine) in &self.engines {
            if other == node {
                continue;
            }
            let failed = |error| RecoveryError::Mail {
                node: other.clone(),
                error,
            };
            let copy = engine.find_domain(name).await.map_err(failed)?;
            if let Some(copy) = copy.filter(|c| c.enabled && c.owner_ref == Some(row.id)) {
                let own = DomainRef {
                    id: copy.id,
                    owner_ref: row.id,
                };
                engine
                    .set_domain_enabled(&own, false)
                    .await
                    .map_err(failed)?;
            }
        }
        let notes = std::mem::take(&mut step.notes);
        step.commit().await?;
        Ok(notes)
    }

    /// To which time each server went back in the recoveries since then.
    async fn back_since(
        tx: &mut SystemTx,
        held_since: Option<OffsetDateTime>,
    ) -> Result<Vec<(String, OffsetDateTime)>, sqlx::Error> {
        let rows = sqlx::query!(
            r#"SELECT s.server AS "server!", min(s.until) AS "until!"
               FROM infrastructure.recoveries r,
                   jsonb_to_recordset(r.servers) s(server text, until timestamptz)
               WHERE r.finished_at IS NULL OR r.finished_at >= $1 GROUP BY 1"#,
            held_since
        )
        .fetch_all(tx.conn())
        .await?;
        Ok(rows.into_iter().map(|r| (r.server, r.until)).collect())
    }

    /// The copy here is from `since`. Passwords that were replaced after that are not in it.
    async fn old_passwords(
        &self,
        step: &mut Step,
        domain: Uuid,
        node: &str,
        since: Option<OffsetDateTime>,
        accounts: &[EngineAccount],
    ) -> Result<(), RecoveryError> {
        let Some(since) = since else {
            return Ok(());
        };
        let replaced = sqlx::query!(
            r#"SELECT m.id, m.local_part || '@' || d.name AS "address!",
                   m.password_hash IS NOT NULL AS "waits!"
               FROM mail.mailboxes m JOIN mail.domains d ON d.id = m.domain_id
               WHERE m.domain_id = $1 AND m.status <> 'deleted'
                 AND greatest(m.password_changed_at, m.password_lost_at)
                     > $2::timestamptz - interval '10 minutes'
               ORDER BY m.id"#,
            domain,
            since
        )
        .fetch_all(step.conn())
        .await?;
        for mailbox in replaced {
            let address = mailbox.address;
            let mut accounts = accounts.iter();
            let Some(account) = accounts.find(|a| a.account.mailbox == Some(mailbox.id)) else {
                continue;
            };
            mail::shut_out(self.engine(node)?, node, &account.account).await?;
            if mailbox.waits {
                continue;
            }
            mail::password_lost(step, mailbox.id).await?;
            let text = format!(
                "{address}: its password was changed after the time of the copy on {node}, and the \
                 old one may be stolen. Nobody can sign in until it has a new one. Its customer \
                 gets an email."
            );
            step.changed("password_lost", ("mailbox", mailbox.id), &address, text)
                .await?;
        }
        Ok(())
    }

    /// To which moment the platform went back in the recovery that holds the domain.
    async fn platform_is_from(
        tx: &mut SystemTx,
        domain: Uuid,
    ) -> Result<Option<OffsetDateTime>, sqlx::Error> {
        sqlx::query_scalar!(
            r#"SELECT min(s.until) FROM infrastructure.recoveries r,
                   jsonb_to_recordset(r.servers) s(server text, until timestamptz)
               WHERE s.server = $2 AND (r.finished_at IS NULL OR r.finished_at >= coalesce(
                   (SELECT max(h.held_since) FROM infrastructure.mail_moves h
                    WHERE h.domain_id = $1),
                   (SELECT d.moving_since FROM mail.domains d WHERE d.id = $1),
                   now() - interval '30 days'))"#,
            domain,
            PLATFORM
        )
        .fetch_one(tx.conn())
        .await
    }

    /// Since when this server no longer gets the changes of a domain: it was restored, or
    /// the domain has moved away.
    async fn copy_is_from(
        tx: &mut SystemTx,
        domain: Uuid,
        node: &str,
    ) -> Result<Option<OffsetDateTime>, sqlx::Error> {
        sqlx::query_scalar!(
            r#"SELECT least(
                   -- In the recovery that holds the domain, not in one long ago.
                   (SELECT min(s.until) FROM infrastructure.recoveries r,
                        jsonb_to_recordset(r.servers) s(server text, until timestamptz)
                    WHERE s.server = $2 AND (r.finished_at IS NULL OR r.finished_at >= coalesce(
                        (SELECT max(h.held_since) FROM infrastructure.mail_moves h
                         WHERE h.domain_id = $1),
                        (SELECT d.moving_since FROM mail.domains d WHERE d.id = $1),
                        now() - interval '30 days'))),
                   (SELECT max(m.opened_at) FROM infrastructure.mail_moves m
                    JOIN infrastructure.mail_nodes n ON n.id = m.source_node_id
                    WHERE m.domain_id = $1 AND n.name = $2)) AS since"#,
            domain,
            node
        )
        .fetch_one(tx.conn())
        .await
    }

    /// The domain is here from now on, with everything that the server has of it. The rest
    /// counts as missing.
    async fn point_to(
        &self,
        tx: &mut SystemTx,
        domain: Uuid,
        node: &str,
        found: &EngineDomain,
        // Then the caller compares the forwarding addresses.
        newer: bool,
    ) -> Result<(Vec<EngineAccount>, BTreeSet<Uuid>), RecoveryError> {
        let engine = self.engine(node)?;
        let failed = |error| RecoveryError::Mail {
            node: node.to_owned(),
            error,
        };
        let own = DomainRef {
            id: found.id.clone(),
            owner_ref: domain,
        };
        let mut accounts = engine.describe_accounts(&own).await.map_err(failed)?;
        pair(tx.conn(), domain, &mut accounts).await?;
        let (mailboxes, ids): (Vec<Uuid>, Vec<String>) = accounts
            .iter()
            .filter_map(|a| Some((a.account.mailbox?, a.account.id.clone())))
            .unzip();
        sqlx::query!(
            "UPDATE mail.domains SET
                 mail_node_id = (SELECT id FROM infrastructure.mail_nodes WHERE name = $2),
                 engine_id = $3, engine_enabled = $4, moving_since = NULL, next_run_at = now(),
                 sent_elsewhere = NULL, applied_settings = 0,
                 leased_until = NULL, failures = 0, last_error = NULL, mailboxes_compared_at = NULL
             WHERE id = $1",
            domain,
            node,
            found.id.0,
            found.enabled
        )
        .execute(tx.conn())
        .await?;
        let changed = sqlx::query!(
            r#"UPDATE mail.mailboxes m SET
                 engine_id = coalesce(a.id, m.engine_id),
                 missing_since = CASE WHEN a.id IS NULL AND m.engine_id IS NOT NULL
                                      THEN coalesce(m.missing_since, now()) END,
                 revision = m.revision + 1, urgent = true, next_run_at = now(), leased_until = NULL,
                 failures = 0, last_error = NULL
             FROM mail.mailboxes o
             LEFT JOIN unnest($2::uuid[], $3::text[]) a(mailbox, id) ON a.mailbox = o.id
             WHERE m.id = o.id AND o.domain_id = $1 AND o.status <> 'deleted'
             RETURNING m.id, (o.applied_revision IS DISTINCT FROM o.revision OR o.unconfirmed)
                 AS "waited!""#,
            domain,
            &mailboxes,
            &ids
        )
        .fetch_all(tx.conn())
        .await?;
        let waiting = changed.into_iter().filter(|row| row.waited);
        let waiting = waiting.map(|row| row.id).collect();
        sqlx::query!(
            "UPDATE mail.mail_forwarders SET on_server = NULL, engine_id = NULL,
                 revision = revision + 1, next_run_at = now(), leased_until = NULL, failures = 0,
                 last_error = NULL
             WHERE domain_id = $1 AND status <> 'deleted' AND NOT $2",
            domain,
            newer
        )
        .execute(tx.conn())
        .await?;
        Ok((accounts, waiting))
    }

    /// Gives a domain that only a mail server knows to a customer, with everything in it.
    pub async fn adopt_domain(
        &self,
        name: &str,
        node: &str,
        customer: Uuid,
    ) -> Result<Adopted, RecoveryError> {
        let found = self.found_on(node, name).await?;
        let Some(id) = found.owner_ref else {
            return Err(refused(format!(
                "{name} on {node} is not from the platform"
            )));
        };
        let mut tx = self.db.begin_system().await?;
        let active = sqlx::query_scalar!(
            r#"SELECT status = 'active' AS "active!" FROM customer.customers
               WHERE id = $1 FOR NO KEY UPDATE"#,
            customer
        )
        .fetch_optional(tx.conn())
        .await?;
        if active != Some(true) {
            return Err(refused("there is no active customer with this ID"));
        }
        // Its customer may have added it once more; that claim cannot succeed.
        sqlx::query!(
            "UPDATE mail.domains SET status = 'deleted', deleted_at = now(), name_taken = false
             WHERE name = $1 AND customer_id = $2 AND status = 'pending'",
            name,
            customer
        )
        .execute(tx.conn())
        .await?;
        let added = sqlx::query!(
            "INSERT INTO mail.domains (id, customer_id, name, status, verified_at, mail_node_id,
                 engine_id, engine_enabled, suspension_reason, suspension_rank)
             SELECT $1, $2, $3, 'verified', now(), n.id, $5, $6,
                 CASE WHEN NOT $6 THEN 'admin' END, CASE WHEN NOT $6 THEN 100::smallint END
             FROM infrastructure.mail_nodes n WHERE n.name = $4 ON CONFLICT DO NOTHING",
            id,
            customer,
            name,
            node,
            found.id.0,
            found.enabled
        )
        .execute(tx.conn())
        .await?;
        if added.rows_affected() == 0 {
            return Err(refused(format!("the platform has {name} already")));
        }
        let domain = mail::one_domain(tx.conn(), id)
            .await?
            .ok_or(RecoveryError::Data("a new domain"))?;
        let failed = |error| RecoveryError::Mail {
            node: node.to_owned(),
            error,
        };
        let engine = self.engine(node)?;
        let own = DomainRef {
            id: found.id.clone(),
            owner_ref: id,
        };
        let mut accounts = engine.describe_accounts(&own).await.map_err(failed)?;
        let end = format!("@{name}");
        let mut forwarders = engine.list_forwarders().await.map_err(failed)?;
        let lists = groups::lists_of(engine).await.map_err(failed)?;
        forwarders.retain(|forwarder| forwarder.address.ends_with(&end));
        record(&mut tx, "domain_taken_over", id, name, Some(node)).await?;
        let mut step = Step::of(tx);
        for account in &mut accounts {
            account.account.mailbox = mail::adopt(&mut step, &domain, node, account).await?;
        }
        groups::take_over_members(&mut step, id, node, &accounts).await?;
        mail::keep_blocks_of_sending(&mut step, id, node, &accounts).await?;
        let newer = Some(crate::after::Server::Newer);
        mail::forwarders(&mut step, &domain, node, newer, &forwarders, lists.as_ref()).await?;
        let copy = Found {
            node,
            domain: &found,
        };
        groups::take_over_catch_all(&mut step, id, name, &copy).await?;
        let mirrored = accounts.iter().flat_map(|one| &one.settings.mirrored);
        let mirrored = mirrored.chain(forwarders.iter().flat_map(|one| &one.mirrored));
        let seconds: BTreeSet<&str> = mirrored.map(|name| name.domain.id.0.as_str()).collect();
        if !seconds.is_empty() {
            let all = engine.list_domains().await.map_err(failed)?;
            let names = all.iter().filter(|one| seconds.contains(one.id.0.as_str()));
            let names: Vec<&str> = names.map(|one| one.name.as_str()).collect();
            step.check(format!(
                "{name}: had the second names {}. The platform does not know that, so mail to them \
                 is refused from now on. Make them second names again.",
                names.join(", ")
            ));
        }
        plans::beyond(&mut step, Some(customer)).await?;
        let notes = std::mem::take(&mut step.notes);
        step.commit().await?;
        Ok(Adopted {
            mailboxes: accounts.len(),
            forwarders: forwarders.len(),
            notes,
        })
    }
}
