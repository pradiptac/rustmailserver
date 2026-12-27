-- Lists, shared mailboxes, second domains and catch-all. All of them are rows of the tables
-- for mailboxes, forwarding addresses and domains, so limits, suspension, deletion and
-- abuse control count for them too.

-- A shared mailbox belongs to nobody: its members open it with their own sign-in.
ALTER TABLE mail.mailboxes ADD COLUMN kind text NOT NULL DEFAULT 'person'
    CHECK (kind IN ('person', 'shared'));
-- The version before goes on: the ID alone is unique already.
ALTER TABLE mail.mailboxes ADD CONSTRAINT mailboxes_id_customer UNIQUE (id, customer_id);

-- Both in the same domain of the same customer: the keys refuse everything else.
CREATE TABLE mail.mailbox_members (
    mailbox_id uuid NOT NULL,
    member_id uuid NOT NULL,
    domain_id uuid NOT NULL,
    customer_id uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (mailbox_id, member_id),
    FOREIGN KEY (mailbox_id, domain_id, customer_id)
        REFERENCES mail.mailboxes (id, domain_id, customer_id),
    FOREIGN KEY (member_id, domain_id, customer_id)
        REFERENCES mail.mailboxes (id, domain_id, customer_id),
    CHECK (mailbox_id <> member_id)
);
CREATE INDEX ON mail.mailbox_members (member_id);
CREATE INDEX ON mail.mailbox_members (customer_id);

-- A list has own mailboxes as members, and `destinations` for a few addresses outside.
ALTER TABLE mail.mail_forwarders
    ADD COLUMN kind text NOT NULL DEFAULT 'forwarder' CHECK (kind IN ('forwarder', 'list')),
    -- Every mailbox of the domain is a member, also those made later.
    ADD COLUMN everyone boolean NOT NULL DEFAULT false,
    -- Only people of the customer may write to it.
    ADD COLUMN internal_only boolean NOT NULL DEFAULT false,
    -- Those destinations to which the mail server passes nothing on, see mail.left_out().
    ADD COLUMN left_out text[] NOT NULL DEFAULT '{}';
-- The version before goes on: it writes one to five destinations, which stays allowed.
ALTER TABLE mail.mail_forwarders DROP CONSTRAINT mail_forwarders_destinations_check;
ALTER TABLE mail.mail_forwarders ADD CONSTRAINT mail_forwarders_destinations
    CHECK (cardinality(destinations) <= 5 AND (kind = 'list' OR cardinality(destinations) >= 1));
ALTER TABLE mail.mail_forwarders ADD CONSTRAINT only_lists_have_members
    CHECK (kind = 'list' OR NOT (everyone OR internal_only));

CREATE TABLE mail.list_members (
    forwarder_id uuid NOT NULL,
    mailbox_id uuid NOT NULL,
    domain_id uuid NOT NULL,
    customer_id uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (forwarder_id, mailbox_id),
    FOREIGN KEY (forwarder_id, domain_id, customer_id)
        REFERENCES mail.mail_forwarders (id, domain_id, customer_id),
    FOREIGN KEY (mailbox_id, domain_id, customer_id)
        REFERENCES mail.mailboxes (id, domain_id, customer_id)
);
CREATE INDEX ON mail.list_members (mailbox_id);
CREATE INDEX ON mail.list_members (customer_id);

ALTER TABLE mail.domains
    -- Set for a second domain: every address of the main one exists here too.
    ADD COLUMN main_domain_id uuid,
    -- Gets the mail to names that nobody has.
    ADD COLUMN catch_all_mailbox_id uuid,
    -- What the platform wants of the two, and what the mail server has.
    ADD COLUMN settings_revision bigint NOT NULL DEFAULT 1,
    ADD COLUMN applied_settings bigint NOT NULL DEFAULT 1,
    -- Whether the public MX is somebody else's, as the last successful lookup found.
    ADD COLUMN mx_elsewhere boolean NOT NULL DEFAULT false,
    -- Whether the mail server sends mail of other customers of ours there. NULL while an
    -- answer of the server is missing.
    ADD COLUMN sent_elsewhere boolean DEFAULT false,
    -- A second domain that is suspended only because its main one is.
    ADD COLUMN suspended_with_main boolean NOT NULL DEFAULT false;
