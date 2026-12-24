use resellermail_rbac::SystemTx;
use uuid::Uuid;

/// Chooses the mail server for a domain that is on none yet: the one that an
/// administrator wants, else one where it can have a permanent name, else where the
/// customer has most domains already, else the one with the smallest load relative
/// to its limits. `None` if no server that is in use and answers has room.
///
/// The domain has to be stored on it in the same transaction. Until its end nobody
/// else can choose, so limits also hold with several workers.
pub async fn choose_node(
    tx: &mut SystemTx,
    customer: Uuid,
    wanted: Option<Uuid>,
) -> Result<Option<Uuid>, sqlx::Error> {
    // A statement of its own: what is counted afterwards is then current.
    sqlx::query!("SELECT id FROM infrastructure.mail_nodes ORDER BY id FOR NO KEY UPDATE")
        .fetch_all(tx.conn())
        .await?;
    sqlx::query_scalar!(
        "SELECT n.id FROM infrastructure.mail_nodes n
         JOIN infrastructure.mail_node_usage u ON u.id = n.id
         WHERE n.status = 'active' AND u.has_room AND NOT u.failing
         ORDER BY n.id IS NOT DISTINCT FROM $2::uuid DESC,
                  coalesce(n.ipv4, n.ipv6) IS NOT NULL OR NOT EXISTS (
                      SELECT FROM infrastructure.mail_zone WHERE zone IS NOT NULL) DESC,
                  (SELECT count(*) FROM mail.domains d WHERE d.customer_id = $1
                       AND d.mail_node_id = n.id AND d.status <> 'deleted') DESC,
                  u.load, u.domains, n.name
         LIMIT 1",
        customer,
        wanted
    )
    .fetch_optional(tx.conn())
    .await
}
