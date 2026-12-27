//! What happens to imports by time and by the MX record, and what customers hear about it.

use resellermail_audit::{Action, Event};
use resellermail_core::CustomerId;
use resellermail_notifications::QueueError;
use resellermail_rbac::{SystemTx, Tenant};
use serde_json::json;
use uuid::Uuid;

use crate::{
    DAYS_AFTER_REFUSAL, DAYS_AFTER_SWITCH, DAYS_OF_PASSWORD, DAYS_TO_ASK_AGAIN,
    emails::{Notice, Unhappy, tell},
    work::Worker,
};

/// Rows that are forgotten in one go.
const PIECES: i32 = 5000;

/// Goes on only if a person does something.
pub(crate) const FOR_A_PERSON: [&str; 20] = [
    "folders_unread",
    "sign_in_refused",
    "app_password_needed",
    "switched_off",
    "no_sign_in_method",
    "address_invalid",
    "address_refused",
    "certificate",
    "no_encryption",
    "all_mail_hidden",
    "password_gone",
    "password_other_server",
    "microsoft_consent",
    "microsoft_permission",
    "microsoft_domain",
    "mailbox_full",
    "encrypted_mailbox",
    "mailbox_deleted",
    "blocked",
    "too_much",
];

struct Job {
    id: Uuid,
    customer_id: Uuid,
    domain: String,
}

impl Worker {
    /// Repeat it a few times a minute. `true` if there is more to do at once.
    pub async fn look_after(&self) -> Result<bool, QueueError> {
        let mut tx = self.db.begin_system().await?;
        delete_passwords(&mut tx).await?;
        see_mx(&mut tx).await?;
        end_by_time(&mut tx).await?;
        tx.commit().await?;
        self.ready_to_switch().await?;
        self.needs_you().await?;
        self.passwords_end().await?;
        self.end_jobs().await?;
        let mut tx = self.db.begin_system().await?;
        let more = sqlx::query_scalar!(
            r#"SELECT CASE WHEN infrastructure.time_is_sure() THEN imports.forget($1)
                           ELSE false END AS "more!""#,
            PIECES
        )
        .fetch_one(tx.conn())
        .await?;
        tx.commit().await?;
        Ok(more)
    }

    async fn tell(&self, tx: &mut SystemTx, job: &Job, notice: &Notice) -> Result<(), QueueError> {
        let parts = self.parts();
        tell(
            tx.conn(),
            &parts.emails,
            &parts.portals,
            job.customer_id,
            (job.id, &job.domain),
            notice,
        )
        .await
    }

    /// Everything old is here, so the MX record can be changed.
    async fn ready_to_switch(&self) -> Result<(), QueueError> {
        let mut tx = self.db.begin_system().await?;
        // Those that need a person do not keep the others waiting.
        let ready = sqlx::query!(
            r#"UPDATE imports.jobs j SET state = 'waiting_for_mx', told_switch_at = now()
             FROM mail.domains d, imports.jobs before
             WHERE d.id = j.domain_id AND before.id = j.id AND j.state = 'running'
               AND j.switched_at IS NULL AND NOT imports.stopped()
               AND EXISTS (SELECT 1 FROM imports.mailboxes i
                           WHERE i.job_id = j.id AND i.ended_at IS NULL AND i.rounds > 0)
               AND NOT EXISTS (SELECT 1 FROM imports.mailboxes i
                               WHERE i.job_id = j.id AND i.ended_at IS NULL AND i.rounds = 0
                                 AND i.state IN ('running', 'checking') AND i.refused_at IS NULL
                                 -- Its server never answered, and perhaps never will.
                                 AND NOT (i.state = 'checking' AND i.failures >= 3)
                                 AND (i.problem IS NULL OR NOT (i.problem = ANY($1))))
             RETURNING j.id, j.customer_id, d.name AS domain, j.hold_days,
                       before.told_switch_at IS NOT NULL AS "told!",
                       EXISTS (SELECT 1 FROM imports.mailboxes i WHERE i.job_id = j.id AND i.rounds > 0
                               AND (i.failed_messages > 0 OR i.problem IS NOT NULL)) AS "partly!""#,
            &FOR_A_PERSON.map(str::to_owned)
        )
        .fetch_all(tx.conn())
        .await?;
        for ready in ready.into_iter().filter(|ready| !ready.told) {
            let job = Job {
                id: ready.id,
                customer_id: ready.customer_id,
                domain: ready.domain,
            };
            let missing = sqlx::query_as!(
                Unhappy,
                r#"SELECT m.local_part || '@' || d.name AS "address!",
                          coalesce(i.problem, 'incomplete') AS "problem!"
                   FROM imports.mailboxes i JOIN mail.mailboxes m ON m.id = i.mailbox_id
                   JOIN mail.domains d ON d.id = m.domain_id
                   WHERE i.job_id = $1 AND i.rounds = 0 AND i.ended_at IS NULL ORDER BY 1"#,
                job.id
            )
            .fetch_all(tx.conn())
            .await?;
            let notice = Notice::ReadyToSwitch {
                hold_days: ready.hold_days,
                partly: ready.partly,
                missing,
            };
            self.tell(&mut tx, &job, &notice).await?;
            tracing::info!(import = %job.id, "everything old is here");
        }
        tx.commit().await?;
        Ok(())
    }

