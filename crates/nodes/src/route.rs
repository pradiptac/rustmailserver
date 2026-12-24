use resellermail_rbac::Db;

/// Each domain whose people can sign in, with the name of its mail server. For the
/// usage worker.
pub async fn servers_of_domains(db: &Db) -> Result<Vec<(String, String)>, sqlx::Error> {
    let mut tx = db.begin_system().await?;
    let rows = sqlx::query!(
        "SELECT d.name, n.name AS node
         FROM mail.domains d JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id
         WHERE d.status = 'active'"
    )
    .fetch_all(tx.conn())
    .await?;
    tx.commit().await?;
    Ok(rows.into_iter().map(|row| (row.name, row.node)).collect())
}
