-- The mail server shuts an address out for an hour after 100 refusals within one hour of the
-- clock, over all mailboxes and protocols. So six phones of one office can shut out everybody
-- there, and none of them is conspicuous by itself. This counts as the mail server does.
CREATE TABLE trace.refused_addresses (
    hour timestamptz NOT NULL,
    -- With IPv6 the /64, as the mail server counts it.
    address inet NOT NULL,
    customer_id uuid NOT NULL,
    -- Refusals at mailboxes of this customer, and how many of them only because of the network.
    count integer NOT NULL,
    networks integer NOT NULL,
    last_at timestamptz NOT NULL,
    -- The email to the administrators of this customer.
    told_at timestamptz,
    PRIMARY KEY (hour, address, customer_id)
);
CREATE INDEX ON trace.refused_addresses (customer_id);
ALTER TABLE trace.refused_addresses ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON trace.refused_addresses USING (
    (SELECT identity.sees_everything()) OR customer_id IN (SELECT customer.visible_customers()));

-- The version before goes on: it only calls these functions, which know one table more.
DO $do$
DECLARE
    f record;
    body text;
BEGIN
    FOR f IN SELECT * FROM (VALUES
        ('trace.erase', $$'wrong_networks']$$, $$'wrong_networks', 'refused_addresses']$$),
        ('infrastructure.times_ahead', $$('abuse.sending_counts', ARRAY['hour'], NULL, 'true', false),$$,
            $$('abuse.sending_counts', ARRAY['hour'], NULL, 'true', false),
        ('trace.refused_addresses', ARRAY['hour', 'last_at', 'told_at'], NULL, 'true', false),$$)
    ) v(name, old, new) LOOP
        body := pg_get_functiondef(f.name::regproc);
        IF strpos(body, f.old) = 0 THEN RAISE EXCEPTION '% is another function', f.name; END IF;
        EXECUTE replace(body, f.old, f.new);
    END LOOP;
END
$do$;
