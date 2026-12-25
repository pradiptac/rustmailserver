-- Erases the personal data of a closed customer. Invoices, payments, the ledger and the
-- addresses they were issued to stay, because the law wants them kept.

ALTER TABLE customer.customers
    ADD COLUMN erase_requested_at timestamptz,
    -- Of the last audit entry that was done, so that the work goes on after a break.
    ADD COLUMN erased_until uuid,
    ADD COLUMN erased_at timestamptz,
    ADD CHECK (erase_requested_at IS NULL OR status = 'closed'),
    ADD CHECK (erased_at IS NULL OR erase_requested_at IS NOT NULL);
CREATE INDEX customers_to_erase ON customer.customers (erase_requested_at)
    WHERE erase_requested_at IS NOT NULL AND erased_at IS NULL;

-- The detail of an audit entry without names. What stays: numbers, dates, IDs and the codes
-- of the platform. `hide`: also what looks like a code, because it stands where names do.
CREATE FUNCTION audit.without_names(value jsonb, hide boolean) RETURNS jsonb
LANGUAGE plpgsql IMMUTABLE SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    word text;
BEGIN
    CASE jsonb_typeof(value)
    WHEN 'object' THEN
        RETURN coalesce((SELECT jsonb_object_agg(key, audit.without_names(e.value, hide
                OR key IN ('name', 'display_name', 'address', 'addresses', 'aliases', 'email',
                           'emails', 'contact_email', 'contact_phone', 'domain', 'subject')))
            FROM jsonb_each(value) e), '{}');
    WHEN 'array' THEN
        RETURN coalesce((SELECT jsonb_agg(audit.without_names(e.value, hide) ORDER BY e.n)
            FROM jsonb_array_elements(value) WITH ORDINALITY e(value, n)), '[]');
    WHEN 'string' THEN
        word := value #>> '{}';
        IF word ~ '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$'
            OR NOT hide AND (word ~ '^[a-z][a-z_:]*$' OR word ~ '^[A-Z]+(_[A-Z]+)+$'
                OR word ~ '^\d{4}-\d\d-\d\d([T ][0-9:.]+(Z|[+-][0-9:]+)?)?$')
        THEN RETURN value; END IF;
        RETURN '"erased"';
    ELSE RETURN value;
    END CASE;
END
$$;

-- One piece of work of the first customer that waits. `false`: nobody waits.
CREATE FUNCTION customer.erase_step(most integer) RETURNS boolean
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
    DELETE FROM abuse.sign_in_networks WHERE customer_id = of.id;
    DELETE FROM abuse.dmarc_days WHERE customer_id = of.id;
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
REVOKE EXECUTE ON FUNCTION customer.erase_step FROM PUBLIC;
GRANT EXECUTE ON FUNCTION customer.erase_step TO platform_app;
