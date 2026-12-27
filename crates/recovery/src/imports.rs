//! Old mail that was on its way from another provider. Notes of the import say what is here;
//! after a restore they and the mail server know different things. It is still at the old
//! provider, so whatever is missing comes once more. Date and size say what is here already.

use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    RecoveryError,
    after::{PLATFORM, Run, Step},
};

impl Run<'_> {
    /// What the servers reported to the platform after the moment is gone, and they do not
    /// report it again. The log must not look as if nothing had happened.
    pub async fn mail_log(&mut self) -> Result<(), RecoveryError> {
        for node in self.situation.nodes.clone() {
            // With the platform back as well, the gap says it.
            if self.situation.platform().is_none() && self.situation.until(&node).is_some() {
                self.step(&format!("mail_log:{node}"), async |step| {
                    let known = sqlx::query_scalar!(
                        r#"SELECT EXISTS (SELECT 1 FROM trace.servers s
                               JOIN infrastructure.mail_nodes n ON n.id = s.mail_node_id
                               WHERE n.name = $1) AS "known!""#,
                        node
                    )
                    .fetch_one(step.conn())
                    .await?;
                    if known {
                        step.check(format!(
                            "The mail log still names the mail that {node} has lost, as delivered"
                        ));
                    }
                    Ok(())
                })
                .await?;
            }
        }
        let name = format!("mail_log:{PLATFORM}");
        if let Some(since) = self.situation.platform() {
            self.step(&name, async |step| platform_log(step, since).await)
                .await?;
        }
        Ok(())
    }

    pub async fn imports(&mut self) -> Result<(), RecoveryError> {
        for node in self.situation.nodes.clone() {
            if let Some(until) = self.situation.until(&node) {
                let name = format!("imports:{node}");
                self.step(&name, async |step| mail_server(step, &node, until).await)
                    .await?;
            }
        }
        if let Some(since) = self.situation.platform() {
            let name = format!("imports:{PLATFORM}");
            self.step(&name, async |step| platform(step, since).await)
                .await?;
        }
        Ok(())
    }
}

async fn platform_log(step: &mut Step, since: OffsetDateTime) -> Result<(), RecoveryError> {
    let servers = sqlx::query!(
        r#"WITH known AS (SELECT mail_node_id, least(last_at, $1) AS from_at FROM trace.servers),
           noted AS (
               INSERT INTO trace.gaps AS g (mail_node_id, from_at, to_at)
               SELECT mail_node_id, from_at, now() FROM known
               ON CONFLICT (mail_node_id, from_at) DO UPDATE
                   SET to_at = greatest(g.to_at, EXCLUDED.to_at)),
           -- Or the next event would make a second gap.
           up_to_now AS (UPDATE trace.servers SET last_at = now())
           SELECT n.id, n.name, k.from_at AS "from_at!" FROM known k
           JOIN infrastructure.mail_nodes n ON n.id = k.mail_node_id ORDER BY n.name"#,
        since
    )
    .fetch_all(step.conn())
    .await?;
    for server in servers {
        let text = format!(
            "The mail log of {} says that it knows nothing of the time from {} until now: what \
             the server reported after the platform's last backup is lost",
            server.name, server.from_at
        );
        let node = ("mail_node", server.id);
        step.changed("mail_log_gap", node, &server.name, text)
            .await?;
    }
    Ok(())
}

/// What the server has lost was copied after this moment.
async fn mail_server(
    step: &mut Step,
    node: &str,
    until: OffsetDateTime,
) -> Result<(), RecoveryError> {
    // The clocks of both, and a batch that was on its way.
    let since = until - time::Duration::minutes(10);
    let found = sqlx::query!(
        r#"SELECT i.id, i.job_id, i.ended_at IS NULL AS "open!", m.local_part || '@' || d.name AS "address!",
                  EXISTS (SELECT 1 FROM imports.batches b
                          WHERE b.import_mailbox_id = i.id AND (b.done_at IS NULL OR b.done_at > $2))
                      AS "lost!"
           FROM imports.mailboxes i JOIN mail.mailboxes m ON m.id = i.mailbox_id
           JOIN mail.domains d ON d.id = m.domain_id
           JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
           WHERE n.name = $1 AND m.status <> 'deleted' AND (i.ended_at IS NULL OR i.ended_at > $2)
           ORDER BY 3, i.id"#,
        node,
        since
    )
    .fetch_all(step.conn())
    .await?;
    for import in found {
        if import.open {
            sqlx::query!(
                "DELETE FROM imports.batches WHERE import_mailbox_id = $1
                 AND (done_at IS NULL OR done_at > $2)",
                import.id,
                since
            )
            .execute(step.conn())
            .await?;
            careful(step, import.id).await?;
        }
        if !import.lost {
            continue;
        }
        if import.open {
            step.changed(
                "import_repeated",
                ("mail_import", import.job_id),
                &import.address,
                format!(
                    "{}: old mail that came from another provider after {until} is copied once \
                     more.",
                    import.address
                ),
            )
            .await?;
        } else {
            step.check(format!(
                "{}: its import of old mail has ended, and what came after {until} is missing. Ask \
                 the customer to import this mailbox once more: nothing comes twice.",
                import.address
            ));
        }
    }
    Ok(())
}

