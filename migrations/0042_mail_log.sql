-- "Where is my email?": what became of each message for each recipient, and who signed in to
-- which mailbox. Neither subjects nor contents. Kept for the days of RM__MAIL_LOG__DAYS.

CREATE SCHEMA trace;
GRANT USAGE ON SCHEMA trace TO platform_app;
-- The version before goes on: the schema is new.
ALTER DEFAULT PRIVILEGES IN SCHEMA trace
    GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO platform_app;

-- One row for one recipient and one customer: mail between two customers makes two rows, and
-- neither says anything about the recipients of the other.
CREATE TABLE trace.deliveries (
    day date NOT NULL,
    -- The number that the mail server gave the message, which begins with the time, and then a
    -- part of a hash of everything that makes the row different from its neighbours.
    id uuid NOT NULL,
    mail_node_id uuid NOT NULL,
    customer_id uuid NOT NULL,
    -- The mailbox, or the list or forwarding address of `passed_on`.
    holder_id uuid NOT NULL,
    direction text NOT NULL CHECK (direction IN ('sent', 'received', 'passed_on')),
    -- NULL for automatic notices, which have no sender.
    sender text CHECK (length(sender) <= 320),
    recipient text NOT NULL CHECK (length(recipient) <= 320),
    -- The list or forwarding address that passed it on.
    list text CHECK (length(list) <= 320),
    -- By a forwarding rule of the mailbox.
    automatic boolean NOT NULL DEFAULT false,
    state text NOT NULL CHECK (state IN ('waiting', 'delayed', 'sorted', 'delivered', 'junk',
                                         'to_list', 'refused', 'expired')),
    changed_at timestamptz NOT NULL,
    next_try timestamptz,
    size bigint,
    other_server boolean,
    reason text CHECK (length(reason) <= 30),
    code smallint,
    -- Of a foreign server, so only for those who sent the message.
    answer text CHECK (length(answer) <= 200),
    CHECK (direction <> 'received' OR code IS NULL AND answer IS NULL),
    CHECK ((direction = 'passed_on') = (list IS NOT NULL)),
    PRIMARY KEY (day, id)
) PARTITION BY RANGE (day);
CREATE INDEX ON trace.deliveries (holder_id, id);
CREATE INDEX ON trace.deliveries (customer_id, id);

-- Sign-ins of mailboxes, added up by day and address.
CREATE TABLE trace.sign_ins (
    day date NOT NULL,
    mailbox_id uuid NOT NULL,
    customer_id uuid NOT NULL,
    way text NOT NULL CHECK (way IN ('webmail', 'imap', 'pop3', 'sending', 'other')),
    result text NOT NULL CHECK (result IN ('ok', 'wrong_password', 'code_missing', 'suspended')),
    -- NULL: not known, or one of too many.
    address inet,
    app_password text CHECK (length(app_password) <= 64),
    count integer NOT NULL,
    first_at timestamptz NOT NULL,
    last_at timestamptz NOT NULL,
    UNIQUE NULLS NOT DISTINCT (day, mailbox_id, way, result, address, app_password)
) PARTITION BY RANGE (day);
CREATE INDEX ON trace.sign_ins (mailbox_id, day);
CREATE INDEX ON trace.sign_ins (customer_id, day);

-- Stays longer than the log, to find mailboxes that nobody uses.
CREATE TABLE trace.last_sign_ins (
    mailbox_id uuid NOT NULL REFERENCES mail.mailboxes ON DELETE CASCADE,
    way text NOT NULL,
    customer_id uuid NOT NULL,
    at timestamptz NOT NULL,
    PRIMARY KEY (mailbox_id, way)
);
CREATE INDEX ON trace.last_sign_ins (customer_id);

-- Mail to names that nobody has: often a spelling mistake, or a mailbox that was forgotten.
CREATE TABLE trace.unknown_recipients (
    day date NOT NULL,
    domain_id uuid NOT NULL,
    customer_id uuid NOT NULL,
    address text NOT NULL CHECK (length(address) <= 320),
    -- NULL for the customer's own people.
    server inet,
    count integer NOT NULL,
    last_at timestamptz NOT NULL,
    UNIQUE NULLS NOT DISTINCT (day, domain_id, address, server)
) PARTITION BY RANGE (day);
CREATE INDEX ON trace.unknown_recipients (customer_id, day);

