-- Domains of customers, the records they have to publish, and what was found.

CREATE TABLE mail.domains (
    id uuid PRIMARY KEY,
    customer_id uuid NOT NULL REFERENCES customer.customers,
    -- As in DNS: lower case, international names in punycode.
    name text NOT NULL CHECK (name = lower(name) AND length(name) BETWEEN 3 AND 200),
    -- pending:  waits for the proof of ownership
    -- verified: proven, not on the mail server yet
    -- active:   on the mail server
    -- deleting: being removed from the mail server
    status text NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'verified', 'active', 'deleting', 'deleted')),
    -- Proven as well, but the name is already in use by another customer.
    name_taken boolean NOT NULL DEFAULT false,
    suspension_reason text CHECK (suspension_reason IN ('billing', 'abuse', 'admin')),
    -- Rank of whoever suspended it: nobody below may undo that.
    suspension_rank smallint,
    -- What users see.
    state text NOT NULL GENERATED ALWAYS AS (
        CASE WHEN suspension_reason IS NOT NULL AND status IN ('verified', 'active')
             THEN 'suspended' ELSE status END) STORED,
    created_at timestamptz NOT NULL DEFAULT now(),
    verified_at timestamptz,
    deleted_at timestamptz,

    mail_node_id uuid REFERENCES infrastructure.mail_nodes,
    -- ID on the mail server, and whether the domain is switched on there.
    engine_id text,
    engine_enabled boolean NOT NULL DEFAULT true,

    -- Work of the provisioning worker.
    next_run_at timestamptz NOT NULL DEFAULT now(),
    -- A worker that dies keeps the domain until then.
    leased_until timestamptz,
    failures smallint NOT NULL DEFAULT 0,
    -- Kind of the last failure. Never a message of the server.
    last_error text CHECK (length(last_error) <= 50),

    UNIQUE (id, customer_id),
    CHECK ((suspension_reason IS NULL) = (suspension_rank IS NULL)),
    CHECK (status = 'pending' OR NOT name_taken),
    CHECK (status IN ('pending', 'deleted') OR (verified_at IS NOT NULL AND mail_node_id IS NOT NULL)),
    CHECK ((status = 'deleted') = (deleted_at IS NOT NULL)),
    CHECK (status <> 'active' OR engine_id IS NOT NULL)
);
-- A claim without proof blocks nobody; a proven name exists once.
CREATE UNIQUE INDEX domains_proven_name ON mail.domains (name)
    WHERE status IN ('verified', 'active', 'deleting');
CREATE UNIQUE INDEX domains_customer_name ON mail.domains (customer_id, name)
    WHERE status <> 'deleted';
CREATE INDEX domains_customer_newest ON mail.domains (customer_id, id DESC);
CREATE INDEX domains_due ON mail.domains (next_run_at) WHERE status <> 'deleted';
CREATE INDEX ON mail.domains (mail_node_id);

CREATE TABLE mail.domain_dns_records (
    domain_id uuid NOT NULL,
    customer_id uuid NOT NULL,
    purpose text NOT NULL CHECK (purpose IN ('ownership', 'mx', 'spf', 'dkim', 'dmarc')),
    name text NOT NULL CHECK (length(name) BETWEEN 1 AND 253),
    -- What the owner has to publish.
    value text NOT NULL CHECK (length(value) BETWEEN 1 AND 4000),
    -- Result of the latest lookup that gave one; empty before the first.
    state text CHECK (state IN ('missing', 'incorrect', 'propagating', 'verified', 'provider_failure')),
    found text[] NOT NULL DEFAULT '{}',
    suggestion text,
    checked_at timestamptz,
    -- Since when lookups fail; the result above is older than that.
    failing_since timestamptz,
    PRIMARY KEY (domain_id, purpose, name),
    FOREIGN KEY (domain_id, customer_id) REFERENCES mail.domains (id, customer_id)
);
CREATE INDEX ON mail.domain_dns_records (customer_id);

-- Deleted domains stay as history; their records go.
REVOKE DELETE ON mail.domains FROM platform_app;

ALTER TABLE mail.domains ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON mail.domains USING (
    (SELECT identity.sees_everything())
    OR customer_id IN (SELECT customer.visible_customers()));
ALTER TABLE mail.domain_dns_records ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON mail.domain_dns_records USING (
    (SELECT identity.sees_everything())
    OR customer_id IN (SELECT customer.visible_customers()));

INSERT INTO identity.permissions (code, description) VALUES
    ('domains:read', 'See domains and their DNS records'),
    ('domains:manage', 'Add, check, suspend and delete domains');
INSERT INTO identity.role_permissions (role, permission) VALUES
    ('SUPER_ADMIN', 'domains:read'), ('SUPER_ADMIN', 'domains:manage'),
    ('SUPPORT_AGENT', 'domains:read'),
    ('MASTER_RESELLER', 'domains:read'), ('MASTER_RESELLER', 'domains:manage'),
    ('RESELLER_ADMIN', 'domains:read'), ('RESELLER_ADMIN', 'domains:manage'),
    ('RESELLER_STAFF', 'domains:read'),
    ('CUSTOMER_ADMIN', 'domains:read'), ('CUSTOMER_ADMIN', 'domains:manage');
INSERT INTO identity.grantable_permissions (role, tenant_kind, permission) VALUES
    ('RESELLER_STAFF', 'master', 'domains:manage'),
    ('RESELLER_STAFF', 'reseller', 'domains:manage');
