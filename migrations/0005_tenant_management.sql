-- Managing resellers and customers, and permissions of single staff members.

-- Tenants ---------------------------------------------------------------------

ALTER TABLE reseller.resellers
    DROP COLUMN deleted_at, -- `closed` says the same
    ADD COLUMN contact_email text CHECK (length(contact_email) <= 254),
    ADD COLUMN contact_phone text CHECK (length(contact_phone) <= 30),
    ADD COLUMN updated_at timestamptz NOT NULL DEFAULT now(),
    ADD COLUMN suspension_reason text
        CHECK (suspension_reason IN ('billing', 'abuse', 'admin')),
    -- Rank of whoever suspended or closed it: nobody below may undo that.
    ADD COLUMN status_rank smallint,
    ADD CHECK (suspension_reason IS NULL OR status = 'suspended'),
    ADD CHECK (status_rank IS NULL OR status <> 'active');
ALTER TABLE customer.customers
    DROP COLUMN deleted_at,
    ADD COLUMN contact_email text CHECK (length(contact_email) <= 254),
    ADD COLUMN contact_phone text CHECK (length(contact_phone) <= 30),
    ADD COLUMN updated_at timestamptz NOT NULL DEFAULT now(),
    ADD COLUMN suspension_reason text
        CHECK (suspension_reason IN ('billing', 'abuse', 'admin')),
    ADD COLUMN status_rank smallint,
    ADD CHECK (suspension_reason IS NULL OR status = 'suspended'),
    ADD CHECK (status_rank IS NULL OR status <> 'active');

-- Tenants are closed, never deleted.
REVOKE DELETE ON reseller.resellers, customer.customers FROM platform_app;

CREATE INDEX resellers_parent_newest ON reseller.resellers (parent_id, id DESC);
DROP INDEX reseller.resellers_parent_id_idx;
CREATE INDEX customers_reseller_newest ON customer.customers (reseller_id, id DESC);
DROP INDEX customer.customers_reseller_id_idx;

-- Permissions -----------------------------------------------------------------

INSERT INTO identity.permissions (code, description) VALUES
    ('resellers:read', 'See resellers'),
    ('resellers:manage', 'Create, edit, suspend and close resellers'),
    ('customers:read', 'See customers'),
    ('customers:manage', 'Create, edit, suspend, close and move customers');
INSERT INTO identity.role_permissions (role, permission) VALUES
    ('SUPER_ADMIN', 'resellers:read'), ('SUPER_ADMIN', 'resellers:manage'),
    ('SUPER_ADMIN', 'customers:read'), ('SUPER_ADMIN', 'customers:manage'),
    ('SUPPORT_AGENT', 'resellers:read'), ('SUPPORT_AGENT', 'customers:read'),
    ('MASTER_RESELLER', 'resellers:read'), ('MASTER_RESELLER', 'resellers:manage'),
    ('MASTER_RESELLER', 'customers:read'), ('MASTER_RESELLER', 'customers:manage'),
    ('RESELLER_ADMIN', 'resellers:read'),
    ('RESELLER_ADMIN', 'customers:read'), ('RESELLER_ADMIN', 'customers:manage'),
    ('RESELLER_STAFF', 'resellers:read'), ('RESELLER_STAFF', 'customers:read');

-- What an administrator may add to a staff role, by kind of tenant.
CREATE TABLE identity.grantable_permissions (
    role text NOT NULL,
    tenant_kind text NOT NULL,
    permission text NOT NULL REFERENCES identity.permissions,
    PRIMARY KEY (role, tenant_kind, permission),
    FOREIGN KEY (role, tenant_kind) REFERENCES identity.role_tenants (role, tenant_kind)
);
CREATE INDEX ON identity.grantable_permissions (permission);
INSERT INTO identity.grantable_permissions (role, tenant_kind, permission)
SELECT 'RESELLER_STAFF', kind, permission
FROM unnest(ARRAY['master', 'reseller']) AS kind,
     unnest(ARRAY['customers:manage', 'users:manage', 'users:support', 'audit:read']) AS permission
UNION ALL VALUES ('RESELLER_STAFF', 'master', 'resellers:manage');
REVOKE INSERT, UPDATE, DELETE ON identity.grantable_permissions FROM platform_app;

-- The foreign keys refuse anything that is not grantable, and a change of role
-- while the user still has personal permissions.
ALTER TABLE identity.user_roles ADD UNIQUE (user_id, role, tenant_kind);
CREATE TABLE identity.user_permissions (
    user_id uuid NOT NULL,
    role text NOT NULL,
    tenant_kind text NOT NULL,
    permission text NOT NULL,
    granted_by uuid NOT NULL REFERENCES identity.users,
    granted_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, permission),
    FOREIGN KEY (user_id, role, tenant_kind)
        REFERENCES identity.user_roles (user_id, role, tenant_kind) ON DELETE CASCADE,
    FOREIGN KEY (role, tenant_kind, permission)
        REFERENCES identity.grantable_permissions (role, tenant_kind, permission)
);
CREATE INDEX ON identity.user_permissions (granted_by);
CREATE INDEX ON identity.user_permissions (role, tenant_kind, permission);
ALTER TABLE identity.user_permissions ENABLE ROW LEVEL SECURITY;
CREATE POLICY scope ON identity.user_permissions USING (
    (SELECT identity.scope_kind()) = 'system'
    OR EXISTS (SELECT 1 FROM identity.users u WHERE u.id = user_id));

-- Cancelled invitations -------------------------------------------------------
-- Only a user who never set a password can be deleted. What the invitation
-- created goes along; the login history keeps its entry without the user.

CREATE POLICY never_accepted ON identity.users AS RESTRICTIVE FOR DELETE
    USING (password_hash IS NULL);

ALTER TABLE identity.user_roles
    DROP CONSTRAINT user_roles_user_id_tenant_kind_fkey,
    ADD FOREIGN KEY (user_id, tenant_kind)
        REFERENCES identity.users (id, tenant_kind) ON DELETE CASCADE;
ALTER TABLE identity.user_tokens
    DROP CONSTRAINT user_tokens_user_id_fkey,
    ADD FOREIGN KEY (user_id) REFERENCES identity.users ON DELETE CASCADE;
ALTER TABLE identity.outgoing_emails
    DROP CONSTRAINT outgoing_emails_user_id_fkey,
    ADD FOREIGN KEY (user_id) REFERENCES identity.users ON DELETE CASCADE;
ALTER TABLE identity.login_history
    DROP CONSTRAINT login_history_user_id_fkey,
    ADD FOREIGN KEY (user_id) REFERENCES identity.users ON DELETE SET NULL;
