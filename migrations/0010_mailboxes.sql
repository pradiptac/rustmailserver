-- Mailboxes, their aliases, and addresses that forward mail.

-- Since when mailboxes of the domain may send: SPF and DKIM were right once.
-- Later faults in DNS don't take it back.
ALTER TABLE mail.domains
    ADD COLUMN sending_since timestamptz,
    -- Mailboxes on the mail server that the platform does not know.
    ADD COLUMN unknown_mailboxes integer NOT NULL DEFAULT 0,
    ADD COLUMN mailboxes_compared_at timestamptz;

SELECT set_config('app.scope', 'system', true);
UPDATE mail.domains d SET sending_since = now()
WHERE d.status = 'active'
  AND EXISTS (SELECT 1 FROM mail.domain_dns_records r
              WHERE r.domain_id = d.id AND r.purpose IN ('spf', 'dkim'))
  AND NOT EXISTS (SELECT 1 FROM mail.domain_dns_records r
                  WHERE r.domain_id = d.id AND r.purpose IN ('spf', 'dkim')
                    AND r.state IS DISTINCT FROM 'verified');

CREATE TABLE mail.mailbox_imports (
    id uuid PRIMARY KEY,
    customer_id uuid NOT NULL REFERENCES customer.customers,
    -- Sent by the client, so that a repeated request imports nothing twice.
    request_key text CHECK (length(request_key) BETWEEN 1 AND 100),
    total integer NOT NULL CHECK (total > 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (id, customer_id),
    UNIQUE (customer_id, request_key)
);

CREATE TABLE mail.mailboxes (
    id uuid PRIMARY KEY,
    customer_id uuid NOT NULL,
    domain_id uuid NOT NULL,
    -- The part before @.
    local_part text NOT NULL,
    display_name text CHECK (length(display_name) BETWEEN 1 AND 200),
    quota_bytes bigint NOT NULL CHECK (quota_bytes > 0),
    -- provisioning: not on the mail server yet
    -- purging:      being destroyed; there is no way back
    status text NOT NULL DEFAULT 'provisioning'
        CHECK (status IN ('provisioning', 'active', 'purging', 'deleted')),
    suspension_reason text CHECK (suspension_reason IN ('billing', 'abuse', 'admin')),
    -- Rank of whoever suspended it: nobody below may undo that.
    suspension_rank smallint,
    -- Deleted by a user. Kept until then and restorable.
    purge_at timestamptz,
    -- What users see.
    state text NOT NULL GENERATED ALWAYS AS (
        CASE WHEN status IN ('purging', 'deleted') THEN status
             WHEN purge_at IS NOT NULL THEN 'deleting'
             WHEN suspension_reason IS NOT NULL THEN 'suspended'
             ELSE status END) STORED,
    import_id uuid,
    request_key text CHECK (length(request_key) BETWEEN 1 AND 100),
    created_at timestamptz NOT NULL DEFAULT now(),
    deleted_at timestamptz,

    engine_id text,
    -- Argon2id hash on its way to the mail server; empty once it is there.
    password_hash text CHECK (password_hash LIKE '$argon2id$%'),
    -- Counts changes. The mail server has the settings of applied_revision.
    revision bigint NOT NULL DEFAULT 1,
    applied_revision bigint,
    used_bytes bigint CHECK (used_bytes >= 0),
    -- When the mail server last confirmed the settings and the usage.
    checked_at timestamptz,
    -- The mail server lost it. Never created anew: an empty mailbox would hide
    -- the loss.
    missing_since timestamptz,

    -- Work of the provisioning worker, as for domains.
    server_work boolean NOT NULL GENERATED ALWAYS AS (
        engine_id IS NULL OR password_hash IS NOT NULL OR status = 'purging'
        OR applied_revision IS DISTINCT FROM revision) STORED,
    -- Blocks someone or changes a password: goes before everything else.
    urgent boolean NOT NULL DEFAULT false,
    next_run_at timestamptz NOT NULL DEFAULT now(),
    leased_until timestamptz,
    failures smallint NOT NULL DEFAULT 0,
    last_error text CHECK (length(last_error) <= 50),

    FOREIGN KEY (domain_id, customer_id) REFERENCES mail.domains (id, customer_id),
    FOREIGN KEY (import_id, customer_id) REFERENCES mail.mailbox_imports (id, customer_id),
    UNIQUE (id, domain_id, customer_id),
    UNIQUE (customer_id, request_key),
    CHECK ((suspension_reason IS NULL) = (suspension_rank IS NULL)),
    CHECK ((status = 'deleted') = (deleted_at IS NOT NULL)),
    CHECK (status <> 'active' OR engine_id IS NOT NULL),
    CHECK (status <> 'purging' OR purge_at IS NOT NULL)
);
CREATE INDEX mailboxes_customer_newest ON mail.mailboxes (customer_id, id DESC);
CREATE INDEX ON mail.mailboxes (domain_id);
CREATE INDEX ON mail.mailboxes (import_id) WHERE import_id IS NOT NULL;
CREATE INDEX mailboxes_due ON mail.mailboxes (urgent DESC, server_work DESC, next_run_at)
    WHERE status <> 'deleted';

CREATE TABLE mail.mail_forwarders (
    id uuid PRIMARY KEY,
    customer_id uuid NOT NULL,
    domain_id uuid NOT NULL,
    local_part text NOT NULL,
    destinations text[] NOT NULL CHECK (cardinality(destinations) BETWEEN 1 AND 5),
    status text NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'deleting', 'deleted')),
    request_key text CHECK (length(request_key) BETWEEN 1 AND 100),
    created_at timestamptz NOT NULL DEFAULT now(),
    deleted_at timestamptz,

    engine_id text,
    -- NULL: a call to the mail server was not confirmed.
    on_server boolean DEFAULT false,
    revision bigint NOT NULL DEFAULT 1,
    applied_revision bigint,

    server_work boolean NOT NULL GENERATED ALWAYS AS (
        status = 'deleting' OR applied_revision IS DISTINCT FROM revision) STORED,
    next_run_at timestamptz NOT NULL DEFAULT now(),
    leased_until timestamptz,
    failures smallint NOT NULL DEFAULT 0,
    last_error text CHECK (length(last_error) <= 50),

    FOREIGN KEY (domain_id, customer_id) REFERENCES mail.domains (id, customer_id),
    UNIQUE (id, domain_id, customer_id),
    UNIQUE (customer_id, request_key),
    CHECK ((status = 'deleted') = (deleted_at IS NOT NULL))
);
CREATE INDEX mail_forwarders_customer_newest ON mail.mail_forwarders (customer_id, id DESC);
CREATE INDEX ON mail.mail_forwarders (domain_id);
CREATE INDEX mail_forwarders_due ON mail.mail_forwarders (server_work DESC, next_run_at)
    WHERE status <> 'deleted';

