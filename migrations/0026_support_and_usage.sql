-- Support staff see names only, and one customer for an hour after giving a reason.
-- What every customer had on each day.

SELECT set_config('app.scope', 'system', true);

-- Support access --------------------------------------------------------------
--
-- A new kind of scope: support:<user uuid>. It sees names of resellers and customers
-- and the grants of that user. With a grant, a request runs in customer:<uuid>.

INSERT INTO identity.permissions (code, description) VALUES
    ('support:access', 'Look at one customer for an hour, with a reason that the customer sees');
INSERT INTO identity.role_permissions (role, permission) VALUES
    ('SUPER_ADMIN', 'support:access'), ('SUPPORT_AGENT', 'support:access');
-- Support looks and never changes anything.
DELETE FROM identity.role_permissions
WHERE role = 'SUPPORT_AGENT' AND permission IN ('users:support', 'resellers:read');

CREATE TABLE identity.support_grants (
    id uuid PRIMARY KEY,
    user_id uuid NOT NULL REFERENCES identity.users,
    -- Whatever ends the session ends the grant.
    session_id uuid NOT NULL REFERENCES identity.user_sessions,
    customer_id uuid NOT NULL REFERENCES customer.customers,
    reason text NOT NULL CHECK (length(reason) BETWEEN 10 AND 500),
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    -- Earlier than planned. NULL does not mean that it is still open.
    ended_at timestamptz,
    CHECK (expires_at > created_at AND expires_at <= created_at + interval '1 hour')
);
CREATE INDEX ON identity.support_grants (user_id, id DESC);
CREATE INDEX ON identity.support_grants (session_id) WHERE ended_at IS NULL;
CREATE INDEX ON identity.support_grants (customer_id) WHERE ended_at IS NULL;
REVOKE DELETE ON identity.support_grants FROM platform_app;
REVOKE UPDATE ON identity.support_grants FROM platform_app;
GRANT UPDATE (ended_at) ON identity.support_grants TO platform_app;

-- Not FORCE: the triggers below end grants in whatever scope a session ends.
ALTER TABLE identity.support_grants ENABLE ROW LEVEL SECURITY;
CREATE POLICY scope ON identity.support_grants
    USING ((SELECT identity.sees_everything())
        OR user_id = (SELECT identity.scope_id() WHERE identity.scope_kind() = 'support'))
    WITH CHECK ((SELECT identity.scope_kind()) = 'system');

-- The whole row, because policies know no columns. The one query that runs in this
-- scope takes names only.
CREATE POLICY support_names ON reseller.resellers FOR SELECT
    USING ((SELECT identity.scope_kind()) = 'support');
CREATE POLICY support_names ON customer.customers FOR SELECT
    USING ((SELECT identity.scope_kind()) = 'support');

-- Sessions end in many places: sign-out, a new password, a block, a stolen token. None
-- of them can forget the grants, nor the entry that the customer sees.
CREATE FUNCTION identity.end_support_grants(session uuid, customer uuid) RETURNS void
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    WITH ended AS (
        UPDATE identity.support_grants g SET ended_at = now()
        WHERE (g.session_id = session OR g.customer_id = customer)
          AND g.ended_at IS NULL AND g.expires_at > now()
        RETURNING g.user_id, g.customer_id, g.reason
    )
    INSERT INTO audit.audit_logs (id, category, action, actor_user_id, resource_type,
        resource_id, customer_id, detail)
    SELECT uuidv7(), 'security', 'support.ended', e.user_id, 'customer', e.customer_id,
           e.customer_id, jsonb_build_object('name', c.name, 'reason', e.reason)
    FROM ended e JOIN customer.customers c ON c.id = e.customer_id
$$;
REVOKE EXECUTE ON FUNCTION identity.end_support_grants FROM PUBLIC;

CREATE FUNCTION identity.session_ended() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    PERFORM identity.end_support_grants(NEW.id, NULL);
    RETURN NULL;
END
$$;
CREATE TRIGGER end_support_grants AFTER UPDATE OF revoked_at ON identity.user_sessions
    FOR EACH ROW WHEN (OLD.revoked_at IS NULL AND NEW.revoked_at IS NOT NULL)
    EXECUTE FUNCTION identity.session_ended();

CREATE FUNCTION customer.end_support_when_closed() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    PERFORM identity.end_support_grants(NULL, NEW.id);
    RETURN NULL;
END
$$;
CREATE TRIGGER end_support_grants AFTER UPDATE OF status ON customer.customers
    FOR EACH ROW WHEN (OLD.status <> 'closed' AND NEW.status = 'closed')
    EXECUTE FUNCTION customer.end_support_when_closed();

-- Usage history ---------------------------------------------------------------

CREATE SCHEMA tenant;
GRANT USAGE ON SCHEMA tenant TO platform_app;

CREATE TABLE tenant.usage_daily (
    customer_id uuid NOT NULL REFERENCES customer.customers,
    -- As in India, like all days of the platform.
    day date NOT NULL,
    -- All that count towards the limits, so also deleted ones that can be restored.
    domains integer NOT NULL CHECK (domains >= 0),
    mailboxes integer NOT NULL CHECK (mailboxes >= 0),
    storage_used_bytes bigint NOT NULL CHECK (storage_used_bytes >= 0),
    -- Sum of what the mailboxes may use.
    storage_booked_bytes bigint NOT NULL CHECK (storage_booked_bytes >= 0),
    -- NULL: not known.
    messages_sent bigint CHECK (messages_sent >= 0),
    PRIMARY KEY (customer_id, day)
);
-- Finds the old days. Rows are written in the order of the days.
CREATE INDEX usage_daily_day ON tenant.usage_daily USING brin (day) WITH (autosummarize = true);
GRANT SELECT, INSERT, UPDATE, DELETE ON tenant.usage_daily TO platform_app;

CREATE FUNCTION tenant.keep_finished_days() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    IF OLD.day < billing.today() AND (OLD.messages_sent IS NOT NULL
        OR (NEW.customer_id, NEW.day, NEW.domains, NEW.mailboxes, NEW.storage_used_bytes,
            NEW.storage_booked_bytes)
           IS DISTINCT FROM (OLD.customer_id, OLD.day, OLD.domains, OLD.mailboxes,
            OLD.storage_used_bytes, OLD.storage_booked_bytes)) THEN
        RAISE EXCEPTION 'the usage of a finished day never changes' USING ERRCODE = '0A000';
    END IF;
    RETURN NEW;
END
$$;
-- Except once for the number of messages, which another part counts.
CREATE TRIGGER keep_finished_days BEFORE UPDATE ON tenant.usage_daily
    FOR EACH ROW EXECUTE FUNCTION tenant.keep_finished_days();

ALTER TABLE tenant.usage_daily ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON tenant.usage_daily FOR SELECT USING (
    (SELECT identity.sees_everything())
    OR customer_id IN (SELECT customer.visible_customers()));
CREATE POLICY writing ON tenant.usage_daily
    USING ((SELECT identity.scope_kind()) = 'system')
    WITH CHECK ((SELECT identity.scope_kind()) = 'system');
CREATE POLICY kept ON tenant.usage_daily AS RESTRICTIVE FOR DELETE
    USING (day < billing.today() - interval '3 years');

-- The list of resellers counts the customers of each. With the status in the index the
-- count does not read the table, which matters for a reseller with thousands of them.
CREATE INDEX customers_reseller_newest_status ON customer.customers (reseller_id, id DESC)
    INCLUDE (status);
DROP INDEX customer.customers_reseller_newest;
