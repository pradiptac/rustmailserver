-- The policies called a function for every row, which cost 0.1 ms each: reading
-- 100,000 rows took over ten seconds. They now find the visible tenants once per
-- statement ((SELECT ...) and IN (SELECT ...) without reference to the row) and
-- compare IDs. The visible rows stay the same.

CREATE FUNCTION identity.sees_everything() RETURNS boolean
LANGUAGE sql STABLE PARALLEL SAFE
RETURN identity.scope_kind() IN ('system', 'platform');

CREATE FUNCTION reseller.visible_resellers() RETURNS SETOF uuid
LANGUAGE sql STABLE PARALLEL SAFE
BEGIN ATOMIC
    SELECT h.descendant_id FROM reseller.reseller_hierarchy h
    WHERE identity.scope_kind() = 'reseller' AND h.ancestor_id = identity.scope_id();
END;

CREATE FUNCTION customer.visible_customers() RETURNS SETOF uuid
LANGUAGE sql STABLE PARALLEL SAFE
BEGIN ATOMIC
    SELECT c.id FROM customer.customers c
    WHERE c.reseller_id IN (SELECT reseller.visible_resellers())
    UNION ALL
    SELECT identity.scope_id() WHERE identity.scope_kind() = 'customer';
END;

ALTER POLICY scope ON reseller.resellers USING (
    (SELECT identity.sees_everything())
    OR id IN (SELECT reseller.visible_resellers()));

ALTER POLICY scope ON customer.customers USING (
    (SELECT identity.sees_everything())
    OR reseller_id IN (SELECT reseller.visible_resellers())
    OR id = (SELECT identity.scope_id() WHERE identity.scope_kind() = 'customer'));

ALTER POLICY scope ON identity.users USING (
    (SELECT identity.sees_everything())
    OR reseller_id IN (SELECT reseller.visible_resellers())
    OR customer_id IN (SELECT customer.visible_customers()));

ALTER POLICY scope ON audit.audit_logs USING (
    (SELECT identity.sees_everything())
    OR reseller_id IN (SELECT reseller.visible_resellers())
    OR customer_id IN (SELECT customer.visible_customers()));

DROP FUNCTION identity.tenant_in_scope(uuid, uuid);
DROP FUNCTION identity.reseller_in_scope(uuid);
