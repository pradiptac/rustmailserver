-- A mailbox can get another address, and the address of a deleted one can go to somebody else.

-- What the account of a mailbox is called on its mail server, before the @, once its address
-- belongs to nobody or to somebody else. As `closed_name` in crates/mail-engine/src/engine.rs.
CREATE FUNCTION mail.closed_name(mailbox uuid) RETURNS text
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE SET search_path = pg_catalog, pg_temp
RETURN 'resellermail-closed-' || mailbox::text;

ALTER TABLE mail.mailboxes
    -- The mail server is to close the mailbox and to give it its closed name. `local_part` says
    -- what it was called.
    ADD COLUMN release_requested_at timestamptz,
    -- The mail server has confirmed that, and the addresses are free. Set together with their
    -- removal from mail.addresses.
    ADD COLUMN address_free_at timestamptz,
    -- They get free only after no mail waits for them: whoever has an address when the queue
    -- tries again gets that mail.
    ADD COLUMN release_waits_for_mail boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT free_after_request CHECK (address_free_at IS NULL OR release_requested_at IS NOT NULL);

-- What a mailbox was called: accounts of a mail server from a backup are known by it, and what
-- it gets back when a deletion is taken back.
CREATE TABLE mail.former_names (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    mailbox_id uuid NOT NULL,
    domain_id uuid NOT NULL,
    customer_id uuid NOT NULL,
    local_part text NOT NULL CHECK (length(local_part) <= 64),
    -- It was only a further name.
    alias boolean NOT NULL DEFAULT false,
    -- renamed:  the mailbox got another address; the old one stayed as an alias
    -- released: free for others
    reason text NOT NULL CHECK (reason IN ('renamed', 'released')),
    until timestamptz NOT NULL DEFAULT now(),
    FOREIGN KEY (mailbox_id, domain_id, customer_id)
        REFERENCES mail.mailboxes (id, domain_id, customer_id)
);
CREATE INDEX ON mail.former_names (mailbox_id, until);
CREATE INDEX ON mail.former_names (domain_id, local_part);
CREATE INDEX ON mail.former_names (customer_id);
ALTER TABLE mail.former_names ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON mail.former_names USING (
    (SELECT identity.sees_everything())
    OR customer_id IN (SELECT customer.visible_customers()));

-- The names of a deleted mailbox are forgotten after a year, and when its customer is erased:
-- both do so by writing the ID over the address.
CREATE FUNCTION mail.forget_former_names() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM mail.former_names WHERE mailbox_id = NEW.id;
    RETURN NULL;
END
$$;
-- The version before goes on: it has no former names, so this finds nothing to do.
CREATE TRIGGER forget_former_names AFTER UPDATE OF local_part ON mail.mailboxes
    FOR EACH ROW WHEN (NEW.local_part = NEW.id::text AND NEW.status = 'deleted')
    EXECUTE FUNCTION mail.forget_former_names();

-- Existing accounts get their permanent mark from the daily visit of the worker, which writes
-- all settings and is spread over the day already. So nothing has to be changed here for it.

-- As in 0040, and whoever changes an address cannot forget lists and shared mailboxes. A mailbox
-- whose address is given away is in none of them, whatever its state is.
CREATE OR REPLACE FUNCTION mail.groups_follow() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    -- Always in the same order, so that two changes never wait for each other.
    PERFORM 1 FROM mail.mailboxes
    WHERE id IN (SELECT mailbox_id FROM mail.mailbox_members WHERE member_id = NEW.id)
    ORDER BY id FOR NO KEY UPDATE;
    UPDATE mail.mailboxes
    SET revision = revision + 1, next_run_at = now(),
        urgent = urgent OR NEW.state <> 'active' OR NEW.release_requested_at IS NOT NULL
    WHERE id IN (SELECT mailbox_id FROM mail.mailbox_members WHERE member_id = NEW.id)
        AND status IN ('provisioning', 'active');
    PERFORM 1 FROM mail.mail_forwarders
    WHERE kind = 'list' AND domain_id = NEW.domain_id AND (everyone AND NEW.kind = 'person'
        OR id IN (SELECT forwarder_id FROM mail.list_members WHERE mailbox_id = NEW.id))
    ORDER BY id FOR NO KEY UPDATE;
    UPDATE mail.mail_forwarders SET revision = revision + 1, next_run_at = now()
    WHERE kind = 'list' AND status = 'active' AND domain_id = NEW.domain_id
        AND (everyone AND NEW.kind = 'person'
             OR id IN (SELECT forwarder_id FROM mail.list_members WHERE mailbox_id = NEW.id));
    IF NEW.status = 'deleted' THEN
        DELETE FROM mail.mailbox_members WHERE NEW.id IN (member_id, mailbox_id);
        DELETE FROM mail.list_members WHERE mailbox_id = NEW.id;
    END IF;
    RETURN NULL;
