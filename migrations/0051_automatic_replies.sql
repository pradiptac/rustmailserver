-- Automatic replies while somebody is away, set by an administrator. The mail server sends them;
-- this is what it should have, and what the worker has seen there. crates/mailboxes/src/absence.rs

-- One row for each mailbox at most. When a reply has ended the row stays for 30 days, so that
-- the text can be used again.
-- The version before goes on: the table is new.
CREATE TABLE mail.mailbox_absences (
    mailbox_id uuid PRIMARY KEY REFERENCES mail.mailboxes ON DELETE CASCADE,
    customer_id uuid NOT NULL REFERENCES customer.customers,
    -- Until its last day has passed, the owner turns it off or somebody ends it here.
    enabled boolean NOT NULL DEFAULT true,
    -- Can be empty: the owner may change them in the webmail.
    subject text NOT NULL CHECK (octet_length(subject) <= 511),
    body text NOT NULL CHECK (octet_length(body) <= 2047),
    starts_at timestamptz,
    ends_at timestamptz,
    -- The server runs either the owner's filters or the reply. Without this the filters win.
    replace_filters boolean NOT NULL DEFAULT false,
    state text NOT NULL DEFAULT 'waiting'
        CHECK (state IN ('waiting', 'on', 'ended', 'own_filters', 'failed')),
    set_at timestamptz NOT NULL DEFAULT now(),
    ended_at timestamptz,
    ended_by text CHECK (ended_by IN ('date', 'owner', 'person')),
    CHECK (enabled = (state <> 'ended') AND enabled = (ended_at IS NULL)
           AND enabled = (ended_by IS NULL)),

    -- Raised by every change here. `applied_revision` is the last one that the server had.
    revision bigint NOT NULL DEFAULT 1,
    applied_revision bigint NOT NULL DEFAULT 0,
    -- The server may have our reply. Written before it gets one.
    on_server boolean NOT NULL DEFAULT false,
    -- The owner's filters that were switched off for it, by name: a move to another server
    -- changes the number.
    rested_filter text CHECK (length(rested_filter) <= 1000),
    -- The platform or the mail server was restored, so what is here may be older than what is
    -- there, or the other way round.
    careful boolean NOT NULL DEFAULT false,

    -- NULL: nothing is left to do.
    next_run_at timestamptz DEFAULT now(),
    leased_until timestamptz,
    failures smallint NOT NULL DEFAULT 0,
    last_error text CHECK (length(last_error) <= 50)
);
CREATE INDEX ON mail.mailbox_absences (customer_id);
CREATE INDEX mailbox_absences_due ON mail.mailbox_absences (next_run_at) WHERE next_run_at IS NOT NULL;

ALTER TABLE mail.mailbox_absences ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON mail.mailbox_absences USING (
    (SELECT identity.sees_everything())
    OR customer_id IN (SELECT customer.visible_customers()));

-- Whoever changes a mailbox does not have to think of its reply.
CREATE FUNCTION mail.absence_follows() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.status IN ('purging', 'deleted') THEN
        DELETE FROM mail.mailbox_absences WHERE mailbox_id = NEW.id;
    ELSE
        -- A new account on the server has nothing. After a move it has what the old one had.
        UPDATE mail.mailbox_absences
        SET next_run_at = now(),
            applied_revision = CASE WHEN OLD.engine_id IS NULL AND NEW.engine_id IS NOT NULL
                                    THEN 0 ELSE applied_revision END
        WHERE mailbox_id = NEW.id AND (next_run_at IS NOT NULL OR enabled);
    END IF;
    RETURN NULL;
END
$$;
-- The version before goes on: while it runs nobody looks at the replies. Those that are on
-- answer until their last day, as the server knows it.
CREATE TRIGGER absence_follows AFTER UPDATE OF status, revision, engine_id ON mail.mailboxes
    FOR EACH ROW WHEN (OLD.status IS DISTINCT FROM NEW.status
        OR OLD.revision IS DISTINCT FROM NEW.revision
        OR OLD.engine_id IS DISTINCT FROM NEW.engine_id)
    EXECUTE FUNCTION mail.absence_follows();

-- When a restore is finished. A restored mail server may have lost a reply, or have one again
-- that has ended. A restored platform may have forgotten that somebody turned one off.
CREATE FUNCTION mail.absences_after_restore() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    platform constant boolean := NEW.servers @> '[{"server": "platform"}]';
BEGIN
    UPDATE mail.mailbox_absences a
    SET next_run_at = now(), applied_revision = 0,
        careful = a.careful OR platform OR NOT a.enabled,
        on_server = a.on_server OR NOT a.enabled
    FROM mail.mailboxes m, mail.domains d, infrastructure.mail_nodes n
    WHERE m.id = a.mailbox_id AND d.id = m.domain_id AND n.id = d.mail_node_id
      AND (platform OR NEW.servers @> jsonb_build_array(jsonb_build_object('server', n.name)));
    RETURN NULL;
END
$$;
-- The version before goes on: it knows no replies.
CREATE TRIGGER absences_after_restore AFTER UPDATE OF finished_at ON infrastructure.recoveries
    FOR EACH ROW WHEN (OLD.finished_at IS NULL AND NEW.finished_at IS NOT NULL)
    EXECUTE FUNCTION mail.absences_after_restore();

-- The version before goes on: it only calls these functions.
DO $do$
DECLARE
    people constant text := 'people := ARRAY(SELECT id FROM identity.users WHERE customer_id = of.id);';
    happened constant text := $$SELECT place, columns, 'now() + interval ''10 minutes''', becomes, only_where, is_large, false FROM (VALUES$$;
    counted constant text := ') x (what, how_many)';
    body text;
BEGIN
    body := pg_get_functiondef('customer.erase_step'::regproc);
    IF strpos(body, people) = 0 THEN RAISE EXCEPTION 'customer.erase_step is another function'; END IF;
    EXECUTE replace(body, people, $$DELETE FROM mail.mailbox_absences WHERE mailbox_id = ANY (ARRAY(
        SELECT mailbox_id FROM mail.mailbox_absences WHERE customer_id = of.id LIMIT pieces));
    IF FOUND THEN RETURN true; END IF;

    $$ || people);

    body := pg_get_functiondef('infrastructure.times_ahead'::regproc);
    IF strpos(body, happened) = 0 THEN RAISE EXCEPTION 'infrastructure.times_ahead is another function'; END IF;
    EXECUTE replace(body, happened, $$SELECT * FROM (VALUES
        ('mail.mailbox_absences', ARRAY['next_run_at'], 'now() + interval ''2 days''', 'now()', 'true', false, true),
        ('mail.mailbox_absences', ARRAY['leased_until'], 'now() + interval ''1 hour''', 'NULL',
            'next_run_at <= now()', false, true)
    ) absences
    UNION ALL
    $$ || happened);

    -- The version before does not end one that is on, and does not give filters back.
    body := pg_get_functiondef('infrastructure.unknown_before'::regproc);
    IF strpos(body, counted) = 0 THEN RAISE EXCEPTION 'infrastructure.unknown_before is another function'; END IF;
    EXECUTE replace(body, counted, $$, ('automatic replies', (SELECT count(*) FROM mail.mailbox_absences WHERE enabled))
    $$ || counted);
END
$do$;
