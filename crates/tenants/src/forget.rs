//! Deletes records that are older than their time, see `docs/11-security-assessment.md`.
//! Invoices, payments and the ledger are not here: the law wants them kept. While the clock
//! may be wrong nothing goes: every statement asks `infrastructure.time_is_sure()`, those in
//! the functions of the database too.

use resellermail_rbac::Db;

/// Rows in one transaction, so that each is short.
const AT_ONCE: i32 = 5000;

/// One kind of record: how many rows went, at most [`AT_ONCE`].
#[derive(Clone, Copy, Debug)]
enum Old {
    Entries,
    SignIns,
    Emails,
    Sessions,
    Links,
    MailboxLinks,
    MailboxSessions,
    FormerAddresses,
    ApiKeys,
    SupportGrants,
    Cases,
    DeletedAddresses,
    Payers,
    Recoveries,
    Absences,
    WebhookMessages,
    WebhookSecrets,
}

const ALL: [Old; 17] = [
    Old::Entries,
    Old::SignIns,
    Old::Emails,
    Old::Sessions,
    Old::Links,
    Old::MailboxLinks,
    Old::MailboxSessions,
    Old::FormerAddresses,
    Old::ApiKeys,
    Old::SupportGrants,
    Old::Cases,
    Old::DeletedAddresses,
    Old::Payers,
    Old::Recoveries,
    Old::Absences,
    Old::WebhookMessages,
    Old::WebhookSecrets,
];

