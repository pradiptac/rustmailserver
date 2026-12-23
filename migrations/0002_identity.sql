-- Identity, tenants and the audit trail.
--
-- Row-level security is the second line of defence behind the checks in Rust.
-- Every transaction of the application sets `app.scope` (SET LOCAL semantics):
--   system | platform | reseller:<uuid> | customer:<uuid>
-- Without it no tenant row is visible. The owner role that runs migrations is
-- not restricted.

-- Tenants -------------------------------------------------------------------

CREATE TABLE reseller.resellers (
    id uuid PRIMARY KEY,
    kind text NOT NULL CHECK (kind IN ('master', 'reseller')),
    parent_id uuid,
    -- Together with the foreign key: only a master can have resellers.
    parent_kind text GENERATED ALWAYS AS
        (CASE WHEN parent_id IS NOT NULL THEN 'master' END) STORED,
    name text NOT NULL CHECK (length(name) BETWEEN 1 AND 200),
    status text NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'suspended', 'closed')),
    created_at timestamptz NOT NULL DEFAULT now(),
    deleted_at timestamptz,
    UNIQUE (id, kind),
    FOREIGN KEY (parent_id, parent_kind) REFERENCES reseller.resellers (id, kind),
    CHECK (kind = 'reseller' OR parent_id IS NULL)
);
CREATE INDEX ON reseller.resellers (parent_id);

-- Closure table: one row per (ancestor, descendant), self included.
CREATE TABLE reseller.reseller_hierarchy (
    ancestor_id uuid NOT NULL REFERENCES reseller.resellers,
    descendant_id uuid NOT NULL REFERENCES reseller.resellers,
    depth smallint NOT NULL CHECK (depth >= 0),
    PRIMARY KEY (ancestor_id, descendant_id)
);
CREATE INDEX ON reseller.reseller_hierarchy (descendant_id);

-- The closure table is derived data, so the database maintains it. The
-- function runs as the owner and the application cannot write to the table.
CREATE FUNCTION reseller.maintain_hierarchy() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF TG_OP = 'UPDATE' THEN
        IF NEW.parent_id IS DISTINCT FROM OLD.parent_id OR NEW.id <> OLD.id
            OR NEW.kind <> OLD.kind THEN
            RAISE EXCEPTION 'moving a reseller is not supported' USING ERRCODE = '0A000';
        END IF;
        RETURN NEW;
    END IF;
    INSERT INTO reseller.reseller_hierarchy (ancestor_id, descendant_id, depth)
    SELECT NEW.id, NEW.id, 0
    UNION ALL
    SELECT ancestor_id, NEW.id, depth + 1
    FROM reseller.reseller_hierarchy WHERE descendant_id = NEW.parent_id;
    RETURN NEW;
END
$$;
CREATE TRIGGER maintain_hierarchy AFTER INSERT OR UPDATE ON reseller.resellers
    FOR EACH ROW EXECUTE FUNCTION reseller.maintain_hierarchy();
REVOKE INSERT, UPDATE, DELETE ON reseller.reseller_hierarchy FROM platform_app;

CREATE TABLE customer.customers (
    id uuid PRIMARY KEY,
    reseller_id uuid REFERENCES reseller.resellers, -- NULL: direct customer of the platform
    name text NOT NULL CHECK (length(name) BETWEEN 1 AND 200),
    status text NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'suspended', 'closed')),
    created_at timestamptz NOT NULL DEFAULT now(),
    deleted_at timestamptz
);
CREATE INDEX ON customer.customers (reseller_id);

-- Roles ---------------------------------------------------------------------
-- Mirrored by the `rbac` crate; a test compares the two.

CREATE TABLE identity.roles (
    code text PRIMARY KEY,
    rank smallint NOT NULL UNIQUE,
    mfa_required boolean NOT NULL
);
CREATE TABLE identity.role_tenants (
    role text NOT NULL REFERENCES identity.roles,
    tenant_kind text NOT NULL CHECK (tenant_kind IN ('platform', 'master', 'reseller', 'customer')),
    PRIMARY KEY (role, tenant_kind)
);
CREATE TABLE identity.permissions (
    code text PRIMARY KEY,
    description text NOT NULL
);
CREATE TABLE identity.role_permissions (
    role text NOT NULL REFERENCES identity.roles,
    permission text NOT NULL REFERENCES identity.permissions,
    PRIMARY KEY (role, permission)
);
CREATE INDEX ON identity.role_permissions (permission);

