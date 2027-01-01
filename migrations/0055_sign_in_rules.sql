-- Stricter sign-in and phones, the part that several others stand on. All additions: the version
-- before goes on without knowing them.

-- What a company asks of everybody who signs in. No row: nothing.
CREATE TABLE customer.sign_in_rules (
    customer_id uuid PRIMARY KEY REFERENCES customer.customers,
    -- Its people in the portal need two-step sign-in from this moment on, at most 30 days
    -- after the rule was made. NULL: they may.
    portal_two_step_from timestamptz,
    -- They sign in only from these networks. Empty: from everywhere.
    portal_networks cidr[] NOT NULL DEFAULT '{}' CHECK (cardinality(portal_networks) <= 20),
    -- Owners of mailboxes set up two-step sign-in within so many days. NULL: they may.
    mailbox_two_step_days smallint CHECK (mailbox_two_step_days BETWEEN 3 AND 30),
    mailbox_networks cidr[] NOT NULL DEFAULT '{}' CHECK (cardinality(mailbox_networks) <= 20),
    -- Phones may use ActiveSync, if the platform has switched it on.
    active_sync boolean NOT NULL DEFAULT false,
    updated_at timestamptz NOT NULL DEFAULT now()
);
ALTER TABLE customer.sign_in_rules ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON customer.sign_in_rules USING (
    (SELECT identity.sees_everything())
    OR customer_id IN (SELECT customer.visible_customers()));

-- The same for the people of a reseller. Resellers below it have rules of their own.
CREATE TABLE reseller.sign_in_rules (
    reseller_id uuid PRIMARY KEY REFERENCES reseller.resellers,
    portal_two_step_from timestamptz,
    portal_networks cidr[] NOT NULL DEFAULT '{}' CHECK (cardinality(portal_networks) <= 20),
    updated_at timestamptz NOT NULL DEFAULT now()
);
ALTER TABLE reseller.sign_in_rules ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON reseller.sign_in_rules USING (
    (SELECT identity.sees_everything())
    OR reseller_id IN (SELECT reseller.visible_resellers()));

ALTER TABLE mail.mailboxes
    -- Calendar and contacts for phones and other programs (CalDAV, CardDAV). The webmail does
    -- without. It was closed for everybody from outside until this version.
    ADD COLUMN allow_dav boolean NOT NULL DEFAULT true,
    -- Counts only together with the switches of the company and of the platform.
    ADD COLUMN allow_active_sync boolean NOT NULL DEFAULT true,
    -- Until when the owner has time. The company's rule sets it, also for a new mailbox.
    -- NULL: no rule, or it is exempt.
    ADD COLUMN two_step_due_at timestamptz,
    -- An administrator said that this one needs no two-step sign-in, for example a scanner.
    ADD COLUMN two_step_exempt boolean NOT NULL DEFAULT false,
    -- The time is over: the password alone opens nothing. The mail server gets a code that
    -- nobody knows (`two_step` stays false then: the owner has set up nothing). Set by the
    -- worker when it finds the time over, and taken back by it when the reason has gone.
    ADD COLUMN two_step_locked boolean NOT NULL DEFAULT false,
    -- May sign in from everywhere, whatever the company's networks are.
    ADD COLUMN networks_exempt boolean NOT NULL DEFAULT false;
CREATE INDEX mailboxes_two_step_due ON mail.mailboxes (two_step_due_at)
    WHERE two_step_due_at IS NOT NULL;

-- Who has no mail program from outside today does not get one through the back door.
-- Row-level policies hold for the owner of the tables as well.
-- The version before goes on: this ends with the migration.
SELECT set_config('app.scope', 'system', true);
-- The version before goes on: it does not know the column, and only looks at the mailbox again.
UPDATE mail.mailboxes SET allow_dav = false, revision = revision + 1, next_run_at = now()
WHERE NOT allow_imap AND status <> 'deleted';

-- The networks from which a mailbox may be opened. Empty: from everywhere.
CREATE FUNCTION mail.networks_of(customer uuid, exempt boolean) RETURNS cidr[]
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN coalesce((SELECT r.mailbox_networks FROM customer.sign_in_rules r
                 WHERE r.customer_id = customer AND NOT exempt), '{}');

-- A shared mailbox has no sign-in of its own: the rules hold for its members.
CREATE FUNCTION mail.sign_in_rules_follow() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    -- Always in the same order, so that two changes never wait for each other.
    PERFORM 1 FROM mail.mailboxes WHERE customer_id = NEW.customer_id ORDER BY id FOR NO KEY UPDATE;
    IF TG_OP = 'INSERT' OR OLD.mailbox_two_step_days IS DISTINCT FROM NEW.mailbox_two_step_days THEN
        -- A shorter time counts from now on, a longer one gives those more time who still have
        -- some. Whoever is locked already stays so until the rule ends. A worker that is at a
        -- mailbox when it ends may just lock it: the new revision brings it back at once.
        UPDATE mail.mailboxes SET
            two_step_due_at = CASE
                WHEN NEW.mailbox_two_step_days IS NULL OR two_step_exempt THEN NULL
                WHEN two_step_due_at <= now() THEN two_step_due_at
                ELSE now() + make_interval(days => NEW.mailbox_two_step_days) END,
            revision = revision + CASE WHEN unconfirmed AND NEW.mailbox_two_step_days IS NULL
                                       THEN 1 ELSE 0 END,
            next_run_at = CASE WHEN (two_step_locked OR unconfirmed) AND NEW.mailbox_two_step_days IS NULL
                               THEN now() ELSE next_run_at END,
            urgent = urgent OR (two_step_locked OR unconfirmed) AND NEW.mailbox_two_step_days IS NULL
        WHERE customer_id = NEW.customer_id AND status <> 'deleted' AND kind = 'person'
          AND (two_step_due_at IS NOT NULL OR NEW.mailbox_two_step_days IS NOT NULL);
    END IF;
    IF (CASE WHEN TG_OP = 'INSERT' THEN NEW.mailbox_networks <> '{}'
             ELSE OLD.mailbox_networks IS DISTINCT FROM NEW.mailbox_networks END) THEN
        UPDATE mail.mailboxes SET revision = revision + 1, next_run_at = now(), failures = 0
        WHERE customer_id = NEW.customer_id AND status IN ('provisioning', 'active')
          AND kind = 'person' AND NOT networks_exempt;
    END IF;
    RETURN NULL;
