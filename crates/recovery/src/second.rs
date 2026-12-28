//! Second names of domains after the platform went back further than a mail server. The server
//! does not say that a domain is one, but each address of the main domain has its name there.
//! Done before the domains themselves, so that a name of its own finds its place.

use std::collections::{BTreeMap, BTreeSet};

use resellermail_mail_engine::is_reserved;
use uuid::Uuid;

use crate::{
    RecoveryError,
    after::{Run, Server, Step},
    mail::{Servers, local_part},
};

struct Row {
    id: Uuid,
    name: String,
    customer: Uuid,
    main: Option<Uuid>,
    status: String,
    name_in_use: bool,
}

/// What one server says, by main domain.
#[derive(Default)]
struct Seen {
    /// Its second domains.
    seconds: BTreeMap<Uuid, BTreeSet<Uuid>>,
    /// First parts of the addresses that are there.
    names: BTreeMap<Uuid, BTreeSet<String>>,
}

impl Seen {
    fn add(&mut self, main: Uuid, address: &str, seconds: impl Iterator<Item = Uuid>) {
        let name = local_part(address).to_owned();
        self.names.entry(main).or_default().insert(name);
        self.seconds.entry(main).or_default().extend(seconds);
    }
}

impl Run<'_> {
    pub(crate) async fn second_domains(&mut self, servers: &Servers) -> Result<(), RecoveryError> {
        for node in &self.situation.nodes {
            if self.situation.compare(node) != Some(Server::Newer) {
                continue;
            }
            let all = self.all;
            self.step(&format!("second_domains:{node}"), async |step| {
                let rows = rows(step, servers, node).await?;
                let seen = look(all, servers, node, &rows).await?;
                take_over(step, servers, node, rows, &seen).await
            })
            .await?;
        }
        Ok(())
    }
}

async fn rows(step: &mut Step, servers: &Servers, node: &str) -> Result<Vec<Row>, sqlx::Error> {
    let ids: Vec<Uuid> = servers
        .on(node)
        .filter_map(|found| found.domain.owner_ref)
        .collect();
    sqlx::query_as!(
        Row,
        r#"SELECT d.id, d.name, d.customer_id AS customer, d.main_domain_id AS main, d.status,
                  EXISTS (SELECT 1 FROM mail.domains o WHERE o.name = d.name AND o.id <> d.id
                          AND o.status IN ('verified', 'active', 'deleting')) AS "name_in_use!"
           FROM mail.domains d WHERE d.id = ANY($1) AND d.status IN ('pending', 'verified', 'active')
           ORDER BY d.name, d.id FOR UPDATE"#,
        &ids
    )
    .fetch_all(step.conn())
    .await
}

/// Mailboxes are asked for only where a second domain is possible.
async fn look(
    all: &crate::AfterRestore,
    servers: &Servers,
    node: &str,
    rows: &[Row],
) -> Result<Seen, RecoveryError> {
    let mut seen = Seen::default();
    let mut marks = servers.on(node).filter_map(|found| found.domain.owner_ref);
    let unknown = marks.any(|id| !rows.iter().any(|row| row.id == id));
    for found in servers.on(node) {
        let Some(id) = found.domain.owner_ref else {
            continue;
        };
        for forwarder in servers.forwarders(&found) {
            let seconds = forwarder.mirrored.iter().map(|name| name.domain.owner_ref);
            seen.add(id, &forwarder.address, seconds);
        }
        let row = rows.iter().find(|row| row.id == id);
        let several = row.is_some_and(|row| {
            let same = rows.iter().filter(|other| other.customer == row.customer);
            unknown || same.count() > 1
        });
        if several {
            let accounts = all.engine(node)?.describe_accounts(&found.own(id)).await;
            let accounts = accounts.map_err(|error| Run::unreachable(node, error))?;
            for account in accounts.iter().filter(|one| one.owner_ref.is_none()) {
                if is_reserved(&account.account.address) {
                    // Its address was given away, so it has no other names.
                    continue;
                }
                let seconds = account.settings.mirrored.iter();
                let seconds = seconds.map(|name| name.domain.owner_ref);
                seen.add(id, &account.account.address, seconds);
            }
        }
    }
    Ok(seen)
}