/// Does the next piece of erasing a closed customer. `false`: nobody waits.
pub async fn erase_customers(db: &Db) -> Result<bool, sqlx::Error> {
    let mut tx = db.begin_system().await?;
    let more = sqlx::query_scalar!(r#"SELECT customer.erase_step($1) AS "more!""#, AT_ONCE / 5)
        .fetch_one(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(more)
}

/// Returns how many rows went. A kind that fails does not stop the others.
pub async fn forget_old(db: &Db) -> Result<i64, sqlx::Error> {
    let mut total = 0;
    let mut problem = None;
    for old in ALL {
        loop {
            match forget(db, old).await {
                Ok(count) => {
                    total += count;
                    if count < i64::from(AT_ONCE) {
                        break;
                    }
                }
                Err(error) => {
                    tracing::error!(kind = ?old, %error, "cannot delete old records");
                    problem = Some(error);
                    break;
                }
            }
        }
    }
    problem.map_or(Ok(total), Err)
}

async fn forget(db: &Db, old: Old) -> Result<i64, sqlx::Error> {
    let mut tx = db.begin_system().await?;
    let conn = tx.conn();
    let count = match old {
        Old::Entries => {
            sqlx::query_scalar!(r#"SELECT audit.forget_entries($1) AS "n!""#, AT_ONCE)
                .fetch_one(conn)
                .await?
        }
        Old::SignIns => {
            sqlx::query_scalar!(r#"SELECT identity.forget_sign_ins($1) AS "n!""#, AT_ONCE)
                .fetch_one(conn)
                .await?
        }
        // The text of an email is gone as soon as it was sent. This is who got one, and when.
        Old::Emails => {
            sqlx::query_scalar!(
                r#"WITH gone AS (
                       DELETE FROM identity.outgoing_emails WHERE id = ANY (ARRAY(
                           SELECT o.id FROM (SELECT id, created_at FROM identity.outgoing_emails
                                             WHERE status <> 'queued' ORDER BY id LIMIT $1) o
                           WHERE o.created_at < now() - interval '1 year'
                             AND (SELECT infrastructure.time_is_sure())))
                       RETURNING 1)
                   SELECT count(*) AS "n!" FROM gone"#,
                i64::from(AT_ONCE)
            )
            .fetch_one(conn)
            .await?
        }
        // With their refresh tokens. The history of sign-ins stays longer.
        Old::Sessions => {
            sqlx::query_scalar!(
                r#"WITH old AS (
                       SELECT id FROM identity.user_sessions
                       WHERE least(coalesce(revoked_at, 'infinity'), expires_at)
                             < now() - interval '7 days'
                         AND (SELECT infrastructure.time_is_sure())
                       LIMIT $1 FOR UPDATE),
                   tokens AS (
                       DELETE FROM identity.refresh_tokens WHERE session_id IN (SELECT id FROM old)),
                   gone AS (
                       DELETE FROM identity.user_sessions WHERE id IN (SELECT id FROM old)
                       RETURNING 1)
                   SELECT count(*) AS "n!" FROM gone"#,
                i64::from(AT_ONCE)
            )
            .fetch_one(conn)
            .await?
        }
        // Invitations, forgotten passwords and new addresses.
        Old::Links => {
            sqlx::query_scalar!(
                r#"WITH gone AS (
                       DELETE FROM identity.user_tokens WHERE token_hash = ANY (ARRAY(
                           SELECT token_hash FROM identity.user_tokens
                           WHERE least(coalesce(used_at, 'infinity'), expires_at)
                                 < now() - interval '7 days'
                             AND (SELECT infrastructure.time_is_sure())
                           LIMIT $1))
                       RETURNING 1)
                   SELECT count(*) AS "n!" FROM gone"#,
                i64::from(AT_ONCE)
            )
            .fetch_one(conn)
            .await?
        }
        // The same of owners of mailboxes, and codes. The limits look back for a day.
        Old::MailboxLinks => {
            sqlx::query_scalar!(
                r#"WITH gone AS (
                       DELETE FROM mail.mailbox_links WHERE token_hash = ANY (ARRAY(
                           SELECT token_hash FROM mail.mailbox_links
                           WHERE least(coalesce(used_at, 'infinity'), expires_at)
                                 < now() - interval '7 days'
                             AND (SELECT infrastructure.time_is_sure())
                           LIMIT $1))
                       RETURNING 1)
                   SELECT count(*) AS "n!" FROM gone"#,
                i64::from(AT_ONCE)
            )
            .fetch_one(conn)
            .await?
        }
        // Owners of mailboxes on their page. Nothing else needs them once they are over.
        Old::MailboxSessions => {
            sqlx::query_scalar!(
                r#"WITH gone AS (
                       DELETE FROM mail.mailbox_sessions WHERE token_hash = ANY (ARRAY(
                           SELECT token_hash FROM mail.mailbox_sessions
                           WHERE expires_at < now() - interval '1 day'
                             AND (SELECT infrastructure.time_is_sure())
                           LIMIT $1))
                       RETURNING 1)
                   SELECT count(*) AS "n!" FROM gone"#,
                i64::from(AT_ONCE)
            )
            .fetch_one(conn)
            .await?
        }
        // Private addresses that were replaced, when the change cannot be undone any more.
        Old::FormerAddresses => {
            sqlx::query_scalar!(
                r#"WITH gone AS (
                       UPDATE mail.mailbox_recovery SET former_email = NULL, former_confirmed_at = NULL
                       WHERE mailbox_id = ANY (ARRAY(
                           SELECT mailbox_id FROM mail.mailbox_recovery
                           WHERE former_email IS NOT NULL AND usable_from < now() - interval '1 day'
                             AND (SELECT infrastructure.time_is_sure())
                           LIMIT $1))
                       RETURNING 1)
                   SELECT count(*) AS "n!" FROM gone"#,
                i64::from(AT_ONCE)
            )
            .fetch_one(conn)
            .await?
        }
        Old::ApiKeys => {
            sqlx::query_scalar!(r#"SELECT identity.forget_api_keys($1) AS "n!""#, AT_ONCE)
                .fetch_one(conn)
                .await?
        }
        Old::SupportGrants => {
            sqlx::query_scalar!(
                r#"SELECT identity.forget_support_grants($1) AS "n!""#,
                AT_ONCE
            )
            .fetch_one(conn)
            .await?
        }
        Old::Cases => {
            sqlx::query_scalar!(r#"SELECT abuse.forget_cases($1) AS "n!""#, AT_ONCE)
                .fetch_one(conn)
                .await?
        }
        Old::DeletedAddresses => {
            sqlx::query_scalar!(r#"SELECT mail.forget_deleted($1) AS "n!""#, AT_ONCE)
                .fetch_one(conn)
                .await?
        }
        Old::Payers => {
            sqlx::query_scalar!(r#"SELECT billing.forget_payers($1) AS "n!""#, AT_ONCE)
                .fetch_one(conn)
                .await?
        }
        Old::Recoveries => {
            sqlx::query_scalar!(r#"SELECT infrastructure.forget_recoveries() AS "n!""#)
                .fetch_one(conn)
                .await?
        }
        // Automatic replies: until then the text can be used again.
        Old::Absences => {
            sqlx::query_scalar!(
                r#"WITH gone AS (
                       DELETE FROM mail.mailbox_absences WHERE mailbox_id = ANY (ARRAY(
                           SELECT mailbox_id FROM mail.mailbox_absences
                           WHERE NOT enabled AND NOT on_server
                             AND ended_at < now() - interval '30 days'
                             AND (SELECT infrastructure.time_is_sure())
                           LIMIT $1))
                       RETURNING 1)
                   SELECT count(*) AS "n!" FROM gone"#,
                i64::from(AT_ONCE)
            )
            .fetch_one(conn)
            .await?
        }
        // What the selling portal was told. They hold only IDs.
        Old::WebhookMessages => {
            sqlx::query_scalar!(
                r#"WITH gone AS (
                       DELETE FROM infrastructure.webhook_messages WHERE id = ANY (ARRAY(
                           SELECT id FROM infrastructure.webhook_messages
                           WHERE finished_at < now() - interval '30 days'
                             AND (SELECT infrastructure.time_is_sure())
                           ORDER BY finished_at LIMIT $1))
                       RETURNING 1)
                   SELECT count(*) AS "n!" FROM gone"#,
                i64::from(AT_ONCE)
            )
            .fetch_one(conn)
            .await?
        }
        // It does not count since its time was over.
        Old::WebhookSecrets => {
            sqlx::query_scalar!(
                r#"WITH gone AS (
                       UPDATE infrastructure.webhook_receiver
                       SET former_secret = NULL, former_until = NULL
                       WHERE former_until < now() AND (SELECT infrastructure.time_is_sure())
                       RETURNING 1)
                   SELECT count(*) AS "n!" FROM gone"#
            )
            .fetch_one(conn)
            .await?
        }
    };
    tx.commit().await?;
    Ok(count)
}
