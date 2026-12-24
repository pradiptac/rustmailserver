-- Protection against abuse: what mailboxes send, blocks of sending, cases, complaints
-- and blocklists.

CREATE SCHEMA abuse;
GRANT USAGE ON SCHEMA abuse TO platform_app;
ALTER DEFAULT PRIVILEGES IN SCHEMA abuse
    GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO platform_app;

ALTER TABLE mail.mailboxes
    -- Sending is stopped, whatever allow_sending says. Deleting, restoring and moving
    -- the mailbox do not change it.
    ADD COLUMN sending_blocked_at timestamptz,
    -- The authority that lifting it takes, as for suspensions.
    ADD COLUMN sending_block_rank smallint CHECK (sending_block_rank BETWEEN 0 AND 100),
    ADD COLUMN password_changed_at timestamptz,
    -- Waiting and delayed mail of the mailbox has to leave the queue. Empty once it has.
    ADD COLUMN cancel_mail_requested_at timestamptz,
    ADD CHECK ((sending_blocked_at IS NULL) = (sending_block_rank IS NULL));

CREATE OR REPLACE VIEW mail.mailbox_details WITH (security_invoker = true) AS
SELECT m.id, m.customer_id, m.domain_id, m.local_part || '@' || d.name AS address,
       m.display_name, m.state, m.suspension_reason, m.purge_at, m.quota_bytes, m.used_bytes,
       m.checked_at, m.missing_since, m.import_id, m.created_at, m.server_work, m.last_error,
       d.suspension_reason IS NOT NULL AS domain_suspended,
       mail.mailbox_access(m.suspension_reason, m.purge_at IS NOT NULL, c.status,
                           c.suspension_reason, c.billing_blocked_at IS NOT NULL,
                           d.sending_since IS NOT NULL AND m.sending_blocked_at IS NULL) AS access,
       ARRAY(SELECT a.local_part || '@' || d.name FROM mail.addresses a
             WHERE a.mailbox_id = m.id AND a.alias ORDER BY a.local_part) AS aliases,
       m.allow_imap, m.allow_pop3, m.allow_manage_sieve, m.allow_sending, m.two_step,
       m.sending_blocked_at,
       coalesce(m.password_changed_at > m.sending_blocked_at, false) AS block_password_changed
FROM mail.mailboxes m
JOIN mail.domains d ON d.id = m.domain_id
JOIN customer.customers c ON c.id = m.customer_id
WHERE m.status <> 'deleted';

-- Destroying a blocked mailbox, or its domain, and creating it again does not end the
-- block. The new one has a new password, so whoever may lift the block can do so at once.
CREATE FUNCTION mail.keep_sending_block() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    before record;
BEGIN
    SELECT m.sending_blocked_at, m.sending_block_rank INTO before
    FROM mail.mailboxes m JOIN mail.domains d ON d.id = m.domain_id
    WHERE m.customer_id = NEW.customer_id AND m.local_part = NEW.local_part
      AND m.status = 'deleted'
      AND d.name = (SELECT name FROM mail.domains WHERE id = NEW.domain_id)
    ORDER BY m.deleted_at DESC LIMIT 1;
    IF before.sending_blocked_at IS NOT NULL THEN
        NEW.sending_blocked_at := before.sending_blocked_at;
        NEW.sending_block_rank := before.sending_block_rank;
        NEW.password_changed_at := now();
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER keep_sending_block BEFORE INSERT ON mail.mailboxes
    FOR EACH ROW EXECUTE FUNCTION mail.keep_sending_block();
CREATE INDEX ON mail.mailboxes (customer_id, local_part) WHERE status = 'deleted';

-- Figures per mailbox and hour, from the events of the mail servers. Never who the
-- recipients are. Kept for 30 days.
CREATE TABLE abuse.sending_counts (
    mailbox_id uuid NOT NULL REFERENCES mail.mailboxes,
    customer_id uuid NOT NULL REFERENCES customer.customers,
    hour timestamptz NOT NULL CHECK (hour = date_trunc('hour', hour, 'UTC')),
    messages integer NOT NULL DEFAULT 0,
    -- The members of a mailing list each count.
    recipients integer NOT NULL DEFAULT 0,
    -- Of these, in domains that are not on the platform.
    outside integer NOT NULL DEFAULT 0,
    -- Given up, because the receiving server refused them.
    refused integer NOT NULL DEFAULT 0,
    -- Addresses in our own domains that do not exist.
    unknown integer NOT NULL DEFAULT 0,
    -- How often the mail server said that a limit is reached. Not known for webmail.
    limited integer NOT NULL DEFAULT 0,
    sign_ins integer NOT NULL DEFAULT 0,
    failed_sign_ins integer NOT NULL DEFAULT 0,
    -- What an administrator has already judged, by ending a block or closing a case. The
    -- detection does not count it again.
    judged_recipients integer NOT NULL DEFAULT 0,
    judged_outside integer NOT NULL DEFAULT 0,
    judged_refused integer NOT NULL DEFAULT 0,
    judged_unknown integer NOT NULL DEFAULT 0,
    judged_limited integer NOT NULL DEFAULT 0,
    PRIMARY KEY (mailbox_id, hour)
);
CREATE INDEX ON abuse.sending_counts (hour);