ALTER TABLE mail.domains
    ADD CONSTRAINT domains_main FOREIGN KEY (main_domain_id, customer_id)
        REFERENCES mail.domains (id, customer_id),
    ADD CONSTRAINT domains_catch_all FOREIGN KEY (catch_all_mailbox_id, id, customer_id)
        REFERENCES mail.mailboxes (id, domain_id, customer_id),
    ADD CONSTRAINT only_one_step CHECK (main_domain_id <> id);
CREATE INDEX ON mail.domains (main_domain_id) WHERE main_domain_id IS NOT NULL;
CREATE INDEX ON mail.domains (catch_all_mailbox_id) WHERE catch_all_mailbox_id IS NOT NULL;

-- The same name in a second domain. Neither an alias nor a main address.
ALTER TABLE mail.addresses ADD COLUMN mirrored boolean NOT NULL DEFAULT false;
ALTER TABLE mail.addresses ADD CONSTRAINT mirrored_is_no_alias CHECK (NOT (mirrored AND alias));
-- The version before goes on: it writes only addresses in the domain of their mailbox.
ALTER TABLE mail.addresses DROP CONSTRAINT addresses_mailbox_id_domain_id_customer_id_fkey;
-- The version before goes on: it writes only addresses in the domain of their list.
ALTER TABLE mail.addresses DROP CONSTRAINT addresses_forwarder_id_domain_id_customer_id_fkey;
-- The version before goes on: the ID alone is unique already.
ALTER TABLE mail.mail_forwarders ADD CONSTRAINT mail_forwarders_id_customer UNIQUE (id, customer_id);
-- The version before goes on: its own keys were stricter than these.
ALTER TABLE mail.addresses
    ADD FOREIGN KEY (mailbox_id, customer_id) REFERENCES mail.mailboxes (id, customer_id),
    ADD FOREIGN KEY (forwarder_id, customer_id) REFERENCES mail.mail_forwarders (id, customer_id),
    ADD FOREIGN KEY (domain_id, customer_id) REFERENCES mail.domains (id, customer_id);

-- What the lost keys kept: outside of its own domain an address is mirrored, and then only
-- in a second domain of that one.
CREATE FUNCTION mail.address_is_at_home() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    home uuid;
BEGIN
    IF NEW.mailbox_id IS NOT NULL THEN
        SELECT domain_id INTO home FROM mail.mailboxes WHERE id = NEW.mailbox_id;
    ELSE
        SELECT domain_id INTO home FROM mail.mail_forwarders WHERE id = NEW.forwarder_id;
    END IF;
    IF NOT NEW.mirrored AND home IS DISTINCT FROM NEW.domain_id
        OR NEW.mirrored AND NOT EXISTS (SELECT 1 FROM mail.domains
                                        WHERE id = NEW.domain_id AND main_domain_id = home) THEN
        RAISE EXCEPTION 'address in a foreign domain' USING ERRCODE = 'foreign_key_violation';
    END IF;
    RETURN NEW;
END
$$;
-- The version before goes on: this refuses only what its own keys refused.
CREATE TRIGGER at_home BEFORE INSERT OR UPDATE OF domain_id, mailbox_id, forwarder_id, mirrored
    ON mail.addresses FOR EACH ROW EXECUTE FUNCTION mail.address_is_at_home();

-- Second domains and catch-all ---------------------------------------------------------

-- A mail server that was set up by an older version lacks the rules for second domains and
-- catch-all. The provisioning worker asks each server.
ALTER TABLE infrastructure.mail_nodes ADD COLUMN rules_version integer NOT NULL DEFAULT 0;

CREATE FUNCTION mail.one_step_only() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM mail.domains WHERE id = NEW.main_domain_id AND main_domain_id IS NOT NULL)
        OR EXISTS (SELECT 1 FROM mail.domains WHERE main_domain_id = NEW.id AND status <> 'deleted') THEN
        RAISE EXCEPTION 'second domain of a second domain' USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END
$$;
-- The version before goes on: it never writes this column.
CREATE TRIGGER one_step_only BEFORE INSERT OR UPDATE OF main_domain_id ON mail.domains
    FOR EACH ROW WHEN (NEW.main_domain_id IS NOT NULL) EXECUTE FUNCTION mail.one_step_only();

