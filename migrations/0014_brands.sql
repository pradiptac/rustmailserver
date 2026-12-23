-- Brands of resellers, their addresses, and whom customers ask for help.
--
-- In all tables reseller_id NULL is the platform itself.

INSERT INTO identity.permissions (code, description) VALUES
    ('branding:manage', 'Change name, logo, colour and address of the portal, and the support contact');
INSERT INTO identity.role_permissions (role, permission) VALUES
    ('SUPER_ADMIN', 'branding:manage'),
    ('MASTER_RESELLER', 'branding:manage'),
    ('RESELLER_ADMIN', 'branding:manage');
INSERT INTO identity.grantable_permissions (role, tenant_kind, permission) VALUES
    ('RESELLER_STAFF', 'master', 'branding:manage'),
    ('RESELLER_STAFF', 'reseller', 'branding:manage');

CREATE TABLE reseller.brands (
    reseller_id uuid REFERENCES reseller.resellers,
    -- Goes into headers of emails. The application is stricter.
    name text NOT NULL CHECK (length(name) BETWEEN 1 AND 60 AND name !~ '[[:cntrl:]@/:<>"\\]'),
    -- The name without what looks alike. Two brands cannot share it.
    name_key text NOT NULL UNIQUE CHECK (length(name_key) > 0),
    color text NOT NULL CHECK (color ~ '^#[0-9a-f]{6}$'),
    logo bytea CHECK (length(logo) BETWEEN 1 AND 204800),
    logo_type text CHECK (logo_type IN ('image/png', 'image/jpeg', 'image/webp')),
    logo_hash bytea CHECK (length(logo_hash) = 32),
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE NULLS NOT DISTINCT (reseller_id),
    CHECK (num_nonnulls(logo, logo_type, logo_hash) IN (0, 3))
);
CREATE INDEX ON reseller.brands (logo_hash);

