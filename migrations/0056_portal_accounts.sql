-- Rules for the people in the portals (0055), and what they need. All additions.

-- When the person behind a session last entered the own password, and a code if two-step
-- sign-in is on. For ten minutes the session may then do what a stolen one must not:
-- set passwords of others, change roles or the rules for signing in.
ALTER TABLE identity.user_sessions ADD COLUMN confirmed_at timestamptz;

-- The last complete sign-in. The history of sign-ins ends after a year and is long.
ALTER TABLE identity.users ADD COLUMN last_sign_in_at timestamptz;
-- The migration runs without a scope, and the tables hide their rows then.
-- The version before goes on: it is only for this migration.
SELECT set_config('app.scope', 'system', true);
UPDATE identity.users u SET last_sign_in_at = h.last_at
FROM (SELECT user_id, max(created_at) AS last_at FROM identity.login_history
      WHERE outcome = 'success' GROUP BY user_id) h
WHERE h.user_id = u.id;

-- Right password, but a network that the company does not allow.
-- The version before goes on: it writes only the outcomes from before.
ALTER TABLE identity.login_history DROP CONSTRAINT login_history_outcome_check;
-- The version before goes on: this allows more than the rule before.
ALTER TABLE identity.login_history ADD CONSTRAINT login_history_outcome_check CHECK (outcome IN
    ('success', 'wrong_password', 'unknown_address', 'delayed', 'not_active', 'wrong_code',
     'wrong_network'));

-- The last reminder that went to people without two-step sign-in: so many days before the
-- date. NULL: none for this date.
ALTER TABLE customer.sign_in_rules ADD COLUMN portal_reminded smallint;
ALTER TABLE reseller.sign_in_rules ADD COLUMN portal_reminded smallint;

-- What the own company asks of somebody in a portal. People of a reseller follow the rule of
-- that reseller and never that of a customer or of a reseller above it. The platform has none.
-- `ROWS 1`: this is read at every request. With the 1000 rows that PostgreSQL expects otherwise,
-- it compiles the whole query each time, which takes a hundred times longer than running it.
CREATE FUNCTION identity.portal_rules(reseller uuid, customer uuid,
    OUT two_step_from timestamptz, OUT networks cidr[]) RETURNS SETOF record
LANGUAGE sql STABLE ROWS 1 SET search_path = pg_catalog, pg_temp AS $$
    SELECT r.portal_two_step_from, r.portal_networks FROM customer.sign_in_rules r
    WHERE r.customer_id = customer
    UNION ALL
    SELECT r.portal_two_step_from, r.portal_networks FROM reseller.sign_in_rules r
    WHERE r.reseller_id = reseller
$$;

-- A change for the portals, or a reminder, is no work for the mailboxes and need not wait for
-- them.
-- The version before goes on: it never writes the table.
CREATE OR REPLACE TRIGGER sign_in_rules_follow
    AFTER INSERT OR UPDATE OF mailbox_two_step_days, mailbox_networks ON customer.sign_in_rules
    FOR EACH ROW EXECUTE FUNCTION mail.sign_in_rules_follow();

-- The version before goes on: it only calls this function, which forgets one thing more.
DO $do$
DECLARE
    body text := pg_get_functiondef('customer.erase_step'::regproc);
    anchor constant text := $$display_name = 'Erased user',$$;
BEGIN
    IF strpos(body, anchor) = 0 THEN RAISE EXCEPTION 'customer.erase_step is another function'; END IF;
    EXECUTE replace(body, anchor, anchor || ' last_sign_in_at = NULL,');
END
$do$;