-- The mail server gets the names of these mailboxes and lists again.
CREATE FUNCTION mail.write_names_again(boxes uuid[], lists uuid[]) RETURNS void
LANGUAGE plpgsql AS $$
BEGIN
    -- Always in the same order, so that two changes never wait for each other: people first,
    -- because a change of theirs goes on to shared mailboxes and then to lists.
    PERFORM 1 FROM mail.mailboxes WHERE id = ANY (boxes) ORDER BY kind = 'shared', id FOR NO KEY UPDATE;
    UPDATE mail.mailboxes SET revision = revision + 1, next_run_at = now()
    WHERE id = ANY (boxes) AND status IN ('provisioning', 'active');
    PERFORM 1 FROM mail.mail_forwarders WHERE id = ANY (lists) ORDER BY id FOR NO KEY UPDATE;
    UPDATE mail.mail_forwarders SET revision = revision + 1, next_run_at = now()
    WHERE id = ANY (lists) AND status = 'active';
END
$$;

-- Every name of the main domain that nobody has in the second one.
CREATE FUNCTION mail.mirror_domain(second uuid) RETURNS void LANGUAGE plpgsql AS $$
DECLARE
    boxes uuid[];
    lists uuid[];
BEGIN
    WITH made AS (
        INSERT INTO mail.addresses (domain_id, customer_id, local_part, mailbox_id, forwarder_id, mirrored)
        SELECT d.id, d.customer_id, a.local_part, a.mailbox_id, a.forwarder_id, true
        FROM mail.domains d JOIN mail.addresses a ON a.domain_id = d.main_domain_id
        WHERE d.id = second
        ON CONFLICT DO NOTHING RETURNING mailbox_id, forwarder_id)
    SELECT array_agg(DISTINCT mailbox_id), array_agg(DISTINCT forwarder_id) INTO boxes, lists FROM made;
    PERFORM mail.write_names_again(boxes, lists);
END
$$;
CREATE FUNCTION mail.end_mirror(second uuid) RETURNS void LANGUAGE plpgsql AS $$
DECLARE
    boxes uuid[];
    lists uuid[];
BEGIN
    WITH gone AS (
        DELETE FROM mail.addresses WHERE domain_id = second AND mirrored
        RETURNING mailbox_id, forwarder_id)
    SELECT array_agg(DISTINCT mailbox_id), array_agg(DISTINCT forwarder_id) INTO boxes, lists FROM gone;
    PERFORM mail.write_names_again(boxes, lists);
END
$$;

-- A name that comes or goes in the main domain does so in the second ones, whoever writes
-- it. Whoever changes a name has the mail server write that mailbox or list anyway.
CREATE FUNCTION mail.mirror_address() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    freed record;
BEGIN
    IF TG_OP = 'INSERT' THEN
        INSERT INTO mail.addresses (domain_id, customer_id, local_part, mailbox_id, forwarder_id, mirrored)
        SELECT d.id, d.customer_id, NEW.local_part, NEW.mailbox_id, NEW.forwarder_id, true
        FROM mail.domains d
        WHERE d.main_domain_id = NEW.domain_id AND d.status NOT IN ('deleting', 'deleted')
        ON CONFLICT DO NOTHING;
        RETURN NULL;
    END IF;
    DELETE FROM mail.addresses a USING mail.domains d
    WHERE d.main_domain_id = OLD.domain_id AND a.domain_id = d.id AND a.mirrored
      AND a.local_part = OLD.local_part;
    -- A name that belonged to the second domain itself is free for the main one now.
    INSERT INTO mail.addresses (domain_id, customer_id, local_part, mailbox_id, forwarder_id, mirrored)
    SELECT d.id, d.customer_id, a.local_part, a.mailbox_id, a.forwarder_id, true
    FROM mail.domains d
    JOIN mail.addresses a ON a.domain_id = d.main_domain_id AND a.local_part = OLD.local_part
    WHERE d.id = OLD.domain_id AND d.status NOT IN ('deleting', 'deleted')
    ON CONFLICT DO NOTHING RETURNING mailbox_id, forwarder_id INTO freed;
    IF FOUND THEN
        PERFORM mail.write_names_again(ARRAY[freed.mailbox_id], ARRAY[freed.forwarder_id]);
    END IF;
    RETURN NULL;
END
$$;
-- The version before goes on: without second domains these find nothing to do.
CREATE TRIGGER mirror_new AFTER INSERT ON mail.addresses
    FOR EACH ROW WHEN (NOT NEW.mirrored) EXECUTE FUNCTION mail.mirror_address();