INSERT INTO identity.roles (code, rank, mfa_required) VALUES
    ('SUPER_ADMIN', 100, true),
    ('SUPPORT_AGENT', 90, true),
    ('MASTER_RESELLER', 80, true),
    ('RESELLER_ADMIN', 70, false),
    ('RESELLER_STAFF', 60, false),
    ('CUSTOMER_ADMIN', 50, false),
    ('CUSTOMER_STAFF', 40, false);
INSERT INTO identity.role_tenants (role, tenant_kind) VALUES
    ('SUPER_ADMIN', 'platform'), ('SUPPORT_AGENT', 'platform'),
    ('MASTER_RESELLER', 'master'), ('RESELLER_ADMIN', 'reseller'),
    ('RESELLER_STAFF', 'master'), ('RESELLER_STAFF', 'reseller'),
    ('CUSTOMER_ADMIN', 'customer'), ('CUSTOMER_STAFF', 'customer');
INSERT INTO identity.permissions (code, description) VALUES
    ('users:read', 'See users'),
    ('users:manage', 'Invite, rename, block and restore users, change roles'),
    ('users:support', 'End sessions and reset two-step verification of users'),
    ('audit:read', 'Search the audit log');
INSERT INTO identity.role_permissions (role, permission)
SELECT role, permission
FROM unnest(ARRAY['SUPER_ADMIN', 'MASTER_RESELLER', 'RESELLER_ADMIN', 'CUSTOMER_ADMIN']) AS role,
     unnest(ARRAY['users:read', 'users:manage', 'users:support', 'audit:read']) AS permission
UNION ALL VALUES
    ('SUPPORT_AGENT', 'users:read'), ('SUPPORT_AGENT', 'users:support'),
    ('SUPPORT_AGENT', 'audit:read'), ('RESELLER_STAFF', 'users:read');

REVOKE INSERT, UPDATE, DELETE ON identity.roles, identity.role_tenants,
    identity.permissions, identity.role_permissions FROM platform_app;

-- Users ---------------------------------------------------------------------

CREATE TABLE identity.users (
    id uuid PRIMARY KEY,
    -- The one tenant a user belongs to.
    tenant_kind text NOT NULL CHECK (tenant_kind IN ('platform', 'master', 'reseller', 'customer')),
    reseller_id uuid,
    reseller_kind text GENERATED ALWAYS AS
        (CASE WHEN tenant_kind IN ('master', 'reseller') THEN tenant_kind END) STORED,
    customer_id uuid REFERENCES customer.customers,
    email text NOT NULL CHECK (length(email) <= 254 AND email = lower(email)),
    display_name text NOT NULL CHECK (length(display_name) BETWEEN 1 AND 200),
    status text NOT NULL CHECK (status IN ('invited', 'active', 'blocked')),
    password_hash text,
    password_changed_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (id, tenant_kind),
    FOREIGN KEY (reseller_id, reseller_kind) REFERENCES reseller.resellers (id, kind),
    CHECK ((tenant_kind IN ('master', 'reseller')) = (reseller_id IS NOT NULL)),
    CHECK ((tenant_kind = 'customer') = (customer_id IS NOT NULL)),
    CHECK (status <> 'active' OR password_hash IS NOT NULL)
);
CREATE UNIQUE INDEX users_email_key ON identity.users (email);
CREATE INDEX ON identity.users (reseller_id);
CREATE INDEX ON identity.users (customer_id);

-- One role per user. The foreign keys refuse a role that does not fit the tenant.
CREATE TABLE identity.user_roles (
    user_id uuid PRIMARY KEY,
    tenant_kind text NOT NULL,
    role text NOT NULL,
    granted_by uuid REFERENCES identity.users,
    granted_at timestamptz NOT NULL DEFAULT now(),
    FOREIGN KEY (user_id, tenant_kind) REFERENCES identity.users (id, tenant_kind),
    FOREIGN KEY (role, tenant_kind) REFERENCES identity.role_tenants (role, tenant_kind)
);
CREATE INDEX ON identity.user_roles (role);
CREATE INDEX ON identity.user_roles (granted_by);

CREATE TABLE identity.user_sessions (
    id uuid PRIMARY KEY,
    user_id uuid NOT NULL REFERENCES identity.users,
    -- mfa_pending: the second factor is missing. mfa_setup: the role needs a
    -- second factor that does not exist yet. Neither can do anything else.
    stage text NOT NULL CHECK (stage IN ('mfa_pending', 'mfa_setup', 'active')),
    mfa_failures smallint NOT NULL DEFAULT 0,
    ip inet NOT NULL,
    user_agent text NOT NULL CHECK (length(user_agent) <= 400),
    created_at timestamptz NOT NULL DEFAULT now(),
    last_seen_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    revoke_reason text
);
CREATE INDEX ON identity.user_sessions (user_id, created_at DESC);

