-- The erasure of a customer also covers imports of old mail and the mail log.
-- The version before goes on: it only calls this function.
DO $do$
DECLARE
    -- Everything after this line belongs to the people, and the name goes last.
    anchor constant text := 'people := ARRAY(SELECT id FROM identity.users WHERE customer_id = of.id);';
    body text := pg_get_functiondef('customer.erase_step'::regproc);
BEGIN
    IF strpos(body, anchor) = 0 THEN RAISE EXCEPTION 'customer.erase_step is another function'; END IF;
    EXECUTE replace(body, anchor, $$IF imports.erase(of.id, pieces) THEN RETURN true; END IF;
    IF trace.erase(of.id, pieces) THEN RETURN true; END IF;

    $$ || anchor);
END
$do$;
