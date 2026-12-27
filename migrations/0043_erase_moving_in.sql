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

-- Two functions for `scripts/deploy.sh`. What exists that the version before 0.12 does not know,
-- one line each, for the question before the way back.
CREATE FUNCTION infrastructure.unknown_before() RETURNS TABLE (what text, how_many bigint)
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp AS $$
    SELECT * FROM (VALUES
        ('second domains', (SELECT count(*) FROM mail.domains
                            WHERE main_domain_id IS NOT NULL AND status <> 'deleted')),
        ('lists', (SELECT count(*) FROM mail.mail_forwarders
                   WHERE kind = 'list' AND status <> 'deleted')),
        ('shared mailboxes', (SELECT count(*) FROM mail.mailboxes
                              WHERE kind = 'shared' AND status <> 'deleted')),
        ('imports of old mail', (SELECT count(*) FROM imports.jobs WHERE ended_at IS NULL))
    ) x (what, how_many) WHERE how_many > 0
$$;

-- After the way back and up again. The version before has written every mailbox and forwarding
-- address without these names and members, and otherwise each would wait for its day.
CREATE FUNCTION infrastructure.write_groups_again() RETURNS void
LANGUAGE sql SET search_path = pg_catalog, pg_temp AS $$
    UPDATE mail.domains SET next_run_at = now()
    WHERE next_run_at > now() AND status <> 'deleted'
      AND (main_domain_id IS NOT NULL OR catch_all_mailbox_id IS NOT NULL);
    UPDATE mail.mail_forwarders f SET next_run_at = now()
    WHERE next_run_at > now() AND status <> 'deleted'
      AND (kind = 'list' OR EXISTS (SELECT 1 FROM mail.addresses a WHERE a.forwarder_id = f.id AND a.mirrored));
    UPDATE mail.mailboxes m SET next_run_at = now()
    WHERE next_run_at > now() AND status <> 'deleted'
      AND (kind = 'shared' OR EXISTS (SELECT 1 FROM mail.addresses a WHERE a.mailbox_id = m.id AND a.mirrored));
$$;
REVOKE EXECUTE ON FUNCTION infrastructure.unknown_before, infrastructure.write_groups_again FROM PUBLIC;