CREATE TABLE identity.refresh_tokens (
    token_hash bytea PRIMARY KEY CHECK (length(token_hash) = 32),
    session_id uuid NOT NULL REFERENCES identity.user_sessions,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    used_at timestamptz
);
CREATE INDEX ON identity.refresh_tokens (session_id);

CREATE TABLE identity.mfa_settings (
    user_id uuid PRIMARY KEY REFERENCES identity.users,
    secret bytea,          -- encrypted, NULL until confirmed
    pending_secret bytea,  -- encrypted, waits for the first correct code
    pending_expires_at timestamptz,
    last_used_step bigint NOT NULL DEFAULT 0,
    confirmed_at timestamptz,
    CHECK ((secret IS NULL) = (confirmed_at IS NULL)),
    CHECK ((pending_secret IS NULL) = (pending_expires_at IS NULL))
);

CREATE TABLE identity.mfa_recovery_codes (
    user_id uuid NOT NULL REFERENCES identity.users,
    code_hash bytea NOT NULL CHECK (length(code_hash) = 32),
    used_at timestamptz,
    PRIMARY KEY (user_id, code_hash)
);

CREATE TABLE identity.user_tokens (
    token_hash bytea PRIMARY KEY CHECK (length(token_hash) = 32),
    user_id uuid NOT NULL REFERENCES identity.users,
    purpose text NOT NULL CHECK (purpose IN ('invitation', 'password_reset')),
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    used_at timestamptz
);
CREATE INDEX ON identity.user_tokens (user_id, purpose, created_at);

