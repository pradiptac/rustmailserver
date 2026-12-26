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
    ADD COLUMN internal_only boolean NOT NULL DEFAULT false;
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
    -- Always in the same order, so that two changes never wait for each other.
    PERFORM 1 FROM mail.mailboxes WHERE id = ANY (boxes) ORDER BY id FOR NO KEY UPDATE;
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

-- As before, except for names of a main domain: these are right as they are.
CREATE OR REPLACE FUNCTION mail.wrong_contacts(only_domain uuid) RETURNS TABLE
    (customer_id uuid, domain_id uuid, local_part text, address text, forwarder uuid, destination text)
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
        ORDER BY m.id LIMIT 1) m ON true
    WHERE d.status = 'active' AND d.moving_since IS NULL
      AND (only_domain IS NULL OR d.id = only_domain) AND a.mirrored IS NOT TRUE
      AND CASE WHEN a.domain_id IS NULL THEN m.address IS NOT NULL
               ELSE f.automatic AND f.status = 'active'
                    AND f.destinations IS DISTINCT FROM ARRAY[m.address] END
$$;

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
