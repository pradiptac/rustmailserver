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

/// The mail servers can have more than the notes say.
async fn platform(step: &mut Step, since: OffsetDateTime) -> Result<(), RecoveryError> {
    let open = sqlx::query!(
        r#"SELECT i.id, i.job_id, i.state, m.local_part || '@' || d.name AS "address!", c.name AS customer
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
    if !open.is_empty() {
        let list: Vec<String> = open
            .iter()
            .map(|import| format!("{} ({})", import.address, import.customer))
            .collect();
        step.check(format!(
            "These imports of old mail go on, and nothing comes twice. If one of them was stopped \
             after {since}, stop it once more: {}",
            list.join(", ")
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
        "UPDATE imports.mailboxes i SET careful = true, leased_until = NULL, lease_id = NULL,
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
