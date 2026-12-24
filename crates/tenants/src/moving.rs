//! While a domain is closed for its move to another mail server, nobody can
//! change it or anything in it. Blocking stays possible.

use sqlx::PgConnection;
use uuid::Uuid;

use crate::TenantError;

/// Ask after taking the lock on what is to be changed: the move takes the same
/// locks before it closes the domain.
pub async fn refuse_while_moving(conn: &mut PgConnection, domain: Uuid) -> Result<(), TenantError> {
    match until(conn, Some(domain), None).await? {
        None => Ok(()),
        Some(time) => Err(TenantError::Moving(format!(
            "This domain is being moved to another server until about {time}. Try again after that."
        ))),
    }
}

/// The same for whoever changes the customer.
pub(crate) async fn refuse_while_any_moves(
    conn: &mut PgConnection,
    customer: Uuid,
) -> Result<(), TenantError> {
    match until(conn, None, Some(customer)).await? {
        None => Ok(()),
        Some(time) => Err(TenantError::Moving(format!(
            "A domain of this customer is being moved to another server until about {time}. Try \
             again after that."
        ))),
    }
}

/// A move that takes longer than an hour is cancelled.
async fn until(
    conn: &mut PgConnection,
    domain: Option<Uuid>,
    customer: Option<Uuid>,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT to_char(greatest(moving_since + interval '1 hour', now() + interval '10 minutes')
                          AT TIME ZONE 'UTC', 'HH24:MI "UTC"') AS "until!"
           FROM mail.domains
           WHERE (id = $1 OR customer_id = $2) AND moving_since IS NOT NULL
           ORDER BY moving_since DESC LIMIT 1"#,
        domain,
        customer
    )
    .fetch_optional(conn)
    .await
}