-- The version before goes on: without second domains these find nothing to do.
CREATE TRIGGER mirror_gone AFTER DELETE ON mail.addresses
    FOR EACH ROW WHEN (NOT OLD.mirrored) EXECUTE FUNCTION mail.mirror_address();

-- The address that gets the mail to unknown names. A second domain follows its main one.
-- NULL if there is none, or while its mailbox is suspended or deleted.
CREATE FUNCTION mail.catch_all_address(domain uuid) RETURNS text LANGUAGE sql STABLE AS $$
    SELECT a.local_part || '@' || d.name
    FROM mail.domains d
    LEFT JOIN mail.domains main ON main.id = d.main_domain_id
    JOIN mail.mailboxes m ON m.id = CASE WHEN main.id IS NULL THEN d.catch_all_mailbox_id
                                         ELSE main.catch_all_mailbox_id END
    JOIN mail.addresses a ON a.domain_id = d.id AND a.mailbox_id = m.id AND a.local_part = m.local_part
    WHERE d.id = domain AND m.status = 'active' AND m.purge_at IS NULL AND m.suspension_reason IS NULL
$$;

CREATE FUNCTION mail.catch_all_follows() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE mail.domains d
    SET settings_revision = settings_revision + 1, next_run_at = now(),
        catch_all_mailbox_id = CASE WHEN NEW.status IN ('purging', 'deleted') THEN NULL
                                    ELSE catch_all_mailbox_id END
    WHERE d.catch_all_mailbox_id = NEW.id
       OR d.main_domain_id IN (SELECT id FROM mail.domains WHERE catch_all_mailbox_id = NEW.id);
    RETURN NULL;
END
$$;
-- The version before goes on: without catch-all this finds nothing to do.
CREATE TRIGGER catch_all_follows AFTER UPDATE OF status, purge_at, suspension_reason ON mail.mailboxes
    FOR EACH ROW WHEN (OLD.state IS DISTINCT FROM NEW.state) EXECUTE FUNCTION mail.catch_all_follows();

-- Somebody who may not use the main domain may not use its second names either.
CREATE FUNCTION mail.suspend_with_main() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE mail.domains
    SET suspension_reason = NEW.suspension_reason, suspension_rank = NEW.suspension_rank,
        suspended_with_main = NEW.suspension_reason IS NOT NULL, next_run_at = now()
    WHERE main_domain_id = NEW.id AND status <> 'deleted'
      AND (suspended_with_main OR suspension_reason IS NULL);
    RETURN NULL;
END
$$;
-- The version before goes on: without second domains this finds nothing to do.
CREATE TRIGGER suspend_with_main AFTER UPDATE OF suspension_reason, suspension_rank ON mail.domains
    FOR EACH ROW WHEN (OLD.suspension_reason IS DISTINCT FROM NEW.suspension_reason
                       OR OLD.suspension_rank IS DISTINCT FROM NEW.suspension_rank)
    EXECUTE FUNCTION mail.suspend_with_main();

-- A new place on a mail server knows nothing of this yet.
CREATE FUNCTION mail.settings_unknown() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.sent_elsewhere := NULL;
    NEW.applied_settings := 0;
    RETURN NEW;
END
$$;
-- The version before goes on: it never reads these columns.
CREATE TRIGGER settings_unknown BEFORE UPDATE OF mail_node_id, engine_id ON mail.domains
    FOR EACH ROW WHEN (NEW.engine_id IS NOT NULL
                       AND (OLD.engine_id IS DISTINCT FROM NEW.engine_id
                            OR OLD.mail_node_id IS DISTINCT FROM NEW.mail_node_id))
    EXECUTE FUNCTION mail.settings_unknown();
-- The names in a second domain can be written once the server has that domain.
CREATE FUNCTION mail.second_domain_ready() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM mail.write_names_again(
        ARRAY(SELECT DISTINCT mailbox_id FROM mail.addresses WHERE domain_id = NEW.id AND mirrored),
        ARRAY(SELECT DISTINCT forwarder_id FROM mail.addresses WHERE domain_id = NEW.id AND mirrored));
    RETURN NULL;
END
$$;
-- The version before goes on: it has no second domains.
CREATE TRIGGER second_domain_ready AFTER UPDATE OF status, engine_id ON mail.domains
    FOR EACH ROW WHEN (NEW.main_domain_id IS NOT NULL AND NEW.status = 'active'
                       AND (OLD.engine_id IS DISTINCT FROM NEW.engine_id
                            OR OLD.status IS DISTINCT FROM NEW.status))
    EXECUTE FUNCTION mail.second_domain_ready();

