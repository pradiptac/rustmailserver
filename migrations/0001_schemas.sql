-- Logical schemas of the platform database. Tables arrive with the phase that
-- needs them. Run by the owner role; the runtime role gets data access only.

REVOKE CREATE ON SCHEMA public FROM PUBLIC;

DO $$
DECLARE
    s text;
BEGIN
    FOREACH s IN ARRAY ARRAY[
        'identity', 'reseller', 'customer', 'mail', 'billing',
        'infrastructure', 'monitoring', 'audit'
    ]
    LOOP
        EXECUTE format('CREATE SCHEMA %I', s);
        EXECUTE format('GRANT USAGE ON SCHEMA %I TO platform_app', s);
        EXECUTE format(
            'ALTER DEFAULT PRIVILEGES IN SCHEMA %I GRANT USAGE ON SEQUENCES TO platform_app', s);
    END LOOP;

    -- Audit records are append-only for the application. Ledger tables in
    -- `billing` revoke UPDATE and DELETE individually when they are created.
    FOREACH s IN ARRAY ARRAY[
        'identity', 'reseller', 'customer', 'mail', 'billing',
        'infrastructure', 'monitoring'
    ]
    LOOP
        EXECUTE format(
            'ALTER DEFAULT PRIVILEGES IN SCHEMA %I
             GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO platform_app', s);
    END LOOP;
    ALTER DEFAULT PRIVILEGES IN SCHEMA audit GRANT SELECT, INSERT ON TABLES TO platform_app;
END
$$;