-- Every address in use, whatever it is for. The key makes it unique.
CREATE TABLE mail.addresses (
    domain_id uuid NOT NULL,
    -- Letters, digits and single . _ - in between. No +, because the mail
    -- server delivers name+anything to name.
    local_part text NOT NULL
        CHECK (length(local_part) <= 64 AND local_part ~ '^[a-z0-9]+([._-]+[a-z0-9]+)*$'
               AND local_part !~ '\.\.'),
    customer_id uuid NOT NULL,
    mailbox_id uuid,
    forwarder_id uuid,
    -- A further name of the mailbox.
    alias boolean NOT NULL DEFAULT false,
    PRIMARY KEY (domain_id, local_part),
    FOREIGN KEY (mailbox_id, domain_id, customer_id)
        REFERENCES mail.mailboxes (id, domain_id, customer_id),
    FOREIGN KEY (forwarder_id, domain_id, customer_id)
        REFERENCES mail.mail_forwarders (id, domain_id, customer_id),
    CHECK (num_nonnulls(mailbox_id, forwarder_id) = 1),
    CHECK (NOT alias OR mailbox_id IS NOT NULL)
);
CREATE INDEX ON mail.addresses (mailbox_id);
CREATE INDEX ON mail.addresses (forwarder_id);
CREATE INDEX ON mail.addresses (customer_id);

-- One row per mailbox and day, for the last 90 days.
CREATE TABLE mail.mailbox_usage_snapshots (
    mailbox_id uuid NOT NULL REFERENCES mail.mailboxes,
    customer_id uuid NOT NULL REFERENCES customer.customers,
    day date NOT NULL,
    used_bytes bigint NOT NULL,
    quota_bytes bigint NOT NULL,
    PRIMARY KEY (mailbox_id, day)
);
CREATE INDEX ON mail.mailbox_usage_snapshots (customer_id);

-- The only place that decides what a mailbox may do. The strictest rule wins.
--   full, no_sending, blocked (mail is still stored), refused (mail bounces)
CREATE FUNCTION mail.mailbox_access(
    reason text, deleted boolean, customer_status text, customer_reason text, sending boolean
) RETURNS text LANGUAGE sql IMMUTABLE PARALLEL SAFE
RETURN CASE
    WHEN deleted OR reason = 'abuse'
        OR (customer_status <> 'active' AND customer_reason = 'abuse') THEN 'refused'
    WHEN reason IS NOT NULL OR customer_status <> 'active' THEN 'blocked'
    WHEN NOT sending THEN 'no_sending'
    ELSE 'full' END;

