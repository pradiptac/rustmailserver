//! Which server holds a domain, for the gateway of the webmail.

use resellermail_rbac::Db;

/// What the gateway has to know, always from the same moment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Routes {
    /// Each domain whose people can sign in, with the name of its mail server.
    pub domains: Vec<(String, String)>,
    /// Each further address of a mailbox, with its main one. Calendars are named by that.
    pub names: Vec<(String, String)>,
    /// First addresses of the mailboxes whose phones may synchronize by ActiveSync now.
    pub phones: Vec<String>,
}

/// For the usage worker. `active_sync`: the operator offers it.
pub async fn routes(db: &Db, active_sync: bool) -> Result<Routes, sqlx::Error> {
    let mut tx = db.begin_system().await?;
    let domains = sqlx::query!(
        "SELECT d.name, n.name AS node
         FROM mail.domains d JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
         WHERE d.status = 'active'"
    )
    .fetch_all(tx.conn())
    .await?;
    let names = sqlx::query!(
        r#"SELECT a.local_part || '@' || o.name AS "name!", m.local_part || '@' || d.name AS "main!"
           FROM mail.addresses a
           JOIN mail.domains o ON o.id = a.domain_id AND o.status = 'active'
           JOIN mail.mailboxes m ON m.id = a.mailbox_id AND m.kind = 'person'
                AND m.status NOT IN ('purging', 'deleted')
           JOIN mail.domains d ON d.id = m.domain_id
           WHERE a.domain_id <> m.domain_id OR a.local_part <> m.local_part"#
    )
    .fetch_all(tx.conn())
    .await?;
    // The mail server has no right for this that could be taken away, so the gateway decides.
    // Somebody who is blocked for sending can still read, as with other programs.
    let phones = sqlx::query_scalar!(
        r#"SELECT v.address AS "address!"
           FROM customer.sign_in_rules r
           JOIN mail.mailbox_details v ON v.customer_id = r.customer_id
           WHERE $1 AND r.active_sync AND v.allow_active_sync AND v.kind = 'person'
             AND v.access IN ('full', 'no_sending')"#,
        active_sync
    )
    .fetch_all(tx.conn())
    .await?;
    tx.commit().await?;
    Ok(Routes {
        phones,
        domains: domains
            .into_iter()
            .map(|row| (row.name, row.node))
            .collect(),
        names: names.into_iter().map(|row| (row.name, row.main)).collect(),
    })
}