-- Lists and shared mailboxes ------------------------------------------------------------

-- Shared mailboxes up to this number are free; each further one counts as a mailbox.
ALTER TABLE billing.plans ADD COLUMN shared_mailboxes integer NOT NULL DEFAULT 5
    CHECK (shared_mailboxes BETWEEN 0 AND 1000);
CREATE FUNCTION billing.shared_mailboxes(customer uuid) RETURNS bigint LANGUAGE sql STABLE AS $$
    SELECT coalesce((SELECT p.shared_mailboxes FROM billing.subscriptions s
                     JOIN billing.plans p ON p.id = s.plan_id
                     WHERE s.customer_id = customer AND s.status IN ('active', 'grace', 'blocked')),
                    5)::bigint
$$;

-- The version before goes on: both tables are new.
DO $$
DECLARE
    t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['mailbox_members', 'list_members']
    LOOP
        EXECUTE format('ALTER TABLE mail.%I ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY', t);
        EXECUTE format('CREATE POLICY scope ON mail.%I USING (
            (SELECT identity.sees_everything())
            OR customer_id IN (SELECT customer.visible_customers()))', t);
    END LOOP;
END
$$;

-- Lists and shared mailboxes ------------------------------------------------------------

-- What a customer has of its mailboxes for the limit of the plan. Shared ones are free up to
-- a number. Everywhere else a shared mailbox is a mailbox like others.
CREATE FUNCTION mail.counted_mailboxes(customer uuid, free bigint) RETURNS bigint
LANGUAGE sql STABLE AS $$
    SELECT count(*) FILTER (WHERE kind = 'person')
         + greatest(count(*) FILTER (WHERE kind = 'shared') - free, 0)
    FROM mail.mailboxes WHERE customer_id = customer AND status <> 'deleted'
$$;

-- Who is suspended or deleted leaves every list and shared mailbox at once, and comes back
-- when restored. Whatever changes a mailbox cannot forget that. The worker reads who belongs
-- to them now.
CREATE FUNCTION mail.groups_follow() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    -- Always in the same order, so that two changes never wait for each other.
    PERFORM 1 FROM mail.mailboxes
    WHERE id IN (SELECT mailbox_id FROM mail.mailbox_members WHERE member_id = NEW.id)
    ORDER BY id FOR NO KEY UPDATE;
    UPDATE mail.mailboxes
    SET revision = revision + 1, urgent = urgent OR NEW.state <> 'active', next_run_at = now()
    WHERE id IN (SELECT mailbox_id FROM mail.mailbox_members WHERE member_id = NEW.id)
        AND status IN ('provisioning', 'active');
    PERFORM 1 FROM mail.mail_forwarders
    WHERE kind = 'list' AND domain_id = NEW.domain_id AND (everyone AND NEW.kind = 'person'
        OR id IN (SELECT forwarder_id FROM mail.list_members WHERE mailbox_id = NEW.id))
    ORDER BY id FOR NO KEY UPDATE;
    UPDATE mail.mail_forwarders SET revision = revision + 1, next_run_at = now()
    WHERE kind = 'list' AND status = 'active' AND domain_id = NEW.domain_id
        AND (everyone AND NEW.kind = 'person'
             OR id IN (SELECT forwarder_id FROM mail.list_members WHERE mailbox_id = NEW.id));
    IF NEW.status = 'deleted' THEN
        DELETE FROM mail.mailbox_members WHERE NEW.id IN (member_id, mailbox_id);
        DELETE FROM mail.list_members WHERE mailbox_id = NEW.id;
    END IF;
    RETURN NULL;
END
$$;
-- The version before goes on: it has no lists and no members, so nothing happens there.
CREATE TRIGGER groups_follow AFTER UPDATE ON mail.mailboxes
    FOR EACH ROW WHEN (OLD.state IS DISTINCT FROM NEW.state
        OR (OLD.engine_id IS DISTINCT FROM NEW.engine_id AND NEW.state = 'active'))
    EXECUTE FUNCTION mail.groups_follow();
-- The version before goes on: it makes mailboxes that are not active yet.
CREATE TRIGGER groups_follow_new AFTER INSERT ON mail.mailboxes
    FOR EACH ROW WHEN (NEW.state = 'active') EXECUTE FUNCTION mail.groups_follow();

