-- What was slow with 100,000 mailboxes. Nothing here changes a result. On a full database
-- all of it takes seconds: the indexes are over 100,000 mailboxes and a year of emails.

-- The mail servers report by the ID of an account.
CREATE INDEX mailboxes_of_account ON mail.mailboxes (engine_id) WHERE engine_id IS NOT NULL;
-- Asked twice a minute for the alarms.
CREATE INDEX outgoing_emails_given_up ON identity.outgoing_emails (finished_at)
    WHERE status = 'failed';

-- As in 0018, but the mailboxes are added up in one go and not for each domain.
CREATE OR REPLACE VIEW infrastructure.mail_node_usage WITH (security_invoker = true) AS
WITH held AS (
    SELECT d.mail_node_id, count(*) AS domains,
           coalesce(sum(m.mailboxes), 0)::bigint AS mailboxes,
           coalesce(sum(m.used_bytes), 0)::bigint AS used_bytes
    FROM mail.domains d
    LEFT JOIN (SELECT domain_id, count(*) AS mailboxes, sum(used_bytes) AS used_bytes
               FROM mail.mailboxes WHERE status <> 'deleted' GROUP BY domain_id) m
        ON m.domain_id = d.id
    WHERE d.status <> 'deleted'
    GROUP BY d.mail_node_id)
SELECT n.id, coalesce(held.domains, 0) AS domains, coalesce(held.mailboxes, 0) AS mailboxes,
       coalesce(held.used_bytes, 0) AS used_bytes,
       coalesce(coalesce(held.domains, 0) + coming.domains < n.max_domains, true)
           AND coalesce(coalesce(held.mailboxes, 0) + coming.mailboxes < n.max_mailboxes, true)
           AND coalesce(coalesce(held.used_bytes, 0) + coming.used_bytes < n.storage_bytes, true)
           AS has_room,
       -- 1 is full by the limit that is closest. Without limits always 0.
       coalesce(greatest(coalesce(held.domains, 0)::float8 / nullif(n.max_domains, 0),
                         coalesce(held.mailboxes, 0)::float8 / nullif(n.max_mailboxes, 0),
                         coalesce(held.used_bytes, 0)::float8 / n.storage_bytes), 0) AS load,
       checks.failing
FROM infrastructure.mail_nodes n
LEFT JOIN held ON held.mail_node_id = n.id
-- Places kept for domains that are on their way here.
CROSS JOIN LATERAL (
    SELECT count(*) AS domains, coalesce(sum(m.mailboxes), 0)::bigint AS mailboxes,
           coalesce(sum(m.used_bytes), 0)::bigint AS used_bytes
    FROM infrastructure.mail_moves v
    JOIN mail.domains d ON d.id = v.domain_id
    CROSS JOIN LATERAL (
        SELECT count(*) AS mailboxes, sum(b.used_bytes) AS used_bytes
        FROM mail.mailboxes b WHERE b.domain_id = d.id AND b.status <> 'deleted') m
    WHERE v.target_node_id = n.id AND v.status NOT IN ('finished', 'cancelled')
      AND d.mail_node_id <> n.id AND d.status <> 'deleted') coming
CROSS JOIN LATERAL (
    SELECT count(*) = 3 AND bool_and(NOT c.reachable) AS failing
    FROM (SELECT reachable FROM monitoring.mail_node_checks
          WHERE mail_node_id = n.id ORDER BY checked_at DESC LIMIT 3) c) checks;

-- As in 0035, but the networks and the DMARC figures are found by mailbox and domain. By
-- customer there is no index, and each search read millions of rows.
CREATE OR REPLACE FUNCTION customer.erase_step(most integer) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    pieces integer := audit.at_most(most);
    of record;
    last uuid;
    people uuid[];