-- Which list or forwarding address a connection wrote to. The event of the message itself only
-- names the members, and those must not be shown to a sender. Kept for two days.
CREATE TABLE trace.lists_written_to (
    mail_node_id uuid NOT NULL REFERENCES infrastructure.mail_nodes ON DELETE CASCADE,
    span_id bigint NOT NULL,
    address text NOT NULL,
    at timestamptz NOT NULL,
    PRIMARY KEY (mail_node_id, span_id, address, at)
);
CREATE INDEX ON trace.lists_written_to (at);

-- What became of mail before its sender is proven. Nobody sees it, and without the proof it
-- goes after two days: it may be a forgery.
CREATE TABLE trace.unproven (
    mail_node_id uuid NOT NULL REFERENCES infrastructure.mail_nodes ON DELETE CASCADE,
    queue_id bigint NOT NULL,
    recipient text NOT NULL,
    at timestamptz NOT NULL,
    result jsonb NOT NULL,
    PRIMARY KEY (mail_node_id, queue_id, recipient)
);
CREATE INDEX ON trace.unproven (at);

-- Reports that were taken in. A mail server repeats one if our answer did not arrive.
CREATE TABLE trace.batches (
    mail_node_id uuid NOT NULL REFERENCES infrastructure.mail_nodes ON DELETE CASCADE,
    digest bytea NOT NULL,
    at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (mail_node_id, digest)
);
CREATE INDEX ON trace.batches (at);

-- Since when each mail server reports, and until when it did.
CREATE TABLE trace.servers (
    mail_node_id uuid PRIMARY KEY REFERENCES infrastructure.mail_nodes ON DELETE CASCADE,
    since timestamptz NOT NULL,
    last_at timestamptz NOT NULL
);
CREATE TABLE trace.gaps (
    mail_node_id uuid NOT NULL REFERENCES infrastructure.mail_nodes ON DELETE CASCADE,
    from_at timestamptz NOT NULL,
    to_at timestamptz NOT NULL,
    PRIMARY KEY (mail_node_id, from_at)
);

ALTER TABLE trace.deliveries ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON trace.deliveries USING (
    (SELECT identity.sees_everything()) OR customer_id IN (SELECT customer.visible_customers()));
ALTER TABLE trace.sign_ins ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON trace.sign_ins USING (
    (SELECT identity.sees_everything()) OR customer_id IN (SELECT customer.visible_customers()));
ALTER TABLE trace.last_sign_ins ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON trace.last_sign_ins USING (
    (SELECT identity.sees_everything()) OR customer_id IN (SELECT customer.visible_customers()));
ALTER TABLE trace.unknown_recipients ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON trace.unknown_recipients USING (
    (SELECT identity.sees_everything()) OR customer_id IN (SELECT customer.visible_customers()));

ALTER TABLE trace.lists_written_to ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON trace.lists_written_to USING ((SELECT identity.sees_everything()));
ALTER TABLE trace.unproven ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON trace.unproven USING ((SELECT identity.sees_everything()));
ALTER TABLE trace.batches ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON trace.batches USING ((SELECT identity.sees_everything()));

-- Whoever sees a domain has to know what its log does not have. `mail.domains` has a policy too.
ALTER TABLE trace.servers ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON trace.servers USING ((SELECT identity.sees_everything())
    OR mail_node_id IN (SELECT d.mail_node_id FROM mail.domains d));
ALTER TABLE trace.gaps ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON trace.gaps USING ((SELECT identity.sees_everything())
    OR mail_node_id IN (SELECT d.mail_node_id FROM mail.domains d));

-- Tables for the days from three days ago until in a week. The partitions have no policy, so they
-- show nothing: everybody goes through the tables above.
CREATE FUNCTION trace.make_days() RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '2s' AS $$
DECLARE
    today date := (now() AT TIME ZONE 'UTC')::date;
    place text;
    name text;
