-- Everyday work with users, the part that several others stand on. All additions: the version
-- before goes on without knowing them.

-- Links and codes for owners of mailboxes, who have no account in a portal. Only hashes.
-- The version before goes on: the table is new.
CREATE TABLE mail.mailbox_links (
    token_hash bytea PRIMARY KEY CHECK (length(token_hash) = 32),
    mailbox_id uuid NOT NULL REFERENCES mail.mailboxes,
    customer_id uuid NOT NULL REFERENCES customer.customers,
    -- invite:  choose a password; from an administrator
    -- code:    forgotten password; token_hash is that of the browser that asked
    -- reset:   what a right code is exchanged for
    -- address: sent into the mailbox, to name an outside address
    -- confirm: sent to the new outside address
    -- undo:    sent to the outside address from before
    purpose text NOT NULL CHECK (purpose IN ('invite', 'code', 'reset', 'address', 'confirm', 'undo')),
    -- Where it was sent, if that matters when it is used.
    email text CHECK (length(email) <= 320),
    code_hash bytea CHECK (length(code_hash) = 32),
    tries smallint NOT NULL DEFAULT 0,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    used_at timestamptz,
    CHECK ((purpose = 'code') = (code_hash IS NOT NULL))
);
CREATE INDEX ON mail.mailbox_links (mailbox_id, purpose, created_at);
CREATE INDEX ON mail.mailbox_links (customer_id);

ALTER TABLE mail.mailbox_links ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
-- Nobody with a tenant has a reason to read these, not even hashes. What people may see of an
-- invitation is in mail.mailboxes.
CREATE POLICY scope ON mail.mailbox_links USING ((SELECT identity.sees_everything()));

-- Emails to owners of mailboxes. `user_id` stays empty for them, so the erasure needs this.
-- The version before goes on: it never reads the column.
ALTER TABLE identity.outgoing_emails ADD COLUMN customer_id uuid;
CREATE INDEX outgoing_emails_owners ON identity.outgoing_emails (customer_id)
    WHERE customer_id IS NOT NULL;

-- The version before goes on: it only calls this function, which erases more.
DO $do$
DECLARE
    anchor constant text := 'people := ARRAY(SELECT id FROM identity.users WHERE customer_id = of.id);';
    body text := pg_get_functiondef('customer.erase_step'::regproc);
BEGIN
    IF strpos(body, anchor) = 0 THEN RAISE EXCEPTION 'customer.erase_step is another function'; END IF;
    EXECUTE replace(body, anchor, $$DELETE FROM mail.mailbox_links WHERE token_hash = ANY (ARRAY(
        SELECT token_hash FROM mail.mailbox_links WHERE customer_id = of.id LIMIT pieces));
    IF FOUND THEN RETURN true; END IF;
    DELETE FROM identity.outgoing_emails WHERE id = ANY (ARRAY(
        SELECT id FROM identity.outgoing_emails WHERE customer_id = of.id LIMIT pieces));
    IF FOUND THEN RETURN true; END IF;

    $$ || anchor);
END
$do$;
