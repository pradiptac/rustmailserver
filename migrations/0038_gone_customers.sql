-- After a restore the platform has customers again whose data had to be erased. So their IDs
-- are also kept outside of it: infrastructure/backup/scripts/gone.sh asks for them.

-- Each closed customer and each whose erasure was asked for, one in each line, with times and
-- without names. The first line says from when the list is. Nothing at all after a restore: the
-- platform then knows less than the list. Fails while the database is replaying.
CREATE FUNCTION infrastructure.gone_customers() RETURNS SETOF text
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    form constant text := 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"';
BEGIN
    IF 'platform' = ANY (infrastructure.recovery_needed()) THEN RETURN; END IF;
    RETURN NEXT 'customers 1 ' || to_char(now() AT TIME ZONE 'UTC', form);
    -- Closing sets `updated_at`, and what comes later does no harm: only customers that are
    -- open after a restore, and were closed after its moment, are told.
    RETURN QUERY SELECT concat_ws(' ', CASE WHEN erase_requested_at IS NULL THEN 'closed' ELSE 'erased' END,
        id, to_char(coalesce(erase_requested_at, updated_at) AT TIME ZONE 'UTC', form))
    FROM customer.customers WHERE status = 'closed';
END
$$;
-- infrastructure/backup/reporter.sql gives it to the one role that needs it.
REVOKE EXECUTE ON FUNCTION infrastructure.gone_customers FROM PUBLIC;

-- What a restore notes about mailboxes and forwarding addresses names them too.
-- The version before goes on: it only calls this function, which erases more.
DO $$
DECLARE
    old constant text := '|| ARRAY(SELECT id FROM infrastructure.mail_moves WHERE customer_id = of.id));';
    body text := pg_get_functiondef('customer.erase_step'::regproc);
BEGIN
    IF strpos(body, old) = 0 THEN RAISE EXCEPTION 'customer.erase_step is another function'; END IF;
    EXECUTE replace(body, old, '|| ARRAY(SELECT id FROM infrastructure.mail_moves WHERE customer_id = of.id)
        || ARRAY(SELECT id FROM mail.mailboxes WHERE customer_id = of.id)
        || ARRAY(SELECT id FROM mail.mail_forwarders WHERE customer_id = of.id));');
END
$$;