-- Whoever changes the status of a customer cannot forget its mail.
CREATE FUNCTION mail.apply_customer_status() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    -- Always in the same order, so that two changes never wait for each other.
    PERFORM 1 FROM mail.mailboxes WHERE customer_id = NEW.id ORDER BY id FOR NO KEY UPDATE;
    UPDATE mail.mailboxes
    SET revision = revision + 1, urgent = true, next_run_at = now()
    WHERE customer_id = NEW.id AND status IN ('provisioning', 'active');
    UPDATE mail.mail_forwarders SET revision = revision + 1, next_run_at = now()
    WHERE customer_id = NEW.id AND status = 'active';
    RETURN NULL;
END
$$;
CREATE TRIGGER mail_follows AFTER UPDATE OF status, suspension_reason ON customer.customers
    FOR EACH ROW WHEN (OLD.status IS DISTINCT FROM NEW.status
        OR OLD.suspension_reason IS DISTINCT FROM NEW.suspension_reason)
    EXECUTE FUNCTION mail.apply_customer_status();

CREATE FUNCTION mail.open_sending() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM 1 FROM mail.mailboxes WHERE domain_id = NEW.id ORDER BY id FOR NO KEY UPDATE;
    UPDATE mail.mailboxes SET revision = revision + 1, next_run_at = now()
    WHERE domain_id = NEW.id AND status IN ('provisioning', 'active');
    RETURN NULL;
END
$$;
CREATE TRIGGER mailboxes_follow AFTER UPDATE OF sending_since ON mail.domains
    FOR EACH ROW WHEN (OLD.sending_since IS DISTINCT FROM NEW.sending_since)
    EXECUTE FUNCTION mail.open_sending();

-- Deleted ones stay as history.
REVOKE DELETE ON mail.mailboxes, mail.mail_forwarders, mail.mailbox_imports FROM platform_app;

DO $$
DECLARE
    t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['mailbox_imports', 'mailboxes', 'mail_forwarders', 'addresses',
                             'mailbox_usage_snapshots']
    LOOP
        EXECUTE format('ALTER TABLE mail.%I ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY', t);
        EXECUTE format('CREATE POLICY scope ON mail.%I USING (
            (SELECT identity.sees_everything())
            OR customer_id IN (SELECT customer.visible_customers()))', t);
    END LOOP;
END
$$;

-- What the API shows. Row-level security applies as for whoever reads it.
CREATE VIEW mail.mailbox_details WITH (security_invoker = true) AS
SELECT m.id, m.customer_id, m.domain_id, m.local_part || '@' || d.name AS address,
       m.display_name, m.state, m.suspension_reason, m.purge_at, m.quota_bytes, m.used_bytes,
       m.checked_at, m.missing_since, m.import_id, m.created_at, m.server_work, m.last_error,
       d.suspension_reason IS NOT NULL AS domain_suspended,
       mail.mailbox_access(m.suspension_reason, m.purge_at IS NOT NULL, c.status,
                           c.suspension_reason, d.sending_since IS NOT NULL) AS access,
       ARRAY(SELECT a.local_part || '@' || d.name FROM mail.addresses a
             WHERE a.mailbox_id = m.id AND a.alias ORDER BY a.local_part) AS aliases
FROM mail.mailboxes m
JOIN mail.domains d ON d.id = m.domain_id
JOIN customer.customers c ON c.id = m.customer_id
WHERE m.status <> 'deleted';

INSERT INTO identity.permissions (code, description) VALUES
    ('mailboxes:read', 'See mailboxes and forwarding addresses'),
    ('mailboxes:manage', 'Create, change, suspend and delete mailboxes and forwarding addresses');
INSERT INTO identity.role_permissions (role, permission) VALUES
    ('SUPER_ADMIN', 'mailboxes:read'), ('SUPER_ADMIN', 'mailboxes:manage'),
    ('SUPPORT_AGENT', 'mailboxes:read'),
    ('MASTER_RESELLER', 'mailboxes:read'), ('MASTER_RESELLER', 'mailboxes:manage'),
    ('RESELLER_ADMIN', 'mailboxes:read'), ('RESELLER_ADMIN', 'mailboxes:manage'),
    ('RESELLER_STAFF', 'mailboxes:read'),
    ('CUSTOMER_ADMIN', 'mailboxes:read'), ('CUSTOMER_ADMIN', 'mailboxes:manage');
INSERT INTO identity.grantable_permissions (role, tenant_kind, permission) VALUES
    ('RESELLER_STAFF', 'master', 'mailboxes:manage'),
    ('RESELLER_STAFF', 'reseller', 'mailboxes:manage'),
    ('CUSTOMER_STAFF', 'customer', 'mailboxes:read'),
    ('CUSTOMER_STAFF', 'customer', 'mailboxes:manage');
