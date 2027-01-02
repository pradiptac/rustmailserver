-- Rules of a company for its mail: a footer, blocked and allowed senders, kinds of files that
-- nobody gets or sends, mailboxes that are only for the inside, names that strangers like to use,
-- how strict the spam filter is, and copies for a supervisor. The mail server applies them
-- (`sending` in scripts/stalwart_bootstrap.py), and the provisioning worker writes them there:
-- crates/mailboxes/src/rules.

-- One row for each company that has ever set something.
CREATE TABLE mail.rules (
    customer_id uuid PRIMARY KEY REFERENCES customer.customers,
    -- Plain text. NULL: none.
    footer text CHECK (length(footer) BETWEEN 1 AND 1000),
    -- Also under mail inside the company.
    footer_everywhere boolean NOT NULL DEFAULT false,
    -- Endings in small letters, without a dot.
    blocked_files text[] NOT NULL DEFAULT '{}' CHECK (cardinality(blocked_files) <= 100),
    -- What happens with a false name. NULL: nothing, and no names are kept.
    names_action text CHECK (names_action IN ('warn', 'junk')),
    spam text NOT NULL DEFAULT 'normal' CHECK (spam IN ('gentle', 'normal', 'strict')),
    -- When a person last changed something here or in the tables below.
    changed_at timestamptz,
    -- Work of the worker. What is to be written stands in `mail.rules_due`.
    next_run_at timestamptz NOT NULL DEFAULT now(),
    failures smallint NOT NULL DEFAULT 0,
    last_error text CHECK (length(last_error) <= 50)
);

CREATE TABLE mail.rule_senders (
    id uuid PRIMARY KEY,
    customer_id uuid NOT NULL REFERENCES mail.rules,
    -- An address, or "@" and a domain.
    sender text NOT NULL CHECK (length(sender) BETWEEN 3 AND 320 AND strpos(sender, '@') > 0
                                AND sender !~ '[|[:cntrl:][:space:]]'),
    kind text NOT NULL CHECK (kind IN ('blocked', 'allowed')),
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (customer_id, sender)
);

CREATE TABLE mail.rule_names (
    customer_id uuid NOT NULL REFERENCES mail.rules,
    position smallint NOT NULL CHECK (position BETWEEN 1 AND 20),
    name text NOT NULL CHECK (length(name) BETWEEN 2 AND 100 AND name !~ '[|=[:cntrl:]]'),
    -- Addresses that may use it.
    allowed text[] NOT NULL CHECK (cardinality(allowed) BETWEEN 1 AND 5),
    PRIMARY KEY (customer_id, position)
);

-- Who gets copies of the mail of whom.
CREATE TABLE mail.rule_copies (
    mailbox_id uuid NOT NULL REFERENCES mail.mailboxes,
    to_mailbox_id uuid NOT NULL REFERENCES mail.mailboxes,
    customer_id uuid NOT NULL REFERENCES mail.rules,
    incoming boolean NOT NULL,
    outgoing boolean NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (mailbox_id, to_mailbox_id),
    CHECK (mailbox_id <> to_mailbox_id),
    CHECK (incoming OR outgoing)
);
CREATE INDEX ON mail.rule_copies (to_mailbox_id);
CREATE INDEX ON mail.rule_copies (customer_id);

ALTER TABLE mail.mailboxes
    -- Writes only to people of the company, and gets mail only from them.
    ADD COLUMN inside_only boolean NOT NULL DEFAULT false;
-- The version before goes on: it leaves the column as it is.
CREATE INDEX ON mail.mailboxes (customer_id) WHERE inside_only;