-- A list says who may write to it and how often. The mail server asks that only for mail that
-- somebody sends to it, so it passes none on to a list of another customer. (Within one
-- customer such destinations are refused.) The server delivers name+x@ like name@.
CREATE FUNCTION mail.without_extensions(addresses text[]) RETURNS text[]
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
    SELECT ARRAY(SELECT regexp_replace(address, '\+[^@]*@', '@') FROM unnest(addresses) address)
$$;
CREATE INDEX ON mail.mail_forwarders USING gin (mail.without_extensions(destinations))
    WHERE status = 'active';
CREATE FUNCTION mail.left_out(customer uuid, destinations text[]) RETURNS text[]
LANGUAGE sql STABLE AS $$
    SELECT ARRAY(
        SELECT destination FROM unnest(destinations) destination
        JOIN mail.domains d ON d.name = split_part(destination, '@', 2)
        JOIN mail.addresses a ON a.domain_id = d.id
            AND a.local_part = split_part(split_part(destination, '@', 1), '+', 1)
        JOIN mail.mail_forwarders l ON l.id = a.forwarder_id
        WHERE l.kind = 'list' AND l.customer_id <> customer ORDER BY 1)
$$;

CREATE FUNCTION mail.nothing_left_out() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.left_out := '{}';
    RETURN NEW;
END
$$;
-- The version before goes on: it never writes this column.
CREATE TRIGGER nothing_left_out BEFORE UPDATE OF status ON mail.mail_forwarders
    FOR EACH ROW WHEN (NEW.status = 'deleted') EXECUTE FUNCTION mail.nothing_left_out();

-- Who gets the mail of a list now, or of a forwarding address.
CREATE FUNCTION mail.recipients(forwarder uuid) RETURNS text[] LANGUAGE sql STABLE AS $$
    SELECT CASE WHEN f.kind = 'list' THEN f.passed_on || ARRAY(
        SELECT m.local_part || '@' || d.name FROM mail.mailboxes m
        JOIN mail.domains d ON d.id = m.domain_id
        WHERE m.domain_id = f.domain_id AND m.state = 'active'
          AND CASE WHEN f.everyone THEN m.kind = 'person'
                   ELSE m.id IN (SELECT l.mailbox_id FROM mail.list_members l
                                 WHERE l.forwarder_id = f.id) END
        ORDER BY 1) ELSE f.passed_on END
    FROM (SELECT *, ARRAY(SELECT unnest(destinations)
                          EXCEPT SELECT unnest(mail.left_out(customer_id, destinations))
                          ORDER BY 1) AS passed_on
          FROM mail.mail_forwarders WHERE id = forwarder) f
$$;

CREATE FUNCTION mail.list_ends() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM mail.list_members WHERE forwarder_id = NEW.id;
    RETURN NULL;
END
$$;
-- The version before goes on: it has no lists.
CREATE TRIGGER list_ends AFTER UPDATE OF status ON mail.mail_forwarders
    FOR EACH ROW WHEN (NEW.kind = 'list' AND NEW.status = 'deleted' AND OLD.status <> 'deleted')
    EXECUTE FUNCTION mail.list_ends();

-- Only our own people write to such a list: those of all domains that the customer has now.
CREATE FUNCTION mail.writers_follow() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM 1 FROM mail.mail_forwarders
    WHERE customer_id = NEW.customer_id AND internal_only ORDER BY id FOR NO KEY UPDATE;
    UPDATE mail.mail_forwarders SET revision = revision + 1, next_run_at = now()
    WHERE customer_id = NEW.customer_id AND internal_only AND status = 'active';
    RETURN NULL;
END
$$;
-- The version before goes on: it has no lists.
CREATE TRIGGER writers_follow AFTER UPDATE OF status ON mail.domains
    FOR EACH ROW WHEN (OLD.status IS DISTINCT FROM NEW.status
        AND 'active' IN (OLD.status, NEW.status))
    EXECUTE FUNCTION mail.writers_follow();

-- As in 0012 and 0010, but persons before shared mailboxes: whoever suspends a person holds
-- that row and then waits for the shared ones.
CREATE OR REPLACE FUNCTION mail.apply_customer_status() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM 1 FROM mail.mailboxes WHERE customer_id = NEW.id ORDER BY kind, id FOR NO KEY UPDATE;
    UPDATE mail.mailboxes
    SET revision = revision + 1, urgent = true, next_run_at = now()
    WHERE customer_id = NEW.id AND status IN ('provisioning', 'active');
    PERFORM 1 FROM mail.mail_forwarders WHERE customer_id = NEW.id ORDER BY id FOR NO KEY UPDATE;
    UPDATE mail.mail_forwarders SET revision = revision + 1, next_run_at = now()
    WHERE customer_id = NEW.id AND status = 'active';
    RETURN NULL;
