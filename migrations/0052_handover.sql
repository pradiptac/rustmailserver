-- The mailbox of somebody who has left goes to colleagues: it is closed, a shared mailbox gets its
-- address, and if wanted a copy of its old mail.

CREATE TABLE mail.handovers (
    -- Of the person. It stays closed, with all its mail.
    mailbox_id uuid PRIMARY KEY,
    shared_id uuid NOT NULL UNIQUE,
    domain_id uuid NOT NULL,
    customer_id uuid NOT NULL,
    requested_at timestamptz NOT NULL DEFAULT now(),
    -- The shared mailbox has the address. Until then the mail server does not get it.
    address_moved_at timestamptz,
    -- Taken back, but the mail server may still have the mailbox open for the copy. The row goes
    -- once it is closed.
    undone_at timestamptz,
    -- What the folder with the copy is called.
    folder text NOT NULL CHECK (length(folder) BETWEEN 1 AND 200),
    old_mail text NOT NULL CHECK (old_mail IN ('none', 'waiting', 'copying', 'done', 'failed')),
    -- Why it failed, in one word.
    problem text CHECK (problem ~ '^[a-z][a-z0-9_]{0,49}$'),
    -- All mail that arrived up to this second is copied. A batch never ends within a second. What
    -- comes after it may be there or not: it is always compared.
    reached_at timestamptz,
    copied bigint NOT NULL DEFAULT 0 CHECK (copied >= 0),
    refused bigint NOT NULL DEFAULT 0 CHECK (refused >= 0),
    total bigint CHECK (total >= 0),
    -- Encrypted for the person, so that colleagues cannot read them.
    unreadable bigint CHECK (unreadable >= 0),
    finished_at timestamptz,
    -- Written before the mail server opens the mailbox for the copy, and taken away after it has
    -- closed it. Meanwhile no other work touches the mailbox there.
    open_there boolean NOT NULL DEFAULT false,
    -- The password of the person was replaced by one that nobody knows.
    password_gone boolean NOT NULL DEFAULT false,
    next_run_at timestamptz NOT NULL DEFAULT now(),
    leased_until timestamptz,
    failures smallint NOT NULL DEFAULT 0,
    last_error text CHECK (length(last_error) <= 50),
    FOREIGN KEY (mailbox_id, domain_id, customer_id) REFERENCES mail.mailboxes (id, domain_id, customer_id),
    FOREIGN KEY (shared_id, domain_id, customer_id) REFERENCES mail.mailboxes (id, domain_id, customer_id),
    CHECK (mailbox_id <> shared_id),
    CHECK ((old_mail = 'failed') = (problem IS NOT NULL))
);
CREATE INDEX ON mail.handovers (customer_id);
CREATE INDEX ON mail.handovers (domain_id);
CREATE INDEX ON mail.handovers (next_run_at) WHERE open_there OR old_mail IN ('waiting', 'copying');
ALTER TABLE mail.handovers ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON mail.handovers USING (
    (SELECT identity.sees_everything())
    OR customer_id IN (SELECT customer.visible_customers()));

-- What the portal shows of it. NULL: not handed over.
CREATE FUNCTION mail.handed_over(mailbox uuid) RETURNS jsonb LANGUAGE sql STABLE AS $$
    SELECT jsonb_build_object('to', h.shared_id, 'address', s.local_part || '@' || d.name,
        'at', h.requested_at, 'old_mail', h.old_mail, 'old_mail_problem', h.problem,
        'copied', CASE WHEN h.total IS NOT NULL THEN h.copied END, 'total', h.total,
        'unreadable', h.unreadable)
    FROM mail.handovers h
    JOIN mail.mailboxes s ON s.id = h.shared_id
    JOIN mail.domains d ON d.id = s.domain_id
    WHERE h.mailbox_id = mailbox AND h.undone_at IS NULL
$$;

-- Whether old mail can be copied now.
-- go:   yes
-- wait: later, by itself: the mail server does not have everything yet, somebody is suspended, or
--       the domain is about to close for its move
-- over: never, because the shared mailbox is deleted
CREATE FUNCTION mail.copy_of_old_mail(mailbox uuid) RETURNS text LANGUAGE sql STABLE AS $$
    SELECT CASE
        WHEN s.status IN ('purging', 'deleted') OR s.purge_at IS NOT NULL
            OR s.release_requested_at IS NOT NULL THEN 'over'
        WHEN h.address_moved_at IS NULL OR m.address_free_at IS NULL OR m.engine_id IS NULL
            OR m.status <> 'active' OR s.engine_id IS NULL OR s.state <> 'active'
            OR v.access NOT IN ('full', 'no_sending')
            OR d.status <> 'active' OR d.moving_since IS NOT NULL
            OR EXISTS (SELECT 1 FROM infrastructure.mail_moves x
                       WHERE x.domain_id = d.id AND x.ended_at IS NULL AND x.opened_at IS NULL
                         AND x.close_at <= now()) THEN 'wait'
        ELSE 'go' END
    FROM mail.handovers h
    JOIN mail.mailboxes m ON m.id = h.mailbox_id
    JOIN mail.mailboxes s ON s.id = h.shared_id
    JOIN mail.domains d ON d.id = h.domain_id
    LEFT JOIN mail.mailbox_details v ON v.id = s.id
    WHERE h.mailbox_id = mailbox