async fn take_over(
    step: &mut Step,
    servers: &Servers,
    node: &str,
    mut rows: Vec<Row>,
    seen: &Seen,
) -> Result<(), RecoveryError> {
    // Those that ended first, because each can be the second name of one domain only.
    for row in &mut rows {
        let (id, Some(main)) = (row.id, row.main) else {
            continue;
        };
        if seen.seconds.get(&main).is_some_and(|all| all.contains(&id)) {
            continue;
        }
        // Without an address that should have a name there, nobody can tell.
        let there: Vec<String> = seen
            .names
            .get(&main)
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        let missing = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM mail.addresses
                   WHERE domain_id = $1 AND mirrored AND local_part = ANY($2)) AS "missing!""#,
            id,
            &there
        )
        .fetch_one(step.conn())
        .await?;
        if !missing || row.status != "active" {
            continue;
        }
        // The names first, as long as it is known whose they were.
        sqlx::query!("SELECT mail.end_mirror($1)", id)
            .execute(step.conn())
            .await?;
        let of = sqlx::query_scalar!(
            "UPDATE mail.domains d SET main_domain_id = NULL, suspended_with_main = false,
                 mailboxes_compared_at = NULL, settings_revision = d.settings_revision + 1
             FROM mail.domains o WHERE d.id = $1 AND o.id = d.main_domain_id RETURNING o.name",
            id
        )
        .fetch_one(step.conn())
        .await?;
        row.main = None;
        let name = &row.name;
        let text = format!(
            "{name}: no longer a second name of {of} on {node}, so that was ended after the \
             platform's last backup. Taken over."
        );
        step.changed("second_domain_ended", ("domain", id), name, text)
            .await?;
    }
    for (main, seconds) in &seen.seconds {
        for second in seconds {
            attach(step, servers, node, &mut rows, *main, *second).await?;
        }
    }
    Ok(())
}

async fn attach(
    step: &mut Step,
    servers: &Servers,
    node: &str,
    rows: &mut [Row],
    main: Uuid,
    second: Uuid,
) -> Result<(), RecoveryError> {
    let find = |id: Uuid| rows.iter().find(|row| row.id == id);
    // The platform does not know the main domain: that is told elsewhere.
    let Some(of) = find(main) else {
        return Ok(());
    };
    let Some(row) = find(second) else {
        let there = servers
            .on(node)
            .find(|f| f.domain.owner_ref == Some(second));
        if let Some(there) = there {
            step.check(format!(
                "{} on {node}: was a second name of {}, and the platform does not know it. Its \
                 mail is refused until it is given back to its customer and made a second name \
                 again.",
                there.domain.name, of.name
            ));
        }
        return Ok(());
    };
    if row.main == Some(main) {
        return Ok(());
    }
    let has_seconds = rows.iter().any(|other| other.main == Some(second));
    let fits = row.customer == of.customer
        && row.main.is_none()
        && of.main.is_none()
        && !has_seconds
        && !(row.status == "pending" && row.name_in_use);
    let (name, of) = (row.name.clone(), of.name.clone());
    if !fits {
        step.check(format!(
            "{name} is a second name of {of} on {node}, but on the platform that does not fit. It \
             is not taken over, so mail to its names is refused. Look at both domains."
        ));
        return Ok(());
    }
    sqlx::query!(
        "UPDATE mail.domains SET main_domain_id = $2, catch_all_mailbox_id = NULL,
             settings_revision = settings_revision + 1 WHERE id = $1",
        second,
        main
    )
    .execute(step.conn())
    .await?;
    sqlx::query!("SELECT mail.mirror_domain($1)", second)
        .execute(step.conn())
        .await?;
    for row in rows.iter_mut().filter(|row| row.id == second) {
        row.main = Some(main);
    }
    let text = format!(
        "{name}: a second name of {of} on {node}, made after the platform's last backup. Taken \
         over."
    );
    step.changed("second_domain_taken_over", ("domain", second), &name, text)
        .await?;
    Ok(())
}
