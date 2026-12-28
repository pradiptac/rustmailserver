-- An address of a mailbox that was destroyed or given away is free only after it has rested.
--
-- A mail server decides at the end of a transfer who gets the mail. Somebody can have begun one
-- while the mailbox was open, and can end it minutes later. The mail server breaks off every
-- connection after 10 minutes (MtaInboundSession.maxDuration, set by
-- scripts/stalwart_bootstrap.py). So whoever gets the address later than that gets none of it.

-- 10 minutes for the connections and 5 to spare. Raise it together with that limit.
CREATE FUNCTION mail.name_rest() RETURNS interval LANGUAGE sql IMMUTABLE PARALLEL SAFE
RETURN interval '15 minutes';

ALTER TABLE mail.mailboxes
    -- Since when the mail server takes no mail for it, neither from outside nor through a list.
    ADD COLUMN refused_since timestamptz,
    -- How long the name has rested, counted from visit to visit of the worker, and the last
    -- visit. Two times of the clock would not do: a clock that jumps ahead by an hour is not
    -- noticed (0037 notices a day), and would end the rest at once.
    ADD COLUMN rested interval NOT NULL DEFAULT '0',
    ADD COLUMN rest_seen_at timestamptz,
    -- What the queue of the mail server had for it at the first look after the rest, as IDs of
    -- messages. The server refuses the name then, so nothing new comes, and only these can still
    -- reach whoever has it next. NULL: nobody has looked yet.
    ADD COLUMN waited_for text[],
    -- The comparison after a restore looked at the whole mail server and it is not there. Only
    -- then is a server that does not even have the domain no reason to wait: otherwise it could
    -- be the wrong one, with the mail still somewhere.
    ADD COLUMN gone_from_server boolean NOT NULL DEFAULT false;

-- An old address of a mailbox that goes on, taken away from its aliases. The same rest as above
-- for this one name; only the same mailbox can have it back meanwhile. An ordinary alias has no
-- rest: it goes from one colleague to another, and its mail with it.
CREATE TABLE mail.resting_names (
    domain_id uuid NOT NULL,
    local_part text NOT NULL CHECK (length(local_part) <= 64),
    PRIMARY KEY (domain_id, local_part),
    mailbox_id uuid NOT NULL,
    customer_id uuid NOT NULL,
    -- That of the mailbox without the name. The rest begins when the mail server has it.
    revision bigint NOT NULL,
    rested interval NOT NULL DEFAULT '0',
    rest_seen_at timestamptz,
    waited_for text[],
    FOREIGN KEY (mailbox_id, domain_id, customer_id)
        REFERENCES mail.mailboxes (id, domain_id, customer_id) ON DELETE CASCADE
);
CREATE INDEX ON mail.resting_names (mailbox_id);
CREATE INDEX ON mail.resting_names (customer_id);
ALTER TABLE mail.resting_names ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON mail.resting_names USING (
    (SELECT identity.sees_everything())
    OR customer_id IN (SELECT customer.visible_customers()));

-- Whoever makes an address in whatever way finds such a name taken, as if there were a row.
CREATE FUNCTION mail.name_rests() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM mail.resting_names
    WHERE domain_id = NEW.domain_id AND local_part = NEW.local_part AND mailbox_id = NEW.mailbox_id;
    IF EXISTS (SELECT 1 FROM mail.resting_names
               WHERE domain_id = NEW.domain_id AND local_part = NEW.local_part) THEN
        RETURN NULL;
    END IF;
    RETURN NEW;
END
$$;
-- The version before goes on: it says that the address is taken, as for every other one.
CREATE TRIGGER name_rests BEFORE INSERT ON mail.addresses
    FOR EACH ROW EXECUTE FUNCTION mail.name_rests();

-- A mailbox is deleted only after its names have rested. Where a restore finds that it is gone
-- already, nothing keeps them.
CREATE FUNCTION mail.no_name_rests() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM mail.resting_names WHERE mailbox_id = NEW.id;
    RETURN NULL;
END
$$;
-- The version before goes on: it makes no such rows.
CREATE TRIGGER no_name_rests AFTER UPDATE OF status ON mail.mailboxes
    FOR EACH ROW WHEN (NEW.status = 'deleted' AND OLD.status <> 'deleted')
    EXECUTE FUNCTION mail.no_name_rests();

