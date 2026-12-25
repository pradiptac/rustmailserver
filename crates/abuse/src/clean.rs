use resellermail_rbac::Db;

/// Rows in one transaction, so that each is short.
const AT_ONCE: i64 = 10_000;

/// Deletes the rows of a table for which the condition is true, a few at a time.
macro_rules! delete_old {
    ($db:expr, $deleted:expr, $table:literal, $old:literal) => {
        loop {
            let mut tx = $db.begin_system().await?;
            let done = sqlx::query!(
                "DELETE FROM "
                    + $table
                    + " WHERE ctid = ANY (ARRAY(SELECT ctid FROM "
                    + $table
                    + " WHERE "
                    + $old
                    // Never while the clock may be wrong.
                    + " AND (SELECT infrastructure.time_is_sure()) LIMIT $1))",
                AT_ONCE
            )
            .execute(tx.conn())
            .await?;
            tx.commit().await?;
            $deleted += done.rows_affected();
            if done.rows_affected() < AT_ONCE.unsigned_abs() {
                break;
            }
        }
    };
}

/// Deletes what is older than its time. Returns the number of rows.
pub async fn clean_up(db: &Db) -> Result<u64, sqlx::Error> {
    let mut deleted = 0;
    delete_old!(
        db,
        deleted,
        "abuse.sending_counts",
        "hour < now() - interval '30 days'"
    );
    delete_old!(
        db,
        deleted,
        "abuse.sign_in_networks",
        "last_at < now() - interval '30 days'"
    );
    delete_old!(db, deleted, "abuse.seen", "forget_at < now()");
    delete_old!(db, deleted, "abuse.queued", "forget_at < now()");
    delete_old!(db, deleted, "abuse.connections", "forget_at < now()");
    delete_old!(db, deleted, "abuse.dmarc_days", "day < current_date - 90");
    delete_old!(
        db,
        deleted,
        "abuse.blocklist_states",
        "ended_at < now() - interval '1 year'"
    );
    Ok(deleted)
}