-- From mail programs only: of a sign-in to the webmail, the mail server knows the
-- address of our proxy.
CREATE TABLE abuse.sign_in_networks (
    mailbox_id uuid NOT NULL REFERENCES mail.mailboxes,
    customer_id uuid NOT NULL REFERENCES customer.customers,
    day date NOT NULL,
    -- A /24 or a /48.
    network cidr NOT NULL,
    sign_ins integer NOT NULL DEFAULT 0,
    last_at timestamptz NOT NULL,
    PRIMARY KEY (mailbox_id, day, network)
);
CREATE INDEX ON abuse.sign_in_networks (last_at);

-- Something looks wrong with a mailbox, or with a customer as a whole.
CREATE TABLE abuse.cases (
    id uuid PRIMARY KEY,
    customer_id uuid NOT NULL REFERENCES customer.customers,
    -- NULL: the customer as a whole.
    mailbox_id uuid REFERENCES mail.mailboxes,
    kind text NOT NULL CHECK (kind IN ('sending', 'complaint')),
    severity text NOT NULL CHECK (severity IN ('low', 'medium', 'high')),
    state text NOT NULL CHECK (state IN ('open', 'blocked', 'closed')),
    -- Figures by the name of the sign.
    signs jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(signs) = 'object'),
    -- Only the platform ends the block.
    platform_only boolean NOT NULL DEFAULT false,
    opened_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    closed_at timestamptz,
    CHECK (state <> 'blocked' OR (kind = 'sending' AND mailbox_id IS NOT NULL)),
    CHECK ((state = 'closed') = (closed_at IS NOT NULL))
);
CREATE UNIQUE INDEX ON abuse.cases (mailbox_id, kind) WHERE state <> 'closed';
CREATE UNIQUE INDEX ON abuse.cases (customer_id, kind)
    WHERE state <> 'closed' AND mailbox_id IS NULL;
CREATE INDEX ON abuse.cases (customer_id, id);

CREATE TABLE abuse.case_events (
    id uuid PRIMARY KEY,
    case_id uuid NOT NULL REFERENCES abuse.cases,
    customer_id uuid NOT NULL REFERENCES customer.customers,
    at timestamptz NOT NULL DEFAULT now(),
    kind text NOT NULL CHECK (kind IN ('opened', 'sign', 'blocked', 'unblocked', 'note',
        'platform_only', 'complaint', 'closed')),
    -- NULL: the platform did it by itself.
    actor_id uuid REFERENCES identity.users,
    text text CHECK (length(text) BETWEEN 1 AND 2000),
    signs jsonb
);
CREATE INDEX ON abuse.case_events (case_id, id);
REVOKE UPDATE, DELETE ON abuse.case_events FROM platform_app;
REVOKE DELETE ON abuse.cases FROM platform_app;

-- What others report about mail from our domains. Anybody can invent such a report.
CREATE TABLE abuse.dmarc_days (
    domain_id uuid NOT NULL REFERENCES mail.domains,
    customer_id uuid NOT NULL REFERENCES customer.customers,
    day date NOT NULL,
    -- From the addresses of our mail servers, and how much of it failed the check.
    ours bigint NOT NULL DEFAULT 0,
    ours_failed bigint NOT NULL DEFAULT 0,
    -- From elsewhere: other services of the customer, or forgeries.
    others bigint NOT NULL DEFAULT 0,
    others_failed bigint NOT NULL DEFAULT 0,
    PRIMARY KEY (domain_id, day)
);

-- Events and reports that were counted. A mail server repeats what it could not deliver.
CREATE TABLE abuse.seen (
    mail_node_id uuid NOT NULL REFERENCES infrastructure.mail_nodes,
    id text NOT NULL,
    forget_at timestamptz NOT NULL,
    PRIMARY KEY (mail_node_id, id)
);
CREATE INDEX ON abuse.seen (forget_at);