BEGIN
    -- The restore of a mail server can bring mail back. Then this customer waits until it is
    -- gone again, and the others do not.
    SELECT id, erased_until, erase_requested_at INTO of FROM customer.customers c
    WHERE erase_requested_at IS NOT NULL AND erased_at IS NULL AND status = 'closed'
        AND NOT EXISTS (SELECT 1 FROM mail.mailboxes m WHERE m.customer_id = c.id AND m.status <> 'deleted')
        AND NOT EXISTS (SELECT 1 FROM mail.mail_forwarders f WHERE f.customer_id = c.id AND f.status <> 'deleted')
        AND NOT EXISTS (SELECT 1 FROM mail.domains d WHERE d.customer_id = c.id AND d.status <> 'deleted')
    ORDER BY erase_requested_at LIMIT 1 FOR NO KEY UPDATE OF c SKIP LOCKED;
    IF NOT FOUND THEN RETURN false; END IF;

    -- What happened, when and by which ID stays; the names and the network addresses of the
    -- customer's own people go. This entry says why, so it stays as it is.
    WITH entries AS MATERIALIZED (
        SELECT a.id, a.action, a.detail, a.actor_user_id FROM audit.audit_logs a
        WHERE a.customer_id = of.id AND (of.erased_until IS NULL OR a.id > of.erased_until)
        ORDER BY a.id LIMIT pieces),
    done AS (
        UPDATE audit.audit_logs a SET
            detail = audit.without_names(e.detail, e.action IN
                ('user.renamed', 'user.email_changed', 'user.email_change_requested')),
            ip = CASE WHEN EXISTS (SELECT 1 FROM identity.users u
                                   WHERE u.id = e.actor_user_id AND u.customer_id IS NULL)
                      THEN a.ip END
        FROM entries e WHERE a.id = e.id AND e.action <> 'customer.erasure_requested')
    SELECT max(id::text)::uuid INTO last FROM entries;
    IF last IS NOT NULL THEN
        UPDATE customer.customers SET erased_until = last WHERE id = of.id;
        RETURN true;
    END IF;

    UPDATE mail.mailboxes SET local_part = id::text, display_name = NULL, credentials = '[]'
    WHERE id = ANY (ARRAY(SELECT id FROM mail.mailboxes WHERE customer_id = of.id
        AND status = 'deleted' AND local_part <> id::text LIMIT pieces));
    IF FOUND THEN RETURN true; END IF;
    UPDATE mail.mail_forwarders SET local_part = id::text, destinations = '{deleted}',
        automatic = false
    WHERE id = ANY (ARRAY(SELECT id FROM mail.mail_forwarders WHERE customer_id = of.id
        AND status = 'deleted' AND local_part <> id::text LIMIT pieces));
    IF FOUND THEN RETURN true; END IF;

    people := ARRAY(SELECT id FROM identity.users WHERE customer_id = of.id);
    DELETE FROM identity.login_history WHERE id = ANY (ARRAY(
        SELECT id FROM identity.login_history WHERE user_id = ANY (people) LIMIT pieces));
    IF FOUND THEN RETURN true; END IF;
    DELETE FROM identity.outgoing_emails WHERE id = ANY (ARRAY(
        SELECT id FROM identity.outgoing_emails WHERE user_id = ANY (people) LIMIT pieces));
    IF FOUND THEN RETURN true; END IF;

    -- The rest is little, and goes together with the name.
    DELETE FROM identity.user_tokens WHERE user_id = ANY (people);
    DELETE FROM identity.refresh_tokens t USING identity.user_sessions s
    WHERE s.id = t.session_id AND s.user_id = ANY (people);
    DELETE FROM identity.user_sessions WHERE user_id = ANY (people);
    DELETE FROM identity.mfa_recovery_codes WHERE user_id = ANY (people);
    DELETE FROM identity.mfa_settings WHERE user_id = ANY (people);
    DELETE FROM identity.api_keys WHERE user_id = ANY (people);
    UPDATE identity.users SET email = 'erased-' || id || '@erased.invalid', status = 'blocked',
        display_name = 'Erased user', password_hash = NULL, updated_at = now()
    WHERE id = ANY (people);
    DELETE FROM abuse.sign_in_networks n USING mail.mailboxes m
    WHERE m.customer_id = of.id AND n.mailbox_id = m.id;
    DELETE FROM abuse.dmarc_days y USING mail.domains d
    WHERE d.customer_id = of.id AND y.domain_id = d.id;
    DELETE FROM mail.program_dns_records WHERE customer_id = of.id;
    UPDATE abuse.case_events SET text = 'Erased' WHERE customer_id = of.id AND text IS NOT NULL;
    UPDATE identity.support_grants SET reason = 'Erased with the customer' WHERE customer_id = of.id;
    -- What the platform and former sellers noted about it.
    UPDATE audit.audit_logs a SET detail = audit.without_names(a.detail, false)
    WHERE a.customer_id IS NULL AND a.resource_id = ANY (of.id
        || ARRAY(SELECT id FROM mail.domains WHERE customer_id = of.id)
        || ARRAY(SELECT id FROM infrastructure.mail_moves WHERE customer_id = of.id));
    UPDATE mail.domains SET name = id || '.invalid' WHERE customer_id = of.id;
    UPDATE billing.payment_webhooks w SET body = '{}'
    FROM billing.payments p
    WHERE p.buyer_customer_id = of.id AND w.provider = p.provider AND w.processed_at IS NOT NULL
      AND w.body #>> '{payload,payment,entity,id}' = p.provider_payment_id;
    -- The billing address is that of the invoices. Without an invoice nothing needs it.
    IF NOT EXISTS (SELECT 1 FROM billing.documents WHERE buyer_customer_id = of.id) THEN
        DELETE FROM billing.profile_versions v USING billing.profiles p
        WHERE p.id = v.profile_id AND p.customer_id = of.id;
        DELETE FROM billing.profiles WHERE customer_id = of.id;
    END IF;
    INSERT INTO audit.audit_logs (id, category, action, resource_type, resource_id, customer_id,
        detail)
    VALUES (uuidv7(), 'security', 'customer.erased', 'customer', of.id, of.id,
        '{"name": "Erased customer"}');
    UPDATE customer.customers SET name = 'Erased customer ' || right(id::text, 6),
        contact_email = NULL, contact_phone = NULL, updated_at = now(), erased_at = now()
    WHERE id = of.id;
    RETURN true;
END
$$;
