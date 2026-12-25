-- Old records are deleted. The application role cannot change or delete what these
-- functions delete: only they can, only what is older than the time written in them, and
-- only a little at once, so that nobody waits for a lock. Accounting records are not here.

-- A session goes soon after its end, the reason for a visit of support stays as long as
-- the audit log.
-- The version before goes on: it always writes a session, and finds grants by it.
ALTER TABLE identity.support_grants ALTER COLUMN session_id DROP NOT NULL,
    DROP CONSTRAINT support_grants_session_id_fkey,
    ADD CONSTRAINT support_grants_session_id_fkey FOREIGN KEY (session_id)
        REFERENCES identity.user_sessions ON DELETE SET NULL;
CREATE INDEX support_grants_of_session ON identity.support_grants (session_id);
CREATE INDEX user_sessions_ended ON identity.user_sessions
    (least(coalesce(revoked_at, 'infinity'), expires_at));

-- Never more than 10,000 rows in one call.
CREATE FUNCTION audit.at_most(wanted integer) RETURNS integer
LANGUAGE sql IMMUTABLE RETURN least(greatest(wanted, 0), 10000);

-- After three years.
CREATE FUNCTION audit.forget_entries(most integer) RETURNS bigint
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    WITH gone AS (
        DELETE FROM audit.audit_logs WHERE id = ANY (ARRAY(
            SELECT id FROM audit.audit_logs WHERE created_at < now() - interval '3 years'
            ORDER BY created_at LIMIT audit.at_most(most)))
        RETURNING 1)
    SELECT count(*) FROM gone
$$;

-- After one year. IDs grow with time, so the oldest rows are found without an index on it.
CREATE FUNCTION identity.forget_sign_ins(most integer) RETURNS bigint
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    WITH gone AS (
        DELETE FROM identity.login_history WHERE id = ANY (ARRAY(
            SELECT o.id FROM (SELECT id, created_at FROM identity.login_history
                              ORDER BY id LIMIT audit.at_most(most)) o
            WHERE o.created_at < now() - interval '1 year'))
        RETURNING 1)
    SELECT count(*) FROM gone
$$;

-- One year after they ended.
CREATE FUNCTION identity.forget_api_keys(most integer) RETURNS bigint
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    WITH gone AS (
        DELETE FROM identity.api_keys WHERE id = ANY (ARRAY(
            SELECT id FROM identity.api_keys
            WHERE least(coalesce(revoked_at, 'infinity'), expires_at) < now() - interval '1 year'
            LIMIT audit.at_most(most)))
        RETURNING 1)
    SELECT count(*) FROM gone
$$;

-- After three years.
CREATE FUNCTION identity.forget_support_grants(most integer) RETURNS bigint
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    WITH gone AS (
        DELETE FROM identity.support_grants WHERE id = ANY (ARRAY(
            SELECT id FROM identity.support_grants WHERE created_at < now() - interval '3 years'
            LIMIT audit.at_most(most)))
        RETURNING 1)
    SELECT count(*) FROM gone
$$;

-- Three years after they were closed, with their history.
CREATE FUNCTION abuse.forget_cases(most integer) RETURNS bigint
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    old uuid[] := ARRAY(SELECT id FROM abuse.cases
                        WHERE state = 'closed' AND closed_at < now() - interval '3 years'
                        LIMIT audit.at_most(most) FOR UPDATE);
BEGIN
    DELETE FROM abuse.case_events WHERE case_id = ANY (old);
    DELETE FROM abuse.cases WHERE id = ANY (old);
    RETURN cardinality(old);
END
$$;

-- One year after the deletion, names and addresses go. The rows stay, because usage and
-- cases belong to them. An address with an open case about it is still needed.
CREATE INDEX mailboxes_to_forget ON mail.mailboxes (deleted_at)
    WHERE status = 'deleted' AND local_part <> id::text;
CREATE INDEX mail_forwarders_to_forget ON mail.mail_forwarders (deleted_at)
    WHERE status = 'deleted' AND local_part <> id::text;
CREATE FUNCTION mail.forget_deleted(most integer) RETURNS bigint
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    WITH boxes AS (
        UPDATE mail.mailboxes SET local_part = id::text, display_name = NULL, credentials = '[]'
        WHERE id = ANY (ARRAY(
            SELECT m.id FROM mail.mailboxes m
            WHERE m.status = 'deleted' AND m.local_part <> m.id::text
              AND m.deleted_at < now() - interval '1 year'
              AND NOT EXISTS (SELECT 1 FROM abuse.cases k
                              WHERE k.mailbox_id = m.id AND k.state <> 'closed')
            LIMIT audit.at_most(most)))
        RETURNING 1),
    forwarders AS (
        UPDATE mail.mail_forwarders SET local_part = id::text, destinations = '{deleted}',
            automatic = false
        WHERE id = ANY (ARRAY(
            SELECT f.id FROM mail.mail_forwarders f
            WHERE f.status = 'deleted' AND f.local_part <> f.id::text
              AND f.deleted_at < now() - interval '1 year'
            LIMIT audit.at_most(most)))
        RETURNING 1)
    SELECT greatest((SELECT count(*) FROM boxes), (SELECT count(*) FROM forwarders))
$$;

-- What the payment provider sent has the email address and the phone number of whoever
-- paid. Our payments have none of that and stay.
CREATE INDEX payment_webhooks_to_forget ON billing.payment_webhooks (processed_at)
    WHERE body <> '{}';
CREATE FUNCTION billing.forget_payers(most integer) RETURNS bigint
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    WITH gone AS (
        UPDATE billing.payment_webhooks SET body = '{}' WHERE id = ANY (ARRAY(
            SELECT id FROM billing.payment_webhooks
            WHERE body <> '{}' AND processed_at < now() - interval '1 year'
            LIMIT audit.at_most(most)))
        RETURNING 1)
    SELECT count(*) FROM gone
$$;

-- The addresses in the reports of a restore.
CREATE FUNCTION infrastructure.forget_recoveries() RETURNS bigint
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    WITH gone AS (
        UPDATE infrastructure.recovery_steps s SET report = '[]'
        FROM infrastructure.recoveries r
        WHERE r.id = s.recovery_id AND r.finished_at < now() - interval '1 year'
          AND s.report <> '[]'
        RETURNING 1)
    SELECT count(*) FROM gone
$$;

REVOKE EXECUTE ON FUNCTION audit.forget_entries, identity.forget_sign_ins,
    identity.forget_api_keys, identity.forget_support_grants, abuse.forget_cases,
    mail.forget_deleted, billing.forget_payers, infrastructure.forget_recoveries FROM PUBLIC;
GRANT EXECUTE ON FUNCTION audit.forget_entries, identity.forget_sign_ins,
    identity.forget_api_keys, identity.forget_support_grants, abuse.forget_cases,
    mail.forget_deleted, billing.forget_payers, infrastructure.forget_recoveries TO platform_app;

-- Read every hour by the clean-up.
CREATE INDEX ON abuse.dmarc_days (day);
