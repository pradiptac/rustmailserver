-- What people may change about themselves, and what lists and searches need.

SELECT set_config('app.scope', 'system', true);

-- A new sign-in address waits here until its owner follows the link. The session
-- that asked goes on after the change; all others end.
ALTER TABLE identity.user_tokens
    DROP CONSTRAINT user_tokens_purpose_check,
    ADD CONSTRAINT user_tokens_purpose_check
        CHECK (purpose IN ('invitation', 'password_reset', 'email_change')),
    ADD COLUMN new_email text,
    ADD COLUMN session_id uuid REFERENCES identity.user_sessions ON DELETE SET NULL,
    ADD CONSTRAINT user_tokens_new_email_check
        CHECK ((purpose = 'email_change') = (new_email IS NOT NULL));
CREATE INDEX ON identity.user_tokens (session_id) WHERE session_id IS NOT NULL;

-- The policies let nobody write their own tenant's row, so that no reseller can
-- change its parent, its status or its name. This is the one exception: it takes
-- the tenant from the scope, never from the caller, and writes two columns.
-- NULL leaves one as it is, an empty text removes it.
CREATE FUNCTION identity.change_own_contact(email text, phone text) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    own uuid := identity.scope_id();
BEGIN
    IF identity.scope_kind() = 'reseller' THEN
        UPDATE reseller.resellers SET contact_email = nullif(coalesce(email, contact_email), ''),
            contact_phone = nullif(coalesce(phone, contact_phone), ''), updated_at = now()
        WHERE id = own;
    ELSIF identity.scope_kind() = 'customer' THEN
        UPDATE customer.customers SET contact_email = nullif(coalesce(email, contact_email), ''),
            contact_phone = nullif(coalesce(phone, contact_phone), ''), updated_at = now()
        WHERE id = own;
    END IF;
    IF own IS NULL OR NOT FOUND THEN
        RAISE EXCEPTION 'no tenant of its own' USING ERRCODE = 'insufficient_privilege';
    END IF;
END
$$;
REVOKE EXECUTE ON FUNCTION identity.change_own_contact FROM PUBLIC;
GRANT EXECUTE ON FUNCTION identity.change_own_contact TO platform_app;

-- Lists page by ID, which an alias did not have.
ALTER TABLE mail.addresses ADD COLUMN id uuid NOT NULL DEFAULT uuidv7();
CREATE INDEX addresses_aliases_newest ON mail.addresses (customer_id, id DESC) WHERE alias;
CREATE UNIQUE INDEX addresses_aliases ON mail.addresses (id) WHERE alias;

-- New filters and figures.
CREATE INDEX ON billing.payments (created_at);
-- Only the few records that are not all right.
CREATE INDEX domain_dns_records_problems ON mail.domain_dns_records (domain_id)
    WHERE purpose <> 'ownership' AND (state IS DISTINCT FROM 'verified' OR failing_since IS NOT NULL);
CREATE INDEX ON billing.payment_requests (buyer_reseller_id, id DESC);
CREATE INDEX ON billing.payment_requests (buyer_customer_id, id DESC);
CREATE INDEX ON audit.audit_logs (action, id DESC);

-- How the tenant of the scope knows a plan: by the name that its own seller
-- gives it, also if it is no longer for sale. The platform sees its own name.
CREATE FUNCTION billing.plan_name(plan uuid) RETURNS text LANGUAGE sql STABLE AS $$
    SELECT coalesce((
        SELECT s.plan_name FROM billing.prices s
        WHERE s.plan_id = p.id AND own.kind IN ('reseller', 'customer')
          AND s.seller_id IS NOT DISTINCT FROM CASE own.kind
              WHEN 'reseller' THEN (SELECT r.parent_id FROM reseller.resellers r WHERE r.id = own.id)
              ELSE (SELECT c.reseller_id FROM customer.customers c WHERE c.id = own.id) END
          AND (s.buyer_reseller_id IS NULL OR s.buyer_reseller_id = own.id)
          AND (s.buyer_customer_id IS NULL OR s.buyer_customer_id = own.id)
        ORDER BY s.ended_at IS NULL DESC,
                 num_nonnulls(s.buyer_reseller_id, s.buyer_customer_id) DESC, s.id DESC
        LIMIT 1), p.name)
    FROM billing.plans p,
         (SELECT identity.scope_kind() AS kind, identity.scope_id() AS id) own
    WHERE p.id = plan
$$;