$$;

-- Whether the mail to the address of a mailbox arrives in it. For a moment after a hand-over is
-- taken back, the mail server still has the address at the shared mailbox.
CREATE FUNCTION mail.gets_own_mail(mailbox uuid) RETURNS boolean
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp AS $$
    SELECT m.release_requested_at IS NULL AND NOT EXISTS (
        SELECT 1 FROM mail.addresses a
        JOIN mail.former_names n ON n.domain_id = a.domain_id AND n.local_part = a.local_part
        JOIN mail.mailboxes s ON s.id = n.mailbox_id
        WHERE a.mailbox_id = m.id AND n.mailbox_id <> m.id AND n.reason = 'released'
          AND s.release_requested_at IS NULL AND s.server_work AND s.status <> 'deleted')
    FROM mail.mailboxes m WHERE m.id = mailbox
$$;

-- Nothing is left to take back or to copy once the mailbox of the person is destroyed.
CREATE FUNCTION mail.forget_handover() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM mail.handovers WHERE mailbox_id = NEW.id;
    RETURN NULL;
END
$$;
-- The version before goes on: it has no hand-overs, so this finds nothing to do.
CREATE TRIGGER forget_handover AFTER UPDATE OF status ON mail.mailboxes
    FOR EACH ROW WHEN (NEW.status = 'deleted' AND OLD.status <> 'deleted' AND NEW.kind = 'person')
    EXECUTE FUNCTION mail.forget_handover();

-- The version before goes on: it only calls these functions.
DO $do$
DECLARE
    f record;
    body text;
BEGIN
    FOR f IN SELECT * FROM (VALUES
        ('infrastructure.times_ahead', $$('mail.mail_forwarders', 'now() + interval ''2 days''', 'status = ''active'''),$$,
            $$('mail.mail_forwarders', 'now() + interval ''2 days''', 'status = ''active'''),
        ('mail.handovers', 'now() + interval ''1 day''', 'true'),$$),
        ('infrastructure.times_ahead', $$('mail.mail_forwarders', 'status <> ''deleted'''),$$,
            $$('mail.mail_forwarders', 'status <> ''deleted'''), ('mail.handovers', 'true'),$$),
        ('infrastructure.times_ahead', $$('mail.domains', ARRAY['mailboxes_compared_at'], 'now()', 'true', false),$$,
            $$('mail.domains', ARRAY['mailboxes_compared_at'], 'now()', 'true', false),
        ('mail.handovers', ARRAY['finished_at'], 'now()', 'true', false),$$),
        -- The person is gone from the platform, and so is the name of the folder.
        ('customer.erase_step', 'people := ARRAY(SELECT id FROM identity.users WHERE customer_id = of.id);',
            $$DELETE FROM mail.handovers WHERE customer_id = of.id;
    people := ARRAY(SELECT id FROM identity.users WHERE customer_id = of.id);$$),
        -- A link into the mailbox would arrive at the colleagues, who could name an address of
        -- their own with it. An invitation goes to the address that an administrator chose.
        ('mail.password_refused', $$WHEN invited_at IS NULL AND NOT c.mailbox_password_help THEN 'off'$$,
            $$WHEN invited_at IS NULL AND NOT mail.gets_own_mail(m.id) THEN 'closed'
            WHEN invited_at IS NULL AND NOT c.mailbox_password_help THEN 'off'$$),
        -- The version before 0.13 would close the mailbox in the middle of the copy, and could
        -- not give the address to the shared mailbox.
        ('infrastructure.unknown_before', ') x (what, how_many)',
            $$, ('mailboxes that were handed over to colleagues', (SELECT count(*) FROM mail.handovers))
    ) x (what, how_many)$$)
    ) v(name, old, new) LOOP
        body := pg_get_functiondef(f.name::regproc);
        IF strpos(body, f.old) = 0 THEN RAISE EXCEPTION '% is another function', f.name; END IF;
        EXECUTE replace(body, f.old, f.new);
    END LOOP;
END
$do$;