-- Companies whose rules have to be written to the mail servers again. Only rows that are added,
-- never one that is changed: so whatever touches a mailbox or a domain waits for nobody here, and
-- two transactions cannot wait for each other. Without a foreign key for the same reason.
CREATE TABLE mail.rules_due (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    customer_id uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ON mail.rules_due (customer_id, id);

-- The version before goes on: all these tables are new.
DO $$
DECLARE
    t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['rules', 'rule_senders', 'rule_names', 'rule_copies', 'rules_due']
    LOOP
        EXECUTE format('ALTER TABLE mail.%I ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY', t);
        EXECUTE format('CREATE POLICY scope ON mail.%I USING (
            (SELECT identity.sees_everything())
            OR customer_id IN (SELECT customer.visible_customers()))', t);
    END LOOP;
END
$$;

-- Whatever changes something that stands on the mail servers cannot forget to have it written.
-- That also counts for the version before, as long as it runs.
CREATE FUNCTION mail.rules_follow() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    of uuid := coalesce(NEW.customer_id, OLD.customer_id);
BEGIN
    INSERT INTO mail.rules_due (customer_id) SELECT customer_id FROM mail.rules WHERE customer_id = of;
    RETURN NULL;
END
$$;
-- Of the rules themselves, but not when the worker notes how far it is.
CREATE TRIGGER rules_follow AFTER INSERT OR UPDATE OF footer, footer_everywhere, blocked_files, names_action, spam
    ON mail.rules FOR EACH ROW EXECUTE FUNCTION mail.rules_follow();
CREATE TRIGGER rules_follow AFTER INSERT OR UPDATE OR DELETE ON mail.rule_senders
    FOR EACH ROW EXECUTE FUNCTION mail.rules_follow();
CREATE TRIGGER rules_follow AFTER INSERT OR UPDATE OR DELETE ON mail.rule_names
    FOR EACH ROW EXECUTE FUNCTION mail.rules_follow();
CREATE TRIGGER rules_follow AFTER INSERT OR UPDATE OR DELETE ON mail.rule_copies
    FOR EACH ROW EXECUTE FUNCTION mail.rules_follow();
-- A domain that comes, goes, or is on another server from now on.
-- The version before goes on: for a company without rules nothing happens.
CREATE TRIGGER rules_follow_new AFTER INSERT ON mail.domains
    FOR EACH ROW WHEN (NEW.engine_id IS NOT NULL) EXECUTE FUNCTION mail.rules_follow();
-- The version before goes on: as above.
CREATE TRIGGER rules_follow AFTER UPDATE ON mail.domains
    FOR EACH ROW WHEN (OLD.engine_id IS DISTINCT FROM NEW.engine_id OR OLD.mail_node_id IS DISTINCT FROM NEW.mail_node_id
        OR OLD.main_domain_id IS DISTINCT FROM NEW.main_domain_id OR OLD.status IS DISTINCT FROM NEW.status)
    EXECUTE FUNCTION mail.rules_follow();

-- A mailbox that the rules name. Who is deleted for good is in no rule any more.
CREATE FUNCTION mail.rules_follow_mailbox() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.inside_only OR (TG_OP = 'UPDATE' AND OLD.inside_only)
        OR EXISTS (SELECT 1 FROM mail.rule_copies WHERE NEW.id IN (mailbox_id, to_mailbox_id)) THEN
        INSERT INTO mail.rules (customer_id) VALUES (NEW.customer_id) ON CONFLICT DO NOTHING;
        INSERT INTO mail.rules_due (customer_id) VALUES (NEW.customer_id);
    END IF;
    IF NEW.status = 'deleted' THEN
        DELETE FROM mail.rule_copies WHERE NEW.id IN (mailbox_id, to_mailbox_id);
    END IF;
    RETURN NULL;
END
$$;
-- The version before goes on: it has nobody in these rules, or writes the same as this one.
CREATE TRIGGER rules_follow AFTER UPDATE ON mail.mailboxes
    FOR EACH ROW WHEN (OLD.inside_only IS DISTINCT FROM NEW.inside_only OR OLD.engine_id IS DISTINCT FROM NEW.engine_id
        OR OLD.state IS DISTINCT FROM NEW.state OR OLD.status IS DISTINCT FROM NEW.status
        OR OLD.local_part IS DISTINCT FROM NEW.local_part)
    EXECUTE FUNCTION mail.rules_follow_mailbox();

-- The route for mail of somebody who is for the inside knows him only by his addresses, and copies
-- must never go to an address that somebody else has by now.
CREATE FUNCTION mail.rules_follow_address() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    of record := coalesce(NEW, OLD);
BEGIN
    INSERT INTO mail.rules_due (customer_id)
    SELECT m.customer_id FROM mail.mailboxes m WHERE m.id = of.mailbox_id
        AND (m.inside_only OR EXISTS (SELECT 1 FROM mail.rule_copies c WHERE c.to_mailbox_id = m.id));
    RETURN NULL;
END
$$;
-- The version before goes on: for other mailboxes nothing happens.
CREATE TRIGGER rules_follow AFTER INSERT OR UPDATE OR DELETE ON mail.addresses
    FOR EACH ROW EXECUTE FUNCTION mail.rules_follow_address();

-- A domain that moves has its rules on the new server before the first mail comes there.
CREATE FUNCTION mail.rules_follow_move() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO mail.rules_due (customer_id)
    SELECT r.customer_id FROM mail.rules r JOIN infrastructure.mail_moves m ON m.customer_id = r.customer_id
    WHERE m.id = CASE TG_TABLE_NAME WHEN 'mail_moves' THEN (to_jsonb(NEW)->>'id')::uuid
                                    ELSE (to_jsonb(NEW)->>'move_id')::uuid END;
    RETURN NULL;
END
$$;
-- The version before goes on: for a company without rules nothing happens.
CREATE TRIGGER rules_follow AFTER UPDATE ON infrastructure.mail_moves
    FOR EACH ROW WHEN (OLD.status IS DISTINCT FROM NEW.status OR OLD.target_engine_id IS DISTINCT FROM NEW.target_engine_id)
    EXECUTE FUNCTION mail.rules_follow_move();
-- The version before goes on: as above.
CREATE TRIGGER rules_follow AFTER UPDATE ON infrastructure.mail_move_items
    FOR EACH ROW WHEN (NEW.kind = 'mailbox' AND OLD.target_engine_id IS DISTINCT FROM NEW.target_engine_id)
    EXECUTE FUNCTION mail.rules_follow_move();

-- Whether a company has a rule now.
CREATE FUNCTION mail.rules_apply(customer uuid) RETURNS boolean LANGUAGE sql STABLE AS $$
    SELECT EXISTS (SELECT 1 FROM mail.rules r WHERE r.customer_id = customer
                   AND (footer IS NOT NULL OR blocked_files <> '{}' OR names_action IS NOT NULL OR spam <> 'normal'))
        OR EXISTS (SELECT 1 FROM mail.rule_senders WHERE customer_id = customer)
        OR EXISTS (SELECT 1 FROM mail.rule_copies WHERE customer_id = customer)
        OR EXISTS (SELECT 1 FROM mail.mailboxes WHERE customer_id = customer AND inside_only AND status <> 'deleted')
$$;

-- The version before goes on: it only calls these functions, which know these tables now.
DO $do$
DECLARE
    f record;
    body text;
BEGIN
    FOR f IN SELECT * FROM (VALUES
        ('customer.erase_step', 'people := ARRAY(SELECT id FROM identity.users WHERE customer_id = of.id);',
            $$DELETE FROM mail.rule_copies WHERE customer_id = of.id;
    DELETE FROM mail.rule_senders WHERE customer_id = of.id;
    DELETE FROM mail.rule_names WHERE customer_id = of.id;
    DELETE FROM mail.rules WHERE customer_id = of.id;
    DELETE FROM mail.rules_due WHERE customer_id = of.id;
    people := ARRAY(SELECT id FROM identity.users WHERE customer_id = of.id);$$),
        -- Between two attempts of the worker are ten minutes at most.
        ('infrastructure.times_ahead', $$('infrastructure.mail_zone', 'now() + interval ''1 hour''', 'true')
    ) work$$,
            $$('infrastructure.mail_zone', 'now() + interval ''1 hour''', 'true'),
        ('mail.rules', 'now() + interval ''1 hour''', 'true')
    ) work$$),
        -- Strangers write to postmaster@, so it leads to somebody who can get that, if there is one.
        ('mail.wrong_contacts', 'ORDER BY m.kind, m.id', 'ORDER BY m.inside_only, m.kind, m.id'),
        ('infrastructure.unknown_before', ') x (what, how_many)',
            $$, ('companies with rules for their mail', (
        SELECT count(*) FROM mail.rules r JOIN customer.customers c ON c.id = r.customer_id
        WHERE c.erased_at IS NULL AND mail.rules_apply(r.customer_id)))
    ) x (what, how_many)$$)
    ) v(name, old, new) LOOP
        body := pg_get_functiondef(f.name::regproc);
        IF strpos(body, f.old) = 0 THEN RAISE EXCEPTION '% is another function', f.name; END IF;
        EXECUTE replace(body, f.old, f.new);
    END LOOP;
END
$do$;