struct Open {
    id: Uuid,
    job_id: Uuid,
    password: bool,
    address: String,
    customer: String,
}

/// The mail servers can have more than the notes say.
async fn platform(step: &mut Step, since: OffsetDateTime) -> Result<(), RecoveryError> {
    let open = sqlx::query_as!(
        Open,
        r#"SELECT i.id, i.job_id, i.password_sealed IS NOT NULL AS "password!", m.local_part || '@' || d.name AS "address!", c.name AS customer
           FROM imports.mailboxes i JOIN mail.mailboxes m ON m.id = i.mailbox_id
           JOIN mail.domains d ON d.id = m.domain_id
           JOIN customer.customers c ON c.id = i.customer_id
           WHERE i.ended_at IS NULL ORDER BY 3, i.id"#
    )
    .fetch_all(step.conn())
    .await?;
    for import in &open {
        sqlx::query!(
            "DELETE FROM imports.batches WHERE import_mailbox_id = $1 AND done_at IS NULL",
            import.id
        )
        .execute(step.conn())
        .await?;
        careful(step, import.id).await?;
        step.audit(
            "import_careful",
            ("mail_import", import.job_id),
            &import.address,
        )
        .await?;
    }
    // Whoever stopped an import since, or whose import has ended, was promised that his
    // password is deleted. Nobody knows who that was, so all of them are.
    sqlx::query!(
        "UPDATE imports.mailboxes SET password_sealed = NULL, problem = 'password_gone',
             problem_names = NULL, told_at = NULL
         WHERE ended_at IS NULL AND password_sealed IS NOT NULL"
    )
    .execute(step.conn())
    .await?;
    // An end that somebody asked for, or that is due, would come before the customer is back.
    sqlx::query!(
        "UPDATE imports.jobs j SET finish_requested_at = NULL,
             state = CASE WHEN state = 'finishing' THEN 'running' ELSE state END,
             switched_at = greatest(switched_at, now() - interval '7 days')
         WHERE j.ended_at IS NULL AND j.microsoft_tenant IS NULL
           AND (j.state = 'finishing' OR j.switched_at < now() - interval '7 days')
           AND EXISTS (SELECT 1 FROM imports.mailboxes i WHERE i.job_id = j.id
                       AND i.ended_at IS NULL AND i.password_sealed IS NULL)"
    )
    .execute(step.conn())
    .await?;
    let (waiting, going): (Vec<_>, Vec<_>) = open.iter().partition(|import| import.password);
    let list = |imports: &[&_]| -> String {
        let all = imports
            .iter()
            .map(|import: &&Open| format!("{} ({})", import.address, import.customer));
        all.collect::<Vec<_>>().join(", ")
    };
    if !waiting.is_empty() {
        step.check(format!(
            "The passwords for these imports of old mail are deleted, because some of them may \
             have been deleted already after {since}. Their customers get an email and enter them \
             again within a week, or stop the import. Then it goes on, and nothing comes twice: {}",
            list(&waiting)
        ));
    }
    if !going.is_empty() {
        step.check(format!(
            "These imports of old mail go on, and nothing comes twice. If one of them was stopped \
             after {since}, stop it once more: {}",
            list(&going)
        ));
    }
    step.check(format!(
        "Imports of old mail that were started after {since} are not known any more. What they \
         brought is there. The customers have to start them again."
    ));
    Ok(())
}

/// The next round looks at every message again, and at what the mail server has.
async fn careful(step: &mut Step, import: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE imports.folders f SET round = least(f.round, i.rounds), cursor = NULL,
             copied = (SELECT count(*) FROM imports.batches b, unnest(string_to_array(b.results, NULL)) r
                       WHERE b.folder_id = f.id AND r = 'c')
         FROM imports.mailboxes i WHERE i.id = f.import_mailbox_id AND i.id = $1",
        import
    )
    .execute(step.conn())
    .await?;
    sqlx::query!(
        "UPDATE imports.mailboxes i SET careful = true, by_content = false, leased_until = NULL, lease_id = NULL,
             next_run_at = CASE WHEN state = 'ready' THEN next_run_at ELSE now() END,
             copied_messages = n.copied, copied_bytes = n.bytes, known_messages = n.known
         FROM (SELECT count(*) FILTER (WHERE r = 'c') AS copied,
                      coalesce(sum(size) FILTER (WHERE r = 'c'), 0)::bigint AS bytes,
                      count(*) FILTER (WHERE r IN ('k', 'f')) AS known
               FROM imports.batches b,
                    unnest(string_to_array(b.results, NULL), b.sizes) AS one (r, size)
               WHERE b.import_mailbox_id = $1) n
         WHERE i.id = $1",
        import
    )
    .execute(step.conn())
    .await?;
    Ok(())
}