-- Failed attempts. The key is a hash of the address or user, so unknown
-- addresses are treated like known ones.
CREATE TABLE identity.attempt_delays (
    key bytea PRIMARY KEY CHECK (length(key) = 32),
    failures integer NOT NULL,
    blocked_until timestamptz NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ON identity.attempt_delays (updated_at);

CREATE TABLE identity.login_history (
    id uuid PRIMARY KEY,
    user_id uuid REFERENCES identity.users, -- NULL: no such address
    outcome text NOT NULL CHECK (outcome IN
        ('success', 'wrong_password', 'unknown_address', 'delayed', 'not_active',
         'wrong_code')),
    ip inet NOT NULL,
    user_agent text NOT NULL CHECK (length(user_agent) <= 400),
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ON identity.login_history (user_id, created_at DESC);
REVOKE UPDATE, DELETE ON identity.login_history FROM platform_app;

CREATE TABLE identity.outgoing_emails (
    id uuid PRIMARY KEY,
    -- reset_request: resolved by the worker, so that the API does the same work
    -- for known and unknown addresses.
    kind text NOT NULL CHECK (kind IN ('message', 'reset_request')),
    user_id uuid REFERENCES identity.users,
    payload bytea, -- encrypted; erased once handled
    status text NOT NULL DEFAULT 'queued' CHECK (status IN ('queued', 'done', 'failed')),
    attempts smallint NOT NULL DEFAULT 0,
    next_attempt_at timestamptz NOT NULL DEFAULT now(),
    last_error text,
    created_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    CHECK ((status = 'queued') = (payload IS NOT NULL)),
    CHECK ((status = 'queued') = (finished_at IS NULL))
);
CREATE INDEX ON identity.outgoing_emails (next_attempt_at) WHERE status = 'queued';
CREATE INDEX ON identity.outgoing_emails (user_id);

-- Audit ---------------------------------------------------------------------
-- The application role may insert and read, nothing else (0001_schemas.sql).

CREATE TABLE audit.audit_logs (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    category text NOT NULL CHECK (category IN ('security', 'admin')),
    action text NOT NULL,
    actor_user_id uuid REFERENCES identity.users, -- NULL: the system or an anonymous caller
    resource_type text NOT NULL,
    resource_id uuid NOT NULL,
    -- The tenant the resource belongs to; both NULL for the platform.
    reseller_id uuid REFERENCES reseller.resellers,
    customer_id uuid REFERENCES customer.customers,
    ip inet,
    request_id text,
    detail jsonb NOT NULL DEFAULT '{}',
    CHECK (reseller_id IS NULL OR customer_id IS NULL)
);
CREATE INDEX ON audit.audit_logs (created_at DESC, id DESC);
CREATE INDEX ON audit.audit_logs (reseller_id, created_at DESC);
CREATE INDEX ON audit.audit_logs (customer_id, created_at DESC);
CREATE INDEX ON audit.audit_logs (actor_user_id, created_at DESC);
CREATE INDEX ON audit.audit_logs (resource_id, created_at DESC);

-- Scope functions -------------------------------------------------------------

CREATE FUNCTION identity.scope_kind() RETURNS text
LANGUAGE sql STABLE PARALLEL SAFE
RETURN split_part(coalesce(current_setting('app.scope', true), ''), ':', 1);

CREATE FUNCTION identity.scope_id() RETURNS uuid
LANGUAGE sql STABLE PARALLEL SAFE
RETURN nullif(split_part(coalesce(current_setting('app.scope', true), ''), ':', 2), '')::uuid;

CREATE FUNCTION identity.reseller_in_scope(reseller uuid) RETURNS boolean
LANGUAGE sql STABLE PARALLEL SAFE
RETURN CASE identity.scope_kind()
    WHEN 'system' THEN true
    WHEN 'platform' THEN true
    WHEN 'reseller' THEN EXISTS (
        SELECT 1 FROM reseller.reseller_hierarchy h
        WHERE h.ancestor_id = identity.scope_id() AND h.descendant_id = reseller)
    ELSE false
END;

-- For rows owned by a reseller or a customer; both NULL means the platform.
CREATE FUNCTION identity.tenant_in_scope(reseller uuid, customer uuid) RETURNS boolean
LANGUAGE sql STABLE PARALLEL SAFE
RETURN CASE identity.scope_kind()
    WHEN 'system' THEN true
    WHEN 'platform' THEN true
    WHEN 'reseller' THEN identity.reseller_in_scope(reseller) OR EXISTS (
        SELECT 1 FROM customer.customers c
        WHERE c.id = customer AND identity.reseller_in_scope(c.reseller_id))
    WHEN 'customer' THEN customer IS NOT DISTINCT FROM identity.scope_id()
    ELSE false
END;

-- False as soon as the tenant or anything above it is suspended or closed.
CREATE FUNCTION identity.tenant_active(reseller uuid, customer uuid) RETURNS boolean
LANGUAGE sql STABLE
RETURN NOT EXISTS (
        SELECT 1 FROM customer.customers c WHERE c.id = customer AND c.status <> 'active')
    AND NOT EXISTS (
        SELECT 1
        FROM reseller.reseller_hierarchy h
        JOIN reseller.resellers r ON r.id = h.ancestor_id
        WHERE h.descendant_id = coalesce(
                reseller, (SELECT c.reseller_id FROM customer.customers c WHERE c.id = customer))
            AND r.status <> 'active');

-- Policies --------------------------------------------------------------------

ALTER TABLE reseller.resellers ENABLE ROW LEVEL SECURITY;
CREATE POLICY scope ON reseller.resellers USING (identity.reseller_in_scope(id));

ALTER TABLE customer.customers ENABLE ROW LEVEL SECURITY;
CREATE POLICY scope ON customer.customers USING (
    identity.reseller_in_scope(reseller_id)
    OR (identity.scope_kind() = 'customer' AND id = identity.scope_id()));

ALTER TABLE identity.users ENABLE ROW LEVEL SECURITY;
CREATE POLICY scope ON identity.users USING (identity.tenant_in_scope(reseller_id, customer_id));

ALTER TABLE audit.audit_logs ENABLE ROW LEVEL SECURITY;
CREATE POLICY scope ON audit.audit_logs USING (identity.tenant_in_scope(reseller_id, customer_id));

-- Tables that belong to a user follow that user's visibility.
DO $$
DECLARE
    t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['user_roles', 'user_sessions', 'mfa_settings',
        'mfa_recovery_codes', 'user_tokens', 'login_history', 'outgoing_emails']
    LOOP
        EXECUTE format('ALTER TABLE identity.%I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format(
            'CREATE POLICY scope ON identity.%I USING (identity.scope_kind() = ''system'' OR EXISTS (
                SELECT 1 FROM identity.users u WHERE u.id = user_id))', t);
    END LOOP;
END
$$;

ALTER TABLE identity.refresh_tokens ENABLE ROW LEVEL SECURITY;
CREATE POLICY scope ON identity.refresh_tokens USING (
    EXISTS (SELECT 1 FROM identity.user_sessions s WHERE s.id = session_id));

ALTER TABLE identity.attempt_delays ENABLE ROW LEVEL SECURITY;
CREATE POLICY scope ON identity.attempt_delays USING (identity.scope_kind() = 'system');
