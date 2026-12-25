-- Block of sending for a whole customer, when several of its mailboxes look stolen.

ALTER TABLE customer.customers
    -- Nothing of this customer leaves: its mailboxes cannot send and its addresses do not
    -- forward. Mail still arrives, and people can sign in. Only the platform ends it.
    ADD COLUMN sending_blocked_at timestamptz;

-- Whether a forwarding address of a customer passes mail on. The automatic postmaster@ and
-- abuse@ lead to a mailbox of the same domain, so nothing leaves through them.
CREATE FUNCTION mail.customer_forwards(
    status text, reason text, sending_blocked_at timestamptz, automatic boolean
) RETURNS boolean LANGUAGE sql IMMUTABLE PARALLEL SAFE
RETURN (sending_blocked_at IS NULL OR automatic)
    AND mail.mailbox_access(NULL, false, status, reason, false, true) <> 'refused';

CREATE OR REPLACE VIEW mail.mailbox_details WITH (security_invoker = true) AS
SELECT m.id, m.customer_id, m.domain_id, m.local_part || '@' || d.name AS address,
       m.display_name, m.state, m.suspension_reason, m.purge_at, m.quota_bytes, m.used_bytes,
       m.checked_at, m.missing_since, m.import_id, m.created_at, m.server_work, m.last_error,
       d.suspension_reason IS NOT NULL AS domain_suspended,
       mail.mailbox_access(m.suspension_reason, m.purge_at IS NOT NULL, c.status,
                           c.suspension_reason, c.billing_blocked_at IS NOT NULL,
                           d.sending_since IS NOT NULL AND m.sending_blocked_at IS NULL
                               AND c.sending_blocked_at IS NULL) AS access,
       ARRAY(SELECT a.local_part || '@' || d.name FROM mail.addresses a
             WHERE a.mailbox_id = m.id AND a.alias ORDER BY a.local_part) AS aliases,
       m.allow_imap, m.allow_pop3, m.allow_manage_sieve, m.allow_sending, m.two_step,
       m.sending_blocked_at,
       coalesce(m.password_changed_at > m.sending_blocked_at, false) AS block_password_changed,
       CASE WHEN m.password_changed_at > m.password_lost_at THEN NULL
            ELSE m.password_lost_at END AS password_lost_at,
       c.sending_blocked_at AS customer_sending_blocked_at
FROM mail.mailboxes m
JOIN mail.domains d ON d.id = m.domain_id
JOIN customer.customers c ON c.id = m.customer_id
WHERE m.status <> 'deleted';

-- The version before goes on: the same trigger comes back in the next statement.
DROP TRIGGER mail_follows ON customer.customers;
-- The version before goes on: it also fires for a column that is new.
CREATE TRIGGER mail_follows
    AFTER UPDATE OF status, suspension_reason, billing_blocked_at, sending_blocked_at
    ON customer.customers
    FOR EACH ROW WHEN (OLD.status IS DISTINCT FROM NEW.status
        OR OLD.suspension_reason IS DISTINCT FROM NEW.suspension_reason
        OR (OLD.billing_blocked_at IS NULL) <> (NEW.billing_blocked_at IS NULL)
        OR (OLD.sending_blocked_at IS NULL) <> (NEW.sending_blocked_at IS NULL))
    EXECUTE FUNCTION mail.apply_customer_status();

-- A case without a mailbox can also be a block now.
-- The version before goes on: it still writes a mailbox, the rule below only asks for less.
DO $$
DECLARE
    name text;
BEGIN
    SELECT conname INTO STRICT name FROM pg_constraint
    WHERE conrelid = 'abuse.cases'::regclass AND contype = 'c'
      AND pg_get_constraintdef(oid) LIKE '%mailbox_id IS NOT NULL%';
    EXECUTE format('ALTER TABLE abuse.cases DROP CONSTRAINT %I', name);
END
$$;
-- The version before goes on: it was a part of the rule before.
ALTER TABLE abuse.cases ADD CHECK (state <> 'blocked' OR kind = 'sending');
CREATE INDEX ON abuse.case_events (at) WHERE kind = 'blocked';