-- Every address a reseller ever had. A row never goes away, so nobody else can
-- take an address that is still in old emails and bookmarks.
CREATE TABLE reseller.subdomains (
    name text PRIMARY KEY CHECK (name ~ '^[a-z][a-z0-9-]{1,38}[a-z0-9]$' AND name !~ '(--|-mail$)'),
    -- As for brands. Not unique: one reseller may have two that look alike.
    name_key text NOT NULL,
    reseller_id uuid NOT NULL REFERENCES reseller.resellers,
    -- The one in use. The others lead to it.
    current boolean NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX subdomains_current ON reseller.subdomains (reseller_id) WHERE current;
CREATE INDEX ON reseller.subdomains (reseller_id);
CREATE INDEX ON reseller.subdomains (name_key);

-- Set by the platform, also before there is a brand. It outlives a new name.
CREATE TABLE reseller.brand_blocks (
    reseller_id uuid PRIMARY KEY REFERENCES reseller.resellers,
    reason text NOT NULL CHECK (length(reason) BETWEEN 1 AND 500),
    blocked_by uuid NOT NULL REFERENCES identity.users,
    blocked_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ON reseller.brand_blocks (blocked_by);

CREATE TABLE reseller.support_contacts (
    reseller_id uuid REFERENCES reseller.resellers,
    email text CHECK (length(email) <= 254),
    phone text CHECK (length(phone) <= 30),
    help_url text CHECK (length(help_url) <= 300 AND help_url LIKE 'https://%'),
    opening_hours text CHECK (length(opening_hours) <= 200),
    updated_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE NULLS NOT DISTINCT (reseller_id)
);

-- Rights ------------------------------------------------------------------------

REVOKE DELETE ON reseller.brands, reseller.support_contacts FROM platform_app;
REVOKE UPDATE, DELETE ON reseller.subdomains FROM platform_app;
GRANT UPDATE (current) ON reseller.subdomains TO platform_app;
REVOKE UPDATE ON reseller.brand_blocks FROM platform_app;

-- Reading: one's own and those below. Writing: one's own.
DO $$
DECLARE
    t text;
    own constant text := $q$((SELECT identity.scope_kind()) = 'reseller'
        AND reseller_id = (SELECT identity.scope_id()))$q$;
BEGIN
    FOREACH t IN ARRAY ARRAY['brands', 'subdomains', 'brand_blocks', 'support_contacts']
    LOOP
        EXECUTE format('ALTER TABLE reseller.%I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('CREATE POLICY reading ON reseller.%I FOR SELECT
            USING (reseller_id IN (SELECT reseller.visible_resellers()))', t);
        EXECUTE format('CREATE POLICY everything ON reseller.%I
            USING ((SELECT identity.sees_everything()))
            WITH CHECK ((SELECT identity.sees_everything()))', t);
        IF t <> 'brand_blocks' THEN
            EXECUTE format('CREATE POLICY add_own ON reseller.%I FOR INSERT WITH CHECK (%s)', t, own);
            EXECUTE format('CREATE POLICY change_own ON reseller.%I FOR UPDATE
                USING (%s) WITH CHECK (%s)', t, own, own);
        END IF;
    END LOOP;
END
$$;

-- Looking up the hierarchy ---------------------------------------------------------
-- A customer must learn the brand and the contact of its seller, whose rows it
-- cannot see. These functions run as the owner and answer nothing else.

-- The brand for this customer, or for this reseller and its customers: its own,
-- else that of the master, else of the platform. The platform's also for NULL and
-- for a tenant outside the scope.
CREATE FUNCTION reseller.applicable_brand(of_customer uuid, of_reseller uuid)
RETURNS TABLE (reseller_id uuid, name text, color text, logo_hash bytea, subdomain text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT found.reseller_id, found.name, found.color, found.logo_hash, found.subdomain
    FROM (
        SELECT b.reseller_id, b.name, b.color, b.logo_hash, s.name AS subdomain, h.depth
        FROM (
            SELECT c.reseller_id AS id FROM customer.customers c
            WHERE c.id = of_customer
              AND ((SELECT identity.sees_everything())
                   OR c.id IN (SELECT customer.visible_customers()))
            UNION ALL
            SELECT r.id FROM reseller.resellers r
            WHERE r.id = of_reseller
              AND ((SELECT identity.sees_everything())
                   OR r.id IN (SELECT reseller.visible_resellers()))
        ) seller
        JOIN reseller.reseller_hierarchy h ON h.descendant_id = seller.id
        JOIN reseller.brands b ON b.reseller_id = h.ancestor_id
        LEFT JOIN reseller.subdomains s ON s.reseller_id = b.reseller_id AND s.current
        WHERE NOT EXISTS (SELECT 1 FROM reseller.brand_blocks x
                          WHERE x.reseller_id = b.reseller_id)
        UNION ALL
        SELECT b.reseller_id, b.name, b.color, b.logo_hash, NULL, 1000
        FROM reseller.brands b WHERE b.reseller_id IS NULL
    ) found
    ORDER BY found.depth LIMIT 1;
END;

-- Whoever sells to the reseller or customer of the current scope. No row for the
-- platform itself. A brand that is switched off shows neither its name nor its
-- link, which could lead to an imitation.
CREATE FUNCTION reseller.seller_of_scope()
RETURNS TABLE (by_platform boolean, name text, email text, phone text, help_url text,
               opening_hours text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT buyer.seller_id IS NULL,
           coalesce(CASE WHEN x.reseller_id IS NULL THEN b.name END, r.name),
           s.email, s.phone, CASE WHEN x.reseller_id IS NULL THEN s.help_url END, s.opening_hours
    FROM (
        SELECT c.reseller_id AS seller_id FROM customer.customers c
        WHERE identity.scope_kind() = 'customer' AND c.id = identity.scope_id()
        UNION ALL
        SELECT p.parent_id FROM reseller.resellers p
        WHERE identity.scope_kind() = 'reseller' AND p.id = identity.scope_id()
    ) buyer
    LEFT JOIN reseller.resellers r ON r.id = buyer.seller_id
    LEFT JOIN reseller.brands b ON b.reseller_id IS NOT DISTINCT FROM buyer.seller_id
    LEFT JOIN reseller.brand_blocks x ON x.reseller_id = buyer.seller_id
    LEFT JOIN reseller.support_contacts s ON s.reseller_id IS NOT DISTINCT FROM buyer.seller_id;
END;

-- Whether somebody else has a brand or an address that looks like this one.
CREATE FUNCTION reseller.brand_taken(wanted_key text, by_reseller uuid)
RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
RETURN EXISTS (SELECT 1 FROM reseller.subdomains s
               -- `acmemail` looks like the webmail of `acme`. 'mall' is the key of 'mail'.
               WHERE (s.name_key = wanted_key OR s.name_key || 'mall' = wanted_key
                      OR s.name_key = wanted_key || 'mall')
                 AND s.reseller_id IS DISTINCT FROM by_reseller)
    OR EXISTS (SELECT 1 FROM reseller.brands b
               WHERE b.name_key = wanted_key AND b.reseller_id IS DISTINCT FROM by_reseller);