END
$$;
CREATE OR REPLACE FUNCTION mail.open_sending() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM 1 FROM mail.mailboxes WHERE domain_id = NEW.id ORDER BY kind, id FOR NO KEY UPDATE;
    UPDATE mail.mailboxes SET revision = revision + 1, next_run_at = now()
    WHERE domain_id = NEW.id AND status IN ('provisioning', 'active');
    RETURN NULL;
END
$$;

-- As in 0033, with the kind and the number of members.
CREATE OR REPLACE VIEW mail.mailbox_details WITH (security_invoker = true) AS
SELECT m.id, m.customer_id, m.domain_id, m.local_part || '@' || d.name AS address,
       m.display_name, m.state, m.suspension_reason, m.purge_at, m.quota_bytes, m.used_bytes,
       m.checked_at, m.missing_since, m.import_id, m.created_at, m.server_work, m.last_error,
       d.suspension_reason IS NOT NULL AS domain_suspended,
       mail.mailbox_access(m.suspension_reason, m.purge_at IS NOT NULL, c.status,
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
                                         WHERE s.mailbox_id = m.id) END AS members
FROM mail.mailboxes m
JOIN mail.domains d ON d.id = m.domain_id
JOIN customer.customers c ON c.id = m.customer_id
WHERE m.status <> 'deleted';

-- As in 0030, but a person gets the mail to postmaster@ if there is one: a shared mailbox may
-- have no members.
CREATE OR REPLACE FUNCTION mail.wrong_contacts(only_domain uuid)
RETURNS TABLE (customer_id uuid, domain_id uuid, local_part text, address text,
               forwarder uuid, destination text)
LANGUAGE sql STABLE AS $$
    SELECT d.customer_id, d.id, contact.name, contact.name || '@' || d.name, f.id, m.address
    FROM mail.domains d
    CROSS JOIN (VALUES ('postmaster'), ('abuse')) contact (name)
    LEFT JOIN mail.addresses a ON a.domain_id = d.id AND a.local_part = contact.name
    LEFT JOIN mail.mail_forwarders f ON f.id = a.forwarder_id
    LEFT JOIN LATERAL (
        SELECT m.local_part || '@' || d.name AS address FROM mail.mailboxes m
        WHERE m.domain_id = d.id AND m.status IN ('provisioning', 'active')
          AND m.purge_at IS NULL AND m.suspension_reason IS DISTINCT FROM 'abuse'
        ORDER BY m.kind, m.id LIMIT 1) m ON true
    WHERE d.status = 'active' AND d.moving_since IS NULL
      AND (only_domain IS NULL OR d.id = only_domain)
      -- That of a main domain belongs to that one.
      AND a.mirrored IS NOT TRUE
      AND CASE WHEN a.domain_id IS NULL THEN m.address IS NOT NULL
               ELSE f.automatic AND f.status = 'active'
                    AND f.destinations IS DISTINCT FROM ARRAY[m.address] END
$$;

-- Moves to another mail server --------------------------------------------------------------

-- A main domain moves together with all its second domains. Each of them has a row of its own,
-- so whoever asks about the move of a domain finds it, and `main_move_id` names the one that
-- leads. Only that one is worked on until the domains are open on the new server. After that
-- the old copy of each domain is deleted by itself.
ALTER TABLE infrastructure.mail_moves ADD COLUMN main_move_id uuid;
-- The version before goes on: the ID alone is unique already.
ALTER TABLE infrastructure.mail_moves
    ADD CONSTRAINT mail_moves_way UNIQUE (id, customer_id, source_node_id, target_node_id);
-- The same customer and the same way, whatever the code does.
-- The version before goes on: it leaves the new column empty.
ALTER TABLE infrastructure.mail_moves
    ADD CONSTRAINT moves_with_main FOREIGN KEY (main_move_id, customer_id, source_node_id, target_node_id)
        REFERENCES infrastructure.mail_moves (id, customer_id, source_node_id, target_node_id),
    ADD CONSTRAINT leads_or_follows CHECK (main_move_id <> id);
