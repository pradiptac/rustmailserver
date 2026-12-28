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

-- Which names come back if the mailbox gets its address back: those of its last release. The times
-- do not say it, because after a wrong clock each table is corrected on its own.
ALTER TABLE mail.former_names ADD COLUMN returns boolean NOT NULL DEFAULT false;
CREATE FUNCTION mail.release_ends() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE mail.former_names SET returns = false WHERE mailbox_id = NEW.id AND returns;
    RETURN NULL;
END
$$;
-- The version before goes on: it neither writes nor reads these names.
CREATE TRIGGER release_ends AFTER UPDATE OF address_free_at ON mail.mailboxes
    FOR EACH ROW WHEN (OLD.address_free_at IS NOT NULL AND NEW.address_free_at IS NULL)
    EXECUTE FUNCTION mail.release_ends();

-- Whose names this mailbox gets, until the mail server has them there. For a moment neither has
-- them on the server, and a mailbox for unknown names would get the mail of somebody else.
ALTER TABLE mail.mailboxes ADD COLUMN takes_over_from uuid;
CREATE INDEX ON mail.mailboxes (takes_over_from) WHERE takes_over_from IS NOT NULL;

-- So unknown names have no mailbox meanwhile, also in second domains.
CREATE FUNCTION mail.catch_all_waits() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE mail.domains d SET settings_revision = d.settings_revision + 1, next_run_at = now()
    FROM mail.domains main
    WHERE main.id = NEW.domain_id AND main.catch_all_mailbox_id IS NOT NULL
        AND main.id IN (d.id, d.main_domain_id) AND d.status <> 'deleted';
    RETURN NULL;
END
$$;
-- The version before goes on: it never writes the new column.
CREATE TRIGGER catch_all_waits AFTER UPDATE OF takes_over_from ON mail.mailboxes
    FOR EACH ROW WHEN (OLD.takes_over_from IS DISTINCT FROM NEW.takes_over_from)
    EXECUTE FUNCTION mail.catch_all_waits();

-- As in 0048, and not while an address goes from one mailbox to another.
CREATE OR REPLACE FUNCTION mail.catch_all_address(domain uuid) RETURNS text LANGUAGE sql STABLE AS $$
    SELECT a.local_part || '@' || d.name
    FROM mail.domains d
    LEFT JOIN mail.domains main ON main.id = d.main_domain_id
    JOIN mail.mailboxes m ON m.id = CASE WHEN main.id IS NULL THEN d.catch_all_mailbox_id
                                         ELSE main.catch_all_mailbox_id END
    JOIN mail.addresses a ON a.domain_id = d.id AND a.mailbox_id = m.id AND a.local_part = m.local_part
    WHERE d.id = domain AND m.status = 'active' AND m.purge_at IS NULL AND m.suspension_reason IS NULL
      AND m.release_requested_at IS NULL
      AND NOT EXISTS (SELECT 1 FROM mail.mailboxes t
                      WHERE t.domain_id = m.domain_id AND t.takes_over_from IS NOT NULL)
$$;

-- Whether a mailbox has to keep its names on the mail server for now, because the server still has
-- a mailbox for unknown names. A domain that is off there gets no mail, and may itself wait for
-- its mailboxes.
CREATE FUNCTION mail.keeps_names(mailbox uuid) RETURNS boolean LANGUAGE sql STABLE AS $$
    SELECT EXISTS (
        SELECT 1 FROM mail.mailboxes t
        JOIN mail.domains d ON t.domain_id IN (d.id, d.main_domain_id)
        WHERE t.takes_over_from = mailbox AND d.status = 'active'
          AND d.settings_revision <> d.applied_settings
          AND coalesce(d.engine_enabled, NOT mail.domain_refuses_mail(d.id)))
$$;

-- Unknown names get their mailbox back once the mail server has all names in their new place, or
-- never will. One domain at a time, and `false` if there is none. Of the worker for domains, so
-- it also happens if the one for mailboxes dies.
CREATE FUNCTION mail.names_arrive() RETURNS boolean LANGUAGE plpgsql AS $$
DECLARE
    arrived uuid[];
    of uuid;
BEGIN
    SELECT array_agg(t.id), t.domain_id INTO arrived, of
    FROM mail.mailboxes t
    WHERE t.takes_over_from IS NOT NULL
        AND (t.status IN ('purging', 'deleted') OR t.release_requested_at IS NOT NULL
             OR t.status = 'active' AND t.applied_revision = t.revision
                AND NOT EXISTS (SELECT 1 FROM mail.handovers h
                                WHERE h.shared_id = t.id AND h.address_moved_at IS NULL))
    GROUP BY t.domain_id ORDER BY t.domain_id LIMIT 1;
    IF of IS NULL THEN RETURN false; END IF;
    -- As everywhere, domains before mailboxes.
    PERFORM 1 FROM mail.domains WHERE of IN (id, main_domain_id)
    ORDER BY main_domain_id IS NOT NULL, id FOR NO KEY UPDATE;
    UPDATE mail.mailboxes SET takes_over_from = NULL
    WHERE id = ANY(arrived) AND takes_over_from IS NOT NULL
        AND (applied_revision = revision OR status IN ('purging', 'deleted')
             OR release_requested_at IS NOT NULL);
    RETURN FOUND;
END
$$;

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
            $$, ('mailboxes that were handed over to colleagues', (
        SELECT count(*) FROM (SELECT shared_id FROM mail.handovers
            UNION SELECT id FROM mail.mailboxes WHERE takes_over_from IS NOT NULL) y))
    ) x (what, how_many)$$)
    ) v(name, old, new) LOOP
        body := pg_get_functiondef(f.name::regproc);
        IF strpos(body, f.old) = 0 THEN RAISE EXCEPTION '% is another function', f.name; END IF;
        EXECUTE replace(body, f.old, f.new);
    END LOOP;
END
$do$;
