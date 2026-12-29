-- Countries of sign-ins and warnings about new ones, sign-ins that the mail server refuses
-- because of the networks of a company. All additions.

-- Where a mailbox was opened from. Longer than the mail log: otherwise a month of holiday would
-- make the own country a new one. Without addresses, and gone a year after the last sign-in.
CREATE TABLE trace.sign_in_countries (
    mailbox_id uuid NOT NULL REFERENCES mail.mailboxes ON DELETE CASCADE,
    customer_id uuid NOT NULL,
    country text NOT NULL CHECK (country ~ '^[A-Z]{2}$'),
    first_at timestamptz NOT NULL,
    last_at timestamptz NOT NULL,
    -- When it was new, for the first time or after half a year, and how the mailbox was opened.
    new_at timestamptz NOT NULL,
    way text NOT NULL,
    -- Somebody has decided whether it is worth a warning, and who has not got it yet. A minute
    -- passes before that, because the mail server can take back a success.
    judged boolean NOT NULL DEFAULT false,
    warn_owner boolean NOT NULL DEFAULT false,
    warn_administrators boolean NOT NULL DEFAULT false,
    PRIMARY KEY (mailbox_id, country)
);
CREATE INDEX ON trace.sign_in_countries (customer_id, country);
CREATE INDEX sign_in_countries_work ON trace.sign_in_countries (customer_id)
    WHERE NOT judged OR warn_owner OR warn_administrators;
ALTER TABLE trace.sign_in_countries ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON trace.sign_in_countries USING (
    (SELECT identity.sees_everything()) OR customer_id IN (SELECT customer.visible_customers()));

-- A program that keeps trying with the right password from a network that is not allowed: how
-- often since the hour began.
CREATE TABLE trace.wrong_networks (
    mailbox_id uuid PRIMARY KEY REFERENCES mail.mailboxes ON DELETE CASCADE,
    customer_id uuid NOT NULL,
    since timestamptz NOT NULL,
    last_at timestamptz NOT NULL,
    count integer NOT NULL,
    way text NOT NULL,
    -- The last email to the owner, and whether the administrators still have to get theirs.
    told_at timestamptz,
    warn_administrators boolean NOT NULL DEFAULT false
);
CREATE INDEX ON trace.wrong_networks (customer_id);
ALTER TABLE trace.wrong_networks ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON trace.wrong_networks USING (
    (SELECT identity.sees_everything()) OR customer_id IN (SELECT customer.visible_customers()));

-- The time before the last one, for when the mail server takes a success back.
ALTER TABLE trace.last_sign_ins ADD COLUMN before_at timestamptz;

-- The version before goes on: it writes only the results from before.
ALTER TABLE trace.sign_ins DROP CONSTRAINT sign_ins_result_check;
-- The version before goes on: this allows more than the rule before.
ALTER TABLE trace.sign_ins ADD CONSTRAINT sign_ins_result_check CHECK (result IN
    ('ok', 'wrong_password', 'code_missing', 'suspended', 'wrong_network'));

-- Emails about sign-ins from a new country, for the mailboxes and the people in the portal.
ALTER TABLE customer.sign_in_rules ADD COLUMN country_warnings boolean NOT NULL DEFAULT true;

ALTER TABLE customer.customers
    -- The countries that the log knew already are in the table. Nobody is warned before.
    ADD COLUMN countries_since timestamptz,
    -- The last email to the administrators about new countries.
    ADD COLUMN countries_told_at timestamptz,
    -- And the last one about programs in networks that are not allowed.
    ADD COLUMN networks_told_at timestamptz;
-- The last one to the owner.
ALTER TABLE mail.mailboxes ADD COLUMN countries_told_at timestamptz;

-- Somebody signed in to a portal from a country that was new for this person.
ALTER TABLE identity.login_history ADD COLUMN new_country text CHECK (new_country ~ '^[A-Z]{2}$');
CREATE INDEX login_history_new_country ON identity.login_history (created_at)
    WHERE new_country IS NOT NULL;
ALTER TABLE identity.users ADD COLUMN countries_told_at timestamptz;

-- The version before goes on: it only calls these functions, which know more tables.
DO $do$
DECLARE
    f record;
    body text;
BEGIN
    FOR f IN SELECT * FROM (VALUES
        ('trace.erase', $$'last_sign_ins']$$, $$'last_sign_ins', 'sign_in_countries', 'wrong_networks']$$),
        ('infrastructure.times_ahead', $$('abuse.sending_counts', ARRAY['hour'], NULL, 'true', false),$$,
            $$('abuse.sending_counts', ARRAY['hour'], NULL, 'true', false),
        -- See 0058. Otherwise nobody would be warned until then.
        ('trace.sign_in_countries', ARRAY['first_at', 'last_at', 'new_at'], 'now()', 'true', true),
        ('trace.wrong_networks', ARRAY['since', 'last_at', 'told_at'], 'now()', 'true', false),
        ('customer.customers', ARRAY['countries_since', 'countries_told_at', 'networks_told_at'], 'now()', 'true', false),
        ('mail.mailboxes', ARRAY['countries_told_at'], 'now()', 'true', true),
        ('identity.users', ARRAY['countries_told_at'], 'now()', 'true', true),$$)
    ) v(name, old, new) LOOP
        body := pg_get_functiondef(f.name::regproc);
        IF strpos(body, f.old) = 0 THEN RAISE EXCEPTION '% is another function', f.name; END IF;
        EXECUTE replace(body, f.old, f.new);
    END LOOP;
END
$do$;