END
$$;
-- The version before goes on: it changes neither the address nor the new column. The address
-- of a mailbox that is forgotten belongs to no list any more.
CREATE TRIGGER groups_follow_name AFTER UPDATE OF local_part, release_requested_at ON mail.mailboxes
    FOR EACH ROW WHEN (NEW.status <> 'deleted' AND NEW.state = OLD.state
        AND (OLD.local_part <> NEW.local_part
             OR (OLD.release_requested_at IS NULL) <> (NEW.release_requested_at IS NULL)))
    EXECUTE FUNCTION mail.groups_follow();

-- The same for the mailbox that gets the mail to unknown names. The old address stays as an alias
-- and gets that mail as well, so the domain waits until the mail server knows the new one.
CREATE FUNCTION mail.catch_all_follows_name() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE mail.domains d
    SET settings_revision = settings_revision + 1,
        next_run_at = least(next_run_at, now() + CASE WHEN NEW.release_requested_at IS NULL
                                                      THEN interval '10 seconds' ELSE '0' END)
    WHERE d.catch_all_mailbox_id = NEW.id
       OR d.main_domain_id IN (SELECT id FROM mail.domains WHERE catch_all_mailbox_id = NEW.id);
    RETURN NULL;
END
$$;
-- The version before goes on: it changes neither the address nor the new column.
CREATE TRIGGER catch_all_follows_name AFTER UPDATE OF local_part, release_requested_at ON mail.mailboxes
    FOR EACH ROW WHEN (NEW.status <> 'deleted' AND NEW.state = OLD.state
        AND (OLD.local_part <> NEW.local_part
             OR (OLD.release_requested_at IS NULL) <> (NEW.release_requested_at IS NULL)))
    EXECUTE FUNCTION mail.catch_all_follows_name();

CREATE OR REPLACE FUNCTION mail.catch_all_address(domain uuid) RETURNS text LANGUAGE sql STABLE AS $$
    SELECT a.local_part || '@' || d.name
    FROM mail.domains d
    LEFT JOIN mail.domains main ON main.id = d.main_domain_id
    JOIN mail.mailboxes m ON m.id = CASE WHEN main.id IS NULL THEN d.catch_all_mailbox_id
                                         ELSE main.catch_all_mailbox_id END
    JOIN mail.addresses a ON a.domain_id = d.id AND a.mailbox_id = m.id AND a.local_part = m.local_part
    WHERE d.id = domain AND m.status = 'active' AND m.purge_at IS NULL AND m.suspension_reason IS NULL
      AND m.release_requested_at IS NULL
$$;

CREATE OR REPLACE FUNCTION mail.recipients(forwarder uuid) RETURNS text[] LANGUAGE sql STABLE AS $$
    SELECT CASE WHEN f.kind = 'list' THEN f.passed_on || ARRAY(
        SELECT m.local_part || '@' || d.name FROM mail.mailboxes m
        JOIN mail.domains d ON d.id = m.domain_id
        WHERE m.domain_id = f.domain_id AND m.state = 'active' AND m.release_requested_at IS NULL
          AND CASE WHEN f.everyone THEN m.kind = 'person'
                   ELSE m.id IN (SELECT l.mailbox_id FROM mail.list_members l
                                 WHERE l.forwarder_id = f.id) END
        ORDER BY 1) ELSE f.passed_on END
    FROM (SELECT *, ARRAY(SELECT unnest(destinations)
                          EXCEPT SELECT unnest(mail.left_out(customer_id, destinations))
                          ORDER BY 1) AS passed_on
          FROM mail.mail_forwarders WHERE id = forwarder) f
$$;

-- Who had an address at this moment and gave it away since. An alias or first address of nobody
-- else: `null`.
CREATE FUNCTION mail.holder_before(domain uuid, name text, at timestamptz) RETURNS uuid
LANGUAGE sql STABLE AS $$
    SELECT n.mailbox_id FROM mail.former_names n
    -- A second domain has the names of its main domain.
    WHERE n.domain_id IN (SELECT domain UNION ALL SELECT d.main_domain_id FROM mail.domains d WHERE d.id = domain)
      AND n.local_part = name AND n.reason = 'released' AND n.until > at
    ORDER BY n.until LIMIT 1
$$;

-- As in 0025. A new address does not end a block, and whoever gets the address of somebody else
-- does not get his block.
CREATE OR REPLACE FUNCTION mail.keep_sending_block() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    before record;
BEGIN
    SELECT m.sending_blocked_at, m.sending_block_rank INTO before
    FROM mail.mailboxes m JOIN mail.domains d ON d.id = m.domain_id
    WHERE m.customer_id = NEW.customer_id AND m.address_free_at IS NULL
      AND (m.local_part = NEW.local_part OR m.id IN (
          SELECT n.mailbox_id FROM mail.former_names n
          WHERE n.customer_id = NEW.customer_id AND n.local_part = NEW.local_part
            AND n.reason = 'renamed'))
      AND m.status = 'deleted'
      AND d.name = (SELECT name FROM mail.domains WHERE id = NEW.domain_id)
    ORDER BY m.deleted_at DESC LIMIT 1;
    IF before.sending_blocked_at IS NOT NULL THEN
        NEW.sending_blocked_at := before.sending_blocked_at;
        NEW.sending_block_rank := before.sending_block_rank;
        NEW.password_changed_at := now();
    END IF;
    RETURN NEW;
