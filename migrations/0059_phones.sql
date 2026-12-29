-- Phones: the profile for an iPhone, and those that synchronize by ActiveSync. All additions.

-- The version before goes on: it writes only the purposes from before.
ALTER TABLE mail.mailbox_links DROP CONSTRAINT mailbox_links_purpose_check;
-- phone: gives the profile that sets up an iPhone. No password is in it.
-- The version before goes on: this allows more than the rule before.
ALTER TABLE mail.mailbox_links ADD CONSTRAINT mailbox_links_purpose_check
    CHECK (purpose IN ('invite', 'code', 'reset', 'address', 'confirm', 'undo', 'security', 'phone'));

-- The phones that the mail server knows of a mailbox, as the provisioning worker last saw them.
-- No row: nobody has looked, or phones cannot synchronize.
CREATE TABLE mail.mailbox_phones (
    mailbox_id uuid PRIMARY KEY REFERENCES mail.mailboxes,
    customer_id uuid NOT NULL REFERENCES customer.customers,
    phones jsonb NOT NULL DEFAULT '[]',
    checked_at timestamptz,
    -- Those that somebody removes, by the IDs of the mail server.
    removing text[] NOT NULL DEFAULT '{}'
);
CREATE INDEX ON mail.mailbox_phones (customer_id);
ALTER TABLE mail.mailbox_phones ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON mail.mailbox_phones USING (
    (SELECT identity.sees_everything()) OR customer_id IN (SELECT customer.visible_customers()));

CREATE FUNCTION mail.forget_phones() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM mail.mailbox_phones WHERE mailbox_id = NEW.id;
    RETURN NULL;
END
$$;
-- The version before goes on: it finds the table empty.
CREATE TRIGGER forget_phones AFTER UPDATE OF status ON mail.mailboxes
    FOR EACH ROW WHEN (NEW.status = 'deleted' AND OLD.status <> 'deleted')
    EXECUTE FUNCTION mail.forget_phones();

-- The version before goes on: it only calls these functions, which know more tables.
DO $do$
DECLARE
    f record;
    body text;
BEGIN
    FOR f IN SELECT * FROM (VALUES
        ('customer.erase_step', 'people := ARRAY(SELECT id FROM identity.users WHERE customer_id = of.id);',
            $$DELETE FROM mail.mailbox_phones WHERE mailbox_id = ANY (ARRAY(
        SELECT mailbox_id FROM mail.mailbox_phones WHERE customer_id = of.id LIMIT pieces));
    IF FOUND THEN RETURN true; END IF;
    people := ARRAY(SELECT id FROM identity.users WHERE customer_id = of.id);$$),
        ('infrastructure.times_ahead', $$('mail.domains', ARRAY['mailboxes_compared_at'], 'now()', 'true', false),$$,
            $$('mail.domains', ARRAY['mailboxes_compared_at'], 'now()', 'true', false),
        ('mail.mailbox_phones', ARRAY['checked_at'], 'now()', 'true', false),$$),
        ('infrastructure.unknown_before', ') x (what, how_many)',
            $$, ('companies whose phones synchronize by ActiveSync', (
        SELECT count(*) FROM customer.sign_in_rules WHERE active_sync))
    ) x (what, how_many)$$)
    ) v(name, old, new) LOOP
        body := pg_get_functiondef(f.name::regproc);
        IF strpos(body, f.old) = 0 THEN RAISE EXCEPTION '% is another function', f.name; END IF;
        EXECUTE replace(body, f.old, f.new);
    END LOOP;
END
$do$;
