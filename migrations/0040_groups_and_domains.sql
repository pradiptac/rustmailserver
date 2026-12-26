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