END
$$;

-- As in 0040, with what became of the address. A closed one gets no mail.
CREATE OR REPLACE VIEW mail.mailbox_details WITH (security_invoker = true) AS
SELECT m.id, m.customer_id, m.domain_id, m.local_part || '@' || d.name AS address,
       m.display_name, m.state, m.suspension_reason, m.purge_at, m.quota_bytes, m.used_bytes,
       m.checked_at, m.missing_since, m.import_id, m.created_at, m.server_work, m.last_error,
       d.suspension_reason IS NOT NULL AS domain_suspended,
       mail.mailbox_access(m.suspension_reason,
                           m.purge_at IS NOT NULL OR m.release_requested_at IS NOT NULL, c.status,
                           c.suspension_reason, c.billing_blocked_at IS NOT NULL,
                           d.sending_since IS NOT NULL AND m.sending_blocked_at IS NULL
                               AND c.sending_blocked_at IS NULL) AS access,
       ARRAY(SELECT a.local_part || '@' || d.name FROM mail.addresses a
             WHERE a.mailbox_id = m.id AND a.alias ORDER BY a.local_part) AS aliases,
       m.allow_imap, m.allow_pop3, m.allow_manage_sieve, m.allow_sending, m.two_step,
       m.sending_blocked_at,
       -- A shared mailbox has no password that somebody else could know.
       m.kind = 'shared' OR coalesce(m.password_changed_at > m.sending_blocked_at, false)
           AS block_password_changed,
       CASE WHEN m.password_changed_at > m.password_lost_at THEN NULL
            ELSE m.password_lost_at END AS password_lost_at,
       c.sending_blocked_at AS customer_sending_blocked_at, m.kind,
       CASE WHEN m.kind = 'shared' THEN (SELECT count(*) FROM mail.mailbox_members s
                                         WHERE s.mailbox_id = m.id) END AS members,
       m.address_free_at IS NOT NULL AS address_released,
       m.release_requested_at IS NOT NULL AND m.address_free_at IS NULL AS address_releasing
FROM mail.mailboxes m
JOIN mail.domains d ON d.id = m.domain_id
JOIN customer.customers c ON c.id = m.customer_id
WHERE m.status <> 'deleted';

-- The version before goes on: it only calls these functions.
DO $do$
DECLARE
    f record;
    body text;
BEGIN
    FOR f IN SELECT * FROM (VALUES
        -- A mailbox without an address gets no mail to postmaster@.
        ('mail.wrong_contacts', $$AND m.purge_at IS NULL AND m.suspension_reason IS DISTINCT FROM 'abuse'$$,
            $$AND m.purge_at IS NULL AND m.release_requested_at IS NULL AND m.suspension_reason IS DISTINCT FROM 'abuse'$$),
        -- Times that cannot be ahead. The number of new addresses in 30 days is counted by this one.
        ('infrastructure.times_ahead', $$('mail.domains', ARRAY['mailboxes_compared_at'], 'now()', 'true', false),$$,
            $$('mail.domains', ARRAY['mailboxes_compared_at'], 'now()', 'true', false),
        ('mail.former_names', ARRAY['until'], 'now()', 'true', false),$$),
        ('infrastructure.times_ahead', $$ARRAY['checked_at', 'sending_blocked_at', 'password_changed_at']$$,
            $$ARRAY['checked_at', 'sending_blocked_at', 'password_changed_at', 'release_requested_at', 'address_free_at']$$),
        -- The version before 0.13 looks for such a mailbox under its address. It would not find
        -- it, and could neither close nor destroy it.
        ('infrastructure.unknown_before', ') x (what, how_many)',
            $$, ('mailboxes whose address was given away', (SELECT count(*) FROM mail.mailboxes
                WHERE release_requested_at IS NOT NULL AND status <> 'deleted')),
        ('new addresses of mailboxes that the mail server does not have yet', (SELECT count(*) FROM mail.mailboxes m
                WHERE m.server_work AND m.status <> 'deleted' AND m.release_requested_at IS NULL
                  AND EXISTS (SELECT 1 FROM mail.former_names n WHERE n.mailbox_id = m.id AND NOT n.alias)))
    ) x (what, how_many)$$)
    ) v(name, old, new) LOOP
        body := pg_get_functiondef(f.name::regproc);
        IF strpos(body, f.old) = 0 THEN RAISE EXCEPTION '% is another function', f.name; END IF;
        EXECUTE replace(body, f.old, f.new);
    END LOOP;
END
$do$;