-- Which mailbox a message in the queue is from. Whoever is named in later events about
-- it can be forged.
CREATE TABLE abuse.queued (
    mail_node_id uuid NOT NULL REFERENCES infrastructure.mail_nodes,
    -- As the API of the mail server writes it.
    queue_id text NOT NULL,
    mailbox_id uuid NOT NULL REFERENCES mail.mailboxes,
    forget_at timestamptz NOT NULL,
    PRIMARY KEY (mail_node_id, queue_id)
);
CREATE INDEX ON abuse.queued (mailbox_id);
CREATE INDEX ON abuse.queued (forget_at);

-- Who is signed in on a connection of a mail program that sends.
CREATE TABLE abuse.connections (
    mail_node_id uuid NOT NULL REFERENCES infrastructure.mail_nodes,
    span_id bigint NOT NULL,
    mailbox_id uuid NOT NULL REFERENCES mail.mailboxes,
    forget_at timestamptz NOT NULL,
    PRIMARY KEY (mail_node_id, span_id)
);
CREATE INDEX ON abuse.connections (forget_at);

-- When each mail server last delivered events. It reports its figures every five
-- minutes, so silence means that events are lost.
CREATE TABLE abuse.event_sources (
    mail_node_id uuid PRIMARY KEY REFERENCES infrastructure.mail_nodes,
    last_at timestamptz NOT NULL
);

-- What a blocklist said about an address of ours, as periods. The last one has no end.
CREATE TABLE abuse.blocklist_states (
    id uuid PRIMARY KEY,
    mail_node_id uuid NOT NULL REFERENCES infrastructure.mail_nodes,
    address inet NOT NULL,
    list text NOT NULL,
    -- `unknown`: no answer, or the list does not answer the resolvers that we ask.
    state text NOT NULL CHECK (state IN ('clean', 'listed', 'unknown')),
    -- The answers of a list that has the address, which say why.
    codes text[] NOT NULL DEFAULT '{}',
    since timestamptz NOT NULL DEFAULT now(),
    checked_at timestamptz NOT NULL DEFAULT now(),
    ended_at timestamptz
);
CREATE UNIQUE INDEX ON abuse.blocklist_states (mail_node_id, address, list) WHERE ended_at IS NULL;
CREATE INDEX ON abuse.blocklist_states (ended_at);

-- A customer sees what its mailboxes send, and nothing about cases.
DO $$
DECLARE
    t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['sending_counts', 'sign_in_networks', 'dmarc_days'] LOOP
        EXECUTE format('CREATE POLICY scope ON abuse.%I USING (
            (SELECT identity.sees_everything())
            OR customer_id IN (SELECT customer.visible_customers()))', t);
    END LOOP;
    FOREACH t IN ARRAY ARRAY['cases', 'case_events'] LOOP
        EXECUTE format('CREATE POLICY scope ON abuse.%I USING (
            (SELECT identity.sees_everything())
            OR customer_id IN (SELECT c.id FROM customer.customers c
                WHERE c.reseller_id IN (SELECT reseller.visible_resellers())))', t);
    END LOOP;
    FOREACH t IN ARRAY ARRAY['seen', 'queued', 'connections', 'event_sources',
                             'blocklist_states'] LOOP
        EXECUTE format('CREATE POLICY scope ON abuse.%I
            USING ((SELECT identity.sees_everything()))
            WITH CHECK ((SELECT identity.sees_everything()))', t);
    END LOOP;
    FOR t IN SELECT tablename FROM pg_tables WHERE schemaname = 'abuse' LOOP
        EXECUTE format('ALTER TABLE abuse.%I ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY', t);
    END LOOP;
END
$$;

INSERT INTO identity.permissions (code, description) VALUES
    ('abuse:read', 'See signs of abuse and blocked mailboxes'),
    ('abuse:manage', 'Block and allow sending, and close cases of abuse');
INSERT INTO identity.role_permissions (role, permission) VALUES
    ('SUPER_ADMIN', 'abuse:read'), ('SUPER_ADMIN', 'abuse:manage'),
    ('SUPPORT_AGENT', 'abuse:read'),
    ('MASTER_RESELLER', 'abuse:read'), ('MASTER_RESELLER', 'abuse:manage'),
    ('RESELLER_ADMIN', 'abuse:read'), ('RESELLER_ADMIN', 'abuse:manage');
INSERT INTO identity.grantable_permissions (role, tenant_kind, permission) VALUES
    ('RESELLER_STAFF', 'master', 'abuse:read'), ('RESELLER_STAFF', 'master', 'abuse:manage'),
    ('RESELLER_STAFF', 'reseller', 'abuse:read'), ('RESELLER_STAFF', 'reseller', 'abuse:manage');
