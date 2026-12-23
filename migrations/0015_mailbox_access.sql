-- What a mailbox may be used for, and what its owner made to sign in with.

-- The choice of whoever manages the mailbox. It applies besides
-- mail.mailbox_access: whatever one of the two forbids is forbidden.
ALTER TABLE mail.mailboxes
    ADD COLUMN allow_imap boolean NOT NULL DEFAULT true,
    ADD COLUMN allow_pop3 boolean NOT NULL DEFAULT true,
    ADD COLUMN allow_manage_sieve boolean NOT NULL DEFAULT true,
    ADD COLUMN allow_sending boolean NOT NULL DEFAULT true,
    -- What the worker saw at checked_at: app passwords and API keys as
    -- {kind, description, created_at, expires_at}, never a secret.
    ADD COLUMN credentials jsonb NOT NULL DEFAULT '[]'
        CHECK (jsonb_typeof(credentials) = 'array'),
    -- Whether signing in needs a code. Unknown before the first check.
    ADD COLUMN two_step boolean,
    -- Someone wants all of them gone. Empty once they are.
    ADD COLUMN revoke_requested_at timestamptz,
    -- Goes to the mail server together with password_hash.
    ADD COLUMN remove_two_step boolean NOT NULL DEFAULT false,
    ADD CHECK (NOT remove_two_step OR password_hash IS NOT NULL);

-- Existing mailboxes keep POP3, new ones start without: a mail program with
-- POP3 usually deletes the mail on the server.
ALTER TABLE mail.mailboxes ALTER COLUMN allow_pop3 SET DEFAULT false;

CREATE OR REPLACE VIEW mail.mailbox_details WITH (security_invoker = true) AS
SELECT m.id, m.customer_id, m.domain_id, m.local_part || '@' || d.name AS address,
       m.display_name, m.state, m.suspension_reason, m.purge_at, m.quota_bytes, m.used_bytes,
       m.checked_at, m.missing_since, m.import_id, m.created_at, m.server_work, m.last_error,
       d.suspension_reason IS NOT NULL AS domain_suspended,
       mail.mailbox_access(m.suspension_reason, m.purge_at IS NOT NULL, c.status,
                           c.suspension_reason, c.billing_blocked_at IS NOT NULL,
                           d.sending_since IS NOT NULL) AS access,
       ARRAY(SELECT a.local_part || '@' || d.name FROM mail.addresses a
             WHERE a.mailbox_id = m.id AND a.alias ORDER BY a.local_part) AS aliases,
       m.allow_imap, m.allow_pop3, m.allow_manage_sieve, m.allow_sending, m.two_step
FROM mail.mailboxes m
JOIN mail.domains d ON d.id = m.domain_id
JOIN customer.customers c ON c.id = m.customer_id
WHERE m.status <> 'deleted';
