//! Shared mailboxes and lists after a restore: who can open them and who gets the mail.

use std::collections::{BTreeMap, BTreeSet};

use resellermail_mail_engine::{
    AccountAccess, AccountKind, AccountRef, EngineAccount, EngineForwarder, ListWriters,
    MailEngine, MailError,
};
use uuid::Uuid;

use crate::{
    RecoveryError,
    after::{Run, Step},
};

/// What a server knows of its lists: by address, who may write to each. A server whose key
/// is from before there were lists does not say (`None`).
pub(crate) async fn lists_of(
    engine: &dyn MailEngine,
) -> Result<Option<BTreeMap<String, ListWriters>>, MailError> {
    match engine.lookups().await {
        Ok(lookups) => Ok(Some(lookups.lists)),
        Err(MailError::Forbidden(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The platform went back further, so the members on the server are those of the last change.
/// Whoever is suspended is not there and stays a member. Comes after the mailboxes
/// themselves were taken over.
pub(crate) async fn take_over_members(
    step: &mut Step,
    domain: Uuid,
    node: &str,
    on_server: &[EngineAccount],
) -> Result<(), RecoveryError> {
    // A closed one has no members on the server, whoever they are.
    let shared = on_server
        .iter()
        .filter(|one| one.kind == AccountKind::Shared && one.owner_ref.is_none())
        .filter(|one| one.settings.access == AccountAccess::Full);
    for group in shared {
        let there: Vec<String> = on_server
            .iter()
            .filter(|one| one.member_of.contains(&group.account.id))
            .map(|one| one.account.id.clone())
            .collect();
        let Some(id) = sqlx::query_scalar!(
            "SELECT id FROM mail.mailboxes WHERE domain_id = $1 AND engine_id = $2
                 AND kind = 'shared' AND status = 'active'",
            domain,
            group.account.id
        )
        .fetch_optional(step.conn())
        .await?
        else {
            continue;
        };
        let gone = sqlx::query_scalar!(
            r#"DELETE FROM mail.mailbox_members s USING mail.mailboxes m
               WHERE s.mailbox_id = $1 AND m.id = s.member_id AND m.state = 'active'
                 AND NOT m.engine_id = ANY($2)
               RETURNING m.local_part"#,
            id,
            &there
        )
        .fetch_all(step.conn())
        .await?;
        let new = sqlx::query_scalar!(
            r#"WITH new AS (
                   INSERT INTO mail.mailbox_members (mailbox_id, member_id, domain_id,
                       customer_id)
                   SELECT $1, m.id, m.domain_id, m.customer_id FROM mail.mailboxes m
                   WHERE m.domain_id = $2 AND m.kind = 'person' AND m.status = 'active'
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
        let address = &group.account.address;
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

/// The server went back further, so somebody who was taken away since could open the mailbox
/// again. That does not wait for the worker.
pub(crate) async fn restore_members(
    step: &mut Step,
    engine: &dyn MailEngine,
    domain: Uuid,
    node: &str,
    on_server: &[EngineAccount],
) -> Result<(), RecoveryError> {
    let shared = on_server
        .iter()
        .filter(|one| one.kind == AccountKind::Shared);
    for group in shared {
        let wanted = sqlx::query_scalar!(
            r#"SELECT p.engine_id AS "id!" FROM mail.mailboxes m
               JOIN mail.mailbox_details v ON v.id = m.id AND v.access IN ('full', 'no_sending')
               JOIN mail.mailbox_members s ON s.mailbox_id = m.id
               JOIN mail.mailboxes p ON p.id = s.member_id
               WHERE m.domain_id = $1 AND m.engine_id = $2 AND p.state = 'active'
                 AND p.engine_id IS NOT NULL"#,
            domain,
            group.account.id
        )
        .fetch_all(step.conn())
        .await?;
        let there: Vec<&AccountRef> = on_server
            .iter()
            .filter(|one| one.member_of.contains(&group.account.id))
            .map(|one| &one.account)
            .collect();
        let keep: Vec<AccountRef> = there
            .iter()
            .filter(|one| wanted.contains(&one.id))
            .map(|one| (*one).clone())
            .collect();
        if keep.len() < there.len() {
            let set = engine.set_members(&group.account, &keep).await;
            set.map_err(|error| Run::unreachable(node, error))?;
        }
    }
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
         WHERE domain_id = $1 AND local_part = ANY($2) AND status IN ('provisioning', 'active')",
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

/// A list was changed after the platform's last backup. `false`: it was not.
pub(crate) async fn take_over_recipients(
    step: &mut Step,
    list: Uuid,
    now: &Recipients,
    // Nothing: unknown.
    internal_only: Option<bool>,
) -> Result<bool, RecoveryError> {
    // With everybody in it, the people follow the mailboxes.
    let gone = sqlx::query!(
        "DELETE FROM mail.list_members l USING mail.mailboxes m
         WHERE l.forwarder_id = $1 AND m.id = l.mailbox_id AND m.state = 'active'
           AND NOT m.id = ANY($2)",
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
    let writers = sqlx::query!(
        "UPDATE mail.mail_forwarders SET internal_only = $2 WHERE id = $1 AND internal_only <> $2",
        list,
        internal_only
    )
    .execute(step.conn())
    .await?;
    let changes = [gone, new, outside, writers];
    Ok(changes.iter().any(|change| change.rows_affected() > 0))
}