CREATE INDEX ON infrastructure.mail_moves (main_move_id) WHERE main_move_id IS NOT NULL;

-- A main domain and its second ones close and open in one transaction, or not at all. That also
-- keeps a worker of the version before, which knows nothing of them, from half a move.
CREATE FUNCTION infrastructure.move_together() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    first record;
BEGIN
    IF NEW.main_move_id IS NOT NULL THEN
        SELECT m.main_move_id, m.status, m.opened_at INTO first FROM infrastructure.mail_moves m
        WHERE m.id = NEW.main_move_id;
        IF first.main_move_id IS NOT NULL THEN
            RAISE EXCEPTION 'the leading move follows another one' USING ERRCODE = 'check_violation';
        END IF;
        IF NEW.status IN ('closing', 'redirecting', 'opened') AND first.opened_at IS NULL
            AND first.status IS DISTINCT FROM NEW.status THEN
            RAISE EXCEPTION 'a second domain moves only together with its main domain'
                USING ERRCODE = 'check_violation';
        END IF;
        RETURN NEW;
    END IF;
    IF TG_OP = 'INSERT' OR NEW.status NOT IN ('closing', 'opened') OR NEW.status = OLD.status THEN
        RETURN NEW;
    END IF;
    IF EXISTS (
        SELECT 1 FROM mail.domains d
        LEFT JOIN infrastructure.mail_moves v ON v.domain_id = d.id AND v.main_move_id = NEW.id
            AND v.ended_at IS NULL
        WHERE (d.main_domain_id = NEW.domain_id AND d.status = 'active' OR v.id IS NOT NULL)
          AND CASE NEW.status WHEN 'closing' THEN v.target_engine_id IS NULL OR d.moving_since IS NULL
                              ELSE d.mail_node_id IS DISTINCT FROM NEW.target_node_id END) THEN
        RAISE EXCEPTION 'the second domains have to move as well' USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END
$$;
-- The version before goes on: it plans no move of a main domain, and is kept away from ours.
CREATE TRIGGER move_together BEFORE INSERT OR UPDATE OF status, main_move_id
    ON infrastructure.mail_moves
    FOR EACH ROW EXECUTE FUNCTION infrastructure.move_together();

-- The second domains that go along, or did: not those that left the main domain before.
CREATE FUNCTION infrastructure.moves_along(move uuid) RETURNS text[] LANGUAGE sql STABLE AS $$
    SELECT ARRAY(SELECT d.name FROM infrastructure.mail_moves m
                 JOIN infrastructure.mail_moves l ON l.id = m.main_move_id
                 JOIN mail.domains d ON d.id = m.domain_id
                 WHERE m.main_move_id = move
                   AND (m.status <> 'cancelled' OR m.ended_at = l.ended_at)
                 ORDER BY 1)
$$;

-- Not `held_since`: after a restore a person decides about each domain, and the leading move
-- goes on only when none of them is held.
CREATE FUNCTION infrastructure.move_leads() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE infrastructure.mail_moves
    SET status = NEW.status, close_at = NEW.close_at, short_notice = NEW.short_notice,
        closed_at = NEW.closed_at, redirected_at = NEW.redirected_at, opened_at = NEW.opened_at,
        clean_at = NEW.clean_at, ended_at = NEW.ended_at, cancel_reason = NEW.cancel_reason,
        cancel_requested_at = NEW.cancel_requested_at, next_run_at = NEW.next_run_at,
        -- Says whether a worker may have touched the servers.
        lease_id = CASE WHEN NEW.lease_id IS NOT NULL THEN gen_random_uuid() END
    WHERE main_move_id = NEW.id AND opened_at IS NULL AND ended_at IS NULL AND held_since IS NULL;
    RETURN NULL;
END
$$;
-- The version before goes on: none of its moves leads another one.
CREATE TRIGGER move_leads AFTER UPDATE OF status, close_at, short_notice, redirected_at
    ON infrastructure.mail_moves
    FOR EACH ROW WHEN (NEW.main_move_id IS NULL AND OLD.opened_at IS NULL AND OLD.ended_at IS NULL
        AND (OLD.status, OLD.close_at, OLD.short_notice, OLD.redirected_at)
            IS DISTINCT FROM (NEW.status, NEW.close_at, NEW.short_notice, NEW.redirected_at))
    EXECUTE FUNCTION infrastructure.move_leads();
