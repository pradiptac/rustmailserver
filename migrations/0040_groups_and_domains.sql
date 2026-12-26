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
    -- Whether the mail server sends mail of other customers of ours to the public MX,
    -- because that is not ours yet. NULL while an answer of the server is missing.
    ADD COLUMN sent_elsewhere boolean DEFAULT false;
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

-- Who gets the mail of a list now, or of a forwarding address.
CREATE FUNCTION mail.recipients(forwarder uuid) RETURNS text[] LANGUAGE sql STABLE AS $$
    SELECT CASE WHEN f.kind = 'list' THEN f.destinations || ARRAY(
        SELECT m.local_part || '@' || d.name FROM mail.mailboxes m
        JOIN mail.domains d ON d.id = m.domain_id
        WHERE m.domain_id = f.domain_id AND m.state = 'active'
          AND CASE WHEN f.everyone THEN m.kind = 'person'
                   ELSE m.id IN (SELECT l.mailbox_id FROM mail.list_members l
                                 WHERE l.forwarder_id = f.id) END
        ORDER BY 1) ELSE f.destinations END
    FROM mail.mail_forwarders f WHERE f.id = forwarder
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