END
$$;
-- The version before goes on: it never writes the table.
CREATE TRIGGER sign_in_rules_follow AFTER INSERT OR UPDATE ON customer.sign_in_rules
    FOR EACH ROW EXECUTE FUNCTION mail.sign_in_rules_follow();

-- A new mailbox begins with the rule of its company.
CREATE FUNCTION mail.new_mailbox_under_rules() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.kind = 'person' AND NOT NEW.two_step_exempt AND NEW.two_step_due_at IS NULL THEN
        NEW.two_step_due_at := (SELECT now() + make_interval(days => r.mailbox_two_step_days)
            FROM customer.sign_in_rules r WHERE r.customer_id = NEW.customer_id);
    END IF;
    RETURN NEW;
END
$$;
-- The version before goes on: it has no such rules, so this changes nothing.
CREATE TRIGGER new_mailbox_under_rules BEFORE INSERT ON mail.mailboxes
    FOR EACH ROW EXECUTE FUNCTION mail.new_mailbox_under_rules();

-- As in 0048, with the rules for signing in.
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
       m.release_requested_at IS NOT NULL AND m.address_free_at IS NULL AS address_releasing,
       m.allow_dav, m.allow_active_sync, coalesce(r.active_sync, false) AS customer_active_sync,
       m.two_step_due_at, m.two_step_exempt, m.two_step_locked, m.networks_exempt,
       coalesce(cardinality(r.mailbox_networks) > 0, false) AND NOT m.networks_exempt AND m.kind = 'person'
           AS networks_limited
FROM mail.mailboxes m
JOIN mail.domains d ON d.id = m.domain_id
JOIN customer.customers c ON c.id = m.customer_id
LEFT JOIN customer.sign_in_rules r ON r.customer_id = m.customer_id
WHERE m.status <> 'deleted';

-- The version before goes on: it only calls these functions, which know more tables.
DO $do$
DECLARE
    f record;
    body text;
BEGIN
    FOR f IN SELECT * FROM (VALUES
        ('customer.erase_step', 'people := ARRAY(SELECT id FROM identity.users WHERE customer_id = of.id);',
            $$DELETE FROM customer.sign_in_rules WHERE customer_id = of.id;
    people := ARRAY(SELECT id FROM identity.users WHERE customer_id = of.id);$$),
        -- The version before 0.14 would drop the rules without a word: nobody would have to use
        -- two-step sign-in, and everybody could sign in from everywhere.
        ('infrastructure.unknown_before', ') x (what, how_many)',
            $$, ('companies and resellers with rules for signing in', (
        SELECT (SELECT count(*) FROM customer.sign_in_rules r
                WHERE r.portal_two_step_from IS NOT NULL OR r.mailbox_two_step_days IS NOT NULL
                   OR r.portal_networks <> '{}' OR r.mailbox_networks <> '{}')
             + (SELECT count(*) FROM reseller.sign_in_rules r
                WHERE r.portal_two_step_from IS NOT NULL OR r.portal_networks <> '{}'))),
        ('mailboxes that wait for their two-step sign-in', (
        SELECT count(*) FROM mail.mailboxes WHERE two_step_locked AND status <> 'deleted')),
        -- It would leave them there for ever, because it knows nothing of them.
        ('mailboxes whose last change is not on the mail server yet, perhaps the end of such a rule', (
        SELECT count(*) FROM mail.mailboxes m
        WHERE m.server_work AND m.engine_id IS NOT NULL AND m.kind = 'person' AND m.status <> 'deleted'
          AND EXISTS (SELECT 1 FROM customer.sign_in_rules r WHERE r.customer_id = m.customer_id)))
    ) x (what, how_many)$$),
        -- The end of a time that people were given: never more than 30 days. A clock that was
        -- years ahead must not switch a rule off for years.
        ('infrastructure.times_ahead', '-- When something happened. Ten minutes',
            $$-- See 0055.
    SELECT place, columns, 'now() + interval ''31 days''', 'now() + interval ''30 days''', 'true',
        is_large, false FROM (VALUES
        ('customer.sign_in_rules', ARRAY['portal_two_step_from'], false),
        ('reseller.sign_in_rules', ARRAY['portal_two_step_from'], false),
        ('mail.mailboxes', ARRAY['two_step_due_at'], true)
    ) given (place, columns, is_large)
    UNION ALL
    -- When something happened. Ten minutes$$)
    ) v(name, old, new) LOOP
        body := pg_get_functiondef(f.name::regproc);
        IF strpos(body, f.old) = 0 THEN RAISE EXCEPTION '% is another function', f.name; END IF;
        EXECUTE replace(body, f.old, f.new);
    END LOOP;
END
$do$;