BEGIN
    -- Two workers at once would both try to make the same table.
    PERFORM pg_advisory_xact_lock(hashtext('trace.make_days'));
    FOR n IN -3..7 LOOP
        FOREACH place IN ARRAY ARRAY['deliveries', 'sign_ins', 'unknown_recipients'] LOOP
            name := place || '_' || to_char(today + n, 'YYYYMMDD');
            CONTINUE WHEN to_regclass(format('trace.%I', name)) IS NOT NULL;
            EXECUTE format('CREATE TABLE trace.%I PARTITION OF trace.%I FOR VALUES FROM (%L) TO (%L)',
                name, place, today + n, today + n + 1);
            EXECUTE format('ALTER TABLE trace.%I ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY', name);
        END LOOP;
    END LOOP;
END
$$;

-- Which of these days can be written.
CREATE FUNCTION trace.has_days(days date[]) RETURNS SETOF date
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp AS $$
    SELECT day FROM unnest(days) day
    WHERE to_regclass('trace.deliveries_' || to_char(day, 'YYYYMMDD')) IS NOT NULL
$$;

-- Drops what is older than `keep` days, one day at a time. True while there is more. Never while
-- it is uncertain what day it is.
CREATE FUNCTION trace.drop_day(keep integer) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp SET lock_timeout = '2s' AS $$
DECLARE
    first text := to_char((now() AT TIME ZONE 'UTC')::date - keep, 'YYYYMMDD');
    old text;
BEGIN
    IF keep IS NULL OR keep NOT BETWEEN 7 AND 180 THEN
        RAISE EXCEPTION 'the log is kept for 7 to 180 days';
    END IF;
    IF NOT infrastructure.time_is_sure() THEN RETURN false; END IF;
    SELECT c.relname INTO old FROM pg_inherits i JOIN pg_class c ON c.oid = i.inhrelid
    WHERE i.inhparent IN ('trace.deliveries'::regclass, 'trace.sign_ins'::regclass,
                          'trace.unknown_recipients'::regclass)
      AND right(c.relname, 8) < first
    ORDER BY right(c.relname, 8) LIMIT 1;
    IF NOT FOUND THEN RETURN false; END IF;
    EXECUTE format('DROP TABLE trace.%I', old);
    RETURN true;
END
$$;

-- Everything of a customer who wants to be forgotten. True while there is more.
CREATE FUNCTION trace.erase(customer uuid, most integer) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    pieces integer := audit.at_most(most);
    place text;
    gone bigint;
BEGIN
    FOREACH place IN ARRAY ARRAY['deliveries', 'sign_ins', 'unknown_recipients', 'last_sign_ins'] LOOP
        EXECUTE format('DELETE FROM trace.%1$I WHERE (tableoid, ctid) IN
            (SELECT tableoid, ctid FROM trace.%1$I WHERE customer_id = $1 LIMIT $2)', place)
            USING customer, pieces;
        GET DIAGNOSTICS gone = ROW_COUNT;
        IF gone > 0 THEN RETURN true; END IF;
    END LOOP;
    RETURN false;
END
$$;

REVOKE EXECUTE ON FUNCTION trace.make_days, trace.has_days, trace.drop_day, trace.erase FROM PUBLIC;
GRANT EXECUTE ON FUNCTION trace.make_days, trace.has_days, trace.drop_day TO platform_app;
-- The version before goes on: it only makes tables of the new schema.
SELECT trace.make_days();

-- Not for support staff by itself: only inside a customer that they opened.
INSERT INTO identity.permissions (code, description) VALUES
    ('mail-log:read', 'See to whom mailboxes write, from whom they get mail, and their sign-ins');
INSERT INTO identity.role_permissions (role, permission) VALUES
    ('SUPER_ADMIN', 'mail-log:read'), ('SUPPORT_AGENT', 'mail-log:read'),
    ('MASTER_RESELLER', 'mail-log:read'), ('RESELLER_ADMIN', 'mail-log:read'),
    ('CUSTOMER_ADMIN', 'mail-log:read');
INSERT INTO identity.grantable_permissions (role, tenant_kind, permission) VALUES
    ('RESELLER_STAFF', 'master', 'mail-log:read'), ('RESELLER_STAFF', 'reseller', 'mail-log:read'),
    ('CUSTOMER_STAFF', 'customer', 'mail-log:read');
