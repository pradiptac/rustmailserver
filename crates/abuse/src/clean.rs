use resellermail_rbac::Db;

/// Deletes what is older than its time. Returns the number of rows.
pub async fn clean_up(db: &Db) -> Result<u64, sqlx::Error> {
    let mut tx = db.begin_system().await?;
    let mut deleted = 0;
    for done in [
        sqlx::query!("DELETE FROM abuse.sending_counts WHERE hour < now() - interval '30 days'")
            .execute(tx.conn())
            .await?,
        sqlx::query!(
            "DELETE FROM abuse.sign_in_networks WHERE last_at < now() - interval '30 days'"
        )
        .execute(tx.conn())
        .await?,
        sqlx::query!("DELETE FROM abuse.seen WHERE forget_at < now()")
            .execute(tx.conn())
            .await?,
        sqlx::query!("DELETE FROM abuse.queued WHERE forget_at < now()")
            .execute(tx.conn())
            .await?,
        sqlx::query!("DELETE FROM abuse.connections WHERE forget_at < now()")
            .execute(tx.conn())
            .await?,
        sqlx::query!("DELETE FROM abuse.dmarc_days WHERE day < current_date - 90")
            .execute(tx.conn())
            .await?,
        sqlx::query!(
            "DELETE FROM abuse.blocklist_states WHERE ended_at < now() - interval '1 year'"
        )
        .execute(tx.conn())
        .await?,
    ] {
        deleted += done.rows_affected();
    }
    tx.commit().await?;
    Ok(deleted)
}