-- Whether the mail server may still write the address of this mailbox, or this old one of it, on
-- mail to another one: to a list, to postmaster@ or abuse@, or to a name that nobody has.
CREATE FUNCTION mail.still_passed_on(mailbox uuid, old text DEFAULT NULL)
RETURNS boolean LANGUAGE sql STABLE AS $$
    SELECT EXISTS (
        SELECT 1 FROM mail.mailboxes m JOIN mail.domains d ON d.id = m.domain_id
        WHERE m.id = mailbox AND (
            EXISTS (SELECT 1 FROM mail.mail_forwarders f
                    WHERE f.domain_id = m.domain_id AND f.status <> 'deleted'
                      AND CASE WHEN f.kind = 'list' THEN f.server_work
                               -- Those of a domain that is not active stay as they are.
                               ELSE f.automatic AND (f.server_work OR d.status = 'active'
                                   AND coalesce(old, m.local_part) || '@' || d.name = ANY (f.destinations)) END)
            OR EXISTS (SELECT 1 FROM mail.domains o
                       WHERE m.domain_id IN (o.id, o.main_domain_id) AND o.status = 'active'
                         AND o.settings_revision <> o.applied_settings)))
$$;

-- When a restore is finished. A mail server from a backup has the queue and the settings of that
-- time, and a platform from a backup does not know what was opened since. So every rest begins
-- again.
CREATE FUNCTION mail.rest_again_after_restore() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE mail.mailboxes SET refused_since = NULL, rest_seen_at = NULL, rested = '0', waited_for = NULL
    WHERE refused_since IS NOT NULL OR rest_seen_at IS NOT NULL OR rested > '0' OR waited_for IS NOT NULL;
    UPDATE mail.resting_names SET rest_seen_at = NULL, rested = '0', waited_for = NULL;
    RETURN NULL;
END
$$;
-- The version before goes on: it knows no rest.
CREATE TRIGGER rest_again_after_restore AFTER UPDATE OF finished_at ON infrastructure.recoveries
    FOR EACH ROW WHEN (OLD.finished_at IS NULL AND NEW.finished_at IS NOT NULL)
    EXECUTE FUNCTION mail.rest_again_after_restore();

-- Another mail server has another queue, and what waited on the old one is passed on to it.
CREATE FUNCTION mail.rest_again_after_move() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE mail.mailboxes SET refused_since = NULL, rest_seen_at = NULL, rested = '0', waited_for = NULL
    WHERE domain_id = NEW.id AND (release_requested_at IS NOT NULL OR purge_at IS NOT NULL)
      AND (refused_since IS NOT NULL OR rest_seen_at IS NOT NULL OR rested > '0' OR waited_for IS NOT NULL);
    UPDATE mail.resting_names SET rest_seen_at = NULL, rested = '0', waited_for = NULL
    WHERE domain_id = NEW.id;
    RETURN NULL;
END
$$;
-- The version before goes on: it knows no rest.
CREATE TRIGGER rest_again_after_move AFTER UPDATE OF mail_node_id ON mail.domains
    FOR EACH ROW WHEN (OLD.mail_node_id IS DISTINCT FROM NEW.mail_node_id)
    EXECUTE FUNCTION mail.rest_again_after_move();

-- Nobody makes postmaster@ or abuse@ from a name that rests.
-- The version before goes on: it only calls this function.
DO $do$
DECLARE
    old constant text := 'WHEN a.domain_id IS NULL THEN m.address IS NOT NULL';
    body text := pg_get_functiondef('mail.wrong_contacts'::regproc);
BEGIN
    IF strpos(body, old) = 0 THEN RAISE EXCEPTION 'mail.wrong_contacts is another function'; END IF;
    EXECUTE replace(body, old, old || $$ AND NOT EXISTS (SELECT 1 FROM mail.resting_names r
        WHERE r.domain_id = d.id AND r.local_part = contact.name)$$);
END
$do$;

-- Times that cannot be ahead.
-- The version before goes on: it only calls this function.
DO $do$
DECLARE
    old text := $$'release_requested_at', 'address_free_at']$$;
    body text := pg_get_functiondef('infrastructure.times_ahead'::regproc);
BEGIN
    IF strpos(body, old) = 0 THEN RAISE EXCEPTION 'infrastructure.times_ahead is another function'; END IF;
    body := replace(body, old, $$'release_requested_at', 'address_free_at', 'refused_since', 'rest_seen_at']$$);
    old := $$('mail.former_names', ARRAY['until'], 'now()', 'true', false),$$;
    IF strpos(body, old) = 0 THEN RAISE EXCEPTION 'infrastructure.times_ahead is another function'; END IF;
    EXECUTE replace(body, old, old || $$
        ('mail.resting_names', ARRAY['rest_seen_at'], 'now()', 'true', false),$$);
END
$do$;
