-- What a stolen password must not open: a mailbox after the restore of its mail server,
-- and the first setup of two-step sign-in.

ALTER TABLE mail.mailboxes
    -- The mail server went back to a time before the last new password, so the platform has
    -- given the mailbox one that nobody knows. It counts until somebody sets a new one.
    ADD COLUMN password_lost_at timestamptz,
    -- When the customer was told by email.
    ADD COLUMN password_lost_told_at timestamptz;
CREATE INDEX ON mail.mailboxes (customer_id)
    WHERE password_lost_at IS NOT NULL AND password_lost_told_at IS NULL;

CREATE OR REPLACE VIEW mail.mailbox_details WITH (security_invoker = true) AS
SELECT m.id, m.customer_id, m.domain_id, m.local_part || '@' || d.name AS address,
       m.display_name, m.state, m.suspension_reason, m.purge_at, m.quota_bytes, m.used_bytes,
       m.checked_at, m.missing_since, m.import_id, m.created_at, m.server_work, m.last_error,
       d.suspension_reason IS NOT NULL AS domain_suspended,
       mail.mailbox_access(m.suspension_reason, m.purge_at IS NOT NULL, c.status,
                           c.suspension_reason, c.billing_blocked_at IS NOT NULL,
                           d.sending_since IS NOT NULL AND m.sending_blocked_at IS NULL) AS access,
       ARRAY(SELECT a.local_part || '@' || d.name FROM mail.addresses a
             WHERE a.mailbox_id = m.id AND a.alias ORDER BY a.local_part) AS aliases,
       m.allow_imap, m.allow_pop3, m.allow_manage_sieve, m.allow_sending, m.two_step,
       m.sending_blocked_at,
       coalesce(m.password_changed_at > m.sending_blocked_at, false) AS block_password_changed,
       CASE WHEN m.password_changed_at > m.password_lost_at THEN NULL
            ELSE m.password_lost_at END AS password_lost_at
FROM mail.mailboxes m
JOIN mail.domains d ON d.id = m.domain_id
JOIN customer.customers c ON c.id = m.customer_id
WHERE m.status <> 'deleted';

-- The code from an email that the first setup of two-step sign-in needs. One at a time.
ALTER TABLE identity.mfa_settings
    ADD COLUMN email_code_hash bytea CHECK (length(email_code_hash) = 32),
    ADD COLUMN email_code_expires_at timestamptz,
    ADD COLUMN email_code_tries smallint NOT NULL DEFAULT 0,
    ADD CHECK ((email_code_hash IS NULL) = (email_code_expires_at IS NULL));