    /// At most one message an hour for an import, and one for each mailbox and problem.
    async fn needs_you(&self) -> Result<(), QueueError> {
        let mut tx = self.db.begin_system().await?;
        let jobs = sqlx::query_as!(
            Job,
            "SELECT j.id, j.customer_id, d.name AS domain
             FROM imports.jobs j JOIN mail.domains d ON d.id = j.domain_id
             WHERE j.ended_at IS NULL AND j.state <> 'checking'
               AND EXISTS (SELECT 1 FROM imports.mailboxes i WHERE i.job_id = j.id
                           AND i.ended_at IS NULL AND i.told_at IS NULL AND i.problem = ANY($1)
                           AND i.state <> 'checking')
               AND NOT EXISTS (SELECT 1 FROM imports.mailboxes i WHERE i.job_id = j.id
                               AND i.told_at > now() - interval '1 hour')
             ORDER BY j.id LIMIT 100 FOR UPDATE OF j SKIP LOCKED",
            &FOR_A_PERSON.map(str::to_owned)
        )
        .fetch_all(tx.conn())
        .await?;
        for job in jobs {
            let unhappy = sqlx::query_as!(
                Unhappy,
                r#"WITH told AS (
                     UPDATE imports.mailboxes SET told_at = now()
                     WHERE job_id = $1 AND ended_at IS NULL AND told_at IS NULL
                       AND state <> 'checking' AND problem = ANY($2)
                     RETURNING mailbox_id, problem)
                 SELECT m.local_part || '@' || d.name AS "address!", t.problem AS "problem!"
                 FROM told t JOIN mail.mailboxes m ON m.id = t.mailbox_id
                 JOIN mail.domains d ON d.id = m.domain_id ORDER BY 1"#,
                job.id,
                &FOR_A_PERSON.map(str::to_owned)
            )
            .fetch_all(tx.conn())
            .await?;
            self.tell(&mut tx, &job, &Notice::NeedsYou(unhappy)).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// In good time: without a password an import of many days would stand still.
    async fn passwords_end(&self) -> Result<(), QueueError> {
        let mut tx = self.db.begin_system().await?;
        let found = sqlx::query!(
            r#"WITH told AS (
                 UPDATE imports.mailboxes SET password_told_at = now()
                 WHERE ended_at IS NULL AND state <> 'checking' AND password_sealed IS NOT NULL
                   AND refused_at IS NULL AND password_told_at IS NULL
                   AND password_at < now() - make_interval(days => $1)
                   AND (SELECT infrastructure.time_is_sure())
                 RETURNING job_id, mailbox_id)
             SELECT j.id, j.customer_id, d.name AS domain,
                    array_agg(m.local_part || '@' || d.name ORDER BY m.local_part) AS "addresses!"
             FROM told t JOIN imports.jobs j ON j.id = t.job_id
             JOIN mail.mailboxes m ON m.id = t.mailbox_id JOIN mail.domains d ON d.id = m.domain_id
             GROUP BY j.id, d.name ORDER BY j.id"#,
            DAYS_OF_PASSWORD - DAYS_TO_ASK_AGAIN
        )
        .fetch_all(tx.conn())
        .await?;
        for row in found {
            let job = Job {
                id: row.id,
                customer_id: row.customer_id,
                domain: row.domain,
            };
            let notice = Notice::PasswordsEnd(row.addresses);
            self.tell(&mut tx, &job, &notice).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn end_jobs(&self) -> Result<(), QueueError> {
        let mut tx = self.db.begin_system().await?;
        let ended = sqlx::query_as!(
            Job,
            "UPDATE imports.jobs j SET state = 'ended', ended_at = now()
             FROM mail.domains d
             WHERE d.id = j.domain_id AND j.ended_at IS NULL
               AND (j.state <> 'checking' OR d.status = 'deleted')
               AND NOT EXISTS (SELECT 1 FROM imports.mailboxes i
                               WHERE i.job_id = j.id AND i.ended_at IS NULL)
             RETURNING j.id, j.customer_id, d.name AS domain",
        )
        .fetch_all(tx.conn())
        .await?;
        for job in ended {
            let counts = sqlx::query!(
                r#"SELECT coalesce(sum(copied_messages), 0)::bigint AS "messages!",
                          coalesce(sum(failed_messages), 0)::bigint AS "failed!",
                          count(*) FILTER (WHERE state = 'ended') AS "ended!"
                   FROM imports.mailboxes WHERE job_id = $1"#,
                job.id
            )
            .fetch_one(tx.conn())
            .await?;
            let unhappy = sqlx::query_as!(
                Unhappy,
                r#"SELECT m.local_part || '@' || d.name AS "address!", i.problem AS "problem!"
                   FROM imports.mailboxes i JOIN mail.mailboxes m ON m.id = i.mailbox_id
                   JOIN mail.domains d ON d.id = m.domain_id
                   WHERE i.job_id = $1 AND i.problem IS NOT NULL AND i.state = 'ended'
                   ORDER BY 1"#,
                job.id
            )
            .fetch_all(tx.conn())
            .await?;
            let detail = json!({"messages": counts.messages, "failed": counts.failed,
                "incomplete": unhappy.len()});
            // Whoever stopped or deleted all of them knows it.
            if counts.ended > 0 {
                let notice = Notice::Ended {
                    messages: counts.messages,
                    failed: counts.failed,
                    unhappy,
                };
                self.tell(&mut tx, &job, &notice).await?;
            }
            let event = Event {
                action: Action::MailImportEnded,
                actor: None,
                resource: ("mail_import", job.id),
                tenant: Tenant::Customer(CustomerId::from_uuid(job.customer_id)),
                client: None,
                detail,
            };
            resellermail_audit::record(tx.conn(), event).await?;
            tracing::info!(import = %job.id, "import ended");
        }
        tx.commit().await?;
        Ok(())
    }
}

/// While the clock may be wrong, nobody loses a password by its age.
async fn delete_passwords(tx: &mut SystemTx) -> Result<(), sqlx::Error> {
    let deleted = sqlx::query!(
        "UPDATE imports.mailboxes SET password_sealed = NULL, problem = 'password_gone',
             told_at = CASE WHEN refused_at IS NULL THEN NULL ELSE told_at END
         WHERE ended_at IS NULL AND password_sealed IS NOT NULL
           AND (refused_at < now() - make_interval(days => $1)
                OR password_at < now() - make_interval(days => $2))
           AND (SELECT infrastructure.time_is_sure())",
        DAYS_AFTER_REFUSAL,
        DAYS_OF_PASSWORD
    )
    .execute(tx.conn())
    .await?
    .rows_affected();
    if deleted > 0 {
        tracing::info!(deleted, "old passwords of imports deleted");
    }
    Ok(())
}

/// New mail arrives here now, so nothing has to wait any more.
async fn see_mx(tx: &mut SystemTx) -> Result<(), sqlx::Error> {
    let switched = sqlx::query_scalar!(
        "UPDATE imports.jobs j SET switched_at = now(), state = 'running'
         WHERE j.state IN ('running', 'waiting_for_mx') AND j.switched_at IS NULL
           AND EXISTS (SELECT 1 FROM mail.domain_dns_records r WHERE r.domain_id = j.domain_id
                       AND r.purpose = 'mx' AND r.state = 'verified')
         RETURNING j.id"
    )
    .fetch_all(tx.conn())
    .await?;
    hurry(tx, &switched, false).await
}

/// Those that wait for their next round. Those that wait because of a problem only if `all`.
async fn hurry(tx: &mut SystemTx, jobs: &[Uuid], all: bool) -> Result<(), sqlx::Error> {
    if jobs.is_empty() {
        return Ok(());
    }
    sqlx::query!(
        "UPDATE imports.mailboxes SET next_run_at = now()
         WHERE job_id = ANY($1) AND ended_at IS NULL
           AND ($2 OR problem IS NULL OR problem = 'folders_unread')",
        jobs,
        all
    )
    .execute(tx.conn())
    .await
    .map(drop)
}

async fn end_by_time(tx: &mut SystemTx) -> Result<(), sqlx::Error> {
    // Not while the first round of a mailbox goes on: some providers hand out 2 GB a day, and
    // a large mailbox needs weeks. It goes on as long as nothing but time or ourselves is in the
    // way, or something came in the last days. Whoever is asked for a password again has time to
    // enter it.
    let last = sqlx::query_scalar!(
        "UPDATE imports.jobs j SET state = 'finishing', finish_requested_at = now()
         WHERE state = 'running' AND switched_at < now() - make_interval(days => $1)
           AND finish_requested_at IS NULL AND (SELECT infrastructure.time_is_sure())
           AND NOT EXISTS (SELECT 1 FROM imports.mailboxes i
               WHERE i.job_id = j.id AND i.state = 'running' AND i.rounds = 0 AND i.refused_at IS NULL
                 AND CASE
                     WHEN i.password_sealed IS NULL AND j.microsoft_tenant IS NULL
                         THEN i.password_at > now() - make_interval(days => $2)
                     WHEN i.problem = 'folder_refused' OR i.problem = ANY($3) THEN false
                     ELSE i.problem IS NULL
                         OR i.problem IN ('provider_limit', 'mail_server', 'domain_moving', 'suspended')
                         OR EXISTS (SELECT 1 FROM imports.batches b WHERE b.import_mailbox_id = i.id
                                    AND b.done_at > now() - interval '3 days') END)
         RETURNING id",
        DAYS_AFTER_SWITCH,
        DAYS_OF_PASSWORD + DAYS_AFTER_SWITCH,
        &FOR_A_PERSON.map(str::to_owned)
    )
    .fetch_all(tx.conn())
    .await?;
    hurry(tx, &last, true).await?;
    // Those that cannot make the last round: nobody can, or nothing came for a day. What is
    // the matter stays with them and goes into the last email.
    sqlx::query!(
        "UPDATE imports.mailboxes i SET state = 'ended', ended_at = now(), password_sealed = NULL,
             problem = coalesce(i.problem, 'incomplete')
         FROM imports.jobs j, LATERAL (VALUES (interval '1 day'), (interval '3 days')) patience (long)
         WHERE j.id = i.job_id AND j.state = 'finishing' AND i.ended_at IS NULL
           AND (patience.long = interval '3 days')
               = (i.problem IS NOT DISTINCT FROM 'provider_limit')
           AND (i.leased_until IS NULL OR i.leased_until <= now())
           AND (i.refused_at IS NOT NULL OR i.state = 'ready'
                OR i.state = 'checking' AND i.failures >= 3
                OR i.password_sealed IS NULL AND j.microsoft_tenant IS NULL
                -- A provider with a limit for each day may need more than one.
                OR j.finish_requested_at < now() - patience.long
                   AND NOT EXISTS (SELECT 1 FROM imports.batches b WHERE b.import_mailbox_id = i.id
                                   AND b.done_at > now() - patience.long)
                   AND (SELECT infrastructure.time_is_sure()))"
    )
    .execute(tx.conn())
    .await
    .map(drop)
}
